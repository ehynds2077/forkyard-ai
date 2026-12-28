use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_core::{ProjectId, SessionId, SessionKind, Workspace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Dashboard,
    Git,
    Extension(super::extensions::Builtin),
    WorkflowRun(uuid::Uuid),
    MergeQueue(ProjectId),
    Project(ProjectId),
    Session(SessionId),
    AgentTerminal(SessionId),
    NewProject,
    NewAgent,
    NewTerminal,
    Manager,
    ImportSession,
    Settings,
}

pub struct Entry {
    pub title: String,
    pub detail: String,
    pub action: Action,
}

fn result_row(ui: &mut egui::Ui, entry: &Entry, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 54.0), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            format!("{}: {}", entry.title, entry.detail),
        )
    });
    let fill = if selected {
        theme::select()
    } else if response.hovered() {
        theme::hover()
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 7, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            7,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    for (text, size, y, color) in [
        (&entry.title, 14.0, 8.0, theme::title()),
        (&entry.detail, 12.0, 30.0, theme::subtle()),
    ] {
        let galley = egui::WidgetText::from(RichText::new(text).size(size).color(color))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                rect.width() - 24.0,
                egui::FontId::proportional(size),
            );
        ui.painter()
            .galley(rect.min + egui::vec2(12.0, y), galley, color);
    }
    response.on_hover_text(&entry.detail)
}

fn entries(
    workspace: &Workspace,
    project: Option<ProjectId>,
    session: Option<SessionId>,
) -> Vec<Entry> {
    let mut entries = vec![
        Entry {
            title: "Add a project".into(),
            detail: "Choose a folder or repository".into(),
            action: Action::NewProject,
        },
        Entry {
            title: "Dashboard".into(),
            detail: "Working agents, permissions, and questions across all projects".into(),
            action: Action::Dashboard,
        },
        Entry {
            title: "Git".into(),
            detail: "Compare session branches, worktrees, and remote bases".into(),
            action: Action::Git,
        },
        Entry {
            title: "Settings".into(),
            detail: "Default worktree preference for new sessions".into(),
            action: Action::Settings,
        },
        Entry {
            title: "Open manager".into(),
            detail: "Coordinate work across projects".into(),
            action: Action::Manager,
        },
    ];
    for extension in super::extensions::Builtin::ALL {
        entries.push(Entry {
            title: extension.title().into(),
            detail: extension.description().into(),
            action: Action::Extension(extension),
        });
    }
    if workspace
        .projects
        .iter()
        .any(|p| Some(p.id) == project && p.is_user_project())
    {
        entries.push(Entry {
            title: "New agent session".into(),
            detail: "Start work in the selected project".into(),
            action: Action::NewAgent,
        });
    }
    if session
        .and_then(|id| workspace.session(id).ok())
        .is_some_and(|s| !s.is_archived() && s.status != forkyard_core::SessionStatus::Provisioning)
    {
        entries.push(Entry {
            title: "New terminal tab".into(),
            detail: "Open a shell in the selected session’s working folder".into(),
            action: Action::NewTerminal,
        });
    }
    for project in &workspace.projects {
        if project.is_user_project() {
            entries.push(Entry {
                title: project.name.clone(),
                detail: format!("Project · {}", project.repository.display()),
                action: Action::Project(project.id),
            });
        }
        let mut workers = std::collections::HashMap::new();
        for w in workspace
            .workflows
            .iter()
            .filter(|w| w.project == project.id)
        {
            for run in w.runs.iter().rev() {
                entries.push(Entry {
                    title: run.graph.name.clone(),
                    detail: format!(
                        "Workflow run · {} · {}",
                        project.name,
                        run.task
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(100)
                            .collect::<String>()
                    ),
                    action: Action::WorkflowRun(run.id),
                });
                for (node, _, id) in run.agents() {
                    workers.insert(id, node);
                }
            }
        }
        for session in workspace
            .sessions
            .iter()
            .filter(|s| s.project_id == project.id)
        {
            let provider = if session.kind == SessionKind::Terminal {
                "Terminal"
            } else {
                session.provider.label()
            };
            entries.push(Entry {
                title: match workers.get(&session.id) {
                    Some(n) if session.title.eq_ignore_ascii_case("agent") => n.session_title(),
                    _ => session.title.clone(),
                },
                detail: format!("{} · {provider} · {}", project.name, session.status.label()),
                action: Action::Session(session.id),
            });
        }
    }
    // Last, as it is seldom needed: searching for it still finds it.
    entries.push(Entry {
        title: "Import a session".into(),
        detail: format!(
            "Bring in a conversation started outside Forkyard, from {}",
            crate::session::import::importable_agents()
        ),
        action: Action::ImportSession,
    });
    entries
}

/// Keeps the entries that contain every word of the query.
fn retain_matches(entries: &mut Vec<Entry>, query: &str) {
    let query = query.to_lowercase();
    let words = query.split_whitespace().collect::<Vec<_>>();
    entries.retain(|entry| {
        let text = format!("{} {}", entry.title, entry.detail).to_lowercase();
        words.iter().all(|word| text.contains(word))
    });
}

/// A search field above rows to choose one from, by mouse or keyboard.
#[derive(Default)]
pub struct SearchList {
    query: String,
    selected: usize,
    focused: bool,
}

