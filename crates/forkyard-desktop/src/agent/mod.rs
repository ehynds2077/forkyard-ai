mod chat;
pub mod questions;

use crate::{
    app::panes::{AgentTab, SessionPane, SessionView},
    shared::{
        controller::Controller,
        file_drop::{file_drag_position, is_image_path},
        theme,
    },
    terminal::TerminalView,
};
use alacritty_terminal::term::TermMode;
use chat::ChatView;
use eframe::egui::{self, RichText};
use forkyard_agents::{AgentEvent, AgentEventKind};
use forkyard_core::{SessionKind, SessionStatus};
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::terminal::ConsoleView;
use std::path::Path;

pub struct AgentView {
    chat: ChatView,
    terminal: TerminalView,
}

impl Default for AgentView {
    fn default() -> Self {
        Self {
            chat: ChatView::default(),
            terminal: TerminalView::agent(),
        }
    }
}

impl AgentView {
    fn image_drop(&mut self, ui: &egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        if !ui.is_enabled()
            || ui.is_sizing_pass()
            || !ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
        {
            return;
        }
        let Some(provider) = controller
            .workspace
            .session(pane.session)
            .ok()
            .filter(|session| session.kind == SessionKind::Agent)
            .map(|session| session.provider)
            .filter(|provider| forkyard_agents::adapter(*provider).attaches_pasted_images())
        else {
            return;
        };
        let agent = provider.label();
        let console = controller
            .runtime
            .consoles
            .get(&pane.session)
            .filter(|console| console.is_alive());
        if pane.agent_view == AgentTab::Chat
            && let Some(console) = console
        {
            // Keep the composer mode available even when Chat is showing the transcript.
            console.state();
        }
        let (hovering, dropped) = ui.input(|input| {
            (
                input
                    .raw
                    .hovered_files
                    .iter()
                    .any(|file| file.path.as_deref().is_some_and(is_image_path)),
                !input.raw.dropped_files.is_empty(),
            )
        });
        if !hovering && !dropped {
            return;
        }
        let target = ui.max_rect().intersect(ui.clip_rect()).shrink(2.0);
        if !file_drag_position(ui.ctx()).is_some_and(|pos| {
            target.contains(pos) && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
        }) {
            return;
        }
        if hovering {
            ui.painter().rect_stroke(
                target,
                8.0,
                egui::Stroke::new(2.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
        if !dropped {
            return;
        }
        let files = ui.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        let result = (|| -> anyhow::Result<()> {
            let console =
                console.ok_or_else(|| anyhow::anyhow!("Resume {agent} to attach images"))?;
            anyhow::ensure!(
                console
                    .state()
                    .lock()
                    .is_ok_and(|state| state.term.mode().contains(TermMode::BRACKETED_PASTE)),
                "Wait for the {agent} composer to open before attaching images"
            );
            let images = files
                .iter()
                .filter_map(|file| image_drop_url(file.path()))
                .collect::<Vec<_>>();
            anyhow::ensure!(
                !images.is_empty(),
                "Drop a PNG, JPEG, GIF, or WebP image file"
            );
            console.claim()?;
            for image in &images {
                // The composer recognizes one image path per paste. Leave the draft open for editing.
                console.paste(image.as_str(), false)?;
            }
            pane.agent_view = AgentTab::Terminal;
            self.terminal.focus_agent(pane.id, provider);
            if images.len() != files.len() {
                controller.notice = Some(
                    "Some files were skipped. Drop readable PNG, JPEG, GIF, or WebP images.".into(),
                );
            }
            Ok(())
        })();
        if let Err(error) = result {
            controller.notice = Some(format!("{error:#}"));
        }
    }
}

fn image_drop_url(path: &Path) -> Option<url::Url> {
    if !is_image_path(path) || !path.is_file() {
        return None;
    }
    // A file URL keeps spaces and terminal control characters out of the paste payload.
    url::Url::from_file_path(path).ok()
}

impl SessionView for AgentView {
    fn key(&self) -> &'static str {
        "agent"
    }
    fn title(&self) -> &'static str {
        "Agent"
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        if pane.agent_view == AgentTab::Terminal
            && (controller.runtime.chat_state(pane.session).is_none()
                || controller.runtime.consoles.contains_key(&pane.session))
        {
            self.terminal.toolbar(ui, controller, pane);
        }
    }
    fn menu(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        ui.menu_button("Agent view", |ui| {
            for (view, label, help) in [
                (
                    AgentTab::Terminal,
                    "Terminal",
                    "The agent’s interactive CLI",
                ),
                (AgentTab::Chat, "Chat", "Messages observed from this agent"),
            ] {
                if ui
                    .radio_value(&mut pane.agent_view, view, label)
                    .on_hover_text(help)
                    .clicked()
                {
                    ui.close();
                }
            }
        });
        if pane.agent_view == AgentTab::Terminal
            && (controller.runtime.chat_state(pane.session).is_none()
                || controller.runtime.consoles.contains_key(&pane.session))
        {
            self.terminal.menu(ui, controller, pane);
        } else if controller.runtime.is_running(pane.session) {
            if ui.button("Stop agent").clicked() {
                if let Err(error) = controller.stop_session(pane.session) {
                    controller.notice = Some(format!("{error:#}"));
                }
                ui.close();
            }
            ui.separator();
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        if let Some(question) = questions::pending_preview(controller, pane.session) {
            egui::Frame::new()
                .fill(theme::select())
                .inner_margin(10.0)
                .corner_radius(6)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.strong("Your agent has a question");
                    ui.add(egui::Label::new(question).truncate());
                    let count = questions::pending_count(&controller.workspace, pane.session)
                        + questions::native_count(controller, pane.session);
                    if ui.button(format!("Answer questions ({count})")).clicked() {
                        pane.view = "questions".into();
                    }
                });
            ui.add_space(6.0);
        }
        self.image_drop(ui, controller, pane);
        let native = controller.runtime.chat_state(pane.session).is_some();
        match pane.agent_view {
            AgentTab::Chat => self.chat.ui(ui, controller, pane),
            AgentTab::Terminal
                if native && !controller.runtime.consoles.contains_key(&pane.session) =>
            {
                if controller.runtime.is_running(pane.session) {
                    ui.spinner();
                    let agent = controller
                        .workspace
                        .session(pane.session)
                        .map_or("agent", |session| session.provider.label());
                    ui.label(format!("Connecting the {agent} terminal…"));
                } else {
                    agent_output(ui, controller, pane);
                }
            }
            AgentTab::Terminal => self.terminal.ui(ui, controller, pane),
        }
    }
}

