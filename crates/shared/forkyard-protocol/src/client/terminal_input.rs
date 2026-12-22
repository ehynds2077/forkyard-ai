//! Ordered terminal delivery without doing network I/O on the rendering thread.
use super::{Rpc, connection};
use crate::{
    Wake,
    backend::{Command, Endpoint},
    terminal::TerminalKey,
};
use anyhow::{Result, ensure};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_COMMANDS: usize = 256;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_BATCH: usize = 64 * 1024;

/// A temporary connection state, displayed by the viewer's connection indicator.
#[derive(Debug)]
pub struct BackendDisconnected;

impl std::fmt::Display for BackendDisconnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backend disconnected. Wait for it to reconnect before typing")
    }
}

impl std::error::Error for BackendDisconnected {}

struct Pending {
    endpoint: Endpoint,
    command: Command,
    bytes: usize,
}

/// A transient delivery warning, separate from persistent workspace errors.
#[derive(Clone, Debug)]
pub struct TerminalInputNotice {
    pub id: Uuid,
    pub message: String,
    pub created_at: Instant,
    pub(super) target: Option<(TerminalKey, Option<Uuid>)>,
}

impl std::fmt::Display for TerminalInputNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TerminalInputNotice {}

fn target(command: &Command) -> Option<(TerminalKey, Option<Uuid>)> {
    match command {
        Command::TerminalWrite {
            key, generation, ..
        }
        | Command::TerminalPaste {
            key, generation, ..
        }
        | Command::TerminalResize {
            key, generation, ..
        } => Some((*key, Some(*generation))),
        Command::TerminalClaim(key) => Some((*key, None)),
        _ => None,
    }
}

#[derive(Default)]
struct Queue {
    commands: VecDeque<Pending>,
    bytes: usize,
    error: Option<TerminalInputNotice>,
    notice: Option<TerminalInputNotice>,
}

#[derive(Clone)]
pub(super) struct TerminalInput {
    rpc: Rpc,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    refresh: SyncSender<()>,
}

impl TerminalInput {
    pub fn start(rpc: Rpc, refresh: SyncSender<()>, wake: Wake, stop: Arc<AtomicBool>) -> Self {
        let input = Self {
            rpc: rpc.clone(),
            queue: Default::default(),
            refresh,
        };
        input.spawn_worker(wake, stop, move |pending| {
            ensure!(rpc.connected(), "Backend disconnected");
            ensure!(
                rpc.endpoint
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Backend unavailable"))?
                    .instance
                    == pending.endpoint.instance,
                "Backend changed before terminal input was delivered"
            );
            // Use the instance captured when queued. Never retarget or replay input.
            connection::exchange(&pending.endpoint, rpc.id, Uuid::new_v4(), pending.command)?
                .result
                .map_err(anyhow::Error::msg)?;
            Ok(())
        });
        input
    }

    fn spawn_worker(
        &self,
        wake: Wake,
        stop: Arc<AtomicBool>,
        mut deliver: impl FnMut(Pending) -> Result<()> + Send + 'static,
    ) -> std::thread::JoinHandle<()> {
        let input = self.clone();
        std::thread::spawn(move || {
            loop {
                let pending = {
                    let (mutex, changed) = &*input.queue;
                    let Ok(mut queue) = mutex.lock() else { return };
                    while queue.commands.is_empty() && !stop.load(Ordering::Acquire) {
                        let Ok((next, _)) = changed.wait_timeout(queue, Duration::from_millis(250))
                        else {
                            return;
                        };
                        queue = next;
                    }
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    let pending = queue.commands.pop_front().unwrap();
                    queue.bytes -= pending.bytes;
                    pending
                };
                let target = target(&pending.command);
                // Resize and ownership commands can succeed without delivering
                // input to a live terminal, so they do not prove recovery.
                let delivers_input = matches!(
                    pending.command,
                    Command::TerminalWrite { .. } | Command::TerminalPaste { .. }
                );
                if let Err(error) = deliver(pending) {
                    if let Ok(mut queue) = input.queue.0.lock() {
                        // In particular, do not send a queued Return after a failed write.
                        queue.commands.clear();
                        queue.bytes = 0;
                        let message = format!(
                            "Terminal input interrupted: {error:#}. Pending input was discarded; check the terminal before continuing."
                        );
                        // Repeated failures are one incident, not a fresh timer every frame.
                        if queue.notice.as_ref().is_none_or(|notice| {
                            notice.target != target || notice.message != message
                        }) {
                            queue.notice = Some(TerminalInputNotice {
                                id: Uuid::new_v4(),
                                message,
                                created_at: Instant::now(),
                                target,
                            });
                        }
                        queue.error = queue.notice.clone();
                    }
                    wake();
                } else if delivers_input
                    && let Ok(mut queue) = input.queue.0.lock()
                    && let Some((key, _)) = target
                    && queue.notice.as_ref().is_some_and(|notice| {
                        notice
                            .target
                            .is_some_and(|(failed_key, _)| failed_key == key)
                    })
                {
                    queue.notice = None;
                    drop(queue);
                    wake();
                }
                input.refresh();
            }
        })
    }

