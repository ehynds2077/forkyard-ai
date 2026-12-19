//! Shared navigation and actions for all workspace sidebar appearances.
mod agents;
mod legacy;
mod looks;
mod model;
mod picker;
pub(super) mod preview;
pub mod style;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use agents::install_fonts;
pub(super) use view::project_menu;

use super::{AgencyApp, toast::Notice};
use crate::{
    project::deletion::ProjectDeletionDialog,
    session::activity,
    settings::{
        SettingsDialog,
        view::{SidebarAppearance, SidebarItem},
    },
};
use agency_core::SessionRole;
use eframe::egui;
use model::Model;
use view::Event;

impl AgencyApp {
    // Preview the draft while Settings is open. Cancel leaves the saved style intact.
    pub(super) fn sidebar_appearance(&self) -> SidebarAppearance {
        self.settings_dialog.as_ref().map_or(
            self.view_settings.sidebar_appearance,
            SettingsDialog::sidebar_appearance,
        )
    }

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) {
        let model = Model::new(
            &self.controller.workspace,
            &self.layouts,
            self.selected_project,
            self.selected_project
                .and_then(|id| self.layouts.active_session(id)),
            |session| activity::for_session(&self.controller, session),
        );
        if let Some(event) = view::show(
            ui,
            &model,
            &self.view_settings,
            self.sidebar_appearance(),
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