#[derive(Default, Debug)]
struct CommandRecord {
    id: String,
    command: String,
    cwd: String,
    output: String,
    status: String,
    exit: Option<i64>,
}

fn commands(events: &[AgentEvent]) -> Vec<CommandRecord> {
    let mut commands: Vec<CommandRecord> = vec![];
    for event in events {
        match &event.kind {
            AgentEventKind::ToolStarted { id, input, .. }
                if input["type"] == "commandExecution" && !commands.iter().any(|c| &c.id == id) =>
            {
                commands.push(CommandRecord {
                    id: id.clone(),
                    command: input["command"].as_str().unwrap_or_default().into(),
                    cwd: input["cwd"].as_str().unwrap_or_default().into(),
                    output: input["aggregatedOutput"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    status: input["status"].as_str().unwrap_or("inProgress").into(),
                    ..Default::default()
                });
            }
            AgentEventKind::ToolOutput { id, output } => {
                if let Some(command) = commands.iter_mut().find(|c| &c.id == id) {
                    command.output.clone_from(output);
                }
            }
            AgentEventKind::ToolFinished { id, output, .. } => {
                if let Some(command) = commands.iter_mut().find(|c| &c.id == id) {
                    command.output = output["aggregatedOutput"]
                        .as_str()
                        .unwrap_or(&command.output)
                        .to_owned();
                    command.status = output["status"].as_str().unwrap_or("completed").into();
                    command.exit = output["exitCode"].as_i64();
                }
            }
            _ => {}
        }
    }
    commands
}

fn agent_output(ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
    let phase = controller.runtime.chat_state(pane.session).map(|s| s.phase);
    let working = matches!(phase, Some(ChatPhase::Working | ChatPhase::NeedsInput));
    let provisioning = controller
        .workspace
        .session(pane.session)
        .is_ok_and(|s| s.status == SessionStatus::Provisioning);
    ui.horizontal_wrapped(|ui| {
        ui.strong("Agent terminal");
        theme::badge(ui, "Output only", theme::subtle());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if working {
                if ui.button("Stop response").clicked()
                    && let Err(error) = controller.runtime.interrupt(pane.session)
                {
                    controller.notice = Some(format!("{error:#}"));
                }
            } else if !controller.runtime.is_running(pane.session)
                && !provisioning
                && ui.button("Connect agent").clicked()
                && let Err(error) = controller.start_session(pane.session)
            {
                controller.notice = Some(format!("{error:#}"));
            }
        });
    });
    ui.label(
        RichText::new("Commands run by the agent. Use the main Terminal tab for your own shell.")
            .small()
            .color(theme::subtle()),
    );
    if phase == Some(ChatPhase::NeedsInput) {
        ui.horizontal(|ui| {
            ui.colored_label(theme::wait(), "The agent needs your input.");
            if ui.button("Open Chat").clicked() {
                pane.agent_view = AgentTab::Chat;
            }
        });
    }
    let events = match controller.runtime.history(pane.session) {
        Ok(events) => events,
        Err(error) => {
            ui.colored_label(theme::wait(), format!("Read agent output: {error:#}"));
            return;
        }
    };
    if controller.runtime.history_is_loading(pane.session) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.weak("Loading agent output…");
        });
        return;
    }
    let commands = commands(&events);
    ui.add_space(10.0);
    egui::Frame::new()
        .fill(theme::inset())
        .corner_radius(6)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            egui::ScrollArea::vertical()
                .id_salt((pane.id, "agent_output"))
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if commands.is_empty() {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new(if provisioning {
                                "Preparing the workspace…"
                            } else {
                                "No commands yet"
                            })
                            .strong(),
                        );
                        ui.weak("When the agent runs a command, its output will appear here.");
                        if ui.button("Back to Chat").clicked() {
                            pane.agent_view = AgentTab::Chat;
                        }
                    }
                    for command in commands {
                        ui.push_id(&command.id, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("$ {}", command.command))
                                        .monospace()
                                        .color(theme::title()),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                            if !command.cwd.is_empty() {
                                ui.label(
                                    RichText::new(&command.cwd).small().color(theme::subtle()),
                                );
                            }
                            if !command.output.is_empty() {
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(terminal_text(&command.output))
                                            .monospace()
                                            .size(13.0),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                            }
                            let status = match command.status.as_str() {
                                "completed" => command
                                    .exit
                                    .map(|exit| format!("Exited with code {exit}"))
                                    .unwrap_or("Completed".into()),
                                "failed" => "Failed".into(),
                                "declined" => "Declined".into(),
                                _ if working => "Running…".into(),
                                _ => "Stopped".into(),
                            };
                            ui.label(RichText::new(status).small().color(theme::subtle()));
                            ui.add_space(12.0);
                            ui.separator();
                            ui.add_space(12.0);
                        });
                    }
                });
        });
}

