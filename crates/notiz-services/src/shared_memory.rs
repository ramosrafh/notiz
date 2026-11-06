//! Shared, cross-agent long-term memory: a small git-friendly pile of markdown
//! "facts" that every agent can write to and read from. Unlike the per-agent
//! `AgentMemoryStore` (private to one agent, injected whole), this store is
//! shared by all agents and designed to stay cheap on tokens:
//!
//! - Each fact is one markdown file with a tiny `tags:` frontmatter line.
//! - The system prompt only ever carries a compact **index** (one line per
//!   fact: id + tags + first line), never the full bodies.
//! - Agents pull full content on demand with `recall{query|tag}`.
//!
//! Lives under `<vault>/.brain/memory/` so it sits next to the notes, is plain
//! markdown you can grep/edit, and rides along in the same git repo.

use std::path::{Path, PathBuf};

use chrono::Utc;

/// A single consolidated fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    /// Stable id = the file stem (e.g. `20261105T142233-vault-is-the-core`).
    pub id: String,
    pub tags: Vec<String>,
    pub text: String,
}

/// File-backed shared memory rooted at `<root>/.brain/memory`.
#[derive(Debug, Clone)]
pub struct SharedMemoryStore {
    dir: PathBuf,
}

/// How many entries the compact index injected into the prompt is capped at,
/// so a large memory never blows up the system prompt. Oldest are dropped from
/// the *index* only (files are kept and remain reachable via `recall`).
pub const INDEX_LIMIT: usize = 60;

impl SharedMemoryStore {
    /// Roots the store under the vault's hidden `.brain/memory` folder.
    pub fn for_vault(vault: impl AsRef<Path>) -> Self {
        Self {
            dir: vault.as_ref().join(".brain").join("memory"),
        }
    }

    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Saves a new fact and returns its id. `text` is required; `tags` is a
    /// free-form comma/space separated list that is normalized to lowercase
    /// hyphenated words. Facts are immutable files (one per call), so repeated
    /// saves never clobber earlier ones.
    pub fn remember(&self, text: &str, tags: &str) -> std::io::Result<MemoryEntry> {
        let text = text.trim();
        let tags = normalize_tags(tags);
        std::fs::create_dir_all(&self.dir)?;
        let stamp = Utc::now().format("%Y%m%dT%H%M%S").to_string();
        // A short slug from the first line keeps filenames human-scannable.
        let slug = slugify(text.lines().next().unwrap_or_default());
        let mut id = if slug.is_empty() {
            stamp.clone()
        } else {
            format!("{stamp}-{slug}")
        };
        // Guard against two saves in the same second colliding.
        if self.dir.join(format!("{id}.md")).exists() {
            id = format!("{id}-{}", short_rand());
        }
        let body = format!(
            "---\ntags: {}\ncreated: {}\n---\n{text}\n",
            tags.join(", "),
            Utc::now().to_rfc3339(),
        );
        std::fs::write(self.dir.join(format!("{id}.md")), body)?;
        Ok(MemoryEntry {
            id,
            tags,
            text: text.to_owned(),
        })
    }

    /// Loads every stored fact, newest first (ids sort lexicographically by
    /// timestamp, so reverse order is newest-first).
    pub fn all(&self) -> Vec<MemoryEntry> {
        let mut entries: Vec<MemoryEntry> = match std::fs::read_dir(&self.dir) {
            Ok(read) => read
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "md"))
                .filter_map(|entry| {
                    let id = entry.path().file_stem()?.to_string_lossy().into_owned();
                    let raw = std::fs::read_to_string(entry.path()).ok()?;
                    Some(parse_entry(id, &raw))
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        entries.sort_by(|a, b| b.id.cmp(&a.id));
        entries
    }

    /// A compact, token-cheap index for the system prompt: one line per fact,
    /// capped at [`INDEX_LIMIT`]. Empty string when there are no facts.
    pub fn index(&self) -> String {
        let entries = self.all();
        if entries.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for entry in entries.iter().take(INDEX_LIMIT) {
            let tags = if entry.tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", entry.tags.join(", "))
            };
            // The id starts with a `%Y%m%dT%H%M%S` stamp; surface it as a plain
            // date so the model can reason about recency without opening files.
            let date = date_from_id(&entry.id);
            out.push_str(&format!(
                "- {} ({}){}: {}\n",
                entry.id,
                date,
                tags,
                first_line(&entry.text, 100)
            ));
        }
        out
    }

