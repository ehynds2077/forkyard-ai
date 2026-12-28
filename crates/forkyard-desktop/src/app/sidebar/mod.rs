//! The workspace sidebar: its navigation, its project tree and what they ask of the app.
mod model;
pub(super) mod preview;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use view::dashboard_badges;
pub(super) use view::project_menu;

use super::{ForkyardApp, toast::Notice};
use crate::{
    project::{
        deletion::ProjectDeletionDialog, icon::dialog::ProjectIconDialog,
        rename::ProjectRenameDialog,
    },
    session::activity,
    settings::{
        SettingsDialog,
        view::{ProjectTree, SidebarItem},
    },
};
use eframe::egui;
use forkyard_core::SessionRole;
use model::Model;
use view::Event;

impl ForkyardApp {
    // Preview the draft while Settings is open. Cancel leaves the saved tree intact.
    pub(super) fn project_tree(&self) -> ProjectTree {
        self.settings_dialog.as_ref().map_or(
            self.view_settings.project_tree,
            SettingsDialog::project_tree,
        )
    }

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) {
        let mut model = Model::new(
            &self.controller.workspace,
            &self.layouts,
            self.selected_project,
            self.selected_project
                .and_then(|id| self.layouts.active_session(id)),
            |session| activity::for_session(&self.controller, session),
        );
        model.icons = Some(&self.project_icons);
        let mut settings = self.view_settings.clone();
        if let Some(dialog) = &self.settings_dialog {
            settings.dashboard_badge_size = dialog.dashboard_badge_size();
        }
        if let Some(event) = view::show(
            ui,
            &model,
            &settings,
            self.project_tree(),
            Some(&self.controller),
            self.preview.is_some(),
        ) {
            self.sidebar_action(event, ui.ctx());
        }
    }

    pub(super) fn sidebar_action(&mut self, event: Event, ctx: &egui::Context) {
        match event {
            Event::Navigate(action) => self.handle_action(action, ctx),
            Event::Search => self.quick_switcher.toggle(),
            Event::Hidden(item, hidden) => self.set_sidebar_item_hidden(item, hidden),
            Event::Filter(filter) => self.layouts.project_filter = filter,
            Event::Archived(show) => self.layouts.show_archived_sessions = show,
            Event::Session(action) => self.session_action(action),
            Event::NewSession(id) => self.open_new_session(id, SessionRole::Worker),
            Event::ProjectActive(id, active) => {
                if let Err(error) = self.controller.set_project_active(id, active) {
                    self.controller.notice = Some(format!("{error:#}"));
                }
            }
            Event::RenameProject(id) => {
                self.close_dialogs();
                self.quick_switcher.open = false;
                self.project_rename = self
                    .controller
                    .workspace
                    .projects
                    .iter()
                    .find(|project| project.id == id)
                    .map(ProjectRenameDialog::new);
            }
            Event::ProjectIcon(id) => {
                self.close_dialogs();
                self.quick_switcher.open = false;
                self.project_icon = self
                    .controller
                    .workspace
                    .projects
                    .iter()
                    .find(|project| project.id == id)
                    .map(|project| {
                        let root = &self.controller.data_root;
                        ProjectIconDialog::new(project, root, self.hidden.is_none(), ctx)
                    });
            }
            Event::MergeQueue(id) => self.show_merge_queue(id),
            Event::Worktrees(id) => self.worktree_defaults(id),
            Event::DeleteProject(id) => {
                self.close_dialogs();
                self.quick_switcher.open = false;
                if let Some(project) = self
                    .controller
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.id == id)
                {
                    self.project_deletion =
                        Some(ProjectDeletionDialog::new(project, &self.controller));
                }
            }
        }
    }

    fn set_sidebar_item_hidden(&mut self, item: SidebarItem, hidden: bool) {
        let mut next = self.view_settings.clone();
        next.set_hidden(item, hidden);
        match next.save(&self.controller.data_root) {
            Ok(()) => {
                self.view_settings = next;
                if hidden {
                    self.notice = Some(Notice::new(format!(
                        "{} is hidden. To show it again, right-click Dashboard or open Settings → View.",
                        item.label(),
                    )));
                }
            }
            Err(error) => self.controller.notice = Some(format!("{error:#}")),
        }
    }
}
