//! The "Brain" plugin: local tools that let an agent read, search and create
//! notes in the open vault. Unlike the Google plugins these need no network or
//! OAuth — they act on [`crate::AppServices`] directly. Read tools run
//! immediately; write tools (`create_note`, `append_note`) are gated behind the
//! chat's Approve step by the UI, just like `send_email`.

use crate::AppServices;
use crate::agents::ToolCall;
use crate::shared_memory::SharedMemoryStore;
use uuid::Uuid;

/// Runs a Brain tool call against the vault and returns a compact,
/// human-readable result fed back to the model. Write tools must only reach
/// here after the user approves.
pub fn run_tool(services: &AppServices, call: &ToolCall) -> String {
    match call.tool.as_str() {
        "search_notes" => search_notes(services, call.arg("query")),
        "read_note" => read_note(services, resolve_ref(call)),
        "list_notes" => list_notes(services),
        "create_note" => create_note(
            services,
            call.arg("title"),
            call.arg("body"),
            call.arg("folder"),
            call.arg("tags"),
        ),
        "append_note" => append_note(services, resolve_ref(call), call.arg("text")),
        "edit_note" => edit_note(services, resolve_ref(call), call.arg("body")),
        "replace_in_note" => replace_in_note(
            services,
            resolve_ref(call),
            call.arg("old"),
            call.arg("new"),
            call.arg("all"),
        ),
        "set_tags" => set_tags(services, resolve_ref(call), call.arg("tags")),
        "move_note" => move_note(services, resolve_ref(call), call.arg("folder")),
        "remember" => remember(services, call.arg("text"), call.arg("tags")),
        "recall" => recall(services, call.arg("query"), call.arg("tag")),
        "forget_memory" => forget_memory(services, call.arg("id")),
        other => format!("Brain error: unknown tool '{other}'."),
    }
}

/// The shared cross-agent memory lives alongside the vault.
fn memory(services: &AppServices) -> SharedMemoryStore {
    SharedMemoryStore::for_vault(services.vault_path())
}

/// Saves a consolidated fact to the shared memory. Runs immediately (no
/// approval): it only writes to the hidden `.brain/memory` pile, not to the
/// user's notes, so an agent can remember durable facts on its own or when the
/// user says "save this".
fn remember(services: &AppServices, text: &str, tags: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "Brain: provide the 'text' to remember.".to_owned();
    }
    match memory(services).remember(text, tags) {
        Ok(entry) => {
            let tags = if entry.tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", entry.tags.join(", "))
            };
            format!("Remembered{tags} (id: {}).", entry.id)
        }
        Err(error) => format!("Brain error: could not save memory: {error}"),
    }
}

/// Pulls full memory entries matching a query and/or tag. This is how an agent
/// expands the compact index it sees in its prompt into full facts on demand.
fn recall(services: &AppServices, query: &str, tag: &str) -> String {
    let hits = memory(services).recall(query, tag, 12);
    if hits.is_empty() {
        return "No memories match.".to_owned();
    }
    let mut out = format!("{} memory entr(y/ies):\n", hits.len());
    for entry in &hits {
        let tags = if entry.tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", entry.tags.join(", "))
        };
        out.push_str(&format!(
            "- {}{}\n  {}\n",
            entry.id,
            tags,
            truncate(&entry.text, 600)
        ));
    }
    out
}

fn forget_memory(services: &AppServices, id: &str) -> String {
    let id = id.trim();
    if id.is_empty() {
        return "Brain: provide the memory 'id' to forget.".to_owned();
    }
    match memory(services).forget(id) {
        Ok(true) => format!("Forgot memory {id}."),
        Ok(false) => format!("Brain: no memory with id \"{id}\"."),
        Err(error) => format!("Brain error: {error}"),
    }
}

/// A note reference can arrive as `id`, `note`, or `title` depending on the model.
fn resolve_ref(call: &ToolCall) -> &str {
    for key in ["id", "note", "title"] {
        let value = call.arg(key);
        if !value.is_empty() {
            return value;
        }
    }
    ""
}

