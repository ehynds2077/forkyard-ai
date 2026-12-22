//! A CLI asked for metadata over its own line protocol: one JSON value a line.
//! The process never outlives the question.
use crate::LaunchPlan;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdin, Stdio},
    sync::mpsc,
    time::Instant,
};

pub(crate) struct JsonLines {
    child: Child,
    input: ChildStdin,
    lines: mpsc::Receiver<std::result::Result<Value, String>>,
}

impl JsonLines {
    pub fn spawn(plan: &LaunchPlan) -> Result<Self> {
        let mut child = plan
            .command()?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take().context("Open input")?;
        let output = child.stdout.take().context("Open output")?;
        let (sender, lines) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = vec![];
                const MAX_LINE: u64 = 16 * 1024 * 1024;
                let result = reader
                    .by_ref()
                    .take(MAX_LINE + 1)
                    .read_until(b'\n', &mut line);
                if matches!(result, Ok(0)) {
                    break;
                }
                if result.is_ok() && line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                let result = result.map_err(|e| e.to_string()).and_then(|_| {
                    if line.len() as u64 > MAX_LINE {
                        Err("The metadata response is too large".into())
                    } else {
                        serde_json::from_slice(&line).map_err(|e| e.to_string())
                    }
                });
                let failed = result.is_err();
                if sender.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            lines,
        })
    }

    pub fn write(&mut self, value: &Value) -> Result<()> {
        serde_json::to_writer(&mut self.input, value)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        Ok(())
    }

    /// The next line, or `None` when the process says nothing more by `deadline`.
    pub fn read(&mut self, deadline: Instant) -> Option<std::result::Result<Value, String>> {
        self.lines
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()
    }
}

impl Drop for JsonLines {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.child.try_wait().ok().flatten().is_none() {
            crate::process::terminate_tree(self.child.id());
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