    pub fn enqueue(&self, command: Command) -> Result<()> {
        ensure!(self.rpc.connected(), BackendDisconnected);
        let endpoint = self
            .rpc
            .endpoint
            .lock()
            .map_err(|_| anyhow::anyhow!("Backend unavailable"))?
            .clone();
        let bytes = match &command {
            Command::TerminalWrite { bytes, .. } => bytes.len(),
            Command::TerminalPaste { text, .. } => text.len(),
            _ => 0,
        };
        let mut queue = self
            .queue
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Terminal input unavailable"))?;
        if let Some(error) = &queue.error {
            return Err(error.clone().into());
        }
        ensure!(
            queue.bytes + bytes <= MAX_BYTES,
            "Terminal input is busy; wait before sending more text"
        );
        // Coalesce adjacent writes only; never cross a paste, resize or ownership change.
        if let Command::TerminalWrite {
            key,
            generation,
            bytes: next,
        } = &command
            && let Some(previous) = queue.commands.back_mut()
            && previous.endpoint.instance == endpoint.instance
            && let Command::TerminalWrite {
                key: old_key,
                generation: old_generation,
                bytes: old,
            } = &mut previous.command
            && old_key == key
            && old_generation == generation
            && old.len() + next.len() <= MAX_BATCH
        {
            old.extend_from_slice(next);
            previous.bytes += bytes;
            queue.bytes += bytes;
            return Ok(());
        }
        ensure!(
            queue.commands.len() < MAX_COMMANDS,
            "Terminal input is busy; wait before sending more text"
        );
        queue.bytes += bytes;
        queue.commands.push_back(Pending {
            endpoint,
            command,
            bytes,
        });
        self.queue.1.notify_one();
        Ok(())
    }

    pub fn take_error(&self) -> Option<TerminalInputNotice> {
        self.queue
            .0
            .lock()
            .ok()
            .and_then(|mut queue| queue.error.take())
    }

    pub fn notice(&self) -> Option<TerminalInputNotice> {
        self.queue
            .0
            .lock()
            .ok()
            .and_then(|queue| queue.notice.clone())
    }

    pub fn clear_notice(&self, id: Uuid) {
        if let Ok(mut queue) = self.queue.0.lock()
            && queue.notice.as_ref().is_some_and(|notice| notice.id == id)
        {
            queue.notice = None;
        }
    }

    pub fn refresh(&self) {
        let _ = self.refresh.try_send(());
    }

    pub fn wake_worker(&self) {
        self.queue.1.notify_all();
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::TerminalKey;
    use std::sync::mpsc;

    fn fixture() -> (TerminalInput, TerminalKey, Uuid) {
        let endpoint = Endpoint {
            protocol: crate::backend::VERSION,
            capabilities: vec![],
            instance: Uuid::new_v4(),
            address: "127.0.0.1:1".parse().unwrap(),
            token: String::new(),
            pid: 0,
            version: String::new(),
        };
        let rpc = Rpc {
            id: Uuid::new_v4(),
            root: Default::default(),
            endpoint: Arc::new(Mutex::new(endpoint)),
            online: Arc::new(AtomicBool::new(true)),
        };
        let (refresh, _) = mpsc::sync_channel(1);
        (
            TerminalInput {
                rpc,
                queue: Default::default(),
                refresh,
            },
            TerminalKey {
                session: Uuid::new_v4(),
                shell: false,
            },
            Uuid::new_v4(),
        )
    }

    fn write(key: TerminalKey, generation: Uuid, bytes: &[u8]) -> Command {
        Command::TerminalWrite {
            key,
            generation,
            bytes: bytes.into(),
        }
    }

    #[test]
    fn blocked_delivery_does_not_block_typing_or_reorder_control_boundaries() {
        let (input, key, generation) = fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, received) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let mut first = true;
        let worker = input.spawn_worker(Arc::new(|| {}), stop.clone(), move |pending| {
            seen.send(pending.command).unwrap();
            if first {
                first = false;
                released.recv().unwrap();
            }
            Ok(())
        });
        input.enqueue(write(key, generation, b"a")).unwrap();
        assert!(
            matches!(received.recv_timeout(Duration::from_secs(1)).unwrap(), Command::TerminalWrite { bytes, .. } if bytes == b"a")
        );
        // The delivery worker is deliberately blocked until these calls return.
        input.enqueue(write(key, generation, b"b")).unwrap();
        input.enqueue(write(key, generation, b"c")).unwrap();
        input
            .enqueue(Command::TerminalPaste {
                key,
                generation,
                text: "paste".into(),
                submit: false,
            })
            .unwrap();
        input
            .enqueue(Command::TerminalResize {
                key,
                generation,
                rows: 24,
                cols: 80,
            })
            .unwrap();
        input.enqueue(Command::TerminalClaim(key)).unwrap();
        input.enqueue(write(key, generation, b"\r")).unwrap();
        release.send(()).unwrap();
        let calls: Vec<_> = (0..5)
            .map(|_| received.recv_timeout(Duration::from_secs(1)).unwrap())
            .collect();
        assert!(matches!(&calls[0], Command::TerminalWrite { bytes, .. } if bytes == b"bc"));
        assert!(matches!(&calls[1], Command::TerminalPaste { text, .. } if text == "paste"));
        assert!(matches!(
            &calls[2],
            Command::TerminalResize {
                rows: 24,
                cols: 80,
                ..
            }
        ));
        assert!(matches!(&calls[3], Command::TerminalClaim(_)));
        assert!(matches!(&calls[4], Command::TerminalWrite { bytes, .. } if bytes == b"\r"));
        stop.store(true, Ordering::Release);
        input.wake_worker();
        worker.join().unwrap();
    }

