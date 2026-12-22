use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use forkyard_agents::{AgentEvent, AgentEventKind, decode_hook, decode_transcript};
use forkyard_core::{Provider, SessionId};
use serde_json::Value;

use forkyard_protocol::{
    Wake,
    agent::{ObserverCursors, RuntimeUpdate},
};

pub struct EventLog {
    path: PathBuf,
    seen: HashSet<String>,
    pub events: Vec<AgentEvent>,
}

impl EventLog {
    pub fn open(directory: &Path) -> Result<Self> {
        fs::create_dir_all(directory)?;
        let path = directory.join("events.jsonl");
        let mut events = vec![];
        let mut seen = HashSet::new();
        let file = match File::open(&path) {
            Ok(file) => Some(file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(file) = file {
            let mut reader = BufReader::new(file);
            let mut valid_bytes = 0u64;
            loop {
                let mut line = vec![];
                let count = reader.read_until(b'\n', &mut line)?;
                if count == 0 {
                    break;
                }
                if line.last() != Some(&b'\n') {
                    // Preserve a crash-interrupted tail before restoring the
                    // append boundary. Fully written records remain intact.
                    fs::write(
                        directory.join(format!("incomplete-{}.json", uuid::Uuid::new_v4())),
                        line,
                    )?;
                    let file = OpenOptions::new().write(true).open(&path)?;
                    file.set_len(valid_bytes)?;
                    file.sync_all()?;
                    break;
                }
                valid_bytes += count as u64;
                let event: AgentEvent =
                    serde_json::from_slice(&line).context("Read session event history")?;
                if seen.insert(event.id.clone()) {
                    retain_event(&mut events, event);
                }
                if events.len() > 1000 {
                    events.remove(0);
                }
            }
        }
        Ok(Self { path, seen, events })
    }

    pub fn append(&mut self, event: AgentEvent) -> Result<bool> {
        if self.seen.contains(&event.id) {
            return Ok(false);
        }
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        let mut bytes = serde_json::to_vec(&event)?;
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        file.sync_data()?;
        self.seen.insert(event.id.clone());
        let publish = retain_event(&mut self.events, event);
        if self.events.len() > 1000 {
            self.events.remove(0);
        }
        Ok(publish)
    }
}

// Streaming deltas coalesce into one cumulative message in the UI cache, so a
// long reply cannot evict the rest of the conversation. The journal remains
// append-only and replay applies the same rule.
fn retain_event(events: &mut Vec<AgentEvent>, mut event: AgentEvent) -> bool {
    if let AgentEventKind::ToolOutput { id, .. } = &event.kind
        && let Some(existing) = events.iter_mut().find(|e| matches!(&e.kind, AgentEventKind::ToolOutput { id: previous, .. } if previous == id))
    {
        *existing = event;
        return true;
    }
    if let AgentEventKind::Message { role, text, .. } = &event.kind
        && event.raw["type"] == "message"
        && let Some(existing) = events.iter_mut().rev().find(|e| {
            e.raw["type"] == "message_update"
                && matches!(&e.kind, AgentEventKind::Message { role: previous_role, text: previous_text, .. } if previous_role == role && previous_text == text)
        })
    {
        // Keep the live stream's ID so connected clients update the row they
        // already rendered. The durable transcript remains authoritative text.
        if let AgentEventKind::Message {
            text: existing_text,
            append,
            ..
        } = &mut existing.kind
        {
            *existing_text = text.clone();
            *append = false;
        }
        return false;
    }
    if let AgentEventKind::Message {
        id, text, append, ..
    } = &mut event.kind
    {
        if let Some(existing) = events.iter_mut().find(
            |e| matches!(&e.kind, AgentEventKind::Message { id: previous, .. } if previous == id),
        ) {
            if *append {
                let mut accumulated = match &existing.kind {
                    AgentEventKind::Message { text, .. } => text.clone(),
                    _ => unreachable!(),
                };
                accumulated.push_str(text);
                *text = accumulated;
                *append = false;
            }
            *existing = event;
            return true;
        }
        // Store one cumulative row in memory; the append-only journal still
        // records compact deltas, allowing streaming replies to remain bounded.
        if *append {
            *append = false;
        }
    }
    events.push(event);
    true
}

/// Invoked by CLI command hooks. Observation returns no approval or denial.
pub fn capture_hook(mut input: impl Read) -> Result<()> {
    let directory =
        PathBuf::from(std::env::var_os("FORKYARD_HOOK_DIR").context("Missing hook directory")?);
    ensure!(directory.is_absolute(), "Hook directory must be absolute");
    let mut bytes = vec![];
    input
        .by_ref()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024 * 1024, "Hook event exceeds one MiB");
    let value: Value = serde_json::from_slice(&bytes)?;
    fs::create_dir_all(&directory)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = directory.join(format!("{stamp:030}-{}.json", uuid::Uuid::new_v4()));
    let pending = path.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&pending)?;
    serde_json::to_writer(&mut file, &value)?;
    file.sync_all()?;
    fs::rename(pending, path)?;
    Ok(())
}