impl SearchList {
    /// Shows the entries that match what is typed. Returns the chosen one's action.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: &'static str,
        hint: &str,
        no_matches: &str,
        mut entries: Vec<Entry>,
    ) -> Option<Action> {
        let mut action = None;
        // Consume navigation before the text edit so arrow keys move through results.
        let search_id = egui::Id::unique(id);
        let search_focused = ui.memory(|memory| memory.has_focus(search_id));
        let (previous, next, enter) = ui.input_mut(|i| {
            (
                search_focused && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                search_focused && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                search_focused && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(search_id)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        if !self.focused {
            edit.request_focus();
            self.focused = true;
        }
        if edit.changed() {
            self.selected = 0;
        }
        retain_matches(&mut entries, &self.query);
        self.selected = self.selected.min(entries.len().saturating_sub(1));
        if !entries.is_empty() {
            if previous {
                self.selected = (self.selected + entries.len() - 1) % entries.len();
            }
            if next {
                self.selected = (self.selected + 1) % entries.len();
            }
            if enter {
                action = Some(entries[self.selected].action);
            }
        }
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_salt((id, "results"))
            .max_height((ui.ctx().content_rect().height() - 250.0).clamp(100.0, 340.0))
            .show(ui, |ui| {
                if entries.is_empty() {
                    ui.add_space(16.0);
                    ui.label("No matches");
                    ui.weak(no_matches);
                    ui.add_space(16.0);
                }
                for (index, entry) in entries.iter().enumerate() {
                    let selected = self.selected == index;
                    let response = result_row(ui, entry, selected);
                    if selected && (previous || next || edit.changed()) {
                        response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if response.clicked() {
                        action = Some(entry.action);
                    }
                }
            });
        action
    }
}

/// The line under a [`SearchList`] that says which keys it takes.
pub fn key_hints(ui: &mut egui::Ui, enter: &str, escape: &str) {
    ui.separator();
    ui.label(
        RichText::new(format!(
            "↑ ↓ to navigate     Enter to {enter}     Esc to {escape}"
        ))
        .small()
        .color(theme::subtle()),
    );
}

#[derive(Default)]
pub struct QuickSwitcher {
    pub open: bool,
    list: SearchList,
}

impl QuickSwitcher {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.list = SearchList::default();
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
        project: Option<ProjectId>,
        session: Option<SessionId>,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        let mut action = None;
        let response = theme::modal(ctx, "quick_switcher").show(ctx, |ui| {
            ui.set_width(560.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading("Jump to anything");
            ui.weak("Find a project, session, or action.");
            ui.add_space(10.0);
            action = self.list.show(
                ui,
                "quick_switcher_input",
                "Search projects and sessions…",
                "Try a project name, session title, or agent name.",
                entries(workspace, project, session),
            );
            key_hints(ui, "open", "close");
        });
        if response.should_close() || action.is_some() {
            self.open = false;
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole};

    fn search(
        workspace: &Workspace,
        project: Option<ProjectId>,
        session: Option<SessionId>,
        query: &str,
    ) -> Vec<Entry> {
        let mut entries = entries(workspace, project, session);
        retain_matches(&mut entries, query);
        entries
    }

    #[test]
    fn search_disambiguates_sessions_using_project_and_provider() {
        let mut workspace = Workspace::default();
        let a = workspace
            .add_project("Forkyard", "/tmp/forkyard".into(), "main")
            .unwrap();
        let b = workspace
            .add_project("Studio", "/tmp/studio".into(), "main")
            .unwrap();
        let target = workspace
            .create_session(
                a,
                "Settings",
                "Build settings",
                Provider::Claude,
                SessionRole::Worker,
            )
            .unwrap();
        workspace
            .create_session(
                b,
                "Settings",
                "Build settings",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let matches = search(&workspace, Some(b), None, "  FORKYARD   claude SETTINGS  ");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].action, Action::Session(target));
        workspace.projects[0].inactive = true;
        assert!(
            search(&workspace, Some(b), None, "Forkyard")
                .iter()
                .any(|entry| entry.action == Action::Project(a))
        );
        let matches = search(&workspace, Some(b), None, "  FORKYARD   claude SETTINGS  ");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].action, Action::Session(target));
        assert!(search(&workspace, None, None, "no-matching-session").is_empty());
    }

    #[test]
    fn empty_workspace_only_offers_actions_that_can_run() {
        let workspace = Workspace::default();
        let matches = search(&workspace, None, None, "");
        assert_eq!(
            matches.len(),
            6 + super::super::extensions::Builtin::ALL.len()
        );
        for extension in super::super::extensions::Builtin::ALL {
            assert!(
                matches
                    .iter()
                    .any(|entry| entry.action == Action::Extension(extension))
            );
        }
        let overview = search(&workspace, None, None, "project overview");
        assert_eq!(overview.len(), 1);
        assert_eq!(
            overview[0].action,
            Action::Extension(super::super::extensions::Builtin::ProjectOverview)
        );
        assert!(matches.iter().any(|entry| entry.action == Action::Manager));
        assert_eq!(matches[0].action, Action::NewProject);
    }
    #[test]
    fn terminal_action_requires_a_selected_ready_session() {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "")
            .unwrap();
        let session = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        assert!(
            !search(&workspace, Some(project), None, "")
                .iter()
                .any(|e| e.action == Action::NewTerminal)
        );
        assert!(
            search(&workspace, Some(project), Some(session), "")
                .iter()
                .any(|e| e.action == Action::NewTerminal)
        );
        workspace.session_mut(session).unwrap().status = forkyard_core::SessionStatus::Provisioning;
        assert!(
            !search(&workspace, Some(project), Some(session), "")
                .iter()
                .any(|e| e.action == Action::NewTerminal)
        );
    }
}
