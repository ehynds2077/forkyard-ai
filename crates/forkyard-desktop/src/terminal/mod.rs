mod glyphs;
mod widget;

use crate::{
    app::panes::{SessionPane, SessionView},
    shared::{controller::Controller, theme},
};
use eframe::egui;
use forkyard_core::{Provider, SessionId, SessionKind, SessionStatus};
use std::collections::HashMap;
use widget::TerminalWidget;

#[derive(Default)]
pub struct TerminalView {
    agent: bool,
    owners: HashMap<SessionId, uuid::Uuid>,
    widgets: HashMap<uuid::Uuid, TerminalWidget>,
    widget_ids: HashMap<(uuid::Uuid, uuid::Uuid), uuid::Uuid>,
}

impl TerminalView {
    pub fn agent() -> Self {
        Self {
            agent: true,
            ..Default::default()
        }
    }

    pub fn focus_agent(&mut self, pane: uuid::Uuid, provider: Provider) {
        self.widget(pane, provider).request_focus();
    }

    fn widget_id(&mut self, pane: uuid::Uuid, terminal: uuid::Uuid) -> uuid::Uuid {
        if self.agent {
            pane
        } else {
            *self
                .widget_ids
                .entry((pane, terminal))
                .or_insert_with(uuid::Uuid::new_v4)
        }
    }

    fn widget(&mut self, pane: uuid::Uuid, provider: Provider) -> &mut TerminalWidget {
        self.widgets.entry(pane).or_insert_with(|| {
            if self.agent {
                TerminalWidget::with_size_offset(
                    forkyard_agents::adapter(provider).terminal_size_offset(),
                )
            } else {
                TerminalWidget::default()
            }
        })
    }
}

