//! `forkyard://` links, which let another app add todos:
//!
//! `forkyard://add-todos?todos=[{"title":"Fix it","details":"…","project":"Website"}]`
//!
//! The JSON is percent-encoded. `details` and `project` are optional. The user is
//! asked where to put todos that don't name one of their projects. Any page can
//! open a link, so a link only ever adds todos and never starts an agent.
//! `forkyard_menubar::links` receives them from macOS.
use super::navigation::{Action, Entry, SearchList, key_hints};
use crate::shared::theme;
use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use forkyard_core::{MAX_TODO_DETAILS, MAX_TODO_TITLE, ProjectId, Workspace};
use serde::Deserialize;

const MAX_LINKED_TODOS: usize = 100;

#[derive(Debug, PartialEq, Deserialize)]
pub struct LinkedTodo {
    pub title: String,
    #[serde(default)]
    pub details: String,
    /// The name of the project it is for.
    #[serde(default)]
    project: Option<String>,
}

impl LinkedTodo {
    /// The project with the name the link gave, or the only one there is.
    pub fn project(&self, workspace: &Workspace) -> Option<ProjectId> {
        let name = self.project.as_deref().unwrap_or_default().trim();
        let projects = workspace
            .projects
            .iter()
            .filter(|p| p.is_user_project())
            .collect::<Vec<_>>();
        if let [only] = projects[..] {
            return Some(only.id);
        }
        projects
            .iter()
            .find(|p| p.name.trim().to_lowercase() == name.to_lowercase())
            .map(|p| p.id)
    }

    /// Fits the title on one line of a list. A title that has to be cut is kept
    /// whole at the top of the details.
    fn fit(mut self) -> Result<Self> {
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(!title.is_empty(), "A todo in the link has no title");
        self.title = title.chars().take(MAX_TODO_TITLE).collect();
        if self.title != title {
            self.details = format!("{title}\n\n{}", self.details);
        }
        self.details = self.details.trim().to_owned();
        ensure!(
            self.details.len() <= MAX_TODO_DETAILS,
            "“{}” is too long to add as a todo",
            self.title
        );
        Ok(self)
    }
}

pub fn parse(link: &str) -> Result<Vec<LinkedTodo>> {
    let link = url::Url::parse(link).context("Forkyard can't read this link")?;
    if link.scheme() != "forkyard" || link.host_str() != Some("add-todos") {
        bail!("This version of Forkyard doesn't know this link");
    }
    let (_, todos) = link
        .query_pairs()
        .find(|(name, _)| name == "todos")
        .context("The link has no todos")?;
    let todos: Vec<LinkedTodo> =
        serde_json::from_str(&todos).context("Forkyard can't read the todos in this link")?;
    ensure!(!todos.is_empty(), "The link has no todos");
    ensure!(
        todos.len() <= MAX_LINKED_TODOS,
        "A link can add up to {MAX_LINKED_TODOS} todos"
    );
    todos.into_iter().map(LinkedTodo::fit).collect()
}

/// How many of the waiting todos the dialog lists by title.
const LISTED_TODOS: usize = 3;

pub enum ProjectChoice {
    Project(ProjectId),
    Cancel,
}

/// Asks which project to add todos to when their link didn't say.
#[derive(Default)]
pub struct ProjectPrompt {
    pub todos: Vec<LinkedTodo>,
    list: SearchList,
}

impl ProjectPrompt {
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
        open: Option<ProjectId>,
    ) -> Option<ProjectChoice> {
        let mut chosen = None;
        let response = theme::modal(ctx, "todo_project_dialog").show(ctx, |ui| {
            ui.set_width(480.0_f32.min(ctx.content_rect().width() - 64.0));
            ui.heading(match self.todos.len() {
                1 => "Add this todo to which project?".to_owned(),
                count => format!("Add these {count} todos to which project?"),
            });
            ui.add_space(4.0);
            for todo in self.todos.iter().take(LISTED_TODOS) {
                ui.add(egui::Label::new(&todo.title).truncate());
            }
            if self.todos.len() > LISTED_TODOS {
                ui.weak(format!("and {} more", self.todos.len() - LISTED_TODOS));
            }
            ui.add_space(10.0);
            chosen = self.list.show(
                ui,
                "todo_project_input",
                "Search projects…",
                "Try another project name.",
                project_entries(workspace, open),
            );
            key_hints(ui, "add", "cancel");
        });
        match chosen {
            Some(Action::Project(project)) => Some(ProjectChoice::Project(project)),
            _ => response.should_close().then_some(ProjectChoice::Cancel),
        }
    }
}

