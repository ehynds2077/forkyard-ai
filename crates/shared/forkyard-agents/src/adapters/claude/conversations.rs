//! Claude Code keeps the resumable transcript in projects/<folder>/<id>.jsonl.
//! The folder name is lossy and the optional sessions index can be stale, so
//! use the working directory Claude recorded in the conversation itself.
use crate::{SavedConversation, check_conversation_id, events::content_text};
use anyhow::{Context, Result, ensure};
use forkyard_core::Provider;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

pub(super) fn list(home: &Path, requested: Option<&str>) -> Result<Vec<SavedConversation>> {
    if let Some(id) = requested {
        check_conversation_id(id)?;
    }
    // The importer checks transcript paths against the canonical data folder.
    let projects = home
        .canonicalize()
        .unwrap_or_else(|_| home.to_owned())
        .join("projects");
    let dirs = match fs::read_dir(&projects) {
        Ok(dirs) => dirs,
        Err(e) if e.kind() == io::ErrorKind::NotFound && requested.is_none() => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("Read {}", projects.display())),
    };
    let mut found = Vec::new();
    for dir in dirs.flatten() {
        if !dir.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        // Don't descend into the subagent logs under each session.
        let Ok(files) = fs::read_dir(dir.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            let Some(id) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".jsonl"))
            else {
                continue;
            };
            if requested.is_none_or(|wanted| wanted == id)
                && check_conversation_id(id).is_ok()
                && file.file_type().is_ok_and(|kind| kind.is_file())
                && let Ok(Some(session)) = read(&path, id)
            {
                found.push(session);
            }
        }
    }
    if let Some(id) = requested {
        ensure!(
            !found.is_empty(),
            "Could not find Claude Code session {id} in {}",
            projects.display()
        );
    }
    found.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
    let mut seen = HashSet::new();
    found.retain(|c| seen.insert(c.id.clone()));
    Ok(found)
}

// Tool output can make a transcript hundreds of megabytes long. Look for
// the opening prompt at the start and any later renames at the end.
const WINDOW: u64 = 64 * 1024;

fn read(path: &Path, id: &str) -> io::Result<Option<SavedConversation>> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut bytes = Vec::new();
    if metadata.len() <= 2 * WINDOW {
        file.take(2 * WINDOW).read_to_end(&mut bytes)?;
    } else {
        (&mut file).take(WINDOW).read_to_end(&mut bytes)?;
        // Keep complete records only. Never stitch two partial lines together.
        bytes.truncate(bytes.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1));
        file.seek(SeekFrom::Start(metadata.len() - WINDOW - 1))?;
        let mut tail = Vec::new();
        file.take(WINDOW + 1).read_to_end(&mut tail)?;
        if let Some(start) = tail.iter().position(|&b| b == b'\n') {
            bytes.extend_from_slice(&tail[start + 1..]);
        }
    }
    let mut cwd = None;
    let mut custom = None;
    let mut generated = None;
    let mut preview = String::new();
    for line in bytes.split(|&b| b == b'\n') {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if row["isSidechain"] == true || row["sessionId"].as_str().is_some_and(|s| s != id) {
            continue;
        }
        match row["type"].as_str() {
            Some("custom-title") => custom = title(&row["customTitle"]),
            Some("ai-title") => generated = title(&row["aiTitle"]),
            Some("user" | "assistant") => {
                if cwd.is_none() {
                    cwd = row["cwd"]
                        .as_str()
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute());
                }
                if preview.is_empty()
                    && row["type"] == "user"
                    && row["isMeta"] != true
                    && row["isCompactSummary"] != true
                {
                    let text = content_text(&row["message"]["content"]);
                    let text = text.trim();
                    if !text.starts_with("<local-command-") && !text.starts_with("<command-name>") {
                        preview = text.chars().take(256).collect();
                    }
                }
            }
            _ => {}
        }
    }
    Ok(cwd.map(|cwd| SavedConversation {
        provider: Provider::Claude,
        id: id.to_owned(),
        cwd,
        name: custom.or(generated),
        preview,
        path: Some(path.to_owned()),
        updated_at: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |age| age.as_secs() as i64),
    }))
}

