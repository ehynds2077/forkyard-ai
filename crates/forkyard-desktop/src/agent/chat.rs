use crate::{
    app::panes::{SessionPane, SessionView},
    session::activity,
    shared::{
        art::{self, Agent},
        controller::Controller,
        theme,
    },
};
use eframe::egui::{self, RichText};
use forkyard_agents::{AgentEvent, AgentEventKind, MessageRole};
use forkyard_core::{SessionKind, SessionStatus};
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::agent::ChatRequest;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub struct ChatView {
    drafts: HashMap<uuid::Uuid, String>,
}

enum Row {
    Message {
        id: String,
        role: MessageRole,
        text: String,
    },
    Notice(String),
}

struct ToolStep {
    id: String,
    name: String,
    input: Value,
    result: Option<(bool, Value)>,
    active: bool,
}

impl ToolStep {
    fn title(&self) -> &str {
        match self.input["type"].as_str() {
            Some("commandExecution") => "Running command",
            Some("fileChange") => "Editing files",
            Some("webSearch") => "Searching the web",
            Some("mcpToolCall" | "dynamicToolCall") => {
                self.input["tool"].as_str().unwrap_or(&self.name)
            }
            _ => &self.name,
        }
    }

    fn status(&self, working: bool) -> &str {
        match &self.result {
            Some((true, _)) => "Done",
            Some((false, _)) => "Failed",
            None if working && self.active => "Running",
            None => "Stopped",
        }
    }
}

#[derive(Default)]
struct Conversation {
    messages: Vec<Row>,
    tools: Vec<ToolStep>,
}

fn conversation(events: Vec<AgentEvent>) -> Conversation {
    let mut conversation = Conversation::default();
    let mut messages = HashMap::<String, usize>::new();
    let mut tools = HashMap::<String, usize>::new();
    for event in events {
        match event.kind {
            AgentEventKind::Message {
                id,
                role,
                text,
                append,
            } => {
                // Some hook providers omit message IDs. Keep those messages
                // distinct, just as the mobile conversation does.
                let id = if id.is_empty() { event.id } else { id };
                if let Some(&index) = messages.get(&id) {
                    if let Row::Message { text: current, .. } = &mut conversation.messages[index] {
                        if append {
                            current.push_str(&text);
                        } else {
                            *current = text;
                        }
                    }
                } else {
                    messages.insert(id.clone(), conversation.messages.len());
                    conversation.messages.push(Row::Message { id, role, text });
                }
            }
            AgentEventKind::ToolStarted { id, name, input } => {
                if !tools.contains_key(&id) {
                    tools.insert(id.clone(), conversation.tools.len());
                    conversation.tools.push(ToolStep {
                        id,
                        name,
                        input,
                        result: None,
                        active: true,
                    });
                }
            }
            AgentEventKind::ToolFinished {
                id,
                success,
                output,
            } => {
                if let Some(&index) = tools.get(&id) {
                    let step = &mut conversation.tools[index];
                    step.result = Some((success, output));
                    step.active = false;
                }
            }
            AgentEventKind::ToolOutput { id, output } => {
                if let Some(&index) = tools.get(&id) {
                    let input = &mut conversation.tools[index].input;
                    // Hook tools can have scalar or null input, unlike Codex items.
                    if !input.is_object() {
                        *input = serde_json::json!({"input": input.take()});
                    }
                    input["aggregatedOutput"] = Value::String(output);
                }
            }
            AgentEventKind::TurnStarted
            | AgentEventKind::TurnFinished { .. }
            | AgentEventKind::SessionStarted { .. } => {
                // An unfinished historical tool must never animate again when
                // another turn starts or the provider reconnects.
                for step in &mut conversation.tools {
                    step.active = false;
                }
            }
            AgentEventKind::Notice { message } | AgentEventKind::Error { message } => {
                conversation.messages.push(Row::Notice(message));
            }
            AgentEventKind::NeedsInput { .. } => {}
        }
    }
    conversation
}

fn activity_title(tools: &[ToolStep], working: bool) -> String {
    if working {
        let mut active = tools.iter().rev().filter(|step| step.active);
        if let Some(latest) = active.next() {
            let count = 1 + active.count();
            return if count > 1 {
                format!("{} · {count} active", latest.title())
            } else {
                latest.title().to_owned()
            };
        }
        "Working…".to_owned()
    } else {
        format!(
            "Activity · {} {}",
            tools.len(),
            if tools.len() == 1 { "step" } else { "steps" }
        )
    }
}