fn terminal_text(output: &str) -> String {
    // Render terminal control sequences rather than exposing ANSI escapes in
    // selectable text. Scrollback retains output beyond the visible screen.
    if !output.contains(['\x1b', '\r']) {
        return output.to_owned();
    }
    let mut parser = vt100::Parser::new(
        std::num::NonZeroU16::new(100).unwrap(),
        std::num::NonZeroU16::new(250).unwrap(),
        10000,
    );
    parser.process(output.replace('\n', "\r\n").as_bytes());
    let screen = parser.screen_mut();
    let mut offset = screen.scrollback_len();
    let mut lines = vec![];
    while offset > 0 {
        screen.set_scrollback(offset);
        let count = offset.min(100);
        lines.extend(screen.rows(0, 250).take(count));
        offset -= count;
    }
    screen.set_scrollback(0);
    lines.push(screen.contents());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn image_drop_encodes_paths_and_skips_non_image_files() {
        let directory = tempfile::tempdir().unwrap();
        let image = directory.path().join("Screenshot #1.PNG");
        let text = directory.path().join("notes.txt");
        let folder = directory.path().join("folder.jpg");
        std::fs::write(
            &image,
            include_bytes!("../../../../assets/forkyard-icon.png"),
        )
        .unwrap();
        std::fs::write(&text, b"notes").unwrap();
        std::fs::create_dir(&folder).unwrap();

        let url = image_drop_url(&image).unwrap();
        assert!(url.as_str().ends_with("/Screenshot%20%231.PNG"));
        assert_eq!(url.to_file_path().unwrap(), image);
        assert!(image_drop_url(&text).is_none());
        assert!(image_drop_url(&folder).is_none());
        assert!(image_drop_url(&directory.path().join("missing.png")).is_none());
    }

    #[test]
    fn command_streams_are_grouped_and_final_output_is_authoritative() {
        let id = uuid::Uuid::new_v4();
        let events = [
            AgentEventKind::ToolStarted { id: "cmd".into(), name: "Run command".into(), input: json!({"type":"commandExecution","command":"printf hello","cwd":"/tmp","status":"inProgress"}) },
            AgentEventKind::ToolOutput { id: "cmd".into(), output: "hello".into() },
            AgentEventKind::ToolStarted { id: "read".into(), name: "Read".into(), input: json!({"path":"example"}) },
            AgentEventKind::ToolFinished { id: "cmd".into(), success: true, output: json!({"aggregatedOutput":"hello!","exitCode":0,"status":"completed"}) },
        ].into_iter().enumerate().map(|(i, kind)| AgentEvent { id: i.to_string(), session_id: id, kind, raw: serde_json::Value::Null }).collect::<Vec<_>>();
        let running = commands(&events[..2]);
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].output, "hello");
        assert_eq!(running[0].status, "inProgress");
        let finished = commands(&events);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].output, "hello!");
        assert_eq!(finished[0].exit, Some(0));
    }

    #[test]
    fn ansi_output_keeps_scrollback_and_plain_output_is_unchanged() {
        assert_eq!(terminal_text("plain\ntext"), "plain\ntext");
        let output = (0..250)
            .map(|i| format!("\x1b[32mline-{i}\x1b[0m\n"))
            .collect::<String>();
        let text = terminal_text(&output);
        assert!(text.contains("line-0\n"));
        assert!(text.contains("line-249"));
        assert!(!text.contains('\x1b'));
    }
}