fn title(value: &Value) -> Option<String> {
    Some(value.as_str()?.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(256).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter;
    use serde_json::json;

    const ID: &str = "c026d52b-9486-4298-9b45-66a3d421412e";
    const OTHER: &str = "7942680f-2622-4a11-b7ff-6dd8eaae5909";

    #[test]
    fn reads_the_original_folder_and_latest_title_without_starting_claude() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("projects/-ambiguous-folder");
        fs::create_dir_all(&project).unwrap();
        let path = project.join(format!("{ID}.jsonl"));
        let cwd = home.path().join("a folder-with.dots");
        let lines = [
            json!({"type":"user","sessionId":ID,"cwd":cwd,"isMeta":true,"message":{"content":"Injected"}}),
            json!({"type":"user","sessionId":ID,"cwd":cwd,"message":{"content":[{"type":"tool_result","content":"Output"}]}}),
            json!({"type":"user","sessionId":ID,"cwd":cwd,"message":{"role":"user","content":[{"type":"text","text":"Fix the header"}]}}),
            json!({"type":"custom-title","sessionId":ID,"customTitle":"Old title"}),
            json!({"type":"assistant","sessionId":ID,"cwd":home.path(),"message":{"content":"x".repeat(3 * WINDOW as usize)}}),
            json!({"type":"custom-title","sessionId":ID,"customTitle":"New title"}),
            json!({"type":"ai-title","sessionId":ID,"aiTitle":"Generated title"}),
        ];
        let original = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, &original).unwrap();
        let claude = adapter(Provider::Claude);
        let mut plan = claude.query_plan(home.path());
        plan.executable = home.path().join("no-such-program").into_os_string();
        plan.env
            .insert("CLAUDE_CONFIG_DIR".into(), home.path().into());
        let found = claude.list_conversations(&plan, Some(ID)).unwrap();
        assert_eq!(found.len(), 1);
        let session = &found[0];
        assert_eq!(session.provider, Provider::Claude);
        assert_eq!(session.cwd, cwd);
        assert_eq!(session.path.as_ref(), Some(&path.canonicalize().unwrap()));
        assert_eq!(session.title(), "New title");
        assert_eq!(session.preview, "Fix the header");
        assert!(session.updated_at > 0);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn skips_subagents_unrelated_or_incomplete_files_and_filters_by_id() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert!(list(home, None).unwrap().is_empty());
        assert!(list(home, Some(ID)).is_err());
        assert!(list(home, Some("--resume")).is_err());
        let project = home.join("projects/bucket");
        let nested = project.join(ID).join("subagents");
        fs::create_dir_all(&nested).unwrap();
        let user = json!({"type":"user","sessionId":ID,"cwd":home,"message":{"content":"First\nquestion"}});
        fs::write(
            project.join(format!("{ID}.jsonl")),
            format!("junk\n{user}\n{{"),
        )
        .unwrap();
        let sub =
            json!({"type":"user","sessionId":OTHER,"cwd":home,"message":{"content":"Nested"}});
        fs::write(nested.join(format!("{OTHER}.jsonl")), sub.to_string()).unwrap();
        fs::write(project.join("agent-123.jsonl"), sub.to_string()).unwrap();
        let path = project.join(format!("{OTHER}.jsonl"));
        let side = json!({"type":"assistant","sessionId":OTHER,"cwd":home,"isSidechain":true});
        fs::write(&path, format!("{user}\n{side}\n")).unwrap();
        let found = list(home, None).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title(), "First question");
        assert!(list(home, Some(OTHER)).is_err());
        let title = json!({"type":"ai-title","sessionId":OTHER,"aiTitle":"Generated"});
        fs::write(&path, format!("{sub}\n{title}\n")).unwrap();
        assert_eq!(list(home, None).unwrap().len(), 2);
        let found = list(home, Some(OTHER)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title(), "Generated");
    }
}
