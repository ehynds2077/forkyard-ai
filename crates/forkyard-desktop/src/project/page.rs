//! A project's todos, saved commands and merge queue.
use crate::{
    app::panes,
    project::{commands, merge_queue},
    shared::controller::Controller,
    todo,
};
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
pub(crate) enum Tab {
    #[default]
    Todos,
    Commands,
    MergeQueue,
}

#[derive(Default)]
pub struct ProjectPage {
    pub(crate) tab: Tab,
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
                    let todos = todo::open_count(&controller.workspace, owner);
                    let queue = controller.workspace.pending_merges(project);
                    for (tab, key, label, count) in [
                        (Tab::Todos, "todos", "Todos", todos),
                        (Tab::Commands, "commands", "Commands", 0),
                        (Tab::MergeQueue, "merge_queue", "Merge queue", queue),
                    ] {
                        let (response, _) = panes::session_tab(
                            ui,
                            key,
                            label,
                            count,
                            self.tab == tab,
                            false,
                            false,
                        );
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
                    Tab::MergeQueue => merge_queue::tab::show(ui, &controller.workspace, project),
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