/// Keep tool traffic outside the transcript. The disclosure stays in place
/// above the composer, like the mobile activity view, and is closed by default.
fn activity_panel(
    ui: &mut egui::Ui,
    id: egui::Id,
    tools: &[ToolStep],
    working: bool,
    color: egui::Color32,
) {
    if !working && tools.is_empty() {
        return;
    }
    ui.scope(|ui| {
        ui.set_min_width(ui.available_width());
        let mut state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let expanded = state.is_open();
        // One line: what the agent is doing now, or how much it did.
        let ink = if working { color } else { theme::subtle() };
        let title = activity_title(tools, working);
        let (row, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &title));
        let response =
            response.on_hover_text("Expand activity to see commands, results, and file changes.");
        let mark = egui::pos2(row.left() + 7.5, row.center().y);
        if working {
            art::Icon::WORKING.spinning(ui, mark, 16.0, color);
        } else {
            ui.painter().circle_filled(mark, 3.0, theme::dim());
        }
        let more = ui.painter().text(
            row.right_center(),
            egui::Align2::RIGHT_CENTER,
            if expanded { "Hide" } else { "Details" },
            theme::font(13.0, theme::Weight::Regular),
            if response.hovered() {
                theme::title()
            } else {
                theme::subtle()
            },
        );
        let room = (more.left() - 12.0 - (row.left() + 22.0)).max(0.0);
        let mut job = egui::text::LayoutJob::single_section(
            title,
            egui::TextFormat::simple(theme::font(13.0, theme::Weight::Medium), ink),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            egui::pos2(row.left() + 22.0, row.center().y - galley.size().y / 2.0),
            galley,
            ink,
        );
        let clicked = response.clicked();
        if clicked {
            state.toggle(ui);
        }
        state.show_body_unindented(ui, |ui| {
            egui::Frame::new()
                .fill(theme::inset())
                .stroke(egui::Stroke::new(1.0, theme::edge()))
                .corner_radius(8)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt(id.with("steps"))
                        .max_height(200.0)
                        .show(ui, |ui| {
                            if tools.is_empty() {
                                ui.weak("Waiting for the next update from your agent.");
                            }
                            // Recent activity first; the complete tool history remains available.
                            for step in tools.iter().rev() {
                                let failed = matches!(step.result, Some((false, _)));
                                egui::CollapsingHeader::new(
                                    RichText::new(format!(
                                        "{} · {}",
                                        step.name,
                                        step.status(working)
                                    ))
                                    .size(12.0)
                                    .color(if failed {
                                        theme::wait()
                                    } else {
                                        theme::subtle()
                                    }),
                                )
                                .id_salt(&step.id)
                                .show(ui, |ui| {
                                    match &step.result {
                                        Some((_, output)) if output.get("type").is_some() => {
                                            tool_details(ui, output);
                                        }
                                        result => {
                                            tool_details(ui, &step.input);
                                            if let Some((_, output)) = result {
                                                tool_details(ui, output);
                                            }
                                        }
                                    }
                                });
                            }
                        });
                });
        });
        ui.add_space(8.0);
    });
}

/// What the user said, in a bubble against the right edge.
fn bubble(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    let room = (ui.available_width() * 0.82).max(160.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        egui::Frame::new()
            .fill(theme::chat())
            .corner_radius(egui::CornerRadius {
                nw: 13,
                ne: 13,
                sw: 13,
                se: 4,
            })
            .inner_margin(egui::Margin::symmetric(17, 13))
            .show(ui, |ui| {
                ui.set_max_width(room - 34.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), content);
            });
    });
}

/// The agent's figure, its name, and under them what it said.
fn reply(ui: &mut egui::Ui, agent: Agent, name: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let (tile, _) = ui.allocate_exact_size(egui::vec2(36.0, 32.0), egui::Sense::hover());
        agent.tile(ui, tile, 7.0, 1.175);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let (sender, _) = ui
                .allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::hover());
            ui.painter().text(
                sender.left_center(),
                egui::Align2::LEFT_CENTER,
                name,
                theme::font(14.0, theme::Weight::Semibold),
                theme::title(),
            );
            ui.add_space(9.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            content(ui);
        });
    });
}