    /// Returns full fact bodies matching a free-text query and/or a tag.
    /// Matching is case-insensitive substring on the text, plus tag equality.
    /// Either argument may be empty; empty `query` + empty `tag` returns the
    /// most recent facts so a bare `recall` still helps.
    pub fn recall(&self, query: &str, tag: &str, limit: usize) -> Vec<MemoryEntry> {
        let query = query.trim().to_lowercase();
        let tag = normalize_one_tag(tag);
        self.all()
            .into_iter()
            .filter(|entry| {
                let tag_ok = tag.is_empty() || entry.tags.iter().any(|t| t == &tag);
                let text_ok = query.is_empty() || entry.text.to_lowercase().contains(&query);
                tag_ok && text_ok
            })
            .take(limit.max(1))
            .collect()
    }

    /// Removes a fact by id. Returns whether a file was deleted.
    pub fn forget(&self, id: &str) -> std::io::Result<bool> {
        let path = self.dir.join(format!("{id}.md"));
        if path.exists() {
            std::fs::remove_file(path)?;
            return Ok(true);
        }
        Ok(false)
    }
}

fn parse_entry(id: String, raw: &str) -> MemoryEntry {
    let mut tags = Vec::new();
    let mut body = raw;
    // Strip a leading `--- ... ---` frontmatter block, reading `tags:`.
    if let Some(rest) = raw.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        let front = &rest[..end];
        for line in front.lines() {
            if let Some(value) = line.strip_prefix("tags:") {
                tags = normalize_tags(value);
            }
        }
        body = rest[end + 4..].trim_start_matches('\n');
    }
    MemoryEntry {
        id,
        tags,
        text: body.trim().to_owned(),
    }
}

fn normalize_tags(raw: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for part in raw.split([',', ' ', '\n', '\t', '#']) {
        let tag = normalize_one_tag(part);
        if !tag.is_empty() && !seen.contains(&tag) {
            seen.push(tag);
        }
    }
    seen
}

fn normalize_one_tag(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('#')
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn slugify(line: &str) -> String {
    let slug: String = line
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    slug.split('-')
        .filter(|s| !s.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-")
}

fn first_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let truncated: String = line.chars().take(max).collect();
    format!("{truncated}…")
}

/// Extracts a `YYYY-MM-DD` date from an id that starts with a `%Y%m%dT%H%M%S`
/// timestamp (e.g. `20261105T184012-…` → `2026-11-05`). Falls back to the raw
/// id prefix when the shape is unexpected.
fn date_from_id(id: &str) -> String {
    let digits: String = id.chars().take(8).collect();
    if digits.len() == 8 && digits.chars().all(|c| c.is_ascii_digit()) {
        format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8])
    } else {
        id.chars().take(10).collect()
    }
}

fn short_rand() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..6].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn store() -> (SharedMemoryStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("notiz-mem-{}", Uuid::new_v4()));
        (SharedMemoryStore::at(dir.clone()), dir)
    }

    #[test]
    fn remember_recall_and_index_round_trip() {
        let (mem, dir) = store();
        mem.remember("Vault is the core of my second brain.", "#brain, decisão")
            .unwrap();
        mem.remember("User prefers pt-BR replies.", "preference user")
            .unwrap();

        // Index is compact: one line per fact, tags normalized to hyphen-lower.
        let index = mem.index();
        assert!(index.contains("brain"), "{index}");
        assert!(
            index.contains("decis"),
            "accented tag kept as slug: {index}"
        );
        assert!(index.contains("Vault is the core"), "{index}");

        // Recall by tag returns only that fact's full body.
        let by_tag = mem.recall("", "preference", 10);
        assert_eq!(by_tag.len(), 1);
        assert!(by_tag[0].text.contains("pt-BR"));

        // Recall by text is case-insensitive substring.
        let by_text = mem.recall("CORE", "", 10);
        assert_eq!(by_text.len(), 1);
        assert!(by_text[0].text.contains("Vault"));

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn facts_are_immutable_files_and_forgettable() {
        let (mem, dir) = store();
        let a = mem.remember("fact one", "x").unwrap();
        let b = mem.remember("fact two", "x").unwrap();
        assert_ne!(a.id, b.id, "two saves must not collide");
        assert_eq!(mem.all().len(), 2);

        assert!(mem.forget(&a.id).unwrap());
        assert_eq!(mem.all().len(), 1);
        assert!(!mem.forget("nonexistent").unwrap());

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn empty_recall_returns_recent_and_bounds_limit() {
        let (mem, dir) = store();
        for i in 0..5 {
            mem.remember(&format!("fact {i}"), "").unwrap();
            // ensure distinct second-stamps are not required; slugs differ.
        }
        let recent = mem.recall("", "", 3);
        assert_eq!(recent.len(), 3, "limit respected");
        std::fs::remove_dir_all(dir).ok();
    }
}