fn search_notes(services: &AppServices, query: &str) -> String {
    let query = query.trim();
    if query.is_empty() {
        return "Brain: provide a 'query' to search for.".to_owned();
    }
    match services.search(query) {
        Ok(hits) if hits.is_empty() => format!("No notes match \"{query}\"."),
        Ok(hits) => {
            let mut out = format!("{} note(s) matching \"{query}\":\n", hits.len().min(20));
            for note in hits.iter().take(20) {
                out.push_str(&format!(
                    "- {} (id: {}) — {}\n",
                    note.title,
                    note.id,
                    truncate(&note.excerpt, 120)
                ));
            }
            out
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

fn list_notes(services: &AppServices) -> String {
    match services.refresh() {
        Ok(snapshot) => {
            let mut notes = snapshot.notes;
            notes.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
            let mut out = format!("{} recent note(s):\n", notes.len().min(25));
            for note in notes.iter().take(25) {
                out.push_str(&format!(
                    "- {} (id: {}) [{}]\n",
                    note.title,
                    note.id,
                    folder_of(&note.relative_path)
                ));
            }
            out
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

fn read_note(services: &AppServices, reference: &str) -> String {
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    match services.load_note(id) {
        Ok(context) => {
            let note = context.note;
            let tags = if note.tags.is_empty() {
                String::new()
            } else {
                format!("\nTags: {}", note.tags.join(", "))
            };
            format!("# {}{}\n\n{}", note.title, tags, truncate(&note.body, 6000))
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

fn create_note(
    services: &AppServices,
    title: &str,
    body: &str,
    folder: &str,
    tags: &str,
) -> String {
    let title = title.trim();
    if title.is_empty() {
        return "Brain: a note needs a 'title'.".to_owned();
    }
    match services.create_note_in(title, folder.trim()) {
        Ok(result) => {
            let note = result.context.note;
            let has_body = !body.trim().is_empty();
            let has_tags = !tags.trim().is_empty();
            if has_body || has_tags {
                let combined = if has_body {
                    format!("# {title}\n\n{}", body.trim())
                } else {
                    note.body.clone()
                };
                let tag_value = if has_tags {
                    tags.to_owned()
                } else {
                    note.tags.join(", ")
                };
                if let Err(error) =
                    services.save_note(note.clone(), title.to_owned(), combined, tag_value)
                {
                    return format!(
                        "Brain: created \"{title}\" but could not write its body/tags: {error}"
                    );
                }
            }
            format!(
                "Created note \"{title}\" (id: {}). Link to it from other notes with [[{title}]].",
                note.id
            )
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

/// Replaces a note's whole body. Use to restructure or rewrite content; the
/// agent should include any `[[wikilinks]]` it wants to keep as graph edges.
fn edit_note(services: &AppServices, reference: &str, body: &str) -> String {
    if body.trim().is_empty() {
        return "Brain: provide the new 'body' for the note.".to_owned();
    }
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    match services.load_note(id) {
        Ok(context) => {
            let note = context.note;
            let title = note.title.clone();
            let tags = note.tags.join(", ");
            match services.save_note(note, title.clone(), body.to_owned(), tags) {
                Ok(_) => format!("Rewrote \"{title}\" (id: {id})."),
                Err(error) => format!("Brain error: {error}"),
            }
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

/// Surgical edit: replaces an exact substring `old` with `new` in a note's
/// body, without resending the whole document. This is the token-cheap editor —
/// the model only sends the snippet it wants to change (like a Codex patch).
/// By default `old` must be unique; pass `all=true` to replace every
/// occurrence. Use `new=""` to delete the snippet.
fn replace_in_note(
    services: &AppServices,
    reference: &str,
    old: &str,
    new: &str,
    all: &str,
) -> String {
    if old.is_empty() {
        return "Brain: provide the exact 'old' text to replace.".to_owned();
    }
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    match services.load_note(id) {
        Ok(context) => {
            let note = context.note;
            let occurrences = note.body.matches(old).count();
            if occurrences == 0 {
                return format!(
                    "Brain: the 'old' text was not found in \"{}\" (unchanged). Read the note \
                     and copy the exact snippet.",
                    note.title
                );
            }
            let replace_all = matches!(all.trim(), "true" | "1" | "yes");
            if occurrences > 1 && !replace_all {
                return format!(
                    "Brain: the 'old' text appears {occurrences} times in \"{}\"; it must be \
                     unique. Add surrounding context, or pass all=true to replace all.",
                    note.title
                );
            }
            let new_body = if replace_all {
                note.body.replace(old, new)
            } else {
                note.body.replacen(old, new, 1)
            };
            let title = note.title.clone();
            let tags = note.tags.join(", ");
            match services.save_note(note, title.clone(), new_body, tags) {
                Ok(_) => {
                    let count = if replace_all { occurrences } else { 1 };
                    format!("Edited \"{title}\" (id: {id}) — {count} replacement(s).")
                }
                Err(error) => format!("Brain error: {error}"),
            }
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

/// Sets (replaces) a note's tags. Accepts a comma-separated list.
fn set_tags(services: &AppServices, reference: &str, tags: &str) -> String {
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    match services.load_note(id) {
        Ok(context) => {
            let note = context.note;
            let title = note.title.clone();
            let body = note.body.clone();
            match services.save_note(note, title.clone(), body, tags.to_owned()) {
                Ok(result) => {
                    let applied = result.context.note.tags;
                    if applied.is_empty() {
                        format!("Cleared tags on \"{title}\" (id: {id}).")
                    } else {
                        format!("Tags on \"{title}\": {}.", applied.join(", "))
                    }
                }
                Err(error) => format!("Brain error: {error}"),
            }
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

/// Moves a note to another folder (created if missing). The note keeps its id,
/// so links and the graph stay intact; nothing is copied.
fn move_note(services: &AppServices, reference: &str, folder: &str) -> String {
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    let folder = folder.trim().trim_matches('/');
    let folder = if folder.eq_ignore_ascii_case("root") {
        ""
    } else {
        folder
    };
    match services.move_note(id, folder) {
        Ok(result) => {
            let note = result.context.note;
            format!(
                "Moved \"{}\" to {} (id: {}).",
                note.title, note.relative_path, note.id
            )
        }
        Err(error) => format!("Brain error: could not move the note: {error}"),
    }
}

fn append_note(services: &AppServices, reference: &str, text: &str) -> String {
    let text = text.trim_end();
    if text.is_empty() {
        return "Brain: provide 'text' to append.".to_owned();
    }
    let Some(id) = find_note(services, reference) else {
        return format!("Brain: no note found for \"{reference}\".");
    };
    match services.load_note(id) {
        Ok(context) => {
            let note = context.note;
            let mut body = note.body.clone();
            if !body.ends_with('\n') && !body.is_empty() {
                body.push('\n');
            }
            body.push('\n');
            body.push_str(text);
            body.push('\n');
            let title = note.title.clone();
            let tags = note.tags.join(", ");
            match services.save_note(note, title.clone(), body, tags) {
                Ok(_) => format!("Appended to \"{title}\" (id: {id})."),
                Err(error) => format!("Brain error: {error}"),
            }
        }
        Err(error) => format!("Brain error: {error}"),
    }
}

/// The note a write call targets, as `(title, vault-relative path)`, for the
/// approval preview. `None` when the reference does not resolve.
pub fn target_note(services: &AppServices, call: &ToolCall) -> Option<(String, String)> {
    let id = find_note(services, resolve_ref(call))?;
    let note = services.load_note(id).ok()?.note;
    Some((note.title, note.relative_path))
}

/// Resolves a note reference that may be a UUID, a `[[wikilink]]` target, or a
/// title. Falls back to the best full-text search hit.
fn find_note(services: &AppServices, reference: &str) -> Option<Uuid> {
    let reference = reference.trim();
    if reference.is_empty() {
        return None;
    }
    if let Ok(id) = Uuid::parse_str(reference) {
        return Some(id);
    }
    if let Ok(Some(id)) = services.resolve_link(reference) {
        return Some(id);
    }
    services
        .search(reference)
        .ok()
        .and_then(|hits| hits.into_iter().next())
        .map(|note| note.id)
}

fn folder_of(relative_path: &str) -> &str {
    relative_path
        .rsplit_once('/')
        .map(|(folder, _)| folder)
        .unwrap_or("root")
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn call(tool: &str, args: &[(&str, &str)]) -> ToolCall {
        let mut map = BTreeMap::new();
        for (key, value) in args {
            map.insert((*key).to_owned(), (*value).to_owned());
        }
        ToolCall {
            tool: tool.to_owned(),
            account: None,
            args: map,
        }
    }

    struct TempVault(PathBuf);
    impl TempVault {
        fn open() -> (Self, AppServices) {
            let root = std::env::temp_dir().join(format!("notiz-brain-{}", Uuid::new_v4()));
            let services =
                AppServices::open(root.join("vault"), root.join("index.sqlite3")).unwrap();
            (Self(root), services)
        }
    }
    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn move_note_relocates_without_copying() {
        let (_guard, services) = TempVault::open();
        run_tool(
            &services,
            &call("create_note", &[("title", "Call Acme"), ("body", "notes")]),
        );
        let moved = run_tool(
            &services,
            &call(
                "move_note",
                &[("title", "Call Acme"), ("folder", "driva/calls/clientes")],
            ),
        );
        assert!(moved.contains("driva/calls/clientes/"), "{moved}");
        let listed = run_tool(&services, &call("list_notes", &[]));
        assert_eq!(listed.matches("Call Acme").count(), 1, "{listed}");
        let back = run_tool(
            &services,
            &call("move_note", &[("title", "Call Acme"), ("folder", "root")]),
        );
        assert!(back.contains("to call-acme.md"), "{back}");
    }

    #[test]
    fn creates_reads_edits_tags_and_links_notes() {
        let (_guard, services) = TempVault::open();

        // Create with body + tags, then it is findable by title and search.
        let created = run_tool(
            &services,
            &call(
                "create_note",
                &[
                    ("title", "1:1 with Kauan"),
                    ("body", "Talked about PDI and next steps."),
                    ("folder", "1-1s"),
                    ("tags", "1-1, pdi"),
                ],
            ),
        );
        assert!(created.contains("Created note"), "{created}");

        let read = run_tool(
            &services,
            &call("read_note", &[("title", "1:1 with Kauan")]),
        );
        assert!(read.contains("PDI"), "{read}");
        assert!(read.contains("pdi"), "tags should show: {read}");

        // Append adds text; a [[wikilink]] in the body becomes a graph edge.
        run_tool(
            &services,
            &call(
                "append_note",
                &[("title", "1:1 with Kauan"), ("text", "See [[PDI Ramos]].")],
            ),
        );

        // set_tags replaces tags.
        let tagged = run_tool(
            &services,
            &call("set_tags", &[("title", "1:1 with Kauan"), ("tags", "done")]),
        );
        assert!(tagged.contains("done"), "{tagged}");

        // edit_note rewrites the whole body.
        let edited = run_tool(
            &services,
            &call(
                "edit_note",
                &[("title", "1:1 with Kauan"), ("body", "Rewritten body.")],
            ),
        );
        assert!(edited.contains("Rewrote"), "{edited}");

        let search = run_tool(&services, &call("search_notes", &[("query", "Kauan")]));
        assert!(search.contains("1:1 with Kauan"), "{search}");
    }

    #[test]
    fn replace_in_note_is_surgical_and_guards_ambiguity() {
        let (_guard, services) = TempVault::open();
        run_tool(
            &services,
            &call(
                "create_note",
                &[("title", "Note"), ("body", "alpha beta alpha")],
            ),
        );

        // A unique snippet replaces cleanly.
        let ok = run_tool(
            &services,
            &call(
                "replace_in_note",
                &[("title", "Note"), ("old", "beta"), ("new", "BETA")],
            ),
        );
        assert!(ok.contains("1 replacement"), "{ok}");
        assert!(run_tool(&services, &call("read_note", &[("title", "Note")])).contains("BETA"));

        // An ambiguous snippet is refused unless all=true.
        let ambiguous = run_tool(
            &services,
            &call(
                "replace_in_note",
                &[("title", "Note"), ("old", "alpha"), ("new", "A")],
            ),
        );
        assert!(ambiguous.contains("must be"), "{ambiguous}");
        let all = run_tool(
            &services,
            &call(
                "replace_in_note",
                &[
                    ("title", "Note"),
                    ("old", "alpha"),
                    ("new", "A"),
                    ("all", "true"),
                ],
            ),
        );
        assert!(all.contains("2 replacement"), "{all}");

        // A missing snippet leaves the note unchanged.
        let missing = run_tool(
            &services,
            &call(
                "replace_in_note",
                &[("title", "Note"), ("old", "zzz"), ("new", "x")],
            ),
        );
        assert!(missing.contains("not found"), "{missing}");
    }

    #[test]
    fn missing_note_and_unknown_tool_report_cleanly() {
        let (_guard, services) = TempVault::open();
        let missing = run_tool(&services, &call("read_note", &[("title", "nope")]));
        assert!(missing.contains("no note found"), "{missing}");
        let unknown = run_tool(&services, &call("frobnicate", &[]));
        assert!(unknown.contains("unknown tool"), "{unknown}");
    }
}