fn transcript(ui: &mut egui::Ui, rows: &[Row], agent: Agent, provider: &str) {
    for (index, row) in rows.iter().enumerate() {
        let id = match row {
            Row::Message { id, .. } => egui::IdSalt::new(id),
            Row::Notice(_) => egui::IdSalt::new(("notice", index)),
        };
        ui.push_id(id, |ui| match row {
            Row::Message { role, text, .. } => {
                if *role == MessageRole::User {
                    bubble(ui, |ui| {
                        if let Some(replies) = question_replies(role, text) {
                            for (index, reply) in replies.iter().enumerate() {
                                if index > 0 {
                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(8.0);
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&reply.question).color(theme::subtle()),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&reply.answer)
                                            .font(theme::font(15.0, theme::Weight::Medium))
                                            .color(theme::title()),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                            }
                        } else {
                            message_text(ui, text, theme::title());
                        }
                    });
                } else {
                    reply(ui, agent, provider, |ui| {
                        message_text(ui, text, theme::body());
                    });
                }
                ui.add_space(36.0);
            }
            Row::Notice(text) => {
                ui.add(
                    egui::Label::new(RichText::new(text).size(13.0).color(theme::wait()))
                        .selectable(true)
                        .wrap(),
                );
                ui.add_space(16.0);
            }
        });
    }
}

/// The widest a conversation is drawn, however wide its pane.
const COLUMN: f32 = 776.0;

fn column(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    let width = (ui.available_width() - 24.0).clamp(120.0, COLUMN);
    let inset = ((ui.available_width() - width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(inset);
        ui.vertical(|ui| {
            ui.set_width(width);
            content(ui);
        });
    });
}

#[derive(serde::Deserialize)]
struct QuestionReply {
    question: String,
    answer: String,
}

fn question_replies(role: &MessageRole, text: &str) -> Option<Vec<QuestionReply>> {
    if *role != MessageRole::User {
        return None;
    }
    // Only format a complete reply envelope. Quoted examples, surrounding prose,
    // and malformed payloads must remain visible as ordinary messages.
    let payload = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    let replies: Vec<QuestionReply> = serde_json::from_str(payload).ok()?;
    (!replies.is_empty()
        && replies
            .iter()
            .all(|reply| !reply.question.trim().is_empty() && !reply.answer.trim().is_empty()))
    .then_some(replies)
}

fn message_text(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    for (part, chunk) in text.split("```").enumerate() {
        if part % 2 == 1 {
            let code = chunk
                .split_once('\n')
                .map(|(_, code)| code)
                .unwrap_or(chunk);
            egui::Frame::new()
                .fill(theme::inset())
                .stroke(egui::Stroke::new(1.0, theme::edge()))
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(code).font(theme::mono(12.0)))
                            .selectable(true)
                            .wrap(),
                    );
                });
        } else if !chunk.trim().is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(chunk.trim())
                        .size(15.0)
                        .line_height(Some(24.0))
                        .color(color),
                )
                .selectable(true)
                .wrap(),
            );
        }
    }
}

fn tool_details(ui: &mut egui::Ui, details: &Value) {
    let code = |ui: &mut egui::Ui, text: &str| {
        ui.add(
            egui::Label::new(RichText::new(text).monospace().size(12.0))
                .selectable(true)
                .wrap(),
        );
    };
    match details["type"].as_str() {
        Some("commandExecution") => {
            code(ui, details["command"].as_str().unwrap_or_default());
            if let Some(cwd) = details["cwd"].as_str() {
                ui.weak(cwd);
            }
            if let Some(output) = details["aggregatedOutput"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                ui.add_space(6.0);
                egui::Frame::new()
                    .fill(theme::inset())
                    .corner_radius(6)
                    .inner_margin(10.0)
                    .show(ui, |ui| code(ui, output));
            }
            if let Some(exit) = details["exitCode"].as_i64() {
                ui.weak(format!("Exit code {exit}"));
            }
        }
        Some("fileChange") => {
            for change in details["changes"].as_array().into_iter().flatten() {
                ui.label(change["path"].as_str().unwrap_or("File change"));
                if let Some(diff) = change["diff"].as_str() {
                    code(ui, diff);
                }
            }
        }
        Some("mcpToolCall") => {
            ui.label(format!(
                "{} / {}",
                details["server"].as_str().unwrap_or("Tool"),
                details["tool"].as_str().unwrap_or_default()
            ));
            for field in ["arguments", "result", "error"] {
                if let Some(value) = details.get(field).filter(|v| !v.is_null()) {
                    code(ui, &serde_json::to_string_pretty(value).unwrap_or_default());
                }
            }
        }
        _ => code(
            ui,
            &serde_json::to_string_pretty(details).unwrap_or_default(),
        ),
    }
}