/// The projects to choose from: the open one first, and inactive ones last.
fn project_entries(workspace: &Workspace, open: Option<ProjectId>) -> Vec<Entry> {
    let mut projects = workspace
        .projects
        .iter()
        .filter(|p| p.is_user_project())
        .collect::<Vec<_>>();
    projects.sort_by_key(|p| (Some(p.id) != open, p.inactive));
    projects
        .into_iter()
        .map(|p| Entry {
            title: p.name.clone(),
            detail: p.repository.display().to_string(),
            action: Action::Project(p.id),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(todos: serde_json::Value) -> String {
        url::Url::parse_with_params("forkyard://add-todos", [("todos", todos.to_string())])
            .unwrap()
            .into()
    }

    #[test]
    fn reads_todos_that_another_app_encoded() {
        // What JavaScript's encodeURIComponent makes of the JSON.
        let todos = parse(
            "forkyard://add-todos?todos=%5B%7B%22title%22%3A%22Caf%C3%A9%20%26%20bar%20%2B%201%22%2C%22details%22%3A%22One%5CnTwo%22%7D%2C%7B%22title%22%3A%22B%22%7D%5D",
        )
        .unwrap();
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].title, "Café & bar + 1");
        assert_eq!(todos[0].details, "One\nTwo");
        assert_eq!(todos[1].details, "");
    }

    #[test]
    fn a_long_title_is_kept_whole_in_the_details() {
        let long = "word ".repeat(60);
        let todos = parse(&link(
            serde_json::json!([{"title": format!("{long}\n"), "details": "More"}]),
        ))
        .unwrap();
        assert_eq!(todos[0].title.chars().count(), MAX_TODO_TITLE);
        assert_eq!(todos[0].details, format!("{}\n\nMore", long.trim()));
    }

    #[test]
    fn refuses_links_it_cannot_add() {
        for bad in [
            "forkyard://start-session?prompt=hi".to_owned(),
            "https://add-todos/?todos=[]".to_owned(),
            "forkyard://add-todos".to_owned(),
            "forkyard://add-todos?todos=nope".to_owned(),
            link(serde_json::json!([])),
            link(serde_json::json!([{"title": "  "}])),
            link(serde_json::json!([{"title": "A", "details": "x".repeat(MAX_TODO_DETAILS + 1)}])),
            link(serde_json::json!(vec![
                serde_json::json!({"title": "A"});
                MAX_LINKED_TODOS + 1
            ])),
        ] {
            assert!(parse(&bad).is_err(), "{}", &bad[..bad.len().min(80)]);
        }
    }

    fn projects(names: &[&str]) -> (Workspace, Vec<ProjectId>) {
        let mut workspace = Workspace::default();
        let ids = names
            .iter()
            .map(|name| {
                let folder = format!("/tmp/{name}").into();
                workspace.add_project(*name, folder, "").unwrap()
            })
            .collect();
        (workspace, ids)
    }

    #[test]
    fn finds_the_project_by_name_or_leaves_it_to_the_user() {
        let project = |workspace: &Workspace, name: Option<&str>| {
            let todos = parse(&link(serde_json::json!([{"title": "A", "project": name}]))).unwrap();
            todos[0].project(workspace)
        };
        let (workspace, ids) = projects(&["forkyard", "website"]);
        assert_eq!(project(&workspace, Some("Website ")), Some(ids[1]));
        assert_eq!(project(&workspace, Some("Groceries")), None);
        assert_eq!(project(&workspace, None), None);

        // With one project there is nothing to ask.
        let (workspace, ids) = projects(&["forkyard"]);
        assert_eq!(project(&workspace, Some("Groceries")), Some(ids[0]));
        assert_eq!(project(&Workspace::default(), None), None);
    }

    #[test]
    fn enter_picks_the_open_project_and_typing_finds_another() {
        let (mut workspace, ids) = projects(&["inactive", "website", "forkyard"]);
        workspace.projects[0].inactive = true;
        let titles = project_entries(&workspace, Some(ids[2]))
            .into_iter()
            .map(|entry| entry.title)
            .collect::<Vec<_>>();
        assert_eq!(titles, ["forkyard", "website", "inactive"]);

        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let choose = |frames: Vec<Vec<egui::Event>>| {
            let ctx = egui::Context::default();
            let mut prompt = ProjectPrompt {
                todos: parse(&link(serde_json::json!([{"title": "A"}]))).unwrap(),
                ..Default::default()
            };
            let mut choice = None;
            // The first frames open the dialog and focus its search field.
            for events in [vec![vec![], vec![]], frames].concat() {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    choice = prompt
                        .show(ui.ctx(), &workspace, Some(ids[2]))
                        .or(choice.take());
                });
                output.textures_delta.clear();
            }
            choice
        };
        let enter = || vec![key(egui::Key::Enter)];
        assert!(matches!(
            choose(vec![enter()]),
            Some(ProjectChoice::Project(id)) if id == ids[2]
        ));
        assert!(matches!(
            choose(vec![vec![egui::Event::Text("webs".into())], enter()]),
            Some(ProjectChoice::Project(id)) if id == ids[1]
        ));
        assert!(matches!(
            choose(vec![vec![key(egui::Key::Escape)]]),
            Some(ProjectChoice::Cancel)
        ));
        assert!(choose(vec![]).is_none());
    }
}
