//! What a project shows when none of its sessions is open: its todos, and the
//! commands saved to run in its sessions. Other project views can become tabs
//! beside them.
use crate::{app::panes, project::commands, shared::controller::Controller, todo};
use eframe::egui;
use forkyard_core::{ProjectId, SessionId, TodoOwner};

/// What the user asked for on a project's page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageAction {
    /// Start a new session in the project.
    NewSession,
    /// Show a terminal tab of one of the project's sessions.
    ShowTerminal(SessionId, uuid::Uuid),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Todos,
    Commands,
}

#[derive(Default)]
pub struct ProjectPage {
    tab: Tab,
    todos: todo::Lists,
    commands: commands::Commands,
}

impl ProjectPage {
    /// Show the Commands tab the next time a project's page is drawn.
    pub fn open_commands(&mut self) {
        self.tab = Tab::Commands;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        controller: &mut Controller,
        project: ProjectId,
    ) -> Option<PageAction> {
        let mut action = None;
        let owner = TodoOwner::Project(project);
        ui.push_id(("project_page", project), |ui| {
            // The same strip of tabs a session has, so the two read alike.
            panes::tab_strip(ui, |ui| {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = panes::TAB_GAP;
                    let todos = todo::tab_label(&controller.workspace, owner);
                    for (tab, key, label) in [
                        (Tab::Todos, "todos", todos.as_str()),
                        (Tab::Commands, "commands", "Commands"),
                    ] {
                        let (response, _) =
                            panes::session_tab(ui, key, label, self.tab == tab, false, false);
                        if response.clicked() {
                            self.tab = tab;
                        }
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("New session")
                        .on_hover_text("Start an agent in this project")
                        .clicked()
                    {
                        action = Some(PageAction::NewSession);
                    }
                });
            });
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(32, 20))
                .show(ui, |ui| match self.tab {
                    Tab::Todos => self.todos.ui(ui, controller, owner),
                    Tab::Commands => {
                        if let Some((session, terminal)) = self.commands.ui(ui, controller, project)
                        {
                            action = Some(PageAction::ShowTerminal(session, terminal));
                        }
                    }
                });
        });
        action
    }
}