impl SessionView for ChatView {
    fn key(&self) -> &'static str {
        "chat"
    }
    fn title(&self) -> &'static str {
        "Chat"
    }
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let Ok(session) = controller.workspace.session(pane.session).cloned() else {
            return;
        };
        if session.kind == SessionKind::Terminal {
            ui.weak("Use Terminal to work in this shell.");
            return;
        }
        let live = controller.runtime.is_running(pane.session);
        let chat = controller.runtime.chat_state(pane.session);
        let phase = chat.as_ref().map(|c| c.phase);
        let native = chat.is_some();
        let ready = if native {
            phase == Some(ChatPhase::Ready)
        } else {
            live && session.status == SessionStatus::Idle
        };
        let working = matches!(phase, Some(ChatPhase::Working | ChatPhase::NeedsInput));
        let starting = phase == Some(ChatPhase::Starting)
            || session.status == SessionStatus::Provisioning
            || controller.is_reconnecting(pane.session);
        let activity = activity::for_session(controller, &session);
        let agent = Agent::of(session.id);
        if let Some(error) = &session.last_error {
            egui::CollapsingHeader::new(
                RichText::new("Something went wrong · Show details").color(theme::wait()),
            )
            .show(ui, |ui| {
                ui.add(egui::Label::new(error).selectable(true).wrap());
            });
        }
        let history = match controller.runtime.history(pane.session) {
            Ok(history) => history,
            Err(error) => {
                ui.colored_label(theme::wait(), format!("Read messages: {error:#}"));
                return;
            }
        };
        if controller.runtime.history_is_loading(pane.session) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Loading conversation…");
            });
            return;
        }
        let conversation = conversation(history);
        egui::Panel::bottom((pane.id, "composer"))
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 10)))
            .show(ui, |ui| {
                column(ui, |ui| {
                    if let Some(chat) = &chat {
                        egui::ScrollArea::vertical().id_salt((pane.id, "requests")).max_height(260.0).show(ui, |ui| {
                            for request in &chat.requests {
                                if request.method != "item/tool/requestUserInput" { self.request(ui, controller, pane, request); }
                            }
                        });
                    }
                    if !native {
                        ui.horizontal_wrapped(|ui| {
                            ui.weak("Chat follows the agent through hooks. Use Terminal for its full interface and approvals.");
                            if ui.button("Open agent terminal").clicked() { pane.agent_view = crate::app::panes::AgentTab::Terminal; }
                        });
                    }
                    activity_panel(ui, ui.make_persistent_id((pane.id, pane.session, "activity")),
                        &conversation.tools, activity.working, activity.group.color());
                    let draft = self.drafts.entry(pane.session).or_default();
                    egui::Frame::new()
                        .fill(theme::surface())
                        .stroke(egui::Stroke::new(1.0, theme::edge()))
                        .corner_radius(12)
                        .inner_margin(egui::Margin::symmetric(17, 15))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 10.0;
                            let hint = if starting {
                                "Your conversation is connecting…"
                            } else {
                                "Message the agent…"
                            };
                            let edit = ui.add(
                                egui::TextEdit::multiline(draft)
                                    .id(ui.make_persistent_id((pane.id, "chat_draft")))
                                    .frame(egui::Frame::NONE)
                                    .desired_rows(2)
                                    .font(theme::font(15.0, theme::Weight::Regular))
                                    .text_color(theme::title())
                                    .return_key(egui::KeyboardShortcut::new(
                                        egui::Modifiers::SHIFT,
                                        egui::Key::Enter,
                                    ))
                                    .hint_text(RichText::new(hint).size(15.0).color(theme::dim()))
                                    .desired_width(f32::INFINITY),
                            );
                            let enter = edit.has_focus() && ui.input_mut(theme::submit_key);
                            ui.horizontal(|ui| {
                                ui.set_height(34.0);
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (tile, _) = ui.allocate_exact_size(
                                    egui::vec2(28.0, 24.0),
                                    egui::Sense::hover(),
                                );
                                agent.tile(ui, tile, 5.0, 0.825);
                                ui.label(
                                    RichText::new(session.provider.label())
                                        .font(theme::font(13.0, theme::Weight::Medium))
                                        .color(theme::body()),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if working {
                                            if composer_button(ui, Send::Stop, true)
                                                .on_hover_text("Stop response")
                                                .clicked()
                                                && let Err(error) =
                                                    controller.runtime.interrupt(pane.session)
                                            {
                                                controller.notice = Some(format!("{error:#}"));
                                            }
                                        } else if !live && !starting {
                                            if ui.add(theme::primary("Connect agent")).clicked() {
                                                match controller.start_session(pane.session) {
                                                    Ok(()) if !native => {
                                                        pane.agent_view =
                                                            crate::app::panes::AgentTab::Terminal
                                                    }
                                                    Ok(()) => {}
                                                    Err(error) => {
                                                        controller.notice =
                                                            Some(format!("{error:#}"))
                                                    }
                                                }
                                            }
                                        } else {
                                            let can_send = ready && !draft.trim().is_empty();
                                            let clicked = composer_button(ui, Send::Send, can_send)
                                                .on_hover_text(
                                                    "Send · Enter. Shift + Enter for a new line",
                                                )
                                                .clicked();
                                            if can_send && (clicked || enter) {
                                                match controller
                                                    .send_message(pane.session, draft.trim())
                                                {
                                                    Ok(()) => {
                                                        draft.clear();
                                                        edit.request_focus();
                                                    }
                                                    Err(error) => {
                                                        controller.notice =
                                                            Some(format!("{error:#}"))
                                                    }
                                                }
                                            }
                                        }
                                    },
                                );
                            });
                        });
                });
            });
        egui::ScrollArea::vertical()
            .id_salt((pane.id, "messages"))
            // The bar belongs at the edge of the pane, not of the column.
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                column(ui, |ui| {
                    ui.add_space(30.0);
                    if conversation.messages.is_empty() {
                        if !session.prompt.trim().is_empty() {
                            bubble(ui, |ui| message_text(ui, &session.prompt, theme::title()));
                            ui.add_space(36.0);
                        }
                        let opening = format!(
                            "Starting {} and opening your conversation…",
                            session.provider.label()
                        );
                        ui.label(
                            RichText::new(if session.status == SessionStatus::Provisioning {
                                "Preparing your worktree…"
                            } else if starting {
                                opening.as_str()
                            } else if activity.working {
                                "Your agent is working…"
                            } else if native {
                                "Connect to continue this conversation."
                            } else {
                                "Open Agent → Terminal to continue with this provider."
                            })
                            .size(13.0)
                            .color(theme::subtle()),
                        );
                    }
                    transcript(ui, &conversation.messages, agent, session.provider.label());
                });
            });
    }
}

