//! Takes tool calls from the agents' shells and MCP clients, each with its
//! session's token.
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use forkyard_core::SessionId;
use forkyard_protocol::{Wake, tools::ControlCall};
use serde_json::{Value, json};

pub struct ControlServer {
    pub address: String,
    pub calls: mpsc::Receiver<ControlCall>,
    tokens: Arc<Mutex<HashMap<String, SessionId>>>,
    stopped: Arc<AtomicBool>,
}

impl ControlServer {
    pub fn start(wake: Wake) -> Result<Self> {
        Self::start_with_timeout(wake, Duration::from_secs(15))
    }
    pub fn start_with_timeout(wake: Wake, timeout: Duration) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?.to_string();
        let tokens = Arc::new(Mutex::new(HashMap::<String, SessionId>::new()));
        let stopped = Arc::new(AtomicBool::new(false));
        let (sender, calls) = mpsc::channel();
        let thread_tokens = tokens.clone();
        let thread_stopped = stopped.clone();
        std::thread::spawn(move || {
            let active = Arc::new(AtomicUsize::new(0));
            for connection in listener.incoming() {
                if thread_stopped.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = connection else {
                    break;
                };
                if active.load(Ordering::Acquire) >= 16 {
                    continue;
                }
                active.fetch_add(1, Ordering::AcqRel);
                let active = active.clone();
                let tokens = thread_tokens.clone();
                let sender = sender.clone();
                let wake = wake.clone();
                std::thread::spawn(move || {
                    let result = handle_connection(&mut stream, &tokens, &sender, &wake, timeout);
                    let value = match result {
                        Ok(value) => json!({"result":value}),
                        Err(error) => json!({"error":format!("{error:#}")}),
                    };
                    let _ = writeln!(stream, "{value}");
                    active.fetch_sub(1, Ordering::AcqRel);
                });
            }
        });
        Ok(Self {
            address,
            calls,
            tokens,
            stopped,
        })
    }

    pub fn authorize(&self, actor: SessionId) -> String {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.retain(|_, id| *id != actor);
            tokens.insert(token.clone(), actor);
        }
        token
    }

    pub fn revoke(&self, actor: SessionId) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.retain(|_, id| *id != actor);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = TcpStream::connect(&self.address);
    }
}

fn handle_connection(
    stream: &mut TcpStream,
    tokens: &Arc<Mutex<HashMap<String, SessionId>>>,
    sender: &mpsc::Sender<ControlCall>,
    wake: &Wake,
    timeout: Duration,
) -> Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut line = String::new();
    BufReader::new(stream.take(1024 * 1024 + 1)).read_line(&mut line)?;
    ensure!(line.len() <= 1024 * 1024, "Control request is too large");
    let request: Value = serde_json::from_str(&line)?;
    let token = request["token"]
        .as_str()
        .context("Missing capability token")?;
    let actor = *tokens
        .lock()
        .map_err(|_| anyhow::anyhow!("Control unavailable"))?
        .get(token)
        .context("Invalid or expired capability token")?;
    let (reply, receiver) = mpsc::channel();
    sender.send(ControlCall {
        deadline: std::time::Instant::now() + timeout,
        actor,
        tool: request["tool"]
            .as_str()
            .context("Missing tool name")?
            .to_owned(),
        arguments: request["arguments"].clone(),
        reply,
    })?;
    wake();
    receiver
        .recv_timeout(timeout)
        .context("Application did not handle the tool in time")?
        .map_err(anyhow::Error::msg)
}
