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
    let client = http_client();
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
    let client = http_client();
    // A board read needs enough rows to filter by assignee or tag.
    let default_max = if matches!(call.tool.as_str(), "list_tasks" | "my_tasks") {
        40
    } else {
        10
    };
    let max = call
        .arg("max")
        .parse::<usize>()
        .unwrap_or(default_max)
        .clamp(1, 100);
    match call.tool.as_str() {
        "list_tasks" => list_tasks(&client, &key, call.arg("list_id"), max).await,
        "my_tasks" => my_tasks(&client, &key, call.arg("list_id"), max).await,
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
    let list_id = list_id_from(list_id);
    if list_id.is_empty() {
        return Err(AgentError::Config(
            "list_tasks needs a list_id (use list_spaces to find one)".to_owned(),
        ));
    }
    // ClickUp pages 100 tasks at a time; read a few pages so a busy board is
    // covered, then keep the most recently updated ones.
    let mut all = Vec::new();
    for page in 0..3 {
        let tasks: TaskList = get_json(
            client,
            &format!(
                "{API_BASE}/list/{}/task?subtasks=true&order_by=updated&page={page}",
                urlencode(&list_id)
            ),
            key,
        )
        .await?;
        let done = tasks.last_page.unwrap_or(tasks.tasks.len() < 100);
        all.extend(tasks.tasks);
        if done {
            break;
        }
    }
    Ok(format!(
        "{} open task(s) in list {list_id}:\n{}",
        all.len(),
        render_tasks(&all, max)
    ))
}

/// Accepts a bare list id or a ClickUp URL (`…/v/li/<id>`, `…/li/<id>`,
/// `…/l/<id>`, `…/v/l/6-<id>-1`) and returns the list id.
fn list_id_from(input: &str) -> String {
    let input = input.trim();
    let parts: Vec<&str> = input.split(['/', '?', '#']).collect();
    for window in parts.windows(2) {
        if matches!(window[0], "li" | "l") {
            let id = window[1];
            // Board/list view ids look like `6-<list_id>-1`.
            let mut segments = id.split('-');
            return match (segments.next(), segments.next()) {
                (Some(_), Some(inner)) if id.matches('-').count() == 2 => inner.to_owned(),
                _ => id.to_owned(),
            };
        }
    }
    input.to_owned()
}

/// Accepts a bare task id or a task URL (`…/t/<id>` or `…/t/<team>/<id>`).
fn task_id_from(input: &str) -> String {
    let input = input.trim();
    let parts: Vec<&str> = input
        .split(['/', '?', '#'])
        .filter(|p| !p.is_empty())
        .collect();
    if let Some(at) = parts.iter().position(|p| *p == "t") {
        let rest = &parts[at + 1..];
        return match rest {
            [team, id] if team.chars().all(|c| c.is_ascii_digit()) => (*id).to_owned(),
            [id, ..] => (*id).to_owned(),
            [] => String::new(),
        };
    }
    input.to_owned()
}

/// Open tasks assigned to the connected user, optionally within one list
/// (`list_id` may be an id or a list URL). ClickUp filters server-side by the
/// user's id, so this is exact instead of guessing from assignee names.
async fn my_tasks(
    client: &reqwest::Client,
    key: &str,
    list_id: &str,
    max: usize,
) -> AgentResult<String> {
    let me: UserResponse = get_json(client, &format!("{API_BASE}/user"), key).await?;
    let Some(user_id) = me.user.id else {
        return Err(AgentError::Config(
            "ClickUp did not return your user id".to_owned(),
        ));
    };
    let list_id = list_id_from(list_id);
    let base = if list_id.is_empty() {
        let teams: TeamList = get_json(client, &format!("{API_BASE}/team"), key).await?;
        let Some(team) = teams.teams.first() else {
            return Ok("No ClickUp workspace found.".to_owned());
        };
        format!("{API_BASE}/team/{}/task", urlencode(&team.id))
    } else {
        format!("{API_BASE}/list/{}/task", urlencode(&list_id))
    };
    let mut all = Vec::new();
    for page in 0..3 {
        let tasks: TaskList = get_json(
            client,
            &format!("{base}?assignees[]={user_id}&subtasks=true&order_by=updated&page={page}"),
            key,
        )
        .await?;
        let done = tasks.last_page.unwrap_or(tasks.tasks.len() < 100);
        all.extend(tasks.tasks);
        if done {
            break;
        }
    }
    if all.is_empty() {
        return Ok("No open tasks are assigned to you there.".to_owned());
    }
    Ok(format!(
        "{} open task(s) assigned to you:\n{}",
        all.len(),
        render_tasks(&all, max)
    ))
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
                "{} {} {}",
                task.name.to_lowercase(),
                task.text_content.clone().unwrap_or_default().to_lowercase(),
                task_details(&task).to_lowercase()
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
    let task_id = task_id_from(task_id);
    if task_id.is_empty() {
        return Err(AgentError::Config("read_task needs a task_id".to_owned()));
    }
    let task: Task = get_json(
        client,
        &format!("{API_BASE}/task/{}", urlencode(&task_id)),
        key,
    )
    .await?;
    let mut out = format!("Task {} — {}\n", task.id, task.name);
    if let Some(status) = task.status.as_ref().map(|s| s.status.as_str()) {
        out.push_str(&format!("Status: {status}\n"));
    }
    let details = task_details(&task);
    if !details.is_empty() {
        out.push_str(&format!("{details}\n"));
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
            "{}. id={} | {} [{}]",
            index + 1,
            task.id,
            task.name,
            status
        ));
        let details = task_details(task);
        if !details.is_empty() {
            out.push_str(&format!(" | {details}"));
        }
        out.push('\n');
    }
    if tasks.len() > max {
        out.push_str(&format!(
            "(+{} more; raise max to see them)\n",
            tasks.len() - max
        ));
    }
    out
}