/// What the round button at the foot of the composer does.
#[derive(Clone, Copy, PartialEq)]
enum Send {
    Send,
    Stop,
}

fn composer_button(ui: &mut egui::Ui, kind: Send, enabled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(34.0, 34.0),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let name = if kind == Send::Send {
        "Send"
    } else {
        "Stop response"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let (fill, ink) = match kind {
        _ if !enabled => (theme::raised(), theme::faint()),
        Send::Send if response.hovered() => (
            theme::yellow().lerp_to_gamma(egui::Color32::WHITE, 0.22),
            theme::ink(),
        ),
        Send::Send => (theme::yellow(), theme::ink()),
        Send::Stop if response.hovered() => (theme::hover(), theme::title()),
        Send::Stop => (theme::raised(), theme::title()),
    };
    ui.painter().rect_filled(rect, 7, fill);
    match kind {
        Send::Send => art::Icon::SEND.paint(ui, rect.center(), 17.0, ink),
        Send::Stop => {
            ui.painter().rect_filled(
                egui::Rect::from_center_size(rect.center(), egui::vec2(10.0, 10.0)),
                2,
                ink,
            );
        }
    }
    response
}

impl ChatView {
    fn request(
        &mut self,
        ui: &mut egui::Ui,
        controller: &mut Controller,
        pane: &SessionPane,
        request: &ChatRequest,
    ) {
        let mut response = None;
        ui.push_id(request.id.to_string(), |ui| {
            egui::Frame::new().fill(theme::surface()).stroke(egui::Stroke::new(1.0, theme::wait()))
                .corner_radius(10).inner_margin(14.0).show(ui, |ui| {
                        ui.strong(match request.method.as_str() {
                            "item/commandExecution/requestApproval" => "Allow this command?",
                            "item/fileChange/requestApproval" => "Allow these file changes?",
                            _ => "Allow additional access for this turn?",
                        });
                        if let Some(reason) = request.params["reason"].as_str() { ui.label(reason); }
                        if let Some(command) = request.params["command"].as_str() { ui.add(egui::Label::new(RichText::new(command).monospace()).selectable(true).wrap()); }
                        if let Some(cwd) = request.params["cwd"].as_str() { ui.weak(cwd); }
                        // Include the complete requested scope before consent. No
                        // persistent/session-wide grants are offered by this UI.
                        egui::CollapsingHeader::new("Request details").default_open(request.method != "item/commandExecution/requestApproval").show(ui, |ui| {
                            ui.add(egui::Label::new(serde_json::to_string_pretty(&request.params).unwrap_or_default()).selectable(true).wrap());
                        });
                        ui.horizontal(|ui| {
                            for (label, allow) in [("Allow once", true), ("Decline", false)] {
                                let available = request.params["availableDecisions"].as_array();
                                let enabled = available.is_none_or(|choices| choices.iter().any(|v| v == if allow { "accept" } else { "decline" }));
                                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                                    response = Some(if request.method == "item/permissions/requestApproval" {
                                        serde_json::json!({"permissions":if allow { request.params["permissions"].clone() } else { serde_json::json!({}) },"scope":"turn"})
                                    } else { serde_json::json!({"decision":if allow {"accept"} else {"decline"}}) });
                                }
                            }
                        });
                });
        });
        if let Some(response) = response
            && let Err(error) =
                controller
                    .runtime
                    .respond(pane.session, request.id.clone(), response)
        {
            controller.notice = Some(format!("{error:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: AgentEventKind) -> AgentEvent {
        AgentEvent {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: uuid::Uuid::nil(),
            kind,
            raw: Value::Null,
        }
    }

    fn message(id: &str, role: MessageRole, text: &str, append: bool) -> AgentEvent {
        event(AgentEventKind::Message {
            id: id.into(),
            role,
            text: text.into(),
            append,
        })
    }

    fn tool(id: &str) -> AgentEvent {
        event(AgentEventKind::ToolStarted {
            id: id.into(),
            name: format!("Run command {id}"),
            input: json!({"type":"commandExecution", "command":format!("cargo test {id}")}),
        })
    }

    #[test]
    fn conversation_keeps_messages_and_notices_without_tool_rows() {
        let conversation = conversation(vec![
            message("user", MessageRole::User, "Check the app", false),
            tool("check"),
            message("reply", MessageRole::Assistant, "Checking", true),
            event(AgentEventKind::Notice {
                message: "Reconnected".into(),
            }),
            message("reply", MessageRole::Assistant, " now", true),
            message("reply", MessageRole::Assistant, "Checks passed.", false),
            event(AgentEventKind::Error {
                message: "Delivery failed".into(),
            }),
        ]);
        assert_eq!(conversation.tools.len(), 1);
        assert_eq!(conversation.messages.len(), 4);
        assert!(
            matches!(&conversation.messages[0], Row::Message { text, role: MessageRole::User, .. } if text == "Check the app")
        );
        assert!(
            matches!(&conversation.messages[1], Row::Message { text, role: MessageRole::Assistant, .. } if text == "Checks passed.")
        );
        assert!(matches!(&conversation.messages[2], Row::Notice(text) if text == "Reconnected"));
        assert!(
            matches!(&conversation.messages[3], Row::Notice(text) if text == "Delivery failed")
        );
    }

    #[test]
    fn messages_without_provider_ids_remain_distinct() {
        let conversation = conversation(vec![
            message("", MessageRole::User, "First", false),
            message("", MessageRole::Assistant, "Second", false),
        ]);
        assert_eq!(conversation.messages.len(), 2);
    }

    #[test]
    fn activity_preserves_parallel_tools_output_and_failures() {
        let conversation = conversation(vec![
            tool("one"),
            tool("two"),
            tool("two"),
            event(AgentEventKind::ToolOutput {
                id: "one".into(),
                output: "Compiling…".into(),
            }),
            event(AgentEventKind::ToolFinished {
                id: "two".into(),
                success: false,
                output: json!("Test failed"),
            }),
        ]);
        assert_eq!(conversation.tools.len(), 2);
        assert_eq!(
            conversation.tools[0].input["aggregatedOutput"],
            "Compiling…"
        );
        assert_eq!(conversation.tools[0].status(true), "Running");
        assert_eq!(conversation.tools[1].status(true), "Failed");
        assert_eq!(activity_title(&conversation.tools, true), "Running command");
        assert_eq!(conversation.tools[0].status(false), "Stopped");
        assert_eq!(
            conversation.tools[1].result.as_ref().unwrap().1,
            "Test failed"
        );
        let parallel = conversation_for_parallel_tools();
        assert_eq!(
            activity_title(&parallel.tools, true),
            "Running command · 2 active"
        );
    }

    fn conversation_for_parallel_tools() -> Conversation {
        conversation(vec![tool("one"), tool("two")])
    }

    #[test]
    fn old_unfinished_tools_do_not_restart_with_a_new_turn_or_connection() {
        for boundary in [
            AgentEventKind::TurnFinished { summary: None },
            AgentEventKind::TurnStarted,
            AgentEventKind::SessionStarted {
                provider_session_id: "new".into(),
                transcript: None,
            },
        ] {
            let conversation = conversation(vec![tool("old"), event(boundary), tool("new")]);
            assert_eq!(conversation.tools[0].status(true), "Stopped");
            assert_eq!(conversation.tools[1].status(true), "Running");
            assert_eq!(activity_title(&conversation.tools, true), "Running command");
        }
        let finished = conversation(vec![
            tool("old"),
            event(AgentEventKind::TurnFinished { summary: None }),
        ]);
        assert_eq!(activity_title(&finished.tools, true), "Working…");
    }

    #[test]
    fn hook_tools_with_null_input_can_stream_output() {
        let conversation = conversation(vec![
            event(AgentEventKind::ToolStarted {
                id: "hook".into(),
                name: "Shell".into(),
                input: Value::Null,
            }),
            event(AgentEventKind::ToolOutput {
                id: "hook".into(),
                output: "Latest output".into(),
            }),
        ]);
        assert_eq!(
            conversation.tools[0].input["aggregatedOutput"],
            "Latest output"
        );
    }

    fn draw(
        ctx: &egui::Context,
        conversation: &Conversation,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::bottom("composer").show(ui, |ui| {
                    column(ui, |ui| {
                        activity_panel(
                            ui,
                            egui::Id::unique("activity"),
                            &conversation.tools,
                            true,
                            theme::wait(),
                        );
                        ui.label("Message composer");
                    });
                });
                egui::ScrollArea::vertical().show(ui, |ui| {
                    column(ui, |ui| {
                        transcript(ui, &conversation.messages, Agent::Headphones, "Codex")
                    });
                });
            },
        );
        output.textures_delta.clear();
        output
    }

    fn texts(output: &egui::FullOutput) -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    fn reply_envelope(payload: &str) -> String {
        format!(
            "<send_user_message_question_reply>\n{payload}\n</send_user_message_question_reply>"
        )
    }

    #[test]
    fn question_replies_render_questions_and_answers_without_protocol_metadata() {
        let payload = json!([
            {
                "answer": "Agent terminal",
                "question": "Where do you notice the typing delay in Forkyard?",
                "questionItemId": "[\"request_user_input_async\",\"call_a004d8b04b4c45bf96aab61eba2268c7\",0]"
            },
            {
                "answer": "After typing \"hello\".\nIt’s delayed by a second.",
                "question": "When does it happen?",
                "questionItemId": "second-question"
            }
        ]);
        let text = format!(" \n{}\n ", reply_envelope(&payload.to_string()));
        let conversation = conversation(vec![message("reply", MessageRole::User, &text, false)]);
        for width in [420.0, 1000.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut output = draw(&ctx, &conversation, width, vec![]);
            for _ in 0..2 {
                output = draw(&ctx, &conversation, width, vec![]);
            }
            let labels = texts(&output);
            for reply in payload.as_array().unwrap() {
                for field in ["question", "answer"] {
                    assert!(
                        labels
                            .iter()
                            .any(|label| label == reply[field].as_str().unwrap())
                    );
                }
            }
            assert!(!labels.iter().any(|label| {
                label.contains("send_user_message_question_reply")
                    || label.contains("questionItemId")
                    || label.contains("request_user_input_async")
                    || label.contains("second-question")
            }));
        }
        // Formatting is presentation-only; the original event text is retained.
        assert!(
            matches!(&conversation.messages[0], Row::Message { text: original, .. } if original == &text)
        );
    }

    #[test]
    fn question_replies_leave_other_messages_and_invalid_payloads_untouched() {
        let valid = reply_envelope(r#"[{"question":"Where?","answer":"Terminal"}]"#);
        assert!(question_replies(&MessageRole::User, &valid).is_some());
        assert!(question_replies(&MessageRole::Assistant, &valid).is_none());
        for text in [
            "An ordinary reply".to_owned(),
            format!("Please format this: {valid}"),
            format!("{valid}\nAdditional context"),
            format!("```xml\n{valid}\n```"),
            "<send_user_message_question_reply>[".to_owned(),
            reply_envelope("not JSON"),
            reply_envelope("[]"),
            reply_envelope(r#"{"question":"Where?","answer":"Terminal"}"#),
            reply_envelope(r#"[{"question":"Where?"}]"#),
            reply_envelope(r#"[{"question":"Where?","answer":42}]"#),
            reply_envelope(r#"[{"question":"Where?","answer":" "}]"#),
            reply_envelope(r#"[{"question":" ","answer":"Terminal"}]"#),
            reply_envelope(
                r#"[{"question":"Where?","answer":"Terminal"},{"answer":"Incomplete"}]"#,
            ),
        ] {
            assert!(
                question_replies(&MessageRole::User, &text).is_none(),
                "{text}"
            );
        }
    }

    fn click_text(
        ctx: &egui::Context,
        conversation: &Conversation,
        width: f32,
        output: &egui::FullOutput,
        label: &str,
    ) -> egui::FullOutput {
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing label {label:?} in {:?}", texts(output)));
        for pressed in [true, false] {
            draw(
                ctx,
                conversation,
                width,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        draw(ctx, conversation, width, vec![])
    }

    #[test]
    fn tool_heavy_chat_is_quiet_until_activity_is_expanded() {
        let mut events = vec![message("user", MessageRole::User, "Check the app", false)];
        for i in 0..50 {
            events.push(tool(&i.to_string()));
        }
        events.push(message(
            "reply",
            MessageRole::Assistant,
            "I’m checking the changes.",
            false,
        ));
        events.push(event(AgentEventKind::Notice {
            message: "Reconnected".into(),
        }));
        let conversation = conversation(events);
        for width in [420.0, 1000.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            ctx.global_style_mut(|style| style.animation_time = 0.0);
            let mut output = draw(&ctx, &conversation, width, vec![]);
            for _ in 0..2 {
                output = draw(&ctx, &conversation, width, vec![]);
            }
            let labels = texts(&output);
            assert!(labels.iter().any(|s| s == "Check the app"));
            assert!(labels.iter().any(|s| s == "I’m checking the changes."));
            assert!(labels.iter().any(|s| s == "Reconnected"));
            assert!(labels.iter().any(|s| s == "Running command · 50 active"));
            assert!(
                !labels
                    .iter()
                    .any(|s| s.starts_with("Run command ") || s.starts_with("cargo test"))
            );
            output = click_text(
                &ctx,
                &conversation,
                width,
                &output,
                "Running command · 50 active",
            );
            assert!(
                texts(&output)
                    .iter()
                    .any(|s| s == "Run command 49 · Running")
            );
            output = click_text(
                &ctx,
                &conversation,
                width,
                &output,
                "Run command 49 · Running",
            );
            assert!(texts(&output).iter().any(|s| s == "cargo test 49"));
            output = click_text(
                &ctx,
                &conversation,
                width,
                &output,
                "Running command · 50 active",
            );
            assert!(!texts(&output).iter().any(|s| s.starts_with("Run command ")));
        }
    }
}
