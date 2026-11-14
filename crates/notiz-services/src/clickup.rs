//! Thin ClickUp REST calls used by agent tools.
//!
//! ClickUp authenticates with a personal API token the user pastes once; it is
//! stored in the same durable `chmod 600` file store as the OAuth refresh
//! tokens (see [`crate::oauth::store_api_key`]). Unlike Google, the token is
//! sent verbatim in the `Authorization` header (no `Bearer` prefix) and never
//! expires, so there is no refresh step.
//!
//! Read calls return a compact, human-readable string fed straight back to the
//! model; write calls (create task, comment) only ever run from the app's
//! *Approve* handler.

use serde::Deserialize;
use uuid::Uuid;

use crate::agents::{AgentError, AgentResult, ToolCall};
use crate::oauth;

const API_BASE: &str = "https://api.clickup.com/api/v2";

/// Validates an API key by fetching the authenticated user, returning a display
/// label (the username or email) for the connected account.
pub async fn validate_key(key: &str) -> AgentResult<String> {
    let client = reqwest::Client::new();
    let user: UserResponse = get_json(&client, &format!("{API_BASE}/user"), key.trim()).await?;
    let label = user
        .user
        .username
        .filter(|name| !name.trim().is_empty())
        .or(user.user.email)
        .unwrap_or_else(|| "ClickUp".to_owned());
    Ok(label)
}

/// Runs any ClickUp tool call. The API key is loaded from the connected
/// account's durable store. The caller enforces the approval gate for writes.
pub async fn run_tool(account_id: Uuid, call: ToolCall) -> AgentResult<String> {
    let key = oauth::load_api_key(account_id)?
        .ok_or_else(|| AgentError::Config("ClickUp is not connected".to_owned()))?;
    let client = reqwest::Client::new();
    let max = call.arg("max").parse::<usize>().unwrap_or(10).clamp(1, 50);
    match call.tool.as_str() {
        "list_tasks" => list_tasks(&client, &key, call.arg("list_id"), max).await,
        "search_tasks" => search_tasks(&client, &key, call.arg("query"), max).await,
        "read_task" => read_task(&client, &key, call.arg("task_id")).await,
        "list_spaces" => list_spaces(&client, &key).await,
        "create_task" => {
            create_task(
                &client,
                &key,
                call.arg("list_id"),
                call.arg("name"),
                call.arg("description"),
            )
            .await
        }
        "comment_task" => comment_task(&client, &key, call.arg("task_id"), call.arg("text")).await,
        other => Err(AgentError::Config(format!("unknown tool: {other}"))),
    }
}

// --- reads -------------------------------------------------------------------

async fn list_tasks(
    client: &reqwest::Client,
    key: &str,
    list_id: &str,
    max: usize,
) -> AgentResult<String> {
    let list_id = list_id.trim();
    if list_id.is_empty() {
        return Err(AgentError::Config(
            "list_tasks needs a list_id (use list_spaces to find one)".to_owned(),
        ));
    }
    let tasks: TaskList = get_json(
        client,
        &format!("{API_BASE}/list/{}/task?subtasks=true", urlencode(list_id)),
        key,
    )
    .await?;
    Ok(render_tasks(&tasks.tasks, max))
}

async fn search_tasks(
    client: &reqwest::Client,
    key: &str,
    query: &str,
    max: usize,
) -> AgentResult<String> {
    let needle = query.trim().to_lowercase();
    // ClickUp's v2 API has no global free-text task search, so we pull the
    // workspace's filtered team tasks and match the query client-side.
    let teams: TeamList = get_json(client, &format!("{API_BASE}/team"), key).await?;
    let Some(team) = teams.teams.first() else {
        return Ok("No ClickUp workspace found.".to_owned());
    };
    let mut matches = Vec::new();
    // Walk a few pages so recently-updated tasks are covered without unbounded cost.
    for page in 0..5 {
        let tasks: TaskList = get_json(
            client,
            &format!(
                "{API_BASE}/team/{}/task?order_by=updated&subtasks=true&page={page}",
                urlencode(&team.id)
            ),
            key,
        )
        .await?;
        if tasks.tasks.is_empty() {
            break;
        }
        for task in tasks.tasks {
            let haystack = format!(
                "{} {}",
                task.name.to_lowercase(),
                task.text_content.clone().unwrap_or_default().to_lowercase()
            );
            if needle.is_empty() || haystack.contains(&needle) {
                matches.push(task);
                if matches.len() >= max {
                    break;
                }
            }
        }
        if matches.len() >= max {
            break;
        }
    }
    if matches.is_empty() {
        return Ok("No matching tasks found.".to_owned());
    }
    Ok(render_tasks(&matches, max))
}