impl SessionView for TerminalView {
    fn key(&self) -> &'static str {
        "terminal"
    }
    fn title(&self) -> &'static str {
        "Terminal"
    }
    fn toolbar(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let Ok(session) = controller.workspace.session(pane.session).cloned() else {
            return;
        };
        let companion =
            !self.agent && (session.kind == SessionKind::Agent || pane.terminal.is_some());
        let terminal = if self.agent {
            pane.session
        } else {
            pane.terminal_id()
        };
        let widget_id = self.widget_id(pane.id, terminal);
        let running = if companion {
            controller
                .runtime
                .shells
                .get(&terminal)
                .is_some_and(forkyard_protocol::client::RemoteConsole::is_alive)
        } else {
            controller.runtime.is_running(pane.session)
        };
        if running {
            return;
        }
        if self.agent && controller.is_reconnecting(pane.session) {
            ui.weak("Reconnecting…");
        } else if ui
            .add_enabled(
                session.status != SessionStatus::Provisioning,
                egui::Button::new(if self.agent {
                    "Resume"
                } else {
                    "Start terminal"
                }),
            )
            .clicked()
        {
            let result = if companion {
                if let Some(terminal) = pane.terminal {
                    controller.start_terminal(pane.session, terminal)
                } else {
                    controller.open_shell(pane.session)
                }
            } else {
                controller.start_session(pane.session)
            };
            match result {
                Ok(()) => self.widget(widget_id, session.provider).request_focus(),
                Err(error) => controller.notice = Some(format!("{error:#}")),
            }
        }
    }
    fn menu(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let Ok(session) = controller.workspace.session(pane.session).cloned() else {
            return;
        };
        let companion =
            !self.agent && (session.kind == SessionKind::Agent || pane.terminal.is_some());
        let terminal = if self.agent {
            pane.session
        } else {
            pane.terminal_id()
        };
        let widget_id = self.widget_id(pane.id, terminal);
        let running = if companion {
            controller
                .runtime
                .shells
                .get(&terminal)
                .is_some_and(forkyard_protocol::client::RemoteConsole::is_alive)
        } else {
            controller.runtime.is_running(pane.session)
        };
        if running
            && ui
                .button(if self.agent {
                    "Stop agent"
                } else {
                    "Stop terminal"
                })
                .clicked()
        {
            let result = if companion {
                controller.runtime.stop_shell(terminal)
            } else {
                controller.stop_session(pane.session)
            };
            if let Err(error) = result {
                controller.notice = Some(format!("{error:#}"));
            }
            ui.close();
        }
        ui.menu_button("Terminal", |ui| {
            self.widget(widget_id, session.provider).menu(ui, running);
        })
        .response
        .on_hover_text(if self.agent {
            format!("{} agent terminal controls", session.provider.label())
        } else {
            "Your shell’s clipboard, keyboard, and text size controls".into()
        });
    }
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        let Ok(session) = controller.workspace.session(pane.session).cloned() else {
            return;
        };
        let companion =
            !self.agent && (session.kind == SessionKind::Agent || pane.terminal.is_some());
        let terminal = if self.agent {
            pane.session
        } else {
            pane.terminal_id()
        };
        let widget_id = self.widget_id(pane.id, terminal);
        let provisioning = session.status == SessionStatus::Provisioning;
        let console = if companion {
            controller.runtime.shells.get_mut(&terminal)
        } else {
            controller.runtime.consoles.get_mut(&terminal)
        };
        let Some(console) = console else {
            // A terminal runs to the edge of its pane. What stands in for one does not.
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(32, 0))
                .show(ui, |ui| {
                    ui.add_space(28.0);
                    theme::feature_icon(ui, theme::FeatureIcon::Terminal);
                    if self.agent && controller.is_reconnecting(pane.session) {
                        ui.heading("Reconnecting your agent");
                        ui.weak("Restoring the saved conversation.");
                    } else if provisioning {
                        ui.heading("Preparing your workspace");
                        ui.weak("The terminal will be available when the worktree is ready.");
                    } else if self.agent && session.imported.is_some() {
                        ui.heading(format!(
                            "Your {} conversation is ready",
                            session.provider.label()
                        ));
                        ui.label("Exit it in any other terminal, then use Resume above to continue here.");
                        ui.weak(
                            "Forkyard will resume the saved conversation in its original working folder.",
                        );
                    } else {
                        ui.heading(if self.agent {
                            "The agent is disconnected"
                        } else {
                            "Start your terminal"
                        });
                        ui.weak(if self.agent {
                            "Use Resume above to return to this agent’s terminal."
                        } else {
                            "Start a shell to run your own commands in this folder."
                        });
                    }
                });
            return;
        };
        if console.controlled_elsewhere() {
            ui.horizontal(|ui| {
                ui.weak("Another viewer controls this terminal.");
                if ui.button("Take control").clicked()
                    && let Err(error) = console.claim()
                {
                    report_terminal_error(&mut controller.notice, error);
                }
            });
        }
        let owner = self.owners.entry(terminal).or_insert(widget_id);
        if *owner != widget_id
            && self
                .widgets
                .get(owner)
                .is_none_or(|widget| !widget.recently_visible(ui.ctx().cumulative_frame_nr()))
        {
            *owner = widget_id;
        }
        let owns_size = *owner == widget_id;
        let widget = self.widget(widget_id, session.provider);
        match widget.show(ui, console, widget_id, owns_size) {
            Ok(true) => {
                self.owners.insert(terminal, widget_id);
            }
            Ok(false) => {}
            Err(error) => report_terminal_error(&mut controller.notice, error),
        }
    }
}

fn report_terminal_error(notice: &mut Option<String>, error: anyhow::Error) {
    // The sidebar reflects the live connection state and disappears on recovery.
    // Keep actual delivery failures (including discarded input) visible.
    // The input worker already published this incident to the terminal toast.
    if !error.is::<forkyard_protocol::client::BackendDisconnected>()
        && !error.is::<forkyard_protocol::client::TerminalInputNotice>()
    {
        *notice = Some(format!("Terminal: {error:#}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnect_does_not_create_or_replace_a_persistent_notice() {
        let mut notice = None;
        report_terminal_error(
            &mut notice,
            anyhow::Error::new(forkyard_protocol::client::BackendDisconnected)
                .context("Resize terminal"),
        );
        assert!(notice.is_none());

        report_terminal_error(&mut notice, anyhow::anyhow!("Pending input was discarded"));
        assert_eq!(
            notice.as_deref(),
            Some("Terminal: Pending input was discarded")
        );
        report_terminal_error(
            &mut notice,
            forkyard_protocol::client::BackendDisconnected.into(),
        );
        assert_eq!(
            notice.as_deref(),
            Some("Terminal: Pending input was discarded")
        );
    }
}