pub(crate) fn start_observer(
    session_id: SessionId,
    provider: Provider,
    directory: PathBuf,
    alive: Arc<AtomicBool>,
    log: Arc<Mutex<EventLog>>,
    sender: Sender<RuntimeUpdate>,
    wake: Wake,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut cursors: ObserverCursors = fs::read(directory.join("observer.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut grace = 0;
        loop {
            let result = observe_once(
                session_id,
                provider,
                &directory,
                &mut cursors,
                &log,
                &sender,
            );
            if let Err(error) = result {
                let _ = sender.send(RuntimeUpdate::ObservationError(
                    session_id,
                    format!("{error:#}"),
                ));
                break;
            }
            wake();
            if !alive.load(Ordering::Acquire) {
                grace += 1;
                if grace >= 5 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    })
}

fn observe_once(
    session_id: SessionId,
    provider: Provider,
    directory: &Path,
    cursors: &mut ObserverCursors,
    log: &Arc<Mutex<EventLog>>,
    sender: &Sender<RuntimeUpdate>,
) -> Result<()> {
    // This runs every 150 ms for each live session, so a pass with nothing new
    // must not touch the disk beyond checking the inbox and transcript sizes.
    let before = cursors.clone();
    let inbox = directory.join("inbox");
    let archive = directory.join("observed");
    let mut defer_transcript_read = false;
    if inbox.exists() {
        let mut files = fs::read_dir(&inbox)?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect::<Vec<_>>();
        files.sort();
        defer_transcript_read = files.len() > 100;
        if !files.is_empty() {
            fs::create_dir_all(&archive)?;
        }
        for path in files.into_iter().take(100) {
            let bytes = fs::read(&path)?;
            ensure!(bytes.len() <= 1024 * 1024, "Hook event exceeds one MiB");
            let raw: Value = serde_json::from_slice(&bytes)?;
            let kinds = decode_hook(provider, &raw);
            if let Some(path) = forkyard_agents::adapter(provider).transcript_path(&raw) {
                ensure!(path.is_absolute(), "Transcript path must be absolute");
                cursors.transcripts.entry(path).or_default();
            }
            let key = format!("hook:{}", path.file_name().unwrap().to_string_lossy());
            publish(session_id, &key, kinds, raw, log, sender)?;
            fs::rename(&path, archive.join(path.file_name().unwrap()))?;
        }
    }
    // Drain the ordered hook stream before reading its transcript finalization;
    // this keeps a busy message's deltas ahead of its canonical transcript row.
    if !defer_transcript_read {
        for (path, offset) in &mut cursors.transcripts {
            let length = match fs::metadata(path) {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if length == *offset {
                continue;
            }
            let mut file = match File::open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if file.metadata()?.len() < *offset {
                *offset = 0;
            }
            file.seek(SeekFrom::Start(*offset))?;
            let mut reader = BufReader::new(file.take(4 * 1024 * 1024));
            for _ in 0..100 {
                let mut bytes = vec![];
                let count = reader.read_until(b'\n', &mut bytes)?;
                if count == 0 {
                    break;
                }
                if bytes.last() != Some(&b'\n') {
                    // Make progress past an oversized row, but retry a partial row
                    // which the provider may still be writing.
                    if count >= 4 * 1024 * 1024 {
                        *offset += count as u64;
                    }
                    break;
                }
                let key = format!("transcript:{}:{}", path.display(), offset);
                *offset += count as u64;
                if let Ok(raw) = serde_json::from_slice::<Value>(&bytes) {
                    let kinds = decode_transcript(provider, &raw, &key);
                    publish(session_id, &key, kinds, raw, log, sender)?;
                }
            }
        }
    }
    if *cursors == before {
        return Ok(());
    }
    // Cursor updates follow durable event writes. Replay after a crash is deduplicated.
    let pending = directory.join("observer.tmp");
    fs::write(&pending, serde_json::to_vec(cursors)?)?;
    fs::rename(pending, directory.join("observer.json"))?;
    Ok(())
}

fn publish(
    session_id: SessionId,
    key: &str,
    kinds: Vec<AgentEventKind>,
    raw: Value,
    log: &Arc<Mutex<EventLog>>,
    sender: &Sender<RuntimeUpdate>,
) -> Result<()> {
    let raw = if raw.to_string().len() > 65536 {
        serde_json::json!({"type":raw["type"],"source":key,"note":"Full payload retained in the observed hook or provider transcript"})
    } else {
        raw
    };
    for (index, mut kind) in kinds.into_iter().enumerate() {
        if let AgentEventKind::Message { id, .. } = &mut kind
            && id.is_empty()
        {
            *id = format!("{key}:{index}");
        }
        let event = AgentEvent {
            id: format!("{key}:{index}"),
            session_id,
            kind,
            raw: raw.clone(),
        };
        if log
            .lock()
            .map_err(|_| anyhow::anyhow!("Event history unavailable"))?
            .append(event.clone())?
        {
            let _ = sender.send(RuntimeUpdate::Event(event));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_protocol::agent::seed_observer_transcript;

    #[test]
    fn passes_without_new_events_do_not_write_to_disk() {
        let directory = tempfile::tempdir().unwrap();
        let transcript = directory.path().join("transcript.jsonl");
        fs::write(&transcript, "").unwrap();
        seed_observer_transcript(directory.path(), &transcript).unwrap();
        let cursor_file = directory.path().join("observer.json");
        let mut cursors: ObserverCursors =
            serde_json::from_slice(&fs::read(&cursor_file).unwrap()).unwrap();
        fs::remove_file(&cursor_file).unwrap();
        let log = Arc::new(Mutex::new(EventLog::open(directory.path()).unwrap()));
        let (sender, _updates) = std::sync::mpsc::channel();
        let observe = |cursors: &mut ObserverCursors| {
            observe_once(
                SessionId::new_v4(),
                Provider::Claude,
                directory.path(),
                cursors,
                &log,
                &sender,
            )
            .unwrap()
        };

        observe(&mut cursors);
        assert!(!cursor_file.exists());
        assert!(!directory.path().join("observed").exists());

        let row = "{\"type\":\"user\"}\n";
        fs::write(&transcript, row).unwrap();
        observe(&mut cursors);
        let saved: ObserverCursors =
            serde_json::from_slice(&fs::read(&cursor_file).unwrap()).unwrap();
        assert_eq!(saved.transcripts[&transcript], row.len() as u64);

        fs::remove_file(&cursor_file).unwrap();
        observe(&mut cursors);
        assert!(!cursor_file.exists());
    }
}
