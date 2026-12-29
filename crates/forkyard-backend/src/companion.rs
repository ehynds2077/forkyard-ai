//! Projects desktop state into a small, versioned phone API. All mutations run
//! on the controller thread through the same paths used by the desktop UI.
pub(crate) mod alerts;
mod lan;
mod pairing;
pub mod push;
pub mod server;
use crate::companion::server::{CompanionConfig, CompanionRequest};
use crate::{controller::Controller, session_activity};
use anyhow::{Context, Result, bail, ensure};
use forkyard_agents::{AgentEvent, AgentEventKind};
use forkyard_core::{
    CompanionMessage, CompanionMessageStatus, ProjectId, SessionId, SessionKind, SessionStatus,
};
use forkyard_protocol::{
    activity,
    agent::{ChatPhase, ChatRequest},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::mpsc,
    time::Instant,
};

pub(crate) enum CompanionDelivery {
    Pending {
        receipt: mpsc::Receiver<std::result::Result<(), String>>,
        steered: bool,
    },
    WaitUntilReady,
}

pub fn handle_cli(directory: &std::path::Path, arguments: &[String]) -> Result<bool> {
    if arguments.first().is_none_or(|a| a != "companion") {
        return Ok(false);
    }
    if arguments.get(1).is_some_and(|a| a == "push") {
        return handle_push_cli(directory, &arguments[2..]).map(|()| true);
    }
    match arguments.get(1).map(String::as_str) {
        Some("enable") if arguments.len() == 3 && arguments[2] == "--lan" => {
            CompanionConfig::enable_lan(directory, &default_host_name())?;
            println!(
                "Local discovery configured. Restart Forkyard, then select this computer in the iOS app.\nCopy the pairing code with: forkyard companion pairing-code"
            );
        }
        Some("pairing-code") if arguments.len() == 2 => {
            println!("{}", CompanionConfig::pairing_code(directory)?);
        }
        Some("enable") if arguments.len() == 2 => {
            CompanionConfig::create(directory)?;
            println!(
                "Companion configured. Restart Forkyard to listen on 127.0.0.1:47321.\nRun: tailscale serve --bg --https=8443 http://127.0.0.1:47321\nPair using wss://<your-machine>.<your-tailnet>.ts.net:8443/v1/companion\nThe pairing token is in {}",
                directory.join("companion.json").display()
            );
        }
        Some("disable") if arguments.len() == 2 => {
            match std::fs::remove_file(directory.join("companion.json")) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            println!(
                "Companion configuration removed. Restart Forkyard to close existing connections. Enabling again creates a new token."
            );
        }
        _ => bail!("Usage: forkyard companion enable [--lan]|disable|pairing-code"),
    }
    Ok(true)
}

pub fn default_host_name() -> String {
    let hostname = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
        })
        .unwrap_or_else(|| "Computer".into());
    let hostname = hostname.trim().trim_end_matches(".local");
    let app = std::env::var("FORKYARD_BACKEND_NAME").unwrap_or_else(|_| "Forkyard".into());
    format!("{app} · {hostname}")
}

impl Controller {
    pub fn poll_companion(&mut self) {
        self.poll_companion_startup();
        for _ in 0..4 {
            let Some(call) = self
                .companion
                .as_ref()
                .and_then(|server| server.calls.try_recv().ok())
            else {
                break;
            };
            let result = if Instant::now() > call.deadline {
                Err(anyhow::anyhow!(
                    "Request expired before execution. Refresh and try again."
                ))
            } else {
                self.handle_companion(&call.request)
            };
            let _ = call.reply.send(result.map_err(|e| format!("{e:#}")));
        }
    }

    fn handle_companion(&mut self, request: &CompanionRequest) -> Result<Value> {
        let params = &request.params;
        if request.method == "snapshot" {
            return self.companion_snapshot(params);
        }
        match request.method.as_str() {
            "register_push" => {
                let device =
                    serde_json::from_value(params.clone()).context("Invalid push registration")?;
                self.push.register(device)?;
                return Ok(json!({"registered":true}));
            }
            "unregister_push" => {
                self.push
                    .unregister(string(params, "installation_id")?.parse()?)?;
                return Ok(json!({"registered":false}));
            }
            "test_push" => {
                self.push.test(
                    string(params, "installation_id")?.parse()?,
                    session_activity::waiting_count(self),
                )?;
                return Ok(json!({"queued":true}));
            }
            _ => {}
        }
        let session: SessionId = string(params, "session_id")?.parse()?;
        ensure!(
            !self.workspace.session(session)?.is_archived(),
            "This session is archived"
        );
        match request.method.as_str() {
            "set_session_paused" => {
                let paused = params["paused"]
                    .as_bool()
                    .context("Choose whether to pause this session")?;
                self.set_session_paused(session, paused)?;
                let colors = forkyard_core::project_colors(&self.workspace.projects);
                return Ok(json!({"accepted":true,
                    "session":self.companion_session_summary(self.workspace.session(session)?, &colors)}));
            }
            "rename_session" => {
                self.rename_session(session, string(params, "title")?)?;
                return Ok(
                    json!({"accepted":true, "title":self.workspace.session(session)?.title}),
                );
            }
            "send_message" => {
                let id = params
                    .get("message_id")
                    .map(|value| {
                        value
                            .as_str()
                            .context("Invalid message ID")
                            .and_then(|s| s.parse().map_err(Into::into))
                    })
                    .transpose()?
                    .unwrap_or(request.id);
                return self.queue_companion_message(session, id, string(params, "text")?);
            }
            "cancel_message" => {
                let id: uuid::Uuid = string(params, "message_id")?.parse()?;
                ensure!(
                    !matches!(
                        self.companion_deliveries.get(&id),
                        Some(CompanionDelivery::Pending { .. })
                    ),
                    "This message is already being sent to the agent"
                );
                self.commit(|state| {
                    let message = state
                        .companion_messages
                        .iter_mut()
                        .find(|m| m.id == id && m.session_id == session)
                        .context("Message no longer in the queue")?;
                    ensure!(
                        matches!(
                            message.status,
                            CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                        ),
                        "Message has already been sent or removed"
                    );
                    message.status = CompanionMessageStatus::Cancelled;
                    Ok(())
                })?;
            }
            "dismiss_question" => {
                let id: uuid::Uuid = string(params, "question_id")?.parse()?;
                self.dismiss_question(session, id)?;
            }
            "answer_question" => {
                let id: uuid::Uuid = string(params, "question_id")?.parse()?;
                ensure!(
                    self.workspace
                        .questions
                        .iter()
                        .any(|q| q.id == id && q.from_session == session && q.is_pending()),
                    "Question is no longer pending"
                );
                self.answer_question(id, string(params, "text")?.into())?;
            }
            "respond" => {
                let key = string(params, "request_key")?;
                let generation = self
                    .runtime
                    .chat_generation(session)
                    .context("Session is disconnected")?;
                let state = self
                    .runtime
                    .chat_state(session)
                    .context("Session is disconnected")?;
                let pending = state
                    .requests
                    .iter()
                    .find(|r| !r.responding && request_key(generation, r) == key)
                    .context(
                        "Request changed or was already answered. Refresh before responding.",
                    )?;
                let response = if pending.method == "item/tool/requestUserInput" {
                    json!({"answers":params["answers"]})
                } else {
                    let allow = params["allow"]
                        .as_bool()
                        .context("Choose Allow once or Decline")?;
                    approval_response(pending, allow)?
                };
                self.runtime
                    .respond(session, pending.id.clone(), response)?;
            }
            "terminal_input" => {
                let target = string(params, "target")?;
                let console = match target {
                    "agent" => self.runtime.consoles.get(&session),
                    "shell" => self
                        .runtime
                        .shells
                        .get(&self.workspace.primary_terminal(session)),
                    _ => bail!("Unknown terminal"),
                }
                .context("This terminal is not open on the desktop")?;
                let text = string(params, "text")?;
                ensure!(text.len() <= 16 * 1024, "Terminal input is too long");
                match params["mode"].as_str() {
                    Some("paste") => {
                        console.paste(text, params["submit"].as_bool().unwrap_or(false))?
                    }
                    Some("key") => {
                        let bytes: &[u8] = match text {
                            "enter" => b"\r",
                            "tab" => b"\t",
                            "escape" => b"\x1b",
                            "interrupt" => b"\x03",
                            "up" => b"\x1b[A",
                            "down" => b"\x1b[B",
                            "left" => b"\x1b[D",
                            "right" => b"\x1b[C",
                            "backspace" => b"\x7f",
                            _ => bail!("Unknown terminal key"),
                        };
                        console.write(bytes)?;
                    }
                    _ => bail!("Unknown terminal input mode"),
                }
            }
            _ => bail!("Unsupported companion method"),
        }
        Ok(json!({"accepted":true}))
    }