/// Assignees, tags, priority and dates — what the model needs to answer
/// "which tasks are mine / for DataOps / due today".
fn task_details(task: &Task) -> String {
    let mut parts = Vec::new();
    let people: Vec<String> = task
        .assignees
        .iter()
        .filter_map(|a| a.username.clone().or_else(|| a.email.clone()))
        .collect();
    if !people.is_empty() {
        parts.push(format!("assignees: {}", people.join(", ")));
    }
    let tags: Vec<&str> = task.tags.iter().map(|t| t.name.as_str()).collect();
    if !tags.is_empty() {
        parts.push(format!("tags: {}", tags.join(", ")));
    }
    if let Some(priority) = task.priority.as_ref().and_then(|p| p.priority.as_deref()) {
        parts.push(format!("priority: {priority}"));
    }
    if let Some(due) = task.due_date.as_deref().and_then(format_ms) {
        parts.push(format!("due: {due}"));
    }
    if let Some(created) = task.date_created.as_deref().and_then(format_ms) {
        parts.push(format!("created: {created}"));
    }
    if let Some(list) = task.list.as_ref() {
        parts.push(format!("list: {}", list.name));
    }
    parts.join(" | ")
}

/// ClickUp dates are millisecond epoch strings; show them as local dates.
fn format_ms(ms: &str) -> Option<String> {
    let ms = ms.parse::<i64>().ok()?;
    let at = chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&chrono::Local);
    Some(at.format("%Y-%m-%d %H:%M").to_string())
}

// --- wire types --------------------------------------------------------------

#[derive(Deserialize)]
struct UserResponse {
    user: User,
}

#[derive(Deserialize)]
struct User {
    #[serde(default)]
    id: Option<i64>,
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
    #[serde(default)]
    last_page: Option<bool>,
}

#[derive(Deserialize, Default)]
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
    #[serde(default)]
    assignees: Vec<User>,
    #[serde(default)]
    tags: Vec<Tag>,
    #[serde(default)]
    priority: Option<Priority>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    date_created: Option<String>,
    #[serde(default)]
    list: Option<ListInfo>,
}

#[derive(Deserialize)]
struct Tag {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct Priority {
    #[serde(default)]
    priority: Option<String>,
}

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    status: String,
}

// --- HTTP helpers ------------------------------------------------------------

/// Bounded so a stalled ClickUp call never leaves the agent "thinking".
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(45))
        .build()
        .unwrap_or_default()
}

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
                assignees: vec![User {
                    id: None,
                    username: Some("Rafael".into()),
                    email: None,
                }],
                tags: vec![Tag {
                    name: "dataops".into(),
                }],
                ..Task::default()
            },
            Task {
                id: "def".into(),
                name: "Write docs".into(),
                ..Task::default()
            },
        ];
        let out = render_tasks(&tasks, 1);
        assert!(out.contains("id=abc"));
        assert!(out.contains("[in progress]"));
        assert!(out.contains("assignees: Rafael"));
        assert!(out.contains("tags: dataops"));
        // Bounded to `max`, so the second task is omitted but counted.
        assert!(!out.contains("def"));
        assert!(out.contains("+1 more"));
        assert_eq!(render_tasks(&[], 5), "No tasks found.");
    }

    #[test]
    fn ids_are_read_from_clickup_urls() {
        assert_eq!(
            list_id_from("https://app.clickup.com/90131820938/v/li/901317100213"),
            "901317100213"
        );
        assert_eq!(
            list_id_from("https://app.clickup.com/90131820938/v/l/6-901317100213-1"),
            "901317100213"
        );
        assert_eq!(list_id_from(" 901317100213 "), "901317100213");
        assert_eq!(task_id_from("https://app.clickup.com/t/86abc12"), "86abc12");
        assert_eq!(
            task_id_from("https://app.clickup.com/t/90131820938/DEV-42"),
            "DEV-42"
        );
        assert_eq!(task_id_from("17tmpu8rb94"), "17tmpu8rb94");
    }

    #[test]
    fn urlencode_escapes_reserved_characters() {
        assert_eq!(urlencode("a b/c"), "a%20b%2Fc");
        assert_eq!(urlencode("task-1_2.3~"), "task-1_2.3~");
    }
}
