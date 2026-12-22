use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result};
use forkyard_agents::LaunchPlan;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use alacritty_terminal::term::TermMode;
use forkyard_protocol::{
    Wake,
    terminal::{ConsoleView, TerminalSize, TerminalState},
};

pub struct PtyConsole {
    pub generation: uuid::Uuid,
    pub state: Arc<Mutex<TerminalState>>,
    pub alive: Arc<AtomicBool>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pub process_id: Option<u32>,
    size: (u16, u16),
}

impl PtyConsole {
    pub fn spawn(
        plan: &LaunchPlan,
        log_path: &Path,
        wake: Wake,
        on_exit: impl FnOnce(bool) + Send + 'static,
    ) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut log = options.open(log_path)?;
        let size = PtySize {
            rows: 30,
            cols: 100,
            ..PtySize::default()
        };
        let pair = native_pty_system().openpty(size)?;
        let mut reader = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let (program, args) = plan.program_and_args()?;
        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.cwd(&plan.cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        for (key, value) in &plan.env {
            command.env(key, value);
        }
        let mut child = pair.slave.spawn_command(command).with_context(|| {
            format!(
                "Launch {} in {}",
                plan.executable.to_string_lossy(),
                plan.cwd.display()
            )
        })?;
        let process_id = child.process_id();
        let killer = child.clone_killer();
        drop(pair.slave);
        let state = Arc::new(Mutex::new(TerminalState::new(30, 100)));
        let alive = Arc::new(AtomicBool::new(true));
        let read_state = state.clone();
        let read_writer = writer.clone();
        let read_wake = wake.clone();
        let (output_tx, output_rx) = std::sync::mpsc::sync_channel(16);
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(size) => {
                        if output_tx.send(Ok(buffer[..size].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = output_tx.send(Err(error));
                        break;
                    }
                }
            }
        });
        std::thread::spawn(move || {
            let mut written = 0usize;
            loop {
                let replies = match output_rx.recv_timeout(std::time::Duration::from_millis(16)) {
                    Ok(Ok(bytes)) => {
                        if written < 16 * 1024 * 1024 {
                            let _ = log.write_all(&bytes);
                            written += bytes.len();
                        }
                        let Ok(mut terminal) = read_state.lock() else {
                            break;
                        };
                        terminal.process(&bytes)
                    }
                    Ok(Err(error)) => {
                        // Unix PTYs report EIO and ConPTY reports a closed pipe
                        // when the terminal exits normally.
                        if let Ok(mut state) = read_state.lock() {
                            state.finish();
                            let closed = error.kind() == std::io::ErrorKind::BrokenPipe
                                || (cfg!(unix) && error.raw_os_error() == Some(5))
                                || (cfg!(windows)
                                    && matches!(error.raw_os_error(), Some(109 | 232 | 233)));
                            if !closed {
                                state.error = Some(error.to_string());
                            }
                        }
                        read_wake();
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        if let Ok(mut state) = read_state.lock() {
                            state.finish();
                        }
                        read_wake();
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        let Ok(mut terminal) = read_state.lock() else {
                            break;
                        };
                        let Some(replies) = terminal.flush_expired() else {
                            continue;
                        };
                        replies
                    }
                };
                if !replies.is_empty()
                    && let Ok(mut writer) = read_writer.lock()
                {
                    let _ = writer.write_all(&replies);
                    let _ = writer.flush();
                }
                read_wake();
            }
        });
        let wait_alive = alive.clone();
        let wait_state = state.clone();
        std::thread::spawn(move || {
            let status = child.wait();
            if let Ok(mut state) = wait_state.lock() {
                state.revision = state.revision.wrapping_add(1);
                match &status {
                    Ok(status) => state.exit_code = Some(status.exit_code()),
                    Err(error) => state.error = Some(error.to_string()),
                }
            }
            let success = status.is_ok_and(|status| status.success());
            wait_alive.store(false, Ordering::Release);
            on_exit(success);
            wake();
        });
        Ok(Self {
            generation: uuid::Uuid::new_v4(),
            state,
            alive,
            writer,
            master: pair.master,
            killer,
            process_id,
            size: (30, 100),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        anyhow::ensure!(self.is_alive(), "This console has exited");
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("Console input unavailable"))?;
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }

    pub fn paste(&self, text: &str, submit: bool) -> Result<()> {
        let bracketed = self
            .state
            .lock()
            .map(|state| state.term.mode().contains(TermMode::BRACKETED_PASTE))
            .unwrap_or(false);
        let clean = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace(['\x1b', '\0'], "");
        let bytes = if bracketed {
            format!("\x1b[200~{clean}\x1b[201~")
        } else {
            clean.replace('\n', "\r")
        };
        self.write(bytes.as_bytes())?;
        if submit {
            self.write(b"\r")?;
        }
        Ok(())
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<()> {
        let rows = rows.clamp(2, 250);
        let cols = cols.clamp(10, 500);
        if self.size == (rows, cols) {
            return Ok(());
        }
        self.master.resize(PtySize {
            rows,
            cols,
            ..PtySize::default()
        })?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Terminal unavailable"))?;
        state.term.resize(TerminalSize {
            rows: rows as usize,
            cols: cols as usize,
        });
        state.revision = state.revision.wrapping_add(1);
        self.size = (rows, cols);
        Ok(())
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.is_alive() {
            #[cfg(windows)]
            if let Some(pid) = self.process_id
                && forkyard_agents::terminate_tree(pid)
            {
                return Ok(());
            }
            #[cfg(unix)]
            {
                use nix::{
                    sys::signal::{Signal, killpg},
                    unistd::Pid,
                };
                let foreground = self.master.process_group_leader();
                if let Some(foreground) = foreground {
                    let _ = killpg(Pid::from_raw(foreground), Signal::SIGTERM);
                }
                if let Some(pid) = self.process_id {
                    let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGTERM);
                    let alive = self.alive.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        if alive.load(Ordering::Acquire) {
                            if let Some(foreground) = foreground {
                                let _ = killpg(Pid::from_raw(foreground), Signal::SIGKILL);
                            }
                            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
                        }
                    });
                }
            }
            if self.is_alive()
                && let Err(error) = self.killer.kill()
            {
                #[cfg(unix)]
                if error.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32) {
                    return Ok(());
                }
                return Err(error.into());
            }
        }
        Ok(())
    }
}

impl Drop for PtyConsole {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl ConsoleView for PtyConsole {
    fn state(&self) -> &Arc<Mutex<TerminalState>> {
        &self.state
    }
    fn is_alive(&self) -> bool {
        self.is_alive()
    }
    fn write(&self, bytes: &[u8]) -> Result<()> {
        self.write(bytes)
    }
    fn paste(&self, text: &str, submit: bool) -> Result<()> {
        self.paste(text, submit)
    }
    fn resize(&mut self, rows: u16, cols: u16) -> Result<()> {
        self.resize(rows, cols)
    }
}