    #[test]
    fn failed_input_discards_queued_return_instead_of_replaying_it() {
        let (input, key, generation) = fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, received) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (failed, failure) = mpsc::channel();
        let mut first = true;
        let worker = input.spawn_worker(
            Arc::new(move || {
                failed.send(()).unwrap();
            }),
            stop.clone(),
            move |pending| {
                seen.send(pending.command).unwrap();
                if first {
                    first = false;
                    released.recv().unwrap();
                    anyhow::bail!("simulated disconnect");
                }
                Ok(())
            },
        );
        input.enqueue(write(key, generation, b"command")).unwrap();
        received.recv_timeout(Duration::from_secs(1)).unwrap();
        input.enqueue(write(key, generation, b"\r")).unwrap();
        release.send(()).unwrap();
        failure.recv_timeout(Duration::from_secs(1)).unwrap();
        let blocked = input
            .enqueue(write(key, generation, b"blocked"))
            .unwrap_err();
        assert_eq!(
            blocked.downcast_ref::<TerminalInputNotice>().unwrap().id,
            input.notice().unwrap().id
        );
        assert!(
            input
                .take_error()
                .unwrap()
                .message
                .contains("Pending input was discarded")
        );
        input.enqueue(write(key, generation, b"fresh")).unwrap();
        assert!(
            matches!(received.recv_timeout(Duration::from_secs(1)).unwrap(), Command::TerminalWrite { bytes, .. } if bytes == b"fresh")
        );
        stop.store(true, Ordering::Release);
        input.wake_worker();
        worker.join().unwrap();
    }

    #[test]
    fn repeated_failures_keep_their_deadline_until_the_same_terminal_recovers() {
        let (input, key, generation) = fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let (changed, changes) = mpsc::channel();
        let worker = input.spawn_worker(
            Arc::new(move || { let _ = changed.send(()); }),
            stop.clone(),
            |pending| {
                if matches!(pending.command, Command::TerminalWrite { bytes, .. } if bytes == b"fail") {
                    anyhow::bail!("This console has exited");
                }
                Ok(())
            },
        );
        input.enqueue(write(key, generation, b"fail")).unwrap();
        changes.recv_timeout(Duration::from_secs(1)).unwrap();
        let first = input.notice().unwrap();
        assert!(input.take_error().is_some());

        let other = TerminalKey {
            session: Uuid::new_v4(),
            shell: false,
        };
        input
            .enqueue(write(other, generation, b"success elsewhere"))
            .unwrap();
        input.enqueue(write(key, generation, b"fail")).unwrap();
        changes.recv_timeout(Duration::from_secs(1)).unwrap();
        let repeated = input.notice().unwrap();
        assert_eq!(first.id, repeated.id);
        assert_eq!(first.created_at, repeated.created_at);
        assert!(input.take_error().is_some());

        input.enqueue(write(key, generation, b"recovered")).unwrap();
        changes.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(input.notice().is_none());
        input.enqueue(write(key, generation, b"fail")).unwrap();
        changes.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_ne!(input.notice().unwrap().id, first.id);
        stop.store(true, Ordering::Release);
        input.wake_worker();
        worker.join().unwrap();
    }

    #[test]
    fn pending_input_is_bounded_and_keeps_its_backend_instance() {
        let (input, key, generation) = fixture();
        let original = input.rpc.endpoint.lock().unwrap().instance;
        input
            .enqueue(Command::TerminalPaste {
                key,
                generation,
                text: "x".repeat(MAX_BYTES),
                submit: false,
            })
            .unwrap();
        assert!(input.enqueue(write(key, generation, b"x")).is_err());
        input.rpc.endpoint.lock().unwrap().instance = Uuid::new_v4();
        assert_eq!(
            input.queue.0.lock().unwrap().commands[0].endpoint.instance,
            original
        );
    }
}