async fn read_task(client: &reqwest::Client, key: &str, task_id: &str) -> AgentResult<String> {
    let task_id = task_id.trim();
    if task_id.is_empty() {
        return Err(AgentError::Config("read_task needs a task_id".to_owned()));
    }
    let task: Task = get_json(
        client,
        &format!("{API_BASE}/task/{}", urlencode(task_id)),
        key,
    )
    .await?;
    let mut out = format!("Task {} — {}\n", task.id, task.name);
    if let Some(status) = task.status.as_ref().map(|s| s.status.as_str()) {
        out.push_str(&format!("Status: {status}\n"));
    }
    if let Some(url) = &task.url {
        out.push_str(&format!("URL: {url}\n"));
    }
    let body = task.text_content.or(task.description).unwrap_or_default();
    if !body.trim().is_empty() {
        out.push_str(&format!("\n{}\n", body.trim()));
    }
    Ok(out)
}

async fn list_spaces(client: &reqwest::Client, key: &str) -> AgentResult<String> {
    let teams: TeamList = get_json(client, &format!("{API_BASE}/team"), key).await?;
    if teams.teams.is_empty() {
        return Ok("No ClickUp workspace found.".to_owned());
    }
    let mut out = String::new();
    for team in &teams.teams {
        out.push_str(&format!("Workspace {} — {}\n", team.id, team.name));
        let spaces: SpaceList = get_json(
            client,
            &format!("{API_BASE}/team/{}/space", urlencode(&team.id)),
            key,
        )
        .await?;
        for space in &spaces.spaces {
            out.push_str(&format!("  Space {} — {}\n", space.id, space.name));
            // Lists directly under the space (folderless).
            if let Ok(lists) = get_json::<ListList>(
                client,
                &format!("{API_BASE}/space/{}/list", urlencode(&space.id)),
                key,
            )
            .await
            {
                for list in &lists.lists {
                    out.push_str(&format!("    List {} — {}\n", list.id, list.name));
                }
            }
            // Lists nested inside folders.
            if let Ok(folders) = get_json::<FolderList>(
                client,
                &format!("{API_BASE}/space/{}/folder", urlencode(&space.id)),
                key,
            )
            .await
            {
                for folder in &folders.folders {
                    out.push_str(&format!("    Folder {} — {}\n", folder.id, folder.name));
                    for list in &folder.lists {
                        out.push_str(&format!("      List {} — {}\n", list.id, list.name));
                    }
                }
            }
        }
    }
    Ok(out)
}

// --- writes (reached only after user approval) -------------------------------

async fn create_task(
    client: &reqwest::Client,
    key: &str,
    list_id: &str,
    name: &str,
    description: &str,
) -> AgentResult<String> {
    let list_id = list_id.trim();
    if list_id.is_empty() || name.trim().is_empty() {
        return Err(AgentError::Config(
            "create_task needs a list_id and a name".to_owned(),
        ));
    }
    let body = serde_json::json!({
        "name": name.trim(),
        "description": description.trim(),
    });
    let task: Task = post_json(
        client,
        &format!("{API_BASE}/list/{}/task", urlencode(list_id)),
        key,
        body,
    )
    .await?;
    Ok(format!(
        "Created task {} — {}{}",
        task.id,
        task.name,
        task.url.map(|url| format!("\n{url}")).unwrap_or_default()
    ))
}