    fn queue_companion_message(
        &mut self,
        session: SessionId,
        id: uuid::Uuid,
        text: &str,
    ) -> Result<Value> {
        let text = text.trim();
        ensure!(
            !text.is_empty() && text.len() <= 16 * 1024,
            "Enter a message of at most 16 KB"
        );
        if let Some(existing) = self
            .workspace
            .companion_messages
            .iter()
            .find(|m| m.id == id)
        {
            ensure!(
                existing.session_id == session && existing.text == text,
                "Message ID already belongs to a different submission"
            );
            return Ok(json!({"accepted":true,"message_id":id,"status":existing.status}));
        }
        let target = self.workspace.session(session)?;
        ensure!(
            target.kind == SessionKind::Agent,
            "Use the Terminal tab for shell commands"
        );
        ensure!(
            !target.is_archived()
                && (target.status == SessionStatus::Running
                    || target.status.can_transition_to(SessionStatus::Running)),
            "This session cannot accept a message in its current state"
        );
        ensure!(
            self.runtime.is_running(session) && !self.is_stopping(session),
            "Connect this agent on your computer before sending a message"
        );
        ensure!(
            self.workspace
                .companion_messages
                .iter()
                .filter(|m| matches!(
                    m.status,
                    CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                ))
                .count()
                < 64,
            "The message queue is full. Wait for messages to send or remove a queued message"
        );
        self.commit(|state| {
            // Keep pending messages and the last 512 completed receipts. Retried
            // submissions use the original UUID, never text-based deduplication.
            let mut receipts = state
                .companion_messages
                .iter()
                .filter(|m| {
                    matches!(
                        m.status,
                        CompanionMessageStatus::Sent | CompanionMessageStatus::Cancelled
                    )
                })
                .count();
            state.companion_messages.retain(|m| {
                if receipts >= 512
                    && matches!(
                        m.status,
                        CompanionMessageStatus::Sent | CompanionMessageStatus::Cancelled
                    )
                {
                    receipts -= 1;
                    false
                } else {
                    true
                }
            });
            state.companion_messages.push(CompanionMessage {
                id,
                session_id: session,
                text: text.into(),
                status: CompanionMessageStatus::Queued,
            });
            Ok(())
        })?;
        Ok(json!({"accepted":true,"message_id":id,"status":"queued"}))
    }

    pub(crate) fn deliver_companion_messages(&mut self) -> Result<()> {
        // The durable Uncertain state is written before touching the provider.
        // Only an authoritative acceptance may change it to Sent. A crash or
        // lost reply leaves it uncertain, preventing duplicate delivery.
        let completed: Vec<_> = self
            .companion_deliveries
            .iter()
            .filter_map(|(id, delivery)| {
                if let CompanionDelivery::Pending { receipt, steered } = delivery {
                    match receipt.try_recv() {
                        Err(mpsc::TryRecvError::Empty) => None,
                        result => Some((*id, *steered, result)),
                    }
                } else {
                    None
                }
            })
            .collect();
        for (id, steered, result) in completed {
            let retry = steered && matches!(result, Ok(Err(_)));
            let status = if matches!(result, Ok(Ok(()))) {
                CompanionMessageStatus::Sent
            } else if retry {
                CompanionMessageStatus::Queued
            } else {
                CompanionMessageStatus::Uncertain
            };
            self.commit(|state| {
                state
                    .companion_messages
                    .iter_mut()
                    .find(|m| m.id == id)
                    .context("Message disappeared")?
                    .status = status;
                Ok(())
            })?;
            if retry {
                // A definite rejection (including a turn finishing in flight)
                // permits a safe retry. Do not hammer an unsupported steer API.
                self.companion_deliveries
                    .insert(id, CompanionDelivery::WaitUntilReady);
            } else {
                self.companion_deliveries.remove(&id);
            }
        }
        self.companion_deliveries.retain(|id, _| {
            self.workspace.companion_messages.iter().any(|m| {
                m.id == *id
                    && matches!(
                        m.status,
                        CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                    )
            })
        });
        let mut visited = HashSet::new();
        let queue: Vec<_> = self
            .workspace
            .companion_messages
            .iter()
            .filter(|m| {
                matches!(
                    m.status,
                    CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                )
            })
            .filter(|m| visited.insert(m.session_id))
            // An uncertain handoff blocks later messages until dismissed.
            .filter(|m| m.status == CompanionMessageStatus::Queued)
            .filter(|m| {
                self.workspace.session(m.session_id).is_ok_and(|session| {
                    !session.is_archived()
                        && !self.is_stopping(session.id)
                        && self.runtime.is_running(session.id)
                        && self
                            .runtime
                            .chat_state(session.id)
                            .map(|chat| {
                                chat.phase == ChatPhase::Ready
                                    || (chat.can_steer
                                        && !matches!(
                                            self.companion_deliveries.get(&m.id),
                                            Some(CompanionDelivery::WaitUntilReady)
                                        ))
                            })
                            .unwrap_or(session.status == SessionStatus::Idle)
                })
            })
            .take(4)
            .cloned()
            .collect();
        for message in queue {
            self.commit(|state| {
                state
                    .companion_messages
                    .iter_mut()
                    .find(|m| m.id == message.id)
                    .context("Message disappeared")?
                    .status = CompanionMessageStatus::Uncertain;
                Ok(())
            })?;
            if let Some(chat) = self.runtime.chat_state(message.session_id) {
                match self
                    .runtime
                    .send_follow_up(message.session_id, &message.text)
                {
                    Ok(receipt) => {
                        self.companion_deliveries.insert(
                            message.id,
                            CompanionDelivery::Pending {
                                receipt,
                                steered: chat.phase == ChatPhase::Working,
                            },
                        );
                        let status = self.workspace.session(message.session_id)?.status;
                        self.message_submitted(message.session_id, status)?;
                    }
                    Err(_) => {
                        // A local state change rejected the handoff before it
                        // reached the agent; keep the durable message for retry.
                        self.commit(|state| {
                            state
                                .companion_messages
                                .iter_mut()
                                .find(|m| m.id == message.id)
                                .context("Message disappeared")?
                                .status = CompanionMessageStatus::Queued;
                            Ok(())
                        })?;
                    }
                }
                continue;
            }
            self.send_message(message.session_id, &message.text)
                .context("Could not confirm message delivery. Check the conversation before sending it again")?;
            self.commit(|state| {
                state
                    .companion_messages
                    .iter_mut()
                    .find(|m| m.id == message.id)
                    .context("Message disappeared")?
                    .status = CompanionMessageStatus::Sent;
                Ok(())
            })?;
        }
        Ok(())
    }