async fn comment_task(
    client: &reqwest::Client,
    key: &str,
    task_id: &str,
    text: &str,
) -> AgentResult<String> {
    let task_id = task_id.trim();
    if task_id.is_empty() || text.trim().is_empty() {
        return Err(AgentError::Config(
            "comment_task needs a task_id and text".to_owned(),
        ));
    }
    let body = serde_json::json!({ "comment_text": text.trim() });
    let _: serde_json::Value = post_json(
        client,
        &format!("{API_BASE}/task/{}/comment", urlencode(task_id)),
        key,
        body,
    )
    .await?;
    Ok("Comment posted.".to_owned())
}

// --- rendering ---------------------------------------------------------------

fn render_tasks(tasks: &[Task], max: usize) -> String {
    if tasks.is_empty() {
        return "No tasks found.".to_owned();
    }
    let mut out = String::new();
    for (index, task) in tasks.iter().take(max).enumerate() {
        let status = task
            .status
            .as_ref()
            .map(|s| s.status.as_str())
            .unwrap_or("—");
        out.push_str(&format!(
            "{}. id={} | {} [{}]\n",
            index + 1,
            task.id,
            task.name,
            status
        ));
    }
    out
}

// --- wire types --------------------------------------------------------------

#[derive(Deserialize)]
struct UserResponse {
    user: User,
}

#[derive(Deserialize)]
struct User {
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Deserialize)]
struct TeamList {
    #[serde(default)]
    teams: Vec<Team>,
}

#[derive(Deserialize)]
struct Team {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct SpaceList {
    #[serde(default)]
    spaces: Vec<Space>,
}

#[derive(Deserialize)]
struct Space {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct FolderList {
    #[serde(default)]
    folders: Vec<Folder>,
}

#[derive(Deserialize)]
struct Folder {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    lists: Vec<ListInfo>,
}

#[derive(Deserialize)]
struct ListList {
    #[serde(default)]
    lists: Vec<ListInfo>,
}

#[derive(Deserialize)]
struct ListInfo {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct TaskList {
    #[serde(default)]
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: Option<Status>,
    #[serde(default)]
    text_content: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    status: String,
}

// --- HTTP helpers ------------------------------------------------------------

async fn get_json<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    key: &str,
) -> AgentResult<T> {
    let response = client
        .get(url)
        .header("Authorization", key)
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    decode(response).await
}

async fn post_json<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    body: serde_json::Value,
) -> AgentResult<T> {
    let response = client
        .post(url)
        .header("Authorization", key)
        .json(&body)
        .send()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    decode(response).await
}

async fn decode<T: for<'de> Deserialize<'de>>(response: reqwest::Response) -> AgentResult<T> {
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| AgentError::Http(error.to_string()))?;
    if !status.is_success() {
        return Err(AgentError::Api {
            status: status.as_u16(),
            body: text,
        });
    }
    serde_json::from_str(&text).map_err(|_| AgentError::MalformedResponse)
}

/// Percent-encodes a path/query value (mirrors `google::urlencode`).
fn urlencode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_tasks_with_ids_and_status_bounded() {
        let tasks = vec![
            Task {
                id: "abc".into(),
                name: "Fix login".into(),
                status: Some(Status {
                    status: "in progress".into(),
                }),
                text_content: None,
                description: None,
                url: None,
            },
            Task {
                id: "def".into(),
                name: "Write docs".into(),
                status: None,
                text_content: None,
                description: None,
                url: None,
            },
        ];
        let out = render_tasks(&tasks, 1);
        assert!(out.contains("id=abc"));
        assert!(out.contains("[in progress]"));
        // Bounded to `max`, so the second task is omitted.
        assert!(!out.contains("def"));
        assert_eq!(render_tasks(&[], 5), "No tasks found.");
    }

    #[test]
    fn urlencode_escapes_reserved_characters() {
        assert_eq!(urlencode("a b/c"), "a%20b%2Fc");
        assert_eq!(urlencode("task-1_2.3~"), "task-1_2.3~");
    }
}