    fn companion_session_summary(
        &self,
        s: &forkyard_core::Session,
        colors: &BTreeMap<ProjectId, [u8; 3]>,
    ) -> Value {
        let activity = session_activity::for_session(self, s);
        let project = self
            .workspace
            .projects
            .iter()
            .find(|p| p.id == s.project_id);
        let requests = self
            .runtime
            .chat_state(s.id)
            .map(|c| c.requests.len())
            .unwrap_or(0);
        let questions = self
            .workspace
            .questions
            .iter()
            .filter(|q| q.from_session == s.id && q.is_pending())
            .count();
        json!({"id":s.id, "title":s.title, "project":project.map(|p| p.name.as_str()).unwrap_or("Forkyard"),
                "project_color":colors.get(&s.project_id),
                "project_inactive":project.is_some_and(|p| p.inactive),
                "provider":s.provider, "kind":s.kind, "status":activity.label, "detail":activity.detail,
                "working":activity.working, "seen":activity.seen,
                "needs_attention":activity.group == activity::Group::Attention, "pending_count":requests+questions,
                "running":self.runtime.is_running(s.id), "paused":s.paused,
                "can_pause":self.can_pause_session(s.id)})
    }

    fn companion_snapshot(&mut self, params: &Value) -> Result<Value> {
        let colors = forkyard_core::project_colors(&self.workspace.projects);
        let sessions: Vec<Value> = self
            .workspace
            .sessions
            .iter()
            .filter(|s| !s.is_archived())
            .map(|s| self.companion_session_summary(s, &colors))
            .collect();
        let mut snapshot = json!({"protocol_version":1, "sessions":sessions, "detail":null, "push_available":self.push.available, "push_environment":self.push.environment(), "push_error":self.push.error});
        if let Some(id) = params["session_id"].as_str() {
            let id: SessionId = id.parse()?;
            if self.workspace.session(id).is_err() || self.workspace.session(id)?.is_archived() {
                return Ok(snapshot);
            }
            let events = self.runtime.history(id)?;
            let generation = self.runtime.chat_generation(id);
            let requests: Vec<Value> = self.runtime.chat_state(id).map(|c| c.requests.into_iter().map(|r| {
                json!({"key":request_key(generation.expect("chat generation"), &r), "method":r.method, "params":r.params, "responding":r.responding})
            }).collect()).unwrap_or_default();
            let questions: Vec<Value> = self
                .workspace
                .questions
                .iter()
                .filter(|q| q.from_session == id && q.is_pending())
                .map(|q| json!({"id":q.id,"text":q.text,"options":q.options}))
                .collect();
            let terminal = |console: Option<&crate::session_host::Terminal>| {
                console.and_then(|c| {
                    c.state.lock().ok().map(|state|
                json!({"text":state.contents(),"running":c.is_alive(),"title":state.title}))
                })
            };
            let queued: Vec<_> = self
                .workspace
                .companion_messages
                .iter()
                .filter(|m| {
                    m.session_id == id
                        && matches!(
                            m.status,
                            CompanionMessageStatus::Queued | CompanionMessageStatus::Uncertain
                        )
                })
                .map(|message| {
                    let mut value =
                        serde_json::to_value(message).expect("serialize companion message");
                    if matches!(
                        self.companion_deliveries.get(&message.id),
                        Some(CompanionDelivery::Pending { .. })
                    ) {
                        value["status"] = json!("sending");
                    }
                    value
                })
                .collect();
            let activity = if session_activity::for_session(self, self.workspace.session(id)?).label
                == "Working"
            {
                Some(companion_activity(&events))
            } else {
                None
            };
            snapshot["detail"] = json!({"id":id,"messages":messages(events),"activity":activity,"queued_messages":queued,"history_loading":self.runtime.history_is_loading(id),
                "requests":requests,"questions":questions,
                "agent_terminal":terminal(self.runtime.consoles.get(&id)),"shell_terminal":terminal(self.runtime.shells.get(&self.workspace.primary_terminal(id)))});
        }
        Ok(snapshot)
    }
}
fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("Missing {key}"))
}
fn request_key(generation: uuid::Uuid, request: &ChatRequest) -> String {
    json!([generation, request.id, request.method, request.params]).to_string()
}
fn approval_response(request: &ChatRequest, allow: bool) -> Result<Value> {
    match request.method.as_str() {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            let decision = if allow { "accept" } else { "decline" };
            ensure!(
                request.params["availableDecisions"]
                    .as_array()
                    .is_none_or(|choices| choices.iter().any(|v| v == decision)),
                "This decision is not available"
            );
            Ok(json!({"decision":decision}))
        }
        "item/permissions/requestApproval" => Ok(
            json!({"permissions":if allow {request.params["permissions"].clone()} else {json!({})},"scope":"turn"}),
        ),
        _ => bail!("Respond to this request in the terminal"),
    }
}
fn companion_activity(events: &[AgentEvent]) -> Value {
    // Only show tools from the current turn. Historical unfinished tools must
    // not look active after a completed turn or a new provider connection.
    let start = events
        .iter()
        .rposition(|event| {
            matches!(
                event.kind,
                AgentEventKind::TurnFinished { .. } | AgentEventKind::SessionStarted { .. }
            )
        })
        .map_or(0, |index| index + 1);
    let mut steps: Vec<Value> = Vec::new();
    let mut positions = HashMap::new();
    let mut summary = "Thinking…";
    let mut message: Option<(String, String)> = None;
    for event in &events[start..] {
        match &event.kind {
            AgentEventKind::ToolStarted { id, name, input } => {
                let title = match input["type"].as_str() {
                    Some("commandExecution") => "Running command".to_owned(),
                    Some("fileChange") => "Editing files".to_owned(),
                    Some("webSearch") => "Searching the web".to_owned(),
                    Some("mcpToolCall" | "dynamicToolCall") => input["tool"]
                        .as_str()
                        .map(|tool| format!("Using {tool}"))
                        .unwrap_or_else(|| name.clone()),
                    _ => name.clone(),
                };
                let detail = input["command"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| input["query"].as_str().map(str::to_owned))
                    .or_else(|| {
                        input.get("arguments").map(|value| {
                            value.as_str().map(str::to_owned).unwrap_or_else(|| {
                                serde_json::to_string_pretty(value).unwrap_or_default()
                            })
                        })
                    })
                    .or_else(|| {
                        input["changes"].as_array().map(|changes| {
                            changes
                                .iter()
                                .filter_map(|change| change["path"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                    })
                    .unwrap_or_default();
                let index = *positions.entry(id.clone()).or_insert_with(|| {
                    steps.push(json!({"id":id,"status":"running","output":""}));
                    steps.len() - 1
                });
                steps[index]["title"] = json!(title.chars().take(160).collect::<String>());
                steps[index]["detail"] = json!(detail.chars().take(1500).collect::<String>());
            }
            AgentEventKind::ToolOutput { id, output } => {
                if let Some(&index) = positions.get(id) {
                    steps[index]["output"] = json!(activity_output_tail(output));
                }
            }
            AgentEventKind::ToolFinished {
                id,
                success,
                output,
            } => {
                if let Some(&index) = positions.get(id) {
                    steps[index]["status"] = json!(if *success { "completed" } else { "failed" });
                    let text = output["aggregatedOutput"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| output.as_str().map(str::to_owned))
                        .or_else(|| {
                            output
                                .get("result")
                                .or_else(|| output.get("error"))
                                .filter(|v| !v.is_null())
                                .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                        });
                    if let Some(text) = text {
                        steps[index]["output"] = json!(activity_output_tail(&text));
                    }
                }
                summary = "Thinking…";
            }
            AgentEventKind::Message {
                id,
                role: forkyard_agents::MessageRole::Assistant,
                text,
                append,
            } => {
                if *append && message.as_ref().is_some_and(|(previous, _)| previous == id) {
                    let previous = &mut message.as_mut().unwrap().1;
                    let remaining = 1500_usize.saturating_sub(previous.chars().count());
                    previous.extend(text.chars().take(remaining));
                } else {
                    message = Some((id.clone(), text.chars().take(1500).collect()));
                }
                summary = "Writing a response…";
            }
            _ => {}
        }
    }
    let active = steps.iter().rev().find(|step| step["status"] == "running");
    let headline = active
        .map(|step| step["title"].clone())
        .unwrap_or_else(|| json!(summary));
    let detail = active
        .map(|step| step["detail"].clone())
        .unwrap_or_else(|| json!(""));
    // Keep every active tool before filling remaining slots with recent results.
    let mut recent: Vec<_> = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step["status"] == "running")
        .rev()
        .take(8)
        .map(|(index, _)| index)
        .collect();
    for index in (0..steps.len()).rev() {
        if recent.len() == 8 {
            break;
        }
        if !recent.contains(&index) {
            recent.push(index);
        }
    }
    recent.sort_unstable();
    json!({"summary":headline,"detail":detail,"message":message.map(|(_, text)| text),
        "steps":recent.into_iter().map(|index| steps[index].clone()).collect::<Vec<_>>()})
}

fn activity_output_tail(text: &str) -> String {
    let tail: String = text.chars().rev().take(3000).collect();
    tail.chars().rev().collect()
}

fn messages(events: Vec<AgentEvent>) -> Vec<Value> {
    let mut rows: Vec<Value> = vec![];
    let mut positions = HashMap::new();
    for event in events {
        match event.kind {
            AgentEventKind::Message {
                id,
                role,
                text,
                append,
            } => {
                let key = if id.is_empty() { event.id } else { id };
                if let Some(&index) = positions.get(&key) {
                    let row: &mut Value = &mut rows[index];
                    let previous = row["text"].as_str().unwrap_or_default();
                    row["text"] = json!(if append {
                        format!("{previous}{text}")
                    } else {
                        text
                    });
                } else {
                    positions.insert(key.clone(), rows.len());
                    rows.push(json!({"id":key,"role":role,"text":text}));
                }
            }
            AgentEventKind::Notice { message } | AgentEventKind::Error { message } => {
                rows.push(json!({"id":event.id,"role":"notice","text":message}))
            }
            _ => {}
        }
    }
    // Project complete streamed messages before limiting the mobile page.
    rows.into_iter()
        .rev()
        .take(200)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn handle_push_cli(directory: &std::path::Path, arguments: &[String]) -> Result<()> {
    use crate::companion::push::{self, Environment, PushConfig};
    if arguments == ["test"] {
        println!(
            "Apple accepted {} test notification(s).",
            push::send_test(directory)?
        );
        return Ok(());
    }
    if arguments.first().is_some_and(|a| a == "configure") && arguments.len() == 9 {
        let flags: HashMap<_, _> = arguments[1..]
            .chunks_exact(2)
            .map(|p| (p[0].as_str(), p[1].as_str()))
            .collect();
        ensure!(
            flags.len() == 4,
            "Each push configuration option must appear once"
        );
        let get = |name| {
            flags
                .get(name)
                .copied()
                .context("Missing push configuration option")
        };
        let environment = match get("--environment")? {
            "sandbox" | "development" => Environment::Development,
            "production" => Environment::Production,
            _ => bail!("Environment must be sandbox or production"),
        };
        push::configure(
            directory,
            PushConfig {
                team_id: get("--team-id")?.into(),
                key_id: get("--key-id")?.into(),
                environment,
            },
            std::path::Path::new(get("--key-file")?),
        )?;
        println!(
            "APNs key saved in Keychain. Restart Forkyard, then enable Push notifications in the iPhone app."
        );
        return Ok(());
    }
    bail!(
        "Usage: forkyard companion push configure --team-id TEAM --key-id KEY --key-file /path/AuthKey.p8 --environment sandbox|production\n       forkyard companion push test"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestController;
    use forkyard_core::{Provider, SessionRole, Store, Workspace};

    #[test]
    fn phone_snapshots_reflect_project_activity_without_hiding_session_details() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Test", directory.path().join("project"), "")
            .unwrap();
        let other = workspace
            .add_project("Other", directory.path().join("other"), "")
            .unwrap();
        let session = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let other_session = workspace
            .create_session(other, "Other", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let colors = forkyard_core::project_colors(&workspace.projects);
        let mut controller = TestController::new(
            Store::new(directory.path().join("workspace.json")),
            workspace,
            directory.path(),
        )
        .unwrap();
        for active in [true, false, true] {
            controller.set_project_active(project, active).unwrap();
            let snapshot = controller
                .companion_snapshot(&json!({"session_id":session}))
                .unwrap();
            let sessions = snapshot["sessions"].as_array().unwrap();
            assert_eq!(sessions.len(), 2);
            let summary =
                |id: SessionId| sessions.iter().find(|s| s["id"] == id.to_string()).unwrap();
            assert_eq!(summary(session)["project_inactive"], !active);
            assert_eq!(summary(other_session)["project_inactive"], false);
            assert_eq!(summary(session)["project_color"], json!(colors[&project]));
            assert_eq!(
                summary(other_session)["project_color"],
                json!(colors[&other])
            );
            assert_ne!(
                summary(session)["project_color"],
                summary(other_session)["project_color"]
            );
            assert_eq!(snapshot["detail"]["id"], session.to_string());
        }
    }

    #[test]
    fn phone_activity_streams_command_output_and_stops_with_the_agent() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        controller.send_message(session, "stream-command").unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            controller.poll();
            if controller.runtime.history(session).unwrap().iter().any(|event|
                matches!(&event.kind, AgentEventKind::ToolOutput { output, .. } if output.contains("second line"))) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for command output"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let snapshot = controller
            .companion_snapshot(&json!({"session_id":session}))
            .unwrap();
        assert_eq!(snapshot["detail"]["activity"]["summary"], "Running command");
        assert_eq!(snapshot["detail"]["activity"]["detail"], "example");
        assert_eq!(
            snapshot["detail"]["activity"]["steps"][0]["output"],
            "first line\nsecond line\n"
        );
        controller.stop_session(session).unwrap();
        wait_for(&mut controller, |c| !c.runtime.is_running(session));
        assert!(
            controller
                .companion_snapshot(&json!({"session_id":session}))
                .unwrap()["detail"]["activity"]
                .is_null()
        );
    }

    #[test]
    fn phone_activity_tracks_parallel_tools_and_never_replays_old_turns() {
        let id = uuid::Uuid::new_v4();
        let mut events = vec![];
        let push = |events: &mut Vec<AgentEvent>, kind| {
            events.push(AgentEvent {
                id: uuid::Uuid::new_v4().to_string(),
                session_id: id,
                raw: Value::Null,
                kind,
            })
        };
        let tool = |id: &str| AgentEventKind::ToolStarted {
            id: id.into(),
            name: "Run command".into(),
            input: json!({"type":"commandExecution","command":id}),
        };
        push(&mut events, tool("old-tool"));
        push(&mut events, AgentEventKind::TurnFinished { summary: None });
        push(&mut events, AgentEventKind::TurnStarted);
        assert_eq!(companion_activity(&events)["steps"], json!([]));
        push(&mut events, tool("first"));
        push(
            &mut events,
            AgentEventKind::ToolOutput {
                id: "first".into(),
                output: "📱".repeat(5000),
            },
        );
        push(&mut events, tool("first")); // Codex repeats the item when it completes.
        push(&mut events, tool("second"));
        let activity = companion_activity(&events);
        assert_eq!(activity["detail"], "second");
        assert_eq!(activity["steps"].as_array().unwrap().len(), 2);
        assert_eq!(
            activity["steps"][0]["output"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            3000
        );
        push(
            &mut events,
            AgentEventKind::ToolFinished {
                id: "second".into(),
                success: true,
                output: Value::Null,
            },
        );
        assert_eq!(companion_activity(&events)["detail"], "first");
        push(
            &mut events,
            AgentEventKind::ToolFinished {
                id: "first".into(),
                success: false,
                output: json!({"aggregatedOutput":"Failed"}),
            },
        );
        assert_eq!(companion_activity(&events)["summary"], "Thinking…");
        assert_eq!(companion_activity(&events)["steps"][0]["status"], "failed");
        push(
            &mut events,
            AgentEventKind::Message {
                id: "reply".into(),
                role: forkyard_agents::MessageRole::Assistant,
                text: "Checking ".into(),
                append: false,
            },
        );
        push(
            &mut events,
            AgentEventKind::Message {
                id: "reply".into(),
                role: forkyard_agents::MessageRole::Assistant,
                text: "the result".into(),
                append: true,
            },
        );
        assert_eq!(
            companion_activity(&events)["message"],
            "Checking the result"
        );
        assert_eq!(
            companion_activity(&events)["summary"],
            "Writing a response…"
        );
        push(&mut events, AgentEventKind::TurnFinished { summary: None });
        assert_eq!(companion_activity(&events)["steps"], json!([]));
        assert!(companion_activity(&events)["message"].is_null());
    }

    #[test]
    fn phone_pause_preserves_the_agent_and_persists_the_desktop_waiting_state() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        let request = |paused| CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "set_session_paused".into(),
            params: json!({"session_id":session,"paused":paused}),
        };
        assert_eq!(session_activity::waiting_count(&controller), 1);
        let result = controller.handle_companion(&request(true)).unwrap();
        assert_eq!(result["session"]["paused"], true);
        assert_eq!(result["session"]["status"], "Paused");
        assert_eq!(result["session"]["needs_attention"], false);
        assert!(controller.runtime.is_running(session));
        assert!(
            Store::new(directory.path().join("workspace.json"))
                .load()
                .unwrap()
                .session(session)
                .unwrap()
                .paused
        );
        assert_eq!(session_activity::waiting_count(&controller), 0);
        // Retrying the same requested state must not accidentally toggle it back.
        controller.handle_companion(&request(true)).unwrap();
        assert!(controller.workspace.session(session).unwrap().paused);
        let result = controller.handle_companion(&request(false)).unwrap();
        assert_eq!(result["session"]["paused"], false);
        assert_eq!(result["session"]["status"], "Ready");
        assert_eq!(session_activity::waiting_count(&controller), 1);
        assert_eq!(result["session"]["seen"], false);
        assert_eq!(result["session"]["working"], false);
        controller.workspace.session_mut(session).unwrap().seen = true;
        let snapshot = controller.companion_snapshot(&json!({})).unwrap();
        assert_eq!(snapshot["sessions"][0]["seen"], true);
        assert_eq!(session_activity::waiting_count(&controller), 0);
        assert!(
            !Store::new(directory.path().join("workspace.json"))
                .load()
                .unwrap()
                .session(session)
                .unwrap()
                .paused
        );

        // A stale phone may still offer Pause after a new turn has started.
        controller.send_message(session, "wait").unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().can_steer
        });
        let snapshot = controller.companion_snapshot(&json!({})).unwrap();
        assert_eq!(snapshot["sessions"][0]["working"], true);
        assert_eq!(snapshot["sessions"][0]["can_pause"], false);
        assert!(controller.handle_companion(&request(true)).is_err());
        assert!(!controller.workspace.session(session).unwrap().paused);
        assert_eq!(
            controller.runtime.chat_state(session).unwrap().phase,
            ChatPhase::Working
        );
    }

    #[test]
    fn phone_pause_rejects_invalid_requests_and_failed_saves() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        let request = |id, paused: Value| CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "set_session_paused".into(),
            params: json!({"session_id":id,"paused":paused}),
        };
        for invalid in [Value::Null, json!("true"), json!(1)] {
            assert!(
                controller
                    .handle_companion(&request(session, invalid))
                    .is_err()
            );
        }
        assert!(
            controller
                .handle_companion(&request(uuid::Uuid::new_v4(), json!(true)))
                .is_err()
        );
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert!(
            controller
                .handle_companion(&request(session, json!(false)))
                .is_err()
        );
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        controller.workspace.session_mut(session).unwrap().kind = SessionKind::Terminal;
        assert!(
            controller
                .handle_companion(&request(session, json!(true)))
                .is_err()
        );
        controller.workspace.session_mut(session).unwrap().kind = SessionKind::Agent;
        let file = directory.path().join("workspace.json");
        if file.exists() {
            std::fs::remove_file(&file).unwrap();
        }
        std::fs::create_dir(&file).unwrap();
        assert!(
            controller
                .handle_companion(&request(session, json!(true)))
                .is_err()
        );
        assert!(!controller.workspace.session(session).unwrap().paused);
    }

    #[test]
    fn phone_rename_is_validated_persisted_and_reflected_in_snapshots() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Test", directory.path().into(), "")
            .unwrap();
        let session = workspace
            .create_session(
                project,
                "Original",
                "",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        let other = workspace
            .create_session(project, "Other", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let store = Store::new(directory.path().join("workspace.json"));
        let mut controller = TestController::new(store, workspace, directory.path()).unwrap();
        let request = |id, title| CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "rename_session".into(),
            params: json!({"session_id":id,"title":title}),
        };
        let result = controller
            .handle_companion(&request(session, "  Mobile name 📱  "))
            .unwrap();
        assert_eq!(result["accepted"], true);
        assert_eq!(result["title"], "Mobile name 📱");
        let saved = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(saved.session(session).unwrap().title, "Mobile name 📱");
        assert_eq!(saved.session(session).unwrap().status, SessionStatus::Idle);
        assert_eq!(saved.session(other).unwrap().title, "Other");
        let snapshot = controller.companion_snapshot(&json!({})).unwrap();
        assert_eq!(
            snapshot["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == session.to_string())
                .unwrap()["title"],
            "Mobile name 📱"
        );
        for invalid in [" ", "Two\nlines", "Tab\there", "Bad\0name"] {
            assert!(
                controller
                    .handle_companion(&request(session, invalid))
                    .is_err()
            );
        }
        assert!(
            controller
                .handle_companion(&request(uuid::Uuid::new_v4(), "Missing"))
                .is_err()
        );
        assert!(
            controller
                .handle_companion(&CompanionRequest {
                    id: uuid::Uuid::new_v4(),
                    method: "rename_session".into(),
                    params: json!({"session_id":session})
                })
                .is_err()
        );
        assert_eq!(
            controller.workspace.session(session).unwrap().title,
            "Mobile name 📱"
        );
        // A failed durable save must not make the phone or desktop think it succeeded.
        std::fs::remove_file(directory.path().join("workspace.json")).unwrap();
        std::fs::create_dir(directory.path().join("workspace.json")).unwrap();
        assert!(
            controller
                .handle_companion(&request(session, "Not saved"))
                .is_err()
        );
        assert_eq!(
            controller.workspace.session(session).unwrap().title,
            "Mobile name 📱"
        );
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert!(
            controller
                .handle_companion(&request(session, "Archived"))
                .is_err()
        );
    }

    fn queue_fixture(directory: &std::path::Path) -> (TestController, SessionId) {
        let mut workspace = Workspace::default();
        let project = workspace.add_project("Test", directory.into(), "").unwrap();
        let session = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        let mut controller = TestController::new(
            Store::new(directory.join("workspace.json")),
            workspace,
            directory,
        )
        .unwrap();
        let script = directory.join("server.py");
        let fixture = include_str!("../../forkyard-session-host/tests/fixtures/codex_server.py");
        std::fs::write(&script, fixture).unwrap();
        let mut plan = forkyard_agents::shell_plan(directory);
        plan.executable = if cfg!(windows) { "python" } else { "python3" }.into();
        plan.args = vec!["-u".into(), script.into_os_string()];
        plan.transport = forkyard_agents::Transport::Codex {
            prompt: String::new(),
            resume_id: None,
        };
        let run = controller.runtime.run_directory(session).unwrap();
        controller
            .runtime
            .start(session, &plan, Some(Provider::Codex), run)
            .unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        (controller, session)
    }
    fn wait_for(controller: &mut Controller, ready: impl Fn(&Controller) -> bool) {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            controller.poll();
            if ready(controller) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out waiting for queue delivery"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    #[test]
    fn phone_async_message_questions_keep_choices_and_deliver_contextual_replies() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        controller
            .send_message(session, "ask-message-async")
            .unwrap();
        wait_for(&mut controller, |c| {
            c.workspace.questions.len() == 3
                && c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        let snapshot = controller
            .companion_snapshot(&json!({"session_id": session}))
            .unwrap();
        assert_eq!(snapshot["sessions"][0]["pending_count"], 3);
        assert_eq!(snapshot["detail"]["requests"], json!([]));
        let questions = snapshot["detail"]["questions"].as_array().unwrap();
        assert_eq!(questions[0]["options"], json!(["iPhone", "Desktop"]));
        assert_eq!(questions[1]["options"], json!([]));
        for (question, answer) in questions.iter().zip(["iPhone", "Sample project", "3"]) {
            controller.handle_companion(&CompanionRequest {
                id: uuid::Uuid::new_v4(), method: "answer_question".into(),
                params: json!({"session_id":session,"question_id":question["id"],"text":answer}),
            }).unwrap();
        }
        wait_for(&mut controller, |c| {
            // Delivery can start the final reply after this poll sampled Ready.
            // Wait for that turn to settle before submitting the replay.
            c.workspace.questions.iter().all(|q| q.delivered)
                && c.workspace.session(session).unwrap().status == SessionStatus::Idle
                && c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        let sent = sent_texts(directory.path());
        assert_eq!(sent.len(), 4);
        assert!(sent[1].contains("Which device?\n\nAnswer: iPhone"));
        assert!(sent[2].contains("Project name?\n\nAnswer: Sample project"));
        assert!(sent[3].contains("How many?\n\nAnswer: 3"));
        controller
            .send_message(session, "replay-message-async")
            .unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        let snapshot = controller
            .companion_snapshot(&json!({"session_id": session}))
            .unwrap();
        assert_eq!(controller.workspace.questions.len(), 3);
        assert_eq!(snapshot["sessions"][0]["pending_count"], 0);
        assert_eq!(snapshot["detail"]["questions"], json!([]));
    }

    #[test]
    fn dismissed_questions_stay_cleared_after_reload_and_replay_without_sending_answers() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        controller
            .send_message(session, "ask-message-async")
            .unwrap();
        wait_for(&mut controller, |c| {
            c.workspace.questions.len() == 3
                && c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        let project = controller.workspace.sessions[0].project_id;
        let other = controller
            .workspace
            .create_session(project, "Other", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        let questions = controller.workspace.questions.clone();
        let dismiss = |session, id| CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "dismiss_question".into(),
            params: json!({"session_id":session,"question_id":id}),
        };
        assert!(
            controller
                .handle_companion(&dismiss(other, questions[0].id))
                .is_err()
        );
        assert!(
            controller
                .handle_companion(&dismiss(session, uuid::Uuid::new_v4()))
                .is_err()
        );
        for question in &questions {
            controller
                .handle_companion(&dismiss(session, question.id))
                .unwrap();
            controller
                .handle_companion(&dismiss(session, question.id))
                .unwrap(); // Safe retry.
            assert!(controller.handle_companion(&CompanionRequest {
                id: uuid::Uuid::new_v4(), method: "answer_question".into(),
                params: json!({"session_id":session,"question_id":question.id,"text":"late reply"}),
            }).is_err());
        }
        controller.workspace = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        controller.poll();
        assert_eq!(sent_texts(directory.path()), ["ask-message-async"]);
        assert!(
            controller
                .workspace
                .questions
                .iter()
                .all(|q| q.dismissed && q.answer.is_none() && !q.delivered)
        );
        controller
            .send_message(session, "replay-message-async")
            .unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        let snapshot = controller
            .companion_snapshot(&json!({"session_id":session}))
            .unwrap();
        assert_eq!(controller.workspace.questions.len(), 3);
        assert_eq!(snapshot["sessions"][0]["pending_count"], 0);
        assert_eq!(snapshot["sessions"][0]["needs_attention"], false);
        assert_eq!(snapshot["detail"]["questions"], json!([]));
        assert_eq!(
            controller
                .workspace
                .questions
                .iter()
                .filter(|q| q.from_session == session && q.is_pending())
                .count(),
            0
        );
        assert_eq!(activity::question(&controller.workspace, session), None);
        assert_eq!(
            sent_texts(directory.path()),
            ["ask-message-async", "replay-message-async"]
        );
    }

    #[test]
    fn dismissed_questions_reject_answered_archived_and_failed_saves() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        let answered = controller
            .workspace
            .ask_user(session, "Answered".into())
            .unwrap();
        controller.answer_question(answered, "Yes".into()).unwrap();
        assert!(controller.dismiss_question(session, answered).is_err());
        let pending = controller
            .workspace
            .ask_user(session, "Pending".into())
            .unwrap();
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert!(controller.dismiss_question(session, pending).is_err());
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        std::fs::remove_file(directory.path().join("workspace.json")).unwrap();
        std::fs::create_dir(directory.path().join("workspace.json")).unwrap();
        assert!(controller.dismiss_question(session, pending).is_err());
        assert!(controller.workspace.questions.iter().all(|q| !q.dismissed));
    }

    #[test]
    fn phone_native_questions_round_trip_and_reject_stale_or_duplicate_replies() {
        for prompt in ["ask", "ask-async"] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, session) = queue_fixture(directory.path());
            controller.send_message(session, prompt).unwrap();
            wait_for(&mut controller, |c| {
                c.runtime.chat_state(session).unwrap().phase == ChatPhase::NeedsInput
            });
            let snapshot = controller
                .companion_snapshot(&json!({"session_id":session}))
                .unwrap();
            assert_eq!(snapshot["sessions"][0]["pending_count"], 1);
            let request = &snapshot["detail"]["requests"][0];
            assert_eq!(request["method"], "item/tool/requestUserInput");
            assert_eq!(
                request["params"]["questions"][0]["question"],
                "Which option?"
            );
            assert_eq!(
                controller
                    .runtime
                    .chat_state(session)
                    .unwrap()
                    .requests
                    .iter()
                    .filter(|r| r.method == "item/tool/requestUserInput")
                    .count(),
                1
            );
            assert_eq!(
                controller.runtime.chat_state(session).unwrap().requests[0].params["questions"][0]
                    ["question"]
                    .as_str(),
                Some("Which option?")
            );
            let mut response = CompanionRequest {
                id: uuid::Uuid::new_v4(),
                method: "respond".into(),
                params: json!({"session_id":session,"request_key":"stale-key","answers":{"choice":{"answers":["Custom answer"]}}}),
            };
            assert!(controller.handle_companion(&response).is_err());
            response.params["request_key"] = request["key"].clone();
            let mut incomplete = CompanionRequest {
                id: uuid::Uuid::new_v4(),
                method: response.method.clone(),
                params: response.params.clone(),
            };
            incomplete.params["answers"] = json!({});
            assert!(controller.handle_companion(&incomplete).is_err());
            controller.handle_companion(&response).unwrap();
            assert!(controller.handle_companion(&response).is_err());
            wait_for(&mut controller, |c| {
                c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
                    // Answering an async question can leave the chat ready
                    // before the peer has consumed and logged the reply.
                    && std::fs::read_to_string(directory.path().join("requests.jsonl"))
                        .unwrap_or_default()
                        .lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .any(|value| value["id"] == "approval-7" && value.get("result").is_some())
            });
            let snapshot = controller
                .companion_snapshot(&json!({"session_id":session}))
                .unwrap();
            assert_eq!(snapshot["sessions"][0]["pending_count"], 0);
            assert_eq!(snapshot["detail"]["requests"], json!([]));
            assert_eq!(
                controller
                    .runtime
                    .chat_state(session)
                    .unwrap()
                    .requests
                    .iter()
                    .filter(|r| r.method == "item/tool/requestUserInput")
                    .count(),
                0
            );
            let requests =
                std::fs::read_to_string(directory.path().join("requests.jsonl")).unwrap();
            let replies: Vec<Value> = requests
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|v| v["id"] == "approval-7" && v.get("result").is_some())
                .collect();
            assert_eq!(replies.len(), 1);
            assert_eq!(
                replies[0]["result"]["answers"]["choice"]["answers"],
                json!(["Custom answer"])
            );
        }
    }

    fn message(session: SessionId, id: uuid::Uuid, text: &str) -> CompanionRequest {
        CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "send_message".into(),
            params: json!({"session_id":session,"message_id":id,"text":text}),
        }
    }
    fn sent_texts(directory: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(directory.join("requests.jsonl"))
            .unwrap()
            .lines()
            .filter_map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                (value["method"] == "turn/start" || value["method"] == "turn/steer").then(|| {
                    value["params"]["input"][0]["text"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
            })
            .collect()
    }
    #[test]
    fn companion_messages_steer_the_active_turn_durably_and_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        let initial = message(session, uuid::Uuid::new_v4(), "wait");
        controller.handle_companion(&initial).unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().can_steer
                && c.workspace.companion_messages[0].status == CompanionMessageStatus::Sent
        });
        let first = message(session, uuid::Uuid::new_v4(), "hold-ack");
        let second = message(session, uuid::Uuid::new_v4(), "second");
        let removed = message(session, uuid::Uuid::new_v4(), "remove me");
        for request in [&first, &second, &removed] {
            assert_eq!(
                controller.handle_companion(request).unwrap()["status"],
                "queued"
            );
        }
        let id = first.params["message_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            controller
                .handle_companion(&message(session, id, "different text"))
                .is_err()
        );
        controller
            .handle_companion(&CompanionRequest {
                id: uuid::Uuid::new_v4(),
                method: "cancel_message".into(),
                params: json!({"session_id":session,"message_id":removed.params["message_id"]}),
            })
            .unwrap();
        controller.deliver_companion_messages().unwrap();
        wait_for(&mut controller, |_| sent_texts(directory.path()).len() == 2);
        let saved = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(
            saved.companion_messages[1].status,
            CompanionMessageStatus::Uncertain
        );
        assert_eq!(
            saved.companion_messages[2].status,
            CompanionMessageStatus::Queued
        );
        assert_eq!(
            controller.handle_companion(&first).unwrap()["status"],
            "uncertain"
        );
        let snapshot = controller
            .companion_snapshot(&json!({"session_id":session}))
            .unwrap();
        assert_eq!(
            snapshot["detail"]["queued_messages"][0]["status"],
            "sending"
        );
        assert!(
            controller
                .handle_companion(&CompanionRequest {
                    id: uuid::Uuid::new_v4(),
                    method: "cancel_message".into(),
                    params: json!({"session_id":session,"message_id":first.params["message_id"]}),
                })
                .is_err()
        );
        std::fs::write(directory.path().join("accept-follow-up"), "").unwrap();
        wait_for(&mut controller, |c| {
            c.workspace.companion_messages.iter().all(|m| {
                matches!(
                    m.status,
                    CompanionMessageStatus::Sent | CompanionMessageStatus::Cancelled
                )
            })
        });
        assert_eq!(
            controller.runtime.chat_state(session).unwrap().phase,
            ChatPhase::Working
        );
        assert_eq!(sent_texts(directory.path()), ["wait", "hold-ack", "second"]);
        assert_eq!(
            controller.handle_companion(&first).unwrap()["status"],
            "sent"
        );
        let requests = std::fs::read_to_string(directory.path().join("requests.jsonl")).unwrap();
        assert_eq!(
            requests
                .lines()
                .filter(|line| line.contains("turn/start"))
                .count(),
            1
        );
        assert_eq!(
            requests
                .lines()
                .filter(|line| line.contains("turn/steer"))
                .count(),
            2
        );
        controller
            .handle_companion(&message(session, uuid::Uuid::new_v4(), "finish-follow-ups"))
            .unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
    }

    #[test]
    fn rejected_native_follow_up_retries_once_the_turn_finishes() {
        for text in ["finish-race", "reject-steer"] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, session) = queue_fixture(directory.path());
            controller.send_message(session, "wait").unwrap();
            wait_for(&mut controller, |c| {
                c.runtime.chat_state(session).unwrap().can_steer
            });
            controller
                .handle_companion(&message(session, uuid::Uuid::new_v4(), text))
                .unwrap();
            wait_for(&mut controller, |_| sent_texts(directory.path()).len() >= 2);
            if text == "reject-steer" {
                wait_for(&mut controller, |c| {
                    c.companion_deliveries
                        .values()
                        .any(|d| matches!(d, CompanionDelivery::WaitUntilReady))
                });
                assert_eq!(
                    controller.runtime.chat_state(session).unwrap().phase,
                    ChatPhase::Working
                );
                for _ in 0..5 {
                    controller.deliver_companion_messages().unwrap();
                }
                assert_eq!(sent_texts(directory.path()).len(), 2);
                controller.runtime.interrupt(session).unwrap();
            }
            wait_for(&mut controller, |c| {
                c.workspace.companion_messages[0].status == CompanionMessageStatus::Sent
            });
            assert_eq!(sent_texts(directory.path()), ["wait", text, text]);
        }
    }

    #[test]
    fn lost_or_invalid_codex_acknowledgement_never_replays_a_follow_up() {
        for text in ["lose-reply", "wrong-ack"] {
            let directory = tempfile::tempdir().unwrap();
            let (mut controller, session) = queue_fixture(directory.path());
            controller.send_message(session, "wait").unwrap();
            wait_for(&mut controller, |c| {
                c.runtime.chat_state(session).unwrap().can_steer
            });
            let request = message(session, uuid::Uuid::new_v4(), text);
            controller.handle_companion(&request).unwrap();
            controller.deliver_companion_messages().unwrap();
            wait_for(&mut controller, |c| c.companion_deliveries.is_empty());
            assert_eq!(
                controller.workspace.companion_messages[0].status,
                CompanionMessageStatus::Uncertain
            );
            assert_eq!(
                controller.handle_companion(&request).unwrap()["status"],
                "uncertain"
            );
            for _ in 0..5 {
                controller.deliver_companion_messages().unwrap();
            }
            assert_eq!(sent_texts(directory.path()), ["wait", text]);
        }
    }

    #[test]
    fn companion_uncertain_delivery_blocks_replay_and_later_messages_until_dismissed() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        let first = message(
            session,
            uuid::Uuid::new_v4(),
            "possibly sent before a crash",
        );
        let second = message(session, uuid::Uuid::new_v4(), "later");
        controller.handle_companion(&first).unwrap();
        controller.handle_companion(&second).unwrap();
        controller
            .commit(|state| {
                state.companion_messages[0].status = CompanionMessageStatus::Uncertain;
                Ok(())
            })
            .unwrap();
        controller.workspace = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        controller.deliver_companion_messages().unwrap();
        assert!(sent_texts(directory.path()).is_empty());
        assert_eq!(
            controller.handle_companion(&first).unwrap()["status"],
            "uncertain"
        );
        controller
            .handle_companion(&CompanionRequest {
                id: uuid::Uuid::new_v4(),
                method: "cancel_message".into(),
                params: json!({"session_id":session,"message_id":first.params["message_id"]}),
            })
            .unwrap();
        wait_for(&mut controller, |c| {
            c.workspace.companion_messages[1].status == CompanionMessageStatus::Sent
                && c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        assert_eq!(sent_texts(directory.path()), ["later"]);
        controller.stop_session(session).unwrap();
        assert!(
            controller
                .handle_companion(&message(session, uuid::Uuid::new_v4(), "stopped"))
                .is_err()
        );
    }
    #[test]
    fn companion_queue_waits_for_questions_and_never_acknowledges_an_unsaved_message() {
        let directory = tempfile::tempdir().unwrap();
        let (mut controller, session) = queue_fixture(directory.path());
        controller.send_message(session, "ask").unwrap();
        wait_for(&mut controller, |c| {
            c.runtime.chat_state(session).unwrap().phase == ChatPhase::NeedsInput
        });
        let followup = message(session, uuid::Uuid::new_v4(), "after the answer");
        controller.handle_companion(&followup).unwrap();
        controller.deliver_companion_messages().unwrap();
        assert_eq!(sent_texts(directory.path()), ["ask"]);
        assert_eq!(
            controller.workspace.companion_messages[0].status,
            CompanionMessageStatus::Queued
        );
        let question = controller.runtime.chat_state(session).unwrap().requests[0].clone();
        assert!(!question.responding);
        controller
            .runtime
            .respond(
                session,
                question.id,
                json!({"answers":{"choice":{"answers":["A"]}}}),
            )
            .unwrap();
        wait_for(&mut controller, |c| {
            c.workspace.companion_messages[0].status == CompanionMessageStatus::Sent
                && c.runtime.chat_state(session).unwrap().phase == ChatPhase::Ready
        });
        assert_eq!(sent_texts(directory.path()), ["ask", "after the answer"]);
        assert!(
            controller
                .handle_companion(&message(session, uuid::Uuid::new_v4(), " "))
                .is_err()
        );
        assert!(
            controller
                .handle_companion(&message(
                    session,
                    uuid::Uuid::new_v4(),
                    &"x".repeat(16 * 1024 + 1)
                ))
                .is_err()
        );
        std::fs::remove_file(directory.path().join("workspace.json")).unwrap();
        std::fs::create_dir(directory.path().join("workspace.json")).unwrap();
        assert!(
            controller
                .handle_companion(&message(session, uuid::Uuid::new_v4(), "unsaved"))
                .is_err()
        );
        assert_eq!(controller.workspace.companion_messages.len(), 1);
        controller.deliver_companion_messages().unwrap();
        assert_eq!(sent_texts(directory.path()), ["ask", "after the answer"]);
    }

    #[test]
    fn phone_answers_are_persisted_and_cannot_overwrite_a_resolved_question() {
        use forkyard_core::{Provider, SessionRole, SessionStatus, Store, UserQuestion, Workspace};
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Test", directory.path().into(), "")
            .unwrap();
        let session = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        workspace.session_mut(session).unwrap().status = SessionStatus::Idle;
        let question = uuid::Uuid::new_v4();
        workspace.questions.push(UserQuestion {
            id: question,
            from_session: session,
            text: "Which UI?".into(),
            answer: None,
            delivered: false,
            dismissed: false,
            source: None,
            options: vec![],
        });
        let store = Store::new(directory.path().join("workspace.json"));
        let mut controller = TestController::new(store, workspace, directory.path()).unwrap();
        let snapshot = controller.companion_snapshot(&json!({})).unwrap();
        assert_eq!(snapshot["protocol_version"], 1);
        assert_eq!(snapshot["sessions"][0]["pending_count"], 1);
        let request = CompanionRequest {
            id: uuid::Uuid::new_v4(),
            method: "answer_question".into(),
            params: json!({"session_id":session,"question_id":question,"text":"SwiftUI"}),
        };
        assert!(controller.handle_companion(&request).is_ok());
        assert!(controller.handle_companion(&request).is_err());
        let saved = Store::new(directory.path().join("workspace.json"))
            .load()
            .unwrap();
        assert_eq!(saved.questions[0].answer.as_deref(), Some("SwiftUI"));
        assert!(!saved.questions[0].delivered);
        controller.workspace.session_mut(session).unwrap().status = SessionStatus::Archived;
        assert!(controller.handle_companion(&request).is_err());
    }
    #[test]
    fn native_requests_cannot_cross_connection_generations() {
        let request = ChatRequest {
            id: json!(1),
            method: "item/commandExecution/requestApproval".into(),
            params: json!({"command":"pwd","availableDecisions":["decline"]}),
            responding: false,
        };
        assert_ne!(
            request_key(uuid::Uuid::new_v4(), &request),
            request_key(uuid::Uuid::new_v4(), &request)
        );
        assert!(approval_response(&request, true).is_err());
        assert_eq!(
            approval_response(&request, false).unwrap(),
            json!({"decision":"decline"})
        );
    }
    #[test]
    fn streamed_messages_preserve_order_and_replace_final_text() {
        let id = uuid::Uuid::new_v4();
        let events = [
            ("a", "Hello", false),
            ("a", " world", true),
            ("b", "Reply", false),
            ("a", "Final", false),
        ]
        .into_iter()
        .enumerate()
        .map(|(n, (key, text, append))| AgentEvent {
            id: n.to_string(),
            session_id: id,
            raw: Value::Null,
            kind: AgentEventKind::Message {
                id: key.into(),
                role: forkyard_agents::MessageRole::Assistant,
                text: text.into(),
                append,
            },
        })
        .collect();
        let rows = messages(events);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["text"], "Final");
        assert_eq!(rows[1]["text"], "Reply");
    }
}
