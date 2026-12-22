//! The user's todos and notes for one project or one session. Agents read
//! these lists and claim todos; everything here is the user's own editing.
mod images;
mod reorder;

use crate::{
    app::panes::{SessionPane, SessionView},
    session::activity,
    shared::{
        controller::Controller,
        file_drop::{file_drag_position, is_image_path},
        theme,
    },
};
use eframe::egui::{self, RichText};
use forkyard_core::{
    MAX_TODO_DETAILS, MAX_TODO_TITLE, ProjectId, SessionId, SessionStatus, Todo, TodoKind,
    TodoOwner, Workspace,
};
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::backend::{NewTodoImage, TodoImageChanges};
use images::{Images, NewImage, Place};
use reorder::{paint_drag_preview, paint_grip, quick_drag_origin, reorder_target};
use std::{collections::HashMap, path::Path};
use uuid::Uuid;

/// The session tab. The project page shows the same list for its project.
#[derive(Default)]
pub struct TodosView {
    lists: Lists,
}

impl SessionView for TodosView {
    fn key(&self) -> &'static str {
        "todos"
    }
    fn title(&self) -> &'static str {
        "Todos"
    }
    fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, pane: &mut SessionPane) {
        self.lists
            .ui(ui, controller, TodoOwner::Session(pane.session));
    }
}

/// Todos still to do on one list, for its tab.
pub fn open_count(workspace: &Workspace, owner: TodoOwner) -> usize {
    workspace.todos(owner).filter(|todo| todo.is_open()).count()
}

/// The tab's name, with how many todos are left when there are any.
pub fn tab_label(workspace: &Workspace, owner: TodoOwner) -> String {
    match open_count(workspace, owner) {
        0 => "Todos".into(),
        open => format!("Todos ({open})"),
    }
}

/// A session the user asked to start from a todo. The app opens its form for
/// a new session with this filled in, so the agent and the worktree can still
/// be chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct StartSession {
    pub project: ProjectId,
    /// The todo's title, its description, then where its images are: the
    /// session's first prompt.
    pub prompt: String,
}

impl StartSession {
    fn of(workspace: &Workspace, todo: Uuid, data_root: &Path) -> Option<Self> {
        let todo = workspace.todos.iter().find(|item| item.id == todo)?;
        let project = project_of(workspace, todo.owner)?;
        let mut prompt = todo.title.clone();
        push_body(&mut prompt, todo, data_root);
        Some(Self { project, prompt })
    }

    fn id() -> egui::Id {
        egui::Id::unique("start_session_from_todo")
    }

    /// The request made since this was last called, if there was one. A list
    /// is drawn deep inside a pane, so it leaves the request here for the app.
    pub fn take(ctx: &egui::Context) -> Option<Self> {
        ctx.data_mut(|data| {
            let start = data.get_temp::<Self>(Self::id());
            data.remove::<Self>(Self::id());
            start
        })
    }
}

/// The project a list belongs to: its own, or its session's.
fn project_of(workspace: &Workspace, owner: TodoOwner) -> Option<ProjectId> {
    match owner {
        TodoOwner::Project(project) => Some(project),
        TodoOwner::Session(session) => Some(workspace.session(session).ok()?.project_id),
    }
}

/// A session a todo can be sent to.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    id: SessionId,
    title: String,
    /// What the session is doing, in the sidebar's words.
    state: &'static str,
    /// Whether it can take a message now. Its Chat tab goes by the same rule.
    ready: bool,
}

/// The sessions of a project that are still in use, those ready for a message first.
fn targets(controller: &Controller, project: ProjectId) -> Vec<Target> {
    let mut targets = controller
        .workspace
        .sessions
        .iter()
        .filter(|session| session.project_id == project && activity::eligible(session))
        .map(|session| Target {
            id: session.id,
            title: session.title.clone(),
            state: activity::for_session(controller, session).label,
            ready: takes_message(
                controller
                    .runtime
                    .chat_state(session.id)
                    .map(|chat| chat.phase),
                controller.runtime.is_running(session.id),
                session.status,
            ),
        })
        .collect::<Vec<_>>();
    targets.sort_by_key(|target| !target.ready);
    targets
}

/// Whether an agent can be sent a message now: one with a chat of its own when
/// that is waiting, and one in a terminal when it is running and has stopped.
/// Typing into a busy terminal could answer a prompt the user has not seen.
fn takes_message(chat: Option<ChatPhase>, running: bool, status: SessionStatus) -> bool {
    match chat {
        Some(phase) => phase == ChatPhase::Ready,
        None => running && status == SessionStatus::Idle,
    }
}

/// What a session is sent: the user's message, or a short request to look, then the todo.
fn message_for(todo: &Todo, message: &str, data_root: &Path) -> String {
    let mut text = match message.trim() {
        "" => format!("Take a look at this task: {}", todo.title),
        message => format!("{message}\n\nTask: {}", todo.title),
    };
    push_body(&mut text, todo, data_root);
    text
}

/// What an agent is told of a todo after its title. It opens the images itself.
fn push_body(text: &mut String, todo: &Todo, data_root: &Path) {
    if !todo.details.is_empty() {
        text.push_str("\n\n");
        text.push_str(&todo.details);
    }
    if !todo.images.is_empty() {
        text.push_str("\n\nAttached images:");
        for image in &todo.images {
            text.push_str(&format!("\n- {}", image.path(data_root).display()));
        }
    }
}

/// What is typed but not yet saved, kept for each list while the window is open.
#[derive(Default)]
pub struct Lists {
    lists: HashMap<TodoOwner, TodoList>,
}

impl Lists {
    pub fn ui(&mut self, ui: &mut egui::Ui, controller: &mut Controller, owner: TodoOwner) {
        let list = self.lists.entry(owner).or_insert_with(|| TodoList {
            images: Images::new(controller.data_root.clone()),
            ..Default::default()
        });
        let targets = project_of(&controller.workspace, owner)
            .map(|project| targets(controller, project))
            .unwrap_or_default();
        let action = list.show(ui, &controller.workspace, owner, &targets);
        if let Some(error) = list.error.take() {
            controller.notice = Some(error);
        }
        let Some(action) = action else {
            return;
        };
        if let Action::Start(todo) = action {
            let start = StartSession::of(&controller.workspace, todo, &controller.data_root);
            if let Some(start) = start {
                ui.ctx()
                    .data_mut(|data| data.insert_temp(StartSession::id(), start));
            }
            return;
        }
        let result = match &action {
            Action::Add(kind, title, details, images) => controller
                .add_todo(owner, *kind, title, details, images.clone())
                .map(drop),
            Action::Edit(id, title, details, images) => {
                controller.edit_todo(*id, title, details, images.clone())
            }
            Action::Attach(id, images) => {
                let todo = controller.workspace.todos.iter().find(|t| t.id == *id);
                match todo.map(|todo| (todo.title.clone(), todo.details.clone())) {
                    Some((title, details)) => {
                        let images = TodoImageChanges {
                            add: images.clone(),
                            remove: vec![],
                        };
                        controller.edit_todo(*id, &title, &details, images)
                    }
                    None => Ok(()),
                }
            }
            Action::Move(id, before) => controller.move_todo(*id, *before),
            Action::Complete(id, done) => controller.complete_todo(*id, *done),
            Action::Delete(id) => controller.delete_todo(*id),
            Action::Send(session, text) => controller.send_message(*session, text),
            Action::Start(_) | Action::Pick(..) => Ok(()),
        };
        match (result, action) {
            (Ok(()), Action::Add(..)) => {
                list.draft.clear();
                list.draft_details.clear();
                list.draft_images.clear();
            }
            (Ok(()), Action::Edit(..)) => list.editing = None,
            (Ok(()), Action::Send(..)) => list.sending = None,
            (Ok(()), _) => {}
            // The box stays open, with the reason under the message that was not sent.
            (Err(error), Action::Send(..)) => {
                if let Some(sending) = &mut list.sending {
                    sending.error = Some(format!("{error:#}"));
                }
            }
            // What was typed stays in place to correct and save again.
            (Err(error), _) => controller.notice = Some(format!("{error:#}")),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    /// The kind, the title, the description and the images of a new item.
    Add(TodoKind, String, String, Vec<NewTodoImage>),
    Edit(Uuid, String, String, TodoImageChanges),
    /// Attach images to an item without opening it.
    Attach(Uuid, Vec<NewTodoImage>),
    /// Put an item in front of another, or last.
    Move(Uuid, Option<Uuid>),
    Complete(Uuid, bool),
    Delete(Uuid),
    /// Start a session with this todo as its task.
    Start(Uuid),
    /// A session was chosen to send this todo to. The list asks for a message next.
    Pick(Uuid, SessionId),
    /// Send this text to a session.
    Send(SessionId, String),
}

/// The part of an item its editor starts in: the one that was clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Title,
    Details,
}

struct Editing {
    id: Uuid,
    title: String,
    details: String,
    /// Images chosen since it was opened, and saved ones taken off it.
    added: Vec<NewImage>,
    removed: Vec<Uuid>,
    /// Save was asked for while images were still being read.
    save_when_read: bool,
    focus: Option<Field>,
}

impl Editing {
    fn new(id: Uuid, title: &str, details: &str, focus: Option<Field>) -> Self {
        Self {
            id,
            title: title.into(),
            details: details.into(),
            added: vec![],
            removed: vec![],
            save_when_read: false,
            focus,
        }
    }

    /// The edit to save, if anything was changed. A blank title keeps the old one.
    fn changes(&self, todo: &Todo) -> Option<Action> {
        let title = match self.title.trim() {
            "" => &*todo.title,
            title => title,
        };
        let details = self.details.trim();
        let images = TodoImageChanges {
            add: files(&self.added),
            remove: self.removed.clone(),
        };
        (title != todo.title || details != todo.details || !images.is_empty())
            .then(|| Action::Edit(todo.id, title.to_owned(), details.to_owned(), images))
    }
}

fn files(images: &[NewImage]) -> Vec<NewTodoImage> {
    images.iter().map(|image| image.file.clone()).collect()
}

/// The item being dragged to another place in its list.
struct DraggedTodo(Uuid);

/// A todo on its way to a session, while the user can write a message to go with it.
struct Sending {
    todo: Uuid,
    session: SessionId,
    message: String,
    focus: bool,
    /// Why the last try to send it failed.
    error: Option<String>,
}

/// What a todo's menu offers besides editing it.
#[derive(Clone, Copy)]
struct Offers<'a> {
    /// Whether a session can be started from this list.
    start: bool,
    /// The sessions a todo can be sent to.
    targets: &'a [Target],
}

#[derive(Default)]
struct TodoList {
    draft: String,
    /// The description typed for the new item. The model calls it `details`.
    draft_details: String,
    draft_images: Vec<NewImage>,
    /// An image was just given to the new item, which needs a title next.
    focus_draft: bool,
    /// The kind asked for while images were still being read.
    add_when_read: Option<TodoKind>,
    images: Images,
    /// Images read for items that are not open, to be saved one item at a time.
    attaching: Vec<(Uuid, Vec<NewImage>)>,
    /// Why images could not be attached, for the app to show.
    error: Option<String>,
    editing: Option<Editing>,
    /// The item to open once the one being edited has been saved.
    opening: Option<(Uuid, Field)>,
    sending: Option<Sending>,
}

/// As wide as the list gets. A wider pane has it in the middle.
const MAX_WIDTH: f32 = 900.0;
/// The height of the line to type a new item into, and of its buttons.
const ROW: f32 = 26.0;
/// How close to the top or bottom of the list a dragged item scrolls it.
const EDGE: f32 = 36.0;
/// The space at the start of a row for the grip that shows it can be dragged.
const GRIP: f32 = 14.0;
/// The space a todo's circle or a note's page takes at the start of its row.
const MARK: egui::Vec2 = egui::vec2(20.0, 22.0);
/// The size of a description under its title, and of the line a new one is typed into.
const DETAILS_SIZE: f32 = 12.0;
const DESCRIPTION_HINT: &str = "Description (optional) · Shift + Enter for a new line";
/// What starts a new line where text can run to several. Enter alone adds, saves or sends.
const NEW_LINE: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter);

/// How large the lists are drawn, as chosen in Settings → View. Every size in
/// this module is written for 1.0 and multiplied by this.
fn zoom(ctx: &egui::Context) -> f32 {
    crate::settings::view::todos_scale(ctx)
}

/// Whether the key for a new line was pressed in a field of one line, taking the press.
fn new_line_key(input: &mut egui::InputState) -> bool {
    input.consume_shortcut(&NEW_LINE)
}
/// What a todo is sent with when the user writes no message of their own.
const MESSAGE_HINT: &str = "Take a look at this task";

impl TodoList {
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace,
        owner: TodoOwner,
        targets: &[Target],
    ) -> Option<Action> {
        let mut action = None;
        let todos = workspace.todos(owner).collect::<Vec<_>>();
        self.take_images(ui.ctx(), &todos);
        // Another window, or an agent claiming it, can take the edited item away.
        if let Some(editing) = &self.editing
            && !todos.iter().any(|todo| todo.id == editing.id)
        {
            self.editing = None;
        }
        // The item clicked while another was open, now that the other is saved.
        // If that save failed, its editor is still open and keeps the screen.
        if let Some((id, field)) = self.opening.take()
            && self.editing.is_none()
        {
            self.open(&todos, id, field, &mut action);
        }
        let mut open = None;
        // Agents are started in the user's projects, not in the manager's own.
        let start = project_of(workspace, owner).is_some_and(|project| {
            workspace
                .projects
                .iter()
                .any(|p| p.id == project && p.is_user_project())
        });
        let offers = Offers { start, targets };
        egui::ScrollArea::vertical()
            .id_salt("todos")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let z = zoom(ui.ctx());
                crate::settings::view::scale_style(ui, z);
                // A column of a readable width, in the middle of a wide pane.
                let pane = ui.available_rect_before_wrap();
                let width = pane.width().min(MAX_WIDTH * z);
                let left = pane.left() + ((pane.width() - width) / 2.0).round();
                let column = egui::Rect::from_x_y_ranges(left..=left + width, pane.y_range());
                ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                    self.items(ui, &todos, owner, offers, &mut action, &mut open);
                });
            });
        if action.is_none() && !self.attaching.is_empty() {
            let (todo, images) = self.attaching.remove(0);
            action = Some(Action::Attach(todo, files(&images)));
            ui.ctx().request_repaint();
        }
        if let Some((id, field)) = open {
            self.open(&todos, id, field, &mut action);
        }
        if let Some(Action::Pick(todo, session)) = action {
            action = None;
            self.sending = Some(Sending {
                todo,
                session,
                message: String::new(),
                focus: true,
                error: None,
            });
        }
        self.send_box(ui.ctx(), &todos, targets, &mut action);
        if self.opening.is_some() {
            ui.ctx().request_repaint();
        }
        action
    }

    /// Puts the images that have been read where they were meant to go.
    fn take_images(&mut self, ctx: &egui::Context, todos: &[&Todo]) {
        for arrived in self.images.poll(ctx) {
            let error = match arrived.place {
                Place::Draft => {
                    self.focus_draft = !arrived.images.is_empty();
                    images::accept(&mut self.draft_images, 0, arrived.images)
                }
                Place::Item(id) => {
                    let Some(todo) = todos.iter().find(|todo| todo.id == id) else {
                        continue;
                    };
                    let saved = todo.images.len();
                    if let Some(editing) = self.editing.as_mut().filter(|e| e.id == id) {
                        let saved = saved - editing.removed.len().min(saved);
                        images::accept(&mut editing.added, saved, arrived.images)
                    } else {
                        let mut images = vec![];
                        let error = images::accept(&mut images, saved, arrived.images);
                        if !images.is_empty() {
                            self.attaching.push((id, images));
                        }
                        error
                    }
                }
            };
            self.error = arrived.error.or(error).or(self.error.take());
        }
    }

    /// The line to add an item, then the items: open ones first, finished ones folded away.
    fn items(
        &mut self,
        ui: &mut egui::Ui,
        todos: &[&Todo],
        owner: TodoOwner,
        offers: Offers<'_>,
        action: &mut Option<Action>,
        open: &mut Option<(Uuid, Field)>,
    ) {
        let z = zoom(ui.ctx());
        ui.spacing_mut().item_spacing.y = 2.0 * z;
        let composer = self.composer(ui, owner, action);
        ui.add_space(10.0 * z);
        if todos.is_empty() {
            self.drop_files(ui, composer, &[]);
            ui.add_space(6.0 * z);
            ui.label(RichText::new("Nothing here yet").strong());
            ui.add(
                egui::Label::new(
                    RichText::new(match owner {
                        TodoOwner::Project(_) => {
                            "Todos and notes for this project. An agent working in the project can read them and claim a todo for its session."
                        }
                        TodoOwner::Session(_) => {
                            "Todos and notes for this session. Its agent can read them, and can claim todos from the project's list."
                        }
                    })
                    .color(theme::subtle()),
                )
                .wrap(),
            );
            return;
        }
        let current = todos.iter().filter(|todo| !todo.done).collect::<Vec<_>>();
        let rows = current
            .iter()
            .map(|todo| self.item(ui, todo, offers, action, open))
            .collect::<Vec<_>>();
        reorder(ui, &current, &rows, action);
        let mut places = current.iter().map(|t| t.id).zip(rows).collect::<Vec<_>>();
        let done = todos.iter().filter(|todo| todo.done).collect::<Vec<_>>();
        if !done.is_empty() {
            ui.add_space(8.0 * z);
            egui::CollapsingHeader::new(
                RichText::new(format!("Done ({})", done.len())).color(theme::subtle()),
            )
            .id_salt("done_todos")
            .default_open(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0 * z;
                for todo in done {
                    places.push((todo.id, self.item(ui, todo, offers, action, open)));
                }
            });
        }
        self.drop_files(ui, composer, &places);
    }

    /// Takes image files dropped on the list from another app: on an item they
    /// go to that item, and anywhere else to the new one.
    fn drop_files(&mut self, ui: &egui::Ui, composer: egui::Rect, rows: &[(Uuid, egui::Rect)]) {
        if !ui.is_enabled()
            || ui.is_sizing_pass()
            || !ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
        {
            return;
        }
        let (hovering, dropped) = ui.input(|input| {
            let image = |path: Option<&Path>| path.is_some_and(is_image_path);
            let mut hovered = input.raw.hovered_files.iter();
            (
                hovered.any(|file| image(file.path.as_deref())),
                !input.raw.dropped_files.is_empty(),
            )
        });
        if !hovering && !dropped {
            return;
        }
        // The pointer moves during the drag without any event saying so.
        ui.ctx().request_repaint();
        let Some(pointer) = file_drag_position(ui.ctx()).filter(|pos| {
            ui.clip_rect().contains(*pos) && ui.ctx().layer_id_at(*pos) == Some(ui.layer_id())
        }) else {
            return;
        };
        let row = rows.iter().find(|(_, rect)| rect.contains(pointer));
        let (place, rect) = row.map_or((Place::Draft, composer), |(id, rect)| {
            (Place::Item(*id), *rect)
        });
        if dropped {
            let files = ui.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
            let files = files.iter().map(|file| file.path().to_owned()).collect();
            self.images.read_files(ui.ctx(), place, files);
        } else {
            ui.painter().rect_stroke(
                rect,
                8,
                egui::Stroke::new(2.0, theme::accent()),
                egui::StrokeKind::Inside,
            );
        }
    }

    /// The box that follows choosing a session for a todo: a message to send
    /// with it, which can be left empty.
    fn send_box(
        &mut self,
        ctx: &egui::Context,
        todos: &[&Todo],
        targets: &[Target],
        action: &mut Option<Action>,
    ) {
        let Some(sending) = &mut self.sending else {
            return;
        };
        // The todo can be finished or claimed, and the session archived, meanwhile.
        let (Some(todo), Some(target)) = (
            todos.iter().find(|todo| todo.id == sending.todo),
            targets.iter().find(|target| target.id == sending.session),
        ) else {
            self.sending = None;
            return;
        };
        let (mut send, mut cancel) = (false, false);
        let z = zoom(ctx);
        let response = theme::modal(ctx, "send_todo_dialog").show(ctx, |ui| {
            crate::settings::view::scale_style(ui, z);
            ui.set_width((460.0 * z).min((ctx.content_rect().width() - 64.0).max(200.0)));
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0) * z;
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0) * z;
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Send to {}", target.title))
                        .heading()
                        .strong(),
                )
                .truncate(),
            );
            ui.add_space(8.0);
            let label = ui.strong("Message");
            let message = ui
                .add(
                    egui::TextEdit::multiline(&mut sending.message)
                        .id(ui.make_persistent_id("send_todo_message"))
                        .hint_text(format!("{MESSAGE_HINT} (or write your own)"))
                        .desired_rows(2)
                        .return_key(NEW_LINE)
                        .margin(egui::Margin::symmetric(12, 9))
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label.id);
            if std::mem::take(&mut sending.focus) {
                message.request_focus();
            }
            if message.changed() {
                sending.error = None;
            }
            let enter = message.has_focus() && ui.input_mut(theme::submit_key);
            ui.add_space(8.0);
            let label = ui.strong("Todo");
            egui::Frame::new()
                .fill(theme::surface())
                .stroke(egui::Stroke::new(1.0, theme::edge()))
                .corner_radius(8)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(RichText::new(&todo.title).color(theme::title())).wrap(),
                    )
                    .labelled_by(label.id);
                    if !todo.details.is_empty() {
                        details(ui, &todo.details, ui.available_width());
                    }
                    if !todo.images.is_empty() {
                        self.images.saved(ui, &todo.images);
                    }
                });
            ui.add_space(8.0);
            if let Some(error) = &sending.error {
                ui.add(egui::Label::new(RichText::new(error).color(theme::wait())).wrap());
            } else if !target.ready {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} is not ready for a message ({}). You can send this once it is.",
                            target.title,
                            target.state.to_lowercase()
                        ))
                        .color(theme::wait()),
                    )
                    .wrap(),
                );
            }
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Enter to send · Shift + Enter for a new line")
                        .size(11.0 * z)
                        .color(theme::subtle()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let clicked = ui
                        .add_enabled(target.ready, theme::primary("Send"))
                        .clicked();
                    send = target.ready && (clicked || enter);
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if cancel || response.should_close() {
            self.sending = None;
        } else if send {
            *action = Some(Action::Send(
                target.id,
                message_for(todo, &sending.message, self.images.root()),
            ));
        }
    }

    /// Opens an item for editing. Changes to the item already open are saved
    /// first, so clicking from one item to the next loses nothing.
    fn open(&mut self, todos: &[&Todo], id: Uuid, field: Field, action: &mut Option<Action>) {
        let unsaved = self.editing.as_ref().and_then(|editing| {
            let todo = todos.iter().find(|todo| todo.id == editing.id)?;
            editing.changes(todo)
        });
        if let Some(edit) = unsaved {
            // Whatever else was asked for in this frame goes first.
            if action.is_none() {
                *action = Some(edit);
                self.opening = Some((id, field));
            }
            return;
        }
        if let Some(todo) = todos.iter().find(|todo| todo.id == id) {
            self.editing = Some(Editing::new(id, &todo.title, &todo.details, Some(field)));
        }
    }

    /// One line to type a title into, and while it is in use a second for a
    /// description. Enter in the title adds a todo. Returns where it is.
    fn composer(
        &mut self,
        ui: &mut egui::Ui,
        owner: TodoOwner,
        action: &mut Option<Action>,
    ) -> egui::Rect {
        let id = ui.make_persistent_id(("new_todo", owner));
        let details_id = ui.make_persistent_id(("new_todo_details", owner));
        let (in_title, in_details) =
            ui.memory(|memory| (memory.has_focus(id), memory.has_focus(details_id)));
        let ready = !self.draft.trim().is_empty();
        // Enter adds from either line. Shift+Enter is for a new line.
        let enter = (in_title || in_details) && ui.input_mut(theme::submit_key);
        if in_title && ui.input_mut(new_line_key) {
            // The title is one line: its next line is the description.
            ui.memory_mut(|memory| memory.request_focus(details_id));
        }
        let idle = ui.memory(|memory| memory.focused().is_none());
        if std::mem::take(&mut self.focus_draft) && idle {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        // Choosing or removing an image leaves neither line in use.
        if in_title || in_details || (idle && !self.draft_images.is_empty()) {
            self.images.paste(ui, Place::Draft);
        }
        let mut add = (enter && ready).then_some(TodoKind::Todo);
        let mut attach = false;
        // Shown from the first click, so there is no need to know it is there,
        // and for as long as something is typed.
        let describe =
            in_title || in_details || !self.draft.is_empty() || !self.draft_details.is_empty();
        let frame = egui::Frame::new()
            .fill(theme::surface())
            .stroke(egui::Stroke::new(1.0, theme::edge()))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                let z = zoom(ui.ctx());
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0) * z;
                ui.spacing_mut().interact_size.y = ROW * z;
                let field = |ui: &mut egui::Ui, draft: &mut String| {
                    ui.add(
                        egui::TextEdit::singleline(draft)
                            .id(id)
                            .frame(egui::Frame::NONE)
                            .hint_text("Add a todo or a note…")
                            .char_limit(MAX_TODO_TITLE)
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(ui.available_width()),
                    );
                };
                let description = |ui: &mut egui::Ui, draft: &mut String| {
                    if describe {
                        ui.add(
                            egui::TextEdit::multiline(draft)
                                .id(details_id)
                                .frame(egui::Frame::NONE)
                                .hint_text(DESCRIPTION_HINT)
                                .char_limit(MAX_TODO_DETAILS)
                                .font(egui::FontId::proportional(DETAILS_SIZE * zoom(ui.ctx())))
                                .return_key(NEW_LINE)
                                .desired_rows(1)
                                .desired_width(ui.available_width()),
                        );
                    }
                };
                // A split pane can be too narrow for the field and both buttons.
                if ui.available_width() < 380.0 * z {
                    field(ui, &mut self.draft);
                    description(ui, &mut self.draft_details);
                    ui.horizontal(|ui| {
                        attach = attach_button(ui);
                        add = add_buttons(ui, ready, false).or(add);
                    });
                } else {
                    // Inside a row, so the right-aligned part is one line tall.
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // The buttons take their width first; the field gets the rest.
                            add = add_buttons(ui, ready, true).or(add);
                            attach = attach_button(ui);
                            field(ui, &mut self.draft);
                        });
                    });
                    description(ui, &mut self.draft_details);
                }
                if let Some(id) = self.images.editable(ui, &[], &self.draft_images) {
                    self.draft_images.retain(|image| image.id != id);
                }
            });
        if attach {
            self.images.pick(ui.ctx(), Place::Draft);
        }
        // An image just pasted or dropped belongs to the item being added.
        if self.images.reading(Place::Draft) {
            self.add_when_read = add.or(self.add_when_read);
            add = None;
        } else {
            add = add.or(self.add_when_read.take()).filter(|_| ready);
        }
        if let Some(kind) = add {
            *action = Some(Action::Add(
                kind,
                self.draft.trim().to_owned(),
                self.draft_details.trim().to_owned(),
                files(&self.draft_images),
            ));
            // The description line goes away once it is empty; typing carries on in the title.
            if in_details {
                ui.memory_mut(|memory| memory.request_focus(id));
            }
        }
        frame.response.rect
    }

    /// One item of the list. Returns where it is.
    fn item(
        &mut self,
        ui: &mut egui::Ui,
        todo: &Todo,
        offers: Offers<'_>,
        action: &mut Option<Action>,
        open: &mut Option<(Uuid, Field)>,
    ) -> egui::Rect {
        ui.push_id(todo.id, |ui| {
            if self.editing.as_ref().is_some_and(|e| e.id == todo.id) {
                return self.editor(ui, todo, action);
            }
            let (field, rect) = row(ui, todo, offers, &mut self.images, action);
            if let Some(field) = field {
                *open = Some((todo.id, field));
            }
            rect
        })
        .inner
    }

    /// The row opened up: its title, description and images, saved together.
    /// Returns where it is.
    fn editor(
        &mut self,
        ui: &mut egui::Ui,
        todo: &Todo,
        action: &mut Option<Action>,
    ) -> egui::Rect {
        let Some(editing) = &mut self.editing else {
            return egui::Rect::NOTHING;
        };
        let place = Place::Item(todo.id);
        let title_id = ui.make_persistent_id("title");
        let details_id = ui.make_persistent_id("details");
        let (in_title, in_details) =
            ui.memory(|memory| (memory.has_focus(title_id), memory.has_focus(details_id)));
        let focused = in_title || in_details;
        let cancel = focused
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // The keys of the line for a new item: Enter saves, Shift+Enter is a new line.
        let mut save = focused && ui.input_mut(theme::submit_key);
        if in_title && ui.input_mut(new_line_key) {
            ui.memory_mut(|memory| memory.request_focus(details_id));
        }
        if focused || ui.memory(|memory| memory.focused().is_none()) {
            self.images.paste(ui, place);
        }
        let mut close = cancel;
        let frame = egui::Frame::new()
            .fill(theme::surface())
            .stroke(egui::Stroke::new(1.0, theme::edge()))
            .corner_radius(8)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0 * zoom(ui.ctx());
                let title = ui.add(
                    egui::TextEdit::singleline(&mut editing.title)
                        .id(title_id)
                        .hint_text("Title")
                        .char_limit(MAX_TODO_TITLE)
                        .desired_width(f32::INFINITY),
                );
                let details = ui.add(
                    egui::TextEdit::multiline(&mut editing.details)
                        .id(details_id)
                        .hint_text(DESCRIPTION_HINT)
                        .char_limit(MAX_TODO_DETAILS)
                        .return_key(NEW_LINE)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                match editing.focus.take() {
                    Some(Field::Title) => title.request_focus(),
                    Some(Field::Details) => details.request_focus(),
                    None => {}
                }
                let kept = todo
                    .images
                    .iter()
                    .filter(|image| !editing.removed.contains(&image.id))
                    .collect::<Vec<_>>();
                if let Some(id) = self.images.editable(ui, &kept, &editing.added) {
                    if kept.iter().any(|image| image.id == id) {
                        editing.removed.push(id);
                    }
                    editing.added.retain(|image| image.id != id);
                }
                ui.horizontal(|ui| {
                    let valid = !editing.title.trim().is_empty();
                    if ui
                        .add_enabled(valid, egui::Button::new("Save"))
                        .on_hover_text("Save (Enter)")
                        .clicked()
                    {
                        save = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                    if attach_button(ui) {
                        self.images.pick(ui.ctx(), place);
                    }
                    save |= editing.save_when_read;
                    save &= valid;
                });
            });
        // An image just pasted or dropped belongs to what is being saved.
        editing.save_when_read = save && self.images.reading(place);
        save &= !editing.save_when_read;
        if close {
            self.editing = None;
        } else if save {
            match editing.changes(todo) {
                Some(edit) => *action = Some(edit),
                None => self.editing = None,
            }
        }
        frame.response.rect
    }
}

/// Shows where a dragged item would go, and moves it there once it is dropped.
fn reorder(ui: &mut egui::Ui, todos: &[&&Todo], rows: &[egui::Rect], action: &mut Option<Action>) {
    let Some(drag) = egui::DragAndDrop::payload::<DraggedTodo>(ui.ctx()) else {
        return;
    };
    // The drag may have started in another list that is showing.
    let Some(from) = todos.iter().position(|todo| todo.id == drag.0) else {
        return;
    };
    let pane = ui.clip_rect();
    let held = ui.input(|i| i.pointer.hover_pos().filter(|_| i.pointer.primary_down()));
    if let Some(pointer) = held {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let todo = todos[from];
        let summary = todo.details.lines().next().unwrap_or_default();
        paint_drag_preview(ui, pointer, rows[from].width(), &todo.title, summary);
        // Holding an item near an edge brings the rest of a long list into view.
        let above = (pane.top() + EDGE - pointer.y).clamp(0.0, EDGE);
        let below = (pointer.y - pane.bottom() + EDGE).clamp(0.0, EDGE);
        if above != below && pane.x_range().contains(pointer.x) {
            let points = (above - below) / EDGE * 900.0 * ui.input(|i| i.stable_dt.min(0.05));
            ui.scroll_with_delta_animation(
                egui::vec2(0.0, points),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx().request_repaint();
        }
    }
    if let Some(to) = reorder_target(ui, rows, from, pane) {
        let mut others = todos.iter().filter(|todo| todo.id != drag.0);
        *action = Some(Action::Move(drag.0, others.nth(to).map(|todo| todo.id)));
        ui.ctx().request_repaint();
    }
}

/// The button that chooses image files, by an item's other buttons.
fn attach_button(ui: &mut egui::Ui) -> bool {
    let z = zoom(ui.ctx());
    let response = ui.add(egui::Button::new("").min_size(egui::vec2(28.0 * z, 0.0)));
    let color = if response.hovered() {
        theme::title()
    } else {
        theme::subtle()
    };
    images::paint_icon(ui.painter(), response.rect.center(), z, color);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Attach images")
    });
    response
        .on_hover_text("Attach images. You can also paste one, or drop files here")
        .clicked()
}

/// "Add todo" then "Add note", as read from the left in either layout.
fn add_buttons(ui: &mut egui::Ui, ready: bool, right_to_left: bool) -> Option<TodoKind> {
    let mut buttons = [
        (
            TodoKind::Todo,
            "Add todo",
            "Add it to the list as something to do (Enter)",
        ),
        (
            TodoKind::Note,
            "Add note",
            "Add it as a note: kept in the list, with nothing to complete",
        ),
    ];
    if right_to_left {
        buttons.reverse();
    }
    let mut add = None;
    for (kind, label, hint) in buttons {
        if ui
            .add_enabled(ready, egui::Button::new(label))
            .on_hover_text(hint)
            .clicked()
        {
            add = Some(kind);
        }
    }
    add
}

/// One todo or note as a line of the list. Clicking its text opens it for
/// editing, and dragging it moves it. Returns the part that was clicked, which
/// is where the editor starts, and where the row is.
fn row(
    ui: &mut egui::Ui,
    todo: &Todo,
    offers: Offers<'_>,
    images: &mut Images,
    action: &mut Option<Action>,
) -> (Option<Field>, egui::Rect) {
    let dragged =
        egui::DragAndDrop::payload::<DraggedTodo>(ui.ctx()).is_some_and(|drag| drag.0 == todo.id);
    if dragged {
        ui.multiply_opacity(0.45);
    }
    let mut open = None;
    let mut choice = None;
    let z = zoom(ui.ctx());
    let mark_height = MARK.y * z;
    let quick_press = quick_drag_origin(ui);
    let background = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::new()
        .inner_margin(egui::Margin {
            left: (GRIP * z).round() as i8,
            right: 6,
            top: 5,
            bottom: 5,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The mark, a line of title and the menu button share one height.
            ui.spacing_mut().interact_size.y = mark_height;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0) * z;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0 * z;
                mark(ui, todo, action);
                let width = (ui.available_width() - 32.0 * z).max(40.0);
                let column = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(egui::vec2(width, mark_height), column, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 2.0 * z;
                    let text = ui.scope(|ui| {
                        ui.set_width(width);
                        // Centre a single line of title on the mark beside it.
                        ui.add_space(2.0 * z);
                        let mut title = RichText::new(&todo.title).size(14.0 * z);
                        title = if todo.done {
                            title.strikethrough().color(theme::subtle())
                        } else {
                            title.color(theme::title())
                        };
                        let title = ui.add(egui::Label::new(title).wrap().selectable(false));
                        if !todo.details.is_empty() {
                            details(ui, &todo.details, width);
                        }
                        title.rect.bottom()
                    });
                    // One click anywhere on the text, or beside a short title, opens the item.
                    let title_bottom = text.inner;
                    let sense = if todo.done {
                        egui::Sense::click()
                    } else {
                        egui::Sense::click_and_drag()
                    };
                    let id = ui.make_persistent_id("open");
                    let text = ui.interact(text.response.rect, id, sense);
                    if !todo.done {
                        drag_source(&text, todo, quick_press);
                    }
                    let text = text.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if text.clicked() {
                        let on_details = !todo.details.is_empty()
                            && text
                                .interact_pointer_pos()
                                .is_some_and(|pos| pos.y > title_bottom);
                        open = Some(if on_details {
                            Field::Details
                        } else {
                            Field::Title
                        });
                    }
                    theme::context_menu(&text)
                        .show(|ui| menu(ui, todo, offers, action, &mut choice));
                    if !todo.images.is_empty() {
                        images.saved(ui, &todo.images);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let (response, _) = theme::menu_button(
                        egui::Button::new("")
                            .min_size(egui::vec2(24.0 * z, mark_height))
                            .frame_when_inactive(false),
                    )
                    .ui(ui, |ui| menu(ui, todo, offers, action, &mut choice));
                    for x in [-4.0, 0.0, 4.0] {
                        ui.painter().circle_filled(
                            response.rect.center() + egui::vec2(x * z, 0.0),
                            1.2 * z,
                            theme::subtle(),
                        );
                    }
                    let label = format!("Actions for {}", todo.title);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
                    });
                    response.on_hover_text("Edit or delete");
                });
            });
        });
    let rect = frame.response.rect;
    let hovered = ui.rect_contains_pointer(rect) && !egui::DragAndDrop::has_any_payload(ui.ctx());
    if hovered {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(rect, 6, theme::hover()),
        );
    }
    if !todo.done {
        let grip = egui::Rect::from_min_size(rect.min, egui::vec2(GRIP * z, mark_height + 10.0));
        let id = ui.make_persistent_id("grip");
        let response = ui.interact(grip, id, egui::Sense::drag());
        drag_source(&response, todo, quick_press);
        if hovered || dragged {
            let color = if dragged {
                theme::accent()
            } else {
                theme::subtle()
            };
            paint_grip(ui.painter(), grip.center(), z, color);
        }
        response
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("Drag to reorder");
    }
    if choice == Some(Choice::Attach) {
        images.pick(ui.ctx(), Place::Item(todo.id));
    }
    // The menus' "Edit…" starts in the title, as renaming does.
    (
        open.or((choice == Some(Choice::Edit)).then_some(Field::Title)),
        rect,
    )
}

/// Makes a part of an item's row something to drag the item by.
fn drag_source(response: &egui::Response, todo: &Todo, quick_press: Option<egui::Pos2>) {
    if response.drag_started_by(egui::PointerButton::Primary)
        || quick_press.is_some_and(|pos| response.interact_rect.contains(pos))
    {
        egui::DragAndDrop::set_payload(&response.ctx, DraggedTodo(todo.id));
    }
}

/// What was chosen in an item's menu that its row or its list sees to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Choice {
    Edit,
    Attach,
}

/// The menu behind a row's ⋯ and its right click.
fn menu(
    ui: &mut egui::Ui,
    todo: &Todo,
    offers: Offers<'_>,
    action: &mut Option<Action>,
    choice: &mut Option<Choice>,
) {
    let z = zoom(ui.ctx());
    crate::settings::view::scale_style(ui, z);
    ui.set_min_width(140.0 * z);
    let start = offers.start && todo.is_open();
    let send = !offers.targets.is_empty() && todo.is_open();
    if start && ui.button("Start a session…").clicked() {
        *action = Some(Action::Start(todo.id));
        ui.close();
    }
    if send {
        ui.menu_button("Send to session", |ui| {
            crate::settings::view::scale_style(ui, z);
            ui.set_min_width(180.0 * z);
            ui.set_max_width(260.0 * z);
            egui::ScrollArea::vertical()
                .max_height(320.0 * z)
                .show(ui, |ui| {
                    for target in offers.targets {
                        // A session that is busy says so where a ready one says nothing.
                        let state = if target.ready { "" } else { target.state };
                        let session = egui::Button::new(&target.title)
                            .right_text(RichText::new(state).small().color(theme::subtle()))
                            .truncate();
                        if ui
                            .add_enabled(target.ready, session)
                            .on_disabled_hover_text(
                                "This session can take a message once it is ready for one",
                            )
                            .clicked()
                        {
                            *action = Some(Action::Pick(todo.id, target.id));
                            ui.close();
                        }
                    }
                });
        });
    }
    if start || send {
        ui.separator();
    }
    if ui.button("Edit…").clicked() {
        *choice = Some(Choice::Edit);
        ui.close();
    }
    if ui.button("Attach images…").clicked() {
        *choice = Some(Choice::Attach);
        ui.close();
    }
    if todo.kind == TodoKind::Todo {
        let label = if todo.done {
            "Mark as not done"
        } else {
            "Mark as done"
        };
        if ui.button(label).clicked() {
            *action = Some(Action::Complete(todo.id, !todo.done));
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Delete").clicked() {
        *action = Some(Action::Delete(todo.id));
        ui.close();
    }
}

/// The start of the description, under the title. Editing shows all of it.
fn details(ui: &mut egui::Ui, text: &str, width: f32) {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::FontId::proportional(DETAILS_SIZE * zoom(ui.ctx())),
        theme::subtle(),
        width,
    );
    job.wrap.max_rows = 3;
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley, theme::subtle());
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
}

/// What tells a todo from a note: a circle to tick, or a small page.
fn mark(ui: &mut egui::Ui, todo: &Todo, action: &mut Option<Action>) {
    let z = zoom(ui.ctx());
    if todo.kind == TodoKind::Note {
        let (rect, response) = ui.allocate_exact_size(MARK * z, egui::Sense::hover());
        let page = egui::Rect::from_center_size(rect.center(), egui::vec2(11.0, 13.0) * z);
        let stroke = egui::Stroke::new(1.2 * z, theme::subtle());
        ui.painter()
            .rect_stroke(page, 2.0 * z, stroke, egui::StrokeKind::Inside);
        for y in [-2.5, 0.5, 3.5] {
            ui.painter().line_segment(
                [
                    page.center() + egui::vec2(-2.5, y) * z,
                    page.center() + egui::vec2(2.5, y) * z,
                ],
                egui::Stroke::new(1.0 * z, theme::subtle()),
            );
        }
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, ui.is_enabled(), "Note"));
        response.on_hover_text("Note");
        return;
    }
    let (rect, response) = ui.allocate_exact_size(MARK * z, egui::Sense::click());
    let label = format!("Done: {}", todo.title);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), todo.done, &label)
    });
    let center = rect.center();
    if todo.done {
        ui.painter().circle_filled(center, 7.5 * z, theme::accent());
        ui.painter().line(
            vec![
                center + egui::vec2(-3.4, 0.3) * z,
                center + egui::vec2(-1.0, 2.7) * z,
                center + egui::vec2(3.6, -2.6) * z,
            ],
            egui::Stroke::new(1.6 * z, theme::inset()),
        );
    } else {
        let color = if response.hovered() {
            theme::accent()
        } else {
            theme::subtle()
        };
        ui.painter()
            .circle_stroke(center, 7.0 * z, egui::Stroke::new(1.5 * z, color));
    }
    if response
        .on_hover_text(if todo.done {
            "Mark as not done"
        } else {
            "Mark as done"
        })
        .clicked()
    {
        *action = Some(Action::Complete(todo.id, !todo.done));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::{Provider, SessionRole};

    fn fixture() -> (Workspace, TodoOwner) {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Forkyard", "/tmp/forkyard".into(), "")
            .unwrap();
        let session = workspace
            .create_session(project, "Builder", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        (workspace, TodoOwner::Session(session))
    }

    fn add(workspace: &mut Workspace, owner: TodoOwner, kind: TodoKind, title: &str) -> Uuid {
        workspace.add_todo(owner, kind, title, "").unwrap()
    }

    fn draw(
        ctx: &egui::Context,
        list: &mut TodoList,
        workspace: &Workspace,
        owner: TodoOwner,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::FullOutput, Option<Action>) {
        draw_with(ctx, list, workspace, owner, &[], size, events)
    }

    /// The same, in a project with sessions a todo can be sent to.
    fn draw_with(
        ctx: &egui::Context,
        list: &mut TodoList,
        workspace: &Workspace,
        owner: TodoOwner,
        targets: &[Target],
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::FullOutput, Option<Action>) {
        let mut area = egui::Rect::NOTHING;
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    area = ui.available_rect_before_wrap();
                    action = list.show(ui, workspace, owner, targets);
                });
            },
        );
        output.textures_delta.clear();
        (area, output, action)
    }

    fn texts(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn text_rect(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
        texts(output)
            .into_iter()
            .find_map(|(text, rect)| (text == label).then_some(rect))
    }

    fn rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        text_rect(output, label).unwrap_or_else(|| panic!("Missing text: {label}"))
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        key_with(egui::Modifiers::NONE, key)
    }

    fn key_with(modifiers: egui::Modifiers, key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]
    }

    const SIZE: egui::Vec2 = egui::vec2(900.0, 600.0);

    /// Where the circle or the page sits beside a row's title.
    fn mark_of(title: egui::Rect) -> egui::Pos2 {
        egui::pos2(title.left() - 18.0, title.center().y)
    }

    #[test]
    fn the_list_is_drawn_at_the_size_chosen_in_settings() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let mut list = TodoList::default();
        let mut measure = |scale: f32| {
            crate::settings::view::with_todos_scale(&ctx, scale, || {
                draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
                let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
                (
                    rect(&output, "Write the tests").height(),
                    rect(&output, "Add todo").height(),
                )
            })
        };
        let (title, button) = measure(1.0);
        let (larger_title, larger_button) = measure(1.4);
        assert!(larger_title > title * 1.3, "{title} → {larger_title}");
        assert!(larger_button > button * 1.3, "{button} → {larger_button}");
    }

    #[test]
    fn a_list_shows_only_its_own_items_with_finished_todos_folded_away() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let project = TodoOwner::Project(workspace.projects[0].id);
        let mut list = TodoList::default();
        let (_, output, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        assert!(action.is_none());
        assert!(text_rect(&output, "Nothing here yet").is_some());

        add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        add(&mut workspace, owner, TodoKind::Note, "Uses egui");
        let finished = add(&mut workspace, owner, TodoKind::Todo, "Read the code");
        workspace.complete_todo(finished, true).unwrap();
        add(&mut workspace, project, TodoKind::Todo, "On the project");
        assert_eq!(open_count(&workspace, owner), 1);
        assert_eq!(tab_label(&workspace, owner), "Todos (1)");
        assert_eq!(tab_label(&workspace, project), "Todos (1)");
        workspace.todos.retain(|todo| todo.owner != project);
        assert_eq!(tab_label(&workspace, project), "Todos");

        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        assert!(text_rect(&output, "Nothing here yet").is_none());
        let todo = rect(&output, "Write the tests");
        let note = rect(&output, "Uses egui");
        assert!(
            todo.top() < note.top(),
            "Items keep the order they were added in"
        );
        assert!(text_rect(&output, "On the project").is_none());
        assert!(text_rect(&output, "Read the code").is_none());
        let done = rect(&output, "Done (1)");
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(done.center()),
        );
        for _ in 0..20 {
            draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        }
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let reopened = rect(&output, "Read the code");
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(mark_of(reopened)),
        );
        assert_eq!(action, Some(Action::Complete(finished, false)));
    }

    #[test]
    fn typing_then_enter_adds_a_todo_and_each_button_adds_its_kind() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (workspace, owner) = fixture();
        let mut list = TodoList::default();
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let field = rect(&output, "Add a todo or a note…");
        // Nothing typed: neither Enter nor the buttons add anything.
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(field.center()),
        );
        let (_, output, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            key(egui::Key::Enter),
        );
        assert!(action.is_none());
        let add_todo = rect(&output, "Add todo").center();
        let add_note = rect(&output, "Add note").center();
        assert!(field.right() < add_todo.x && add_todo.x < add_note.x);
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(add_note));
        assert!(action.is_none());

        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(field.center()),
        );
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            vec![egui::Event::Text("  Fix the sidebar ".into())],
        );
        assert_eq!(list.draft, "  Fix the sidebar ");
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            key(egui::Key::Enter),
        );
        let added = |kind, details: &str| {
            Some(Action::Add(
                kind,
                "Fix the sidebar".into(),
                details.into(),
                vec![],
            ))
        };
        assert_eq!(action, added(TodoKind::Todo, ""));
        // The draft is cleared by whoever saves it, so a failed save loses nothing.
        assert_eq!(list.draft, "  Fix the sidebar ");
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(add_note));
        assert_eq!(action, added(TodoKind::Note, ""));
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(add_todo));
        assert_eq!(action, added(TodoKind::Todo, ""));

        // A description is typed on the line under the title. Enter adds from
        // there as it does from the title, and Shift+Enter starts a new line.
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let description = rect(&output, DESCRIPTION_HINT);
        assert!(description.top() > field.bottom() && description.left() < add_todo.x);
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(description.center()),
        );
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            vec![egui::Event::Text(" Hide it when narrow".into())],
        );
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            key_with(egui::Modifiers::SHIFT, egui::Key::Enter),
        );
        assert!(action.is_none());
        assert_eq!(list.draft_details, " Hide it when narrow\n");
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            vec![egui::Event::Text("Keep the tooltip".into())],
        );
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            key(egui::Key::Enter),
        );
        let details = "Hide it when narrow\nKeep the tooltip";
        assert_eq!(action, added(TodoKind::Todo, details));
        // Enter added the item, and no line.
        assert_eq!(list.draft_details, format!(" {details}"));
        // Typing carries on in the title, ready for the next item. Cmd+Enter adds too.
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            key_with(egui::Modifiers::COMMAND, egui::Key::Enter),
        );
        assert_eq!(action, added(TodoKind::Todo, details));
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            vec![egui::Event::Text("!".into())],
        );
        assert_eq!(list.draft, "  Fix the sidebar !");
    }

    #[test]
    fn shift_enter_adds_nothing_and_goes_from_a_title_to_its_description() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let todo = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let mut list = TodoList::default();
        let frame = |list: &mut TodoList, events| {
            let (_, output, action) = draw(&ctx, list, &workspace, owner, SIZE, events);
            (output, action)
        };
        let typed = |text: &str| vec![egui::Event::Text(text.into())];
        let shift_enter = || key_with(egui::Modifiers::SHIFT, egui::Key::Enter);
        frame(&mut list, vec![]);
        let (output, _) = frame(&mut list, vec![]);
        let field = rect(&output, "Add a todo or a note…").center();

        // A new item: the title is one line, so its new line is the description.
        frame(&mut list, click(field));
        frame(&mut list, typed("Fix the sidebar"));
        let (_, action) = frame(&mut list, shift_enter());
        assert!(action.is_none());
        frame(&mut list, vec![]);
        frame(&mut list, typed("Hide it"));
        assert_eq!(
            (&*list.draft, &*list.draft_details),
            ("Fix the sidebar", "Hide it")
        );
        let (_, action) = frame(&mut list, shift_enter());
        assert!(action.is_none());
        assert_eq!(list.draft_details, "Hide it\n");

        // An item being edited takes the same keys, and Enter saves it from either line.
        list.draft.clear();
        list.draft_details.clear();
        let (output, _) = frame(&mut list, vec![]);
        frame(&mut list, click(rect(&output, "Write the tests").center()));
        frame(&mut list, vec![]);
        frame(&mut list, typed(" twice"));
        let (_, action) = frame(&mut list, shift_enter());
        assert!(action.is_none() && list.editing.is_some());
        frame(&mut list, vec![]);
        frame(&mut list, typed("Once here"));
        let (_, action) = frame(&mut list, shift_enter());
        assert!(action.is_none());
        frame(&mut list, typed("and once there"));
        let editing = list.editing.as_ref().unwrap();
        assert_eq!(editing.details, "Once here\nand once there");
        let (_, action) = frame(&mut list, key(egui::Key::Enter));
        assert_eq!(
            action,
            Some(Action::Edit(
                todo,
                "Write the tests twice".into(),
                "Once here\nand once there".into(),
                TodoImageChanges::default()
            ))
        );
        assert_eq!(
            list.editing.as_ref().unwrap().details,
            "Once here\nand once there"
        );
    }

    #[test]
    fn the_description_line_shows_only_while_the_new_item_is_being_written() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let mut list = TodoList::default();
        let frame = |list: &mut TodoList, events| {
            draw(&ctx, list, &workspace, owner, SIZE, events);
            draw(&ctx, list, &workspace, owner, SIZE, vec![]).1
        };
        let output = frame(&mut list, vec![]);
        assert!(text_rect(&output, DESCRIPTION_HINT).is_none());
        let field = rect(&output, "Add a todo or a note…").center();
        let item = rect(&output, "Write the tests");

        // One click into the title shows it, before anything is typed.
        let output = frame(&mut list, click(field));
        assert!(text_rect(&output, DESCRIPTION_HINT).is_some());
        assert!(rect(&output, "Write the tests").top() > item.top());

        // Clicking away with nothing typed puts the single line back.
        let output = frame(&mut list, click(egui::pos2(450.0, 500.0)));
        assert!(text_rect(&output, DESCRIPTION_HINT).is_none());
        assert_eq!(rect(&output, "Write the tests"), item);

        // Something typed keeps it, wherever the keyboard is.
        list.draft = "Fix the sidebar".into();
        let output = frame(&mut list, vec![]);
        assert!(text_rect(&output, DESCRIPTION_HINT).is_some());
        list.draft.clear();
        list.draft_details = "Hide it when narrow".into();
        let output = frame(&mut list, vec![]);
        assert!(text_rect(&output, "Hide it when narrow").is_some());
    }

    #[test]
    fn a_todo_is_ticked_and_a_note_has_nothing_to_tick() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let todo = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        add(&mut workspace, owner, TodoKind::Note, "Uses egui");
        let mut list = TodoList::default();
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let title = rect(&output, "Write the tests");
        let note = rect(&output, "Uses egui");
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(mark_of(title)),
        );
        assert_eq!(action, Some(Action::Complete(todo, true)));
        let (_, _, action) = draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(mark_of(note)),
        );
        assert!(action.is_none() && list.editing.is_none());
    }

    #[test]
    fn one_click_opens_an_editor_for_the_title_and_description() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let todo = workspace
            .add_todo(owner, TodoKind::Todo, "Write the tests", "Cover the list")
            .unwrap();
        let bare = add(&mut workspace, owner, TodoKind::Note, "Uses egui");
        let mut list = TodoList::default();
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let title = rect(&output, "Write the tests");
        let description = rect(&output, "Cover the list");
        let short = rect(&output, "Uses egui");

        // The editor starts in the part that was clicked.
        let opened = |list: &mut TodoList, at: egui::Pos2| {
            list.editing = None;
            let (_, _, action) = draw(&ctx, list, &workspace, owner, SIZE, click(at));
            assert!(action.is_none());
            let editing = list.editing.as_ref().expect("Editor opened");
            (editing.id, editing.focus)
        };
        assert_eq!(
            opened(&mut list, description.center()),
            (todo, Some(Field::Details))
        );
        // Anywhere on the line counts, not just the words: an item with no
        // description opens to add one from the space beside its title.
        assert_eq!(
            opened(&mut list, short.right_center() + egui::vec2(200.0, 0.0)),
            (bare, Some(Field::Title))
        );
        assert_eq!(
            opened(&mut list, title.center()),
            (todo, Some(Field::Title))
        );
        let editing = list.editing.as_ref().unwrap();
        assert_eq!(
            (&*editing.title, &*editing.details),
            ("Write the tests", "Cover the list")
        );
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        assert!(list.editing.as_ref().unwrap().focus.is_none());
        let save = rect(&output, "Save").center();
        let cancel = rect(&output, "Cancel").center();

        // Saving what is already there just closes the editor.
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(save));
        assert!(action.is_none() && list.editing.is_none());

        let open = |list: &mut TodoList, title: &str, details: &str| {
            list.editing = Some(Editing::new(todo, title, details, None));
        };
        open(
            &mut list,
            " Write more tests ",
            "Cover the list\nand the page\n",
        );
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(save));
        assert_eq!(
            action,
            Some(Action::Edit(
                todo,
                "Write more tests".into(),
                "Cover the list\nand the page".into(),
                TodoImageChanges::default()
            ))
        );
        assert!(list.editing.is_some(), "Open until the save succeeds");

        // A blank title cannot be saved, and Cancel drops the edit.
        open(&mut list, "  ", "");
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(save));
        assert!(action.is_none() && list.editing.is_some());
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, click(cancel));
        assert!(action.is_none() && list.editing.is_none());

        // The editor closes when its item leaves this list, as when an agent claims it.
        open(&mut list, "Changed", "");
        workspace.todos[0].owner = TodoOwner::Project(workspace.projects[0].id);
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        assert!(list.editing.is_none());
    }

    #[test]
    fn opening_another_item_saves_the_one_being_edited() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let first = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let second = add(&mut workspace, owner, TodoKind::Todo, "Read the code");
        let mut list = TodoList::default();
        // Opens the first item with this typed into it, then clicks the second.
        let switch = |list: &mut TodoList, title: &str, details: &str| {
            *list = TodoList::default();
            list.editing = Some(Editing::new(first, title, details, None));
            draw(&ctx, list, &workspace, owner, SIZE, vec![]);
            let (_, output, _) = draw(&ctx, list, &workspace, owner, SIZE, vec![]);
            let other = rect(&output, "Read the code").center();
            draw(&ctx, list, &workspace, owner, SIZE, click(other)).2
        };
        let saved = |title: &str, details: &str| {
            Some(Action::Edit(
                first,
                title.into(),
                details.into(),
                TodoImageChanges::default(),
            ))
        };

        // Nothing typed: the other item opens at once.
        assert!(switch(&mut list, "Write the tests", "").is_none());
        assert_eq!(list.editing.as_ref().map(|e| e.id), Some(second));

        // A description typed and not yet saved is saved first.
        let action = switch(&mut list, "Write the tests", " Cover the list ");
        assert_eq!(action, saved("Write the tests", "Cover the list"));
        assert_eq!(list.editing.as_ref().map(|e| e.id), Some(first));
        // It saved, as `Lists::ui` records: the clicked item opens in its place.
        list.editing = None;
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let editing = list.editing.as_ref().expect("The clicked item opened");
        assert_eq!((editing.id, &*editing.title), (second, "Read the code"));
        assert!(list.opening.is_none());

        // It did not save: what was typed stays open, and the click is dropped.
        let action = switch(&mut list, "Write all the tests", "");
        assert_eq!(action, saved("Write all the tests", ""));
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let editing = list.editing.as_ref().unwrap();
        assert_eq!(
            (editing.id, &*editing.title),
            (first, "Write all the tests")
        );
        assert!(list.opening.is_none());
        list.editing = None;
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        assert!(list.editing.is_none());

        // A title left blank keeps the old one, so the description is not lost.
        let action = switch(&mut list, "  ", "Cover the list");
        assert_eq!(action, saved("Write the tests", "Cover the list"));
        assert!(switch(&mut list, "  ", "").is_none());
        assert_eq!(list.editing.as_ref().map(|e| e.id), Some(second));
    }

    #[test]
    fn the_menu_edits_completes_and_deletes() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let id = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let note = add(&mut workspace, owner, TodoKind::Note, "Uses egui");
        let start = std::cell::Cell::new(true);
        let show = |todo: &Todo, events: Vec<egui::Event>| {
            let offers = Offers {
                start: start.get(),
                targets: &[],
            };
            let (mut action, mut choice) = (None, None);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .show(ui, |ui| menu(ui, todo, offers, &mut action, &mut choice));
                },
            );
            output.textures_delta.clear();
            (output, action, choice)
        };
        let todo = workspace.todos[0].clone();
        show(&todo, vec![]);
        let (output, ..) = show(&todo, vec![]);
        let (_, action, choice) = show(&todo, click(rect(&output, "Edit…").center()));
        assert!(action.is_none() && choice == Some(Choice::Edit));
        let attach = rect(&output, "Attach images…").center();
        let (_, action, choice) = show(&todo, click(attach));
        assert!(action.is_none() && choice == Some(Choice::Attach));
        let (_, action, _) = show(&todo, click(rect(&output, "Mark as done").center()));
        assert_eq!(action, Some(Action::Complete(id, true)));
        let (_, action, _) = show(&todo, click(rect(&output, "Delete").center()));
        assert_eq!(action, Some(Action::Delete(id)));
        let (_, action, choice) = show(&todo, click(rect(&output, "Start a session…").center()));
        assert!(action == Some(Action::Start(id)) && choice.is_none());

        // Only a todo still to do starts a session, and only in a project of the user's.
        let mut finished = todo.clone();
        finished.done = true;
        show(&finished, vec![]);
        let (output, ..) = show(&finished, vec![]);
        assert!(text_rect(&output, "Start a session…").is_none());
        assert!(text_rect(&output, "Mark as not done").is_some());
        start.set(false);
        show(&todo, vec![]);
        let (output, ..) = show(&todo, vec![]);
        assert!(text_rect(&output, "Start a session…").is_none());
        assert!(text_rect(&output, "Edit…").is_some());
        start.set(true);

        let note_item = workspace.todos[1].clone();
        show(&note_item, vec![]);
        let (output, ..) = show(&note_item, vec![]);
        assert!(text_rect(&output, "Mark as done").is_none());
        assert!(text_rect(&output, "Start a session…").is_none());
        let (_, action, _) = show(&note_item, click(rect(&output, "Delete").center()));
        assert_eq!(action, Some(Action::Delete(note)));
    }

    #[test]
    fn a_session_started_from_a_todo_gets_its_text_in_the_todos_project() {
        let (mut workspace, owner) = fixture();
        let project = workspace.projects[0].id;
        let bare = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let described = workspace
            .add_todo(
                TodoOwner::Project(project),
                TodoKind::Todo,
                "Fix the sidebar",
                "Hide the gear button.\nKeep the tooltip.",
            )
            .unwrap();
        // A session's todo starts the new session beside it, in the same project.
        assert_eq!(
            StartSession::of(&workspace, bare, Path::new("/data")),
            Some(StartSession {
                project,
                prompt: "Write the tests".into()
            })
        );
        assert_eq!(
            StartSession::of(&workspace, described, Path::new("/data")),
            Some(StartSession {
                project,
                prompt: "Fix the sidebar\n\nHide the gear button.\nKeep the tooltip.".into()
            })
        );
        assert_eq!(
            StartSession::of(&workspace, Uuid::new_v4(), Path::new("/data")),
            None
        );

        // The list leaves the request for the app, which takes it once.
        let ctx = egui::Context::default();
        assert_eq!(StartSession::take(&ctx), None);
        let request = StartSession::of(&workspace, described, Path::new("/data")).unwrap();
        ctx.data_mut(|data| data.insert_temp(StartSession::id(), request.clone()));
        assert_eq!(StartSession::take(&ctx), Some(request));
        assert_eq!(StartSession::take(&ctx), None);
    }

    fn target(title: &str, state: &'static str, ready: bool) -> Target {
        Target {
            id: Uuid::new_v4(),
            title: title.into(),
            state,
            ready,
        }
    }

    #[test]
    fn the_menu_offers_the_sessions_a_todo_can_be_sent_to() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let id = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        add(&mut workspace, owner, TodoKind::Note, "Uses egui");
        let sessions = [
            target("Builder", "Ready", true),
            target("Sidebar redesign", "Working", false),
        ];
        let show = |todo: &Todo, targets: &[Target], events: Vec<egui::Event>| {
            let offers = Offers {
                start: false,
                targets,
            };
            let (mut action, mut choice) = (None, None);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .show(ui, |ui| menu(ui, todo, offers, &mut action, &mut choice));
                },
            );
            output.textures_delta.clear();
            (output, action)
        };
        let todo = workspace.todos[0].clone();
        show(&todo, &sessions, vec![]);
        let (output, _) = show(&todo, &sessions, vec![]);
        // The sessions are one level down, so the menu stays short.
        assert!(text_rect(&output, "Builder").is_none());
        show(
            &todo,
            &sessions,
            click(rect(&output, "Send to session").center()),
        );
        show(&todo, &sessions, vec![]);
        let (output, _) = show(&todo, &sessions, vec![]);
        // A session that cannot take a message says what it is doing, and is not chosen.
        assert!(text_rect(&output, "Working").is_some());
        assert!(text_rect(&output, "Ready").is_none());
        let (_, action) = show(
            &todo,
            &sessions,
            click(rect(&output, "Sidebar redesign").center()),
        );
        assert_eq!(action, None);
        // That click closed the list of sessions, as any click in a menu does.
        show(&todo, &sessions, vec![]);
        let (output, _) = show(&todo, &sessions, vec![]);
        if text_rect(&output, "Builder").is_none() {
            show(
                &todo,
                &sessions,
                click(rect(&output, "Send to session").center()),
            );
            show(&todo, &sessions, vec![]);
        }
        let (output, _) = show(&todo, &sessions, vec![]);
        let (_, action) = show(&todo, &sessions, click(rect(&output, "Builder").center()));
        assert_eq!(action, Some(Action::Pick(id, sessions[0].id)));

        // Nothing to send to in a project without sessions; a note and a finished todo stay put.
        show(&todo, &[], vec![]);
        let (output, _) = show(&todo, &[], vec![]);
        assert!(text_rect(&output, "Send to session").is_none());
        let mut finished = todo.clone();
        finished.done = true;
        for item in [&finished, &workspace.todos[1]] {
            show(item, &sessions, vec![]);
            let (output, _) = show(item, &sessions, vec![]);
            assert!(text_rect(&output, "Send to session").is_none());
            assert!(text_rect(&output, "Delete").is_some());
        }
    }

    #[test]
    fn a_todo_is_sent_with_the_users_message_or_a_short_one_in_its_place() {
        let (mut workspace, owner) = fixture();
        add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        workspace
            .add_todo(
                owner,
                TodoKind::Todo,
                "Fix the sidebar",
                "Hide the gear button.\nKeep the tooltip.",
            )
            .unwrap();
        let (bare, described) = (&workspace.todos[0], &workspace.todos[1]);
        assert_eq!(
            message_for(bare, "  ", Path::new("/data")),
            "Take a look at this task: Write the tests"
        );
        assert_eq!(
            message_for(described, "", Path::new("/data")),
            "Take a look at this task: Fix the sidebar\n\nHide the gear button.\nKeep the tooltip."
        );
        assert_eq!(
            message_for(
                described,
                " Do this after the tests pass.\n",
                Path::new("/data")
            ),
            "Do this after the tests pass.\n\nTask: Fix the sidebar\n\nHide the gear button.\nKeep the tooltip."
        );

        // An agent is told where a todo's images are, and opens them itself.
        let mut pictured = bare.clone();
        pictured.images = vec![saved_image("before.png"), saved_image("after.png")];
        let paths = pictured.images.iter().map(|image| image.id);
        let paths = paths
            .map(|id| format!("\n- /data/todo-images/{id}.png"))
            .collect::<String>();
        assert_eq!(
            message_for(&pictured, "", Path::new("/data")),
            format!("Take a look at this task: Write the tests\n\nAttached images:{paths}")
        );
        let todo = pictured.id;
        workspace.todos[0] = pictured;
        assert_eq!(
            StartSession::of(&workspace, todo, Path::new("/data"))
                .unwrap()
                .prompt,
            format!("Write the tests\n\nAttached images:{paths}")
        );
    }

    fn saved_image(name: &str) -> forkyard_core::TodoImage {
        forkyard_core::TodoImage {
            id: Uuid::new_v4(),
            name: name.into(),
            format: forkyard_core::ImageFormat::Png,
        }
    }

    fn picture() -> std::sync::Arc<egui::ColorImage> {
        std::sync::Arc::new(egui::ColorImage::filled([40, 20], egui::Color32::RED))
    }

    fn file(name: &str) -> NewTodoImage {
        NewTodoImage {
            name: name.into(),
            data: images::png(&picture()).unwrap(),
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn dragging_an_item_shows_where_it_will_go_and_moves_it_there() {
        let (mut workspace, owner) = fixture();
        let first = add(&mut workspace, owner, TodoKind::Todo, "First");
        let finished = add(&mut workspace, owner, TodoKind::Todo, "Finished");
        let second = add(&mut workspace, owner, TodoKind::Note, "Second");
        let third = add(&mut workspace, owner, TodoKind::Todo, "Third");
        workspace.complete_todo(finished, true).unwrap();
        let above = egui::vec2(0.0, -6.0);
        let below = egui::vec2(0.0, 6.0);
        // The item dragged, by its text or its grip, and where it is dropped.
        for (from, by_grip, onto, offset, expected) in [
            ("Third", false, "First", above, Some((third, Some(first)))),
            ("First", true, "Second", below, Some((first, Some(third)))),
            ("First", false, "Third", below, Some((first, None))),
            // Below the last item is the end, and above the first the start.
            ("First", false, "Third", below * 20.0, Some((first, None))),
            (
                "Third",
                false,
                "First",
                above * 8.0,
                Some((third, Some(first))),
            ),
            // Let go beside where it was, it stays.
            ("Second", false, "First", below, None),
            ("Second", true, "Second", below, None),
        ] {
            for fast in [false, true] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let mut list = TodoList::default();
                let mut frame = |events| {
                    let (_, output, action) =
                        draw(&ctx, &mut list, &workspace, owner, SIZE, events);
                    (output, action)
                };
                frame(vec![]);
                let (output, _) = frame(vec![]);
                let title = rect(&output, from);
                let start = if by_grip {
                    mark_of(title) - egui::vec2(MARK.x / 2.0 + GRIP / 2.0, 0.0)
                } else {
                    title.center()
                };
                let end = rect(&output, onto).center() + offset;
                let line = |output: &egui::FullOutput| {
                    output.shapes.iter().any(|shape| {
                        matches!(shape.shape, egui::Shape::LineSegment { stroke, .. }
                            if stroke == egui::Stroke::new(2.0, theme::accent()))
                    })
                };
                let action = if fast {
                    let moved = egui::Event::PointerMoved(end);
                    let press = [egui::Event::PointerMoved(start), button(start, true)];
                    frame([&press[..], &[moved, button(end, false)]].concat()).1
                } else {
                    frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
                    let nudge = start + egui::vec2(0.0, 10.0);
                    frame(vec![egui::Event::PointerMoved(nudge)]);
                    let (output, action) = frame(vec![egui::Event::PointerMoved(end)]);
                    assert!(line(&output) && action.is_none());
                    let titles = texts(&output);
                    let copies = titles.iter().filter(|(text, _)| text == from).count();
                    assert_eq!(copies, 2, "The item follows the pointer");
                    frame(vec![button(end, false)]).1
                };
                let expected = expected.map(|(id, before)| Action::Move(id, before));
                assert_eq!(action, expected, "{from} onto {onto}, fast: {fast}");
                let (output, action) = frame(vec![]);
                assert!(!line(&output) && action.is_none());
                assert!(list.editing.is_none(), "Dragging does not open the item");
                if let Some(Action::Move(id, before)) = expected {
                    let mut moved = workspace.clone();
                    moved.move_todo(id, before).unwrap();
                    assert_eq!(moved.todos.len(), 4);
                }
            }
        }
        assert_eq!(second, workspace.todos[2].id);
    }

    #[test]
    fn a_list_scrolls_while_an_item_is_held_near_its_edge() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        for index in 0..40 {
            add(
                &mut workspace,
                owner,
                TodoKind::Todo,
                &format!("Item {index}"),
            );
        }
        let mut list = TodoList::default();
        let size = egui::vec2(600.0, 300.0);
        let mut frame = |events| draw(&ctx, &mut list, &workspace, owner, size, events);
        frame(vec![]);
        let (area, output, _) = frame(vec![]);
        let start = rect(&output, "Item 1").center();
        let before = rect(&output, "Item 4").top();
        frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
        let edge = egui::pos2(start.x, area.bottom() - 4.0);
        for _ in 0..10 {
            frame(vec![egui::Event::PointerMoved(edge)]);
        }
        let (_, output, _) = frame(vec![]);
        assert!(text_rect(&output, "Item 4").is_none_or(|item| item.top() < before - 20.0));
        let (_, _, action) = frame(vec![button(edge, false)]);
        let Some(Action::Move(id, Some(next))) = action else {
            panic!("Not moved: {action:?}");
        };
        assert_eq!(id, workspace.todos[1].id);
        let next = workspace.todos.iter().position(|todo| todo.id == next);
        assert!(next.unwrap() > 8, "Dropped on an item that was out of view");
    }

    /// Draws until the images being read have arrived, then once more.
    fn settle(
        ctx: &egui::Context,
        list: &mut TodoList,
        workspace: &Workspace,
        owner: TodoOwner,
        place: Place,
    ) -> Option<Action> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while list.images.reading(place) {
            assert!(std::time::Instant::now() < deadline, "Images never arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
            let (_, _, action) = draw(ctx, list, workspace, owner, SIZE, vec![]);
            if action.is_some() {
                return action;
            }
        }
        draw(ctx, list, workspace, owner, SIZE, vec![]).2
    }

    #[test]
    fn a_pasted_image_is_added_with_the_new_item() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (workspace, owner) = fixture();
        let mut list = TodoList::default();
        let pasted = || vec![egui::Event::PasteImage(picture())];
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        // Nothing is being written here, so the image is not this list's.
        draw(&ctx, &mut list, &workspace, owner, SIZE, pasted());
        assert!(!list.images.reading(Place::Draft));

        let field = rect(&output, "Add a todo or a note…").center();
        draw(&ctx, &mut list, &workspace, owner, SIZE, click(field));
        let typed = vec![egui::Event::Text("Fix the sidebar".into())];
        draw(&ctx, &mut list, &workspace, owner, SIZE, typed);
        // Enter right after pasting waits for the image.
        let events = [pasted(), key(egui::Key::Enter)].concat();
        let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, SIZE, events);
        assert_eq!(action, None);
        let action = settle(&ctx, &mut list, &workspace, owner, Place::Draft);
        let Some(Action::Add(TodoKind::Todo, title, _, images)) = action else {
            panic!("Not added: {action:?}");
        };
        assert_eq!(title, "Fix the sidebar");
        assert_eq!(images, [file("Pasted image.png")]);
        assert_eq!(list.draft_images.len(), 1, "Kept until it is saved");

        // An image can come first: the title is then ready to be typed.
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut list = TodoList::default();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.png");
        std::fs::write(&path, file("").data).unwrap();
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        list.images.read_files(&ctx, Place::Draft, vec![path]);
        settle(&ctx, &mut list, &workspace, owner, Place::Draft);
        draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
        let typed = vec![egui::Event::Text("Look at this".into())];
        draw(&ctx, &mut list, &workspace, owner, SIZE, typed);
        assert_eq!(list.draft, "Look at this");
        assert!(list.error.is_none());
    }

    #[test]
    fn image_files_are_attached_and_others_are_refused_with_the_reason() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let id = add(&mut workspace, owner, TodoKind::Todo, "Fix the sidebar");
        let folder = tempfile::tempdir().unwrap();
        let (good, bad) = (folder.path().join("a.png"), folder.path().join("b.png"));
        std::fs::write(&good, file("").data).unwrap();
        std::fs::write(&bad, "not an image").unwrap();
        let mut list = TodoList::default();

        // On an item that is not open they are saved at once.
        let files = vec![good.clone(), bad];
        list.images.read_files(&ctx, Place::Item(id), files);
        let action = settle(&ctx, &mut list, &workspace, owner, Place::Item(id));
        assert_eq!(action, Some(Action::Attach(id, vec![file("a.png")])));
        assert_eq!(
            list.error.take().unwrap(),
            "b.png is not a PNG, JPEG, GIF or WebP image"
        );

        // On an open one they wait for Save, with the changes to its text.
        let old = saved_image("old.png");
        workspace.todos[0].images = vec![old.clone()];
        list.editing = Some(Editing::new(id, "Fix the sidebar", "Soon", None));
        list.images.read_files(&ctx, Place::Item(id), vec![good]);
        assert!(settle(&ctx, &mut list, &workspace, owner, Place::Item(id)).is_none());
        let editing = list.editing.as_mut().unwrap();
        editing.removed.push(old.id);
        let changes = TodoImageChanges {
            add: vec![file("a.png")],
            remove: vec![old.id],
        };
        assert_eq!(
            editing.changes(&workspace.todos[0]),
            Some(Action::Edit(
                id,
                "Fix the sidebar".into(),
                "Soon".into(),
                changes
            ))
        );

        // No more than the limit, counting those it has.
        let one = editing.added[0].clone();
        let mut waiting = vec![];
        let max = forkyard_core::MAX_TODO_IMAGES;
        let error = images::accept(&mut waiting, 1, vec![one; max]);
        assert_eq!(waiting.len(), max - 1);
        assert!(error.unwrap().contains("images to one item"));
    }

    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("Read from its path".into())
        }
    }

    #[test]
    fn files_dropped_on_an_item_go_to_it_and_others_to_the_new_one() {
        let (mut workspace, owner) = fixture();
        let first = add(&mut workspace, owner, TodoKind::Todo, "First");
        let finished = add(&mut workspace, owner, TodoKind::Todo, "Finished");
        workspace.complete_todo(finished, true).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.png");
        std::fs::write(&path, file("").data).unwrap();
        for on_item in [true, false] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut list = TodoList::default();
            draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
            let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, SIZE, vec![]);
            let (pos, place) = if on_item {
                (rect(&output, "First").center(), Place::Item(first))
            } else {
                (egui::pos2(400.0, 500.0), Place::Draft)
            };
            let moved = vec![egui::Event::PointerMoved(pos)];
            draw(&ctx, &mut list, &workspace, owner, SIZE, moved);
            let mut frame = |hovered_files, dropped_files| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                    hovered_files,
                    dropped_files,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        list.show(ui, &workspace, owner, &[]);
                    });
                });
                output.textures_delta.clear();
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Rect(rect)
                        if rect.stroke == egui::Stroke::new(2.0, theme::accent()))
                })
            };
            let hovered = |name: &str| egui::HoveredFile {
                path: Some(folder.path().join(name)),
                ..Default::default()
            };
            assert!(!frame(vec![hovered("notes.txt")], vec![]));
            assert!(frame(vec![hovered("a.png")], vec![]), "Shows where it goes");
            frame(vec![], vec![std::sync::Arc::new(Dropped(path.clone()))]);
            assert!(list.images.reading(place));
            let action = settle(&ctx, &mut list, &workspace, owner, place);
            let attached = Action::Attach(first, vec![file("a.png")]);
            assert_eq!(action, on_item.then_some(attached));
            assert_eq!(list.draft_images.len(), usize::from(!on_item));
        }
    }

    #[test]
    fn thumbnails_sit_under_the_text_and_come_off_in_the_editor() {
        let (mut workspace, owner) = fixture();
        let id = add(&mut workspace, owner, TodoKind::Todo, "Fix the sidebar");
        add(&mut workspace, owner, TodoKind::Todo, "Read the code");
        let folder = tempfile::tempdir().unwrap();
        let images = [saved_image("wide.png"), saved_image("missing.png")];
        let path = images[0].path(folder.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, file("").data).unwrap();
        workspace.todos[0].images = images.to_vec();
        for size in [SIZE, egui::vec2(260.0, 600.0)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut list = TodoList {
                images: Images::new(folder.path().into()),
                ..Default::default()
            };
            let thumbnails = |output: &egui::FullOutput| {
                let shapes = output.shapes.iter();
                shapes
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let output = loop {
                let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, size, vec![]);
                // The missing file leaves its space, and the other is drawn.
                if thumbnails(&output).len() == 1 {
                    break output;
                }
                assert!(std::time::Instant::now() < deadline, "Never drawn");
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let thumbnail = thumbnails(&output)[0];
            let title = rect(&output, "Fix the sidebar");
            assert!(title.bottom() <= thumbnail.top());
            assert!(thumbnail.bottom() < rect(&output, "Read the code").top());
            assert!(thumbnail.right() < size.x);

            // Opened, each has a button that takes it off once the edit is saved.
            let title = click(title.center());
            draw(&ctx, &mut list, &workspace, owner, size, title);
            draw(&ctx, &mut list, &workspace, owner, size, vec![]);
            let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, size, vec![]);
            let corner = thumbnails(&output)[0].right_top() + egui::vec2(-10.0, 10.0);
            draw(&ctx, &mut list, &workspace, owner, size, click(corner));
            assert_eq!(list.editing.as_ref().unwrap().removed, [images[0].id]);
            let (_, output, _) = draw(&ctx, &mut list, &workspace, owner, size, vec![]);
            assert!(thumbnails(&output).is_empty());
            let save = click(rect(&output, "Save").center());
            let (_, _, action) = draw(&ctx, &mut list, &workspace, owner, size, save);
            let changes = TodoImageChanges {
                add: vec![],
                remove: vec![images[0].id],
            };
            let title = "Fix the sidebar".to_owned();
            assert_eq!(
                action,
                Some(Action::Edit(id, title, String::new(), changes))
            );
        }
    }

    #[test]
    fn only_an_agent_waiting_for_a_message_is_sent_one() {
        use SessionStatus::*;
        // An agent in a terminal: running, and stopped for the user.
        assert!(takes_message(None, true, Idle));
        assert!(!takes_message(None, false, Idle));
        for busy in [Running, NeedsInput, Provisioning, Failed] {
            assert!(!takes_message(None, true, busy));
        }
        // An agent with a chat of its own goes by the chat, whatever the session says.
        assert!(takes_message(Some(ChatPhase::Ready), true, Running));
        for phase in [
            ChatPhase::Starting,
            ChatPhase::Working,
            ChatPhase::NeedsInput,
            ChatPhase::Failed,
            ChatPhase::Stopped,
        ] {
            assert!(!takes_message(Some(phase), true, Idle));
        }
    }

    #[test]
    fn choosing_a_session_asks_for_a_message_then_sends_the_todo() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (mut workspace, owner) = fixture();
        let id = add(&mut workspace, owner, TodoKind::Todo, "Write the tests");
        let mut sessions = [target("Builder", "Ready", true)];
        let session = sessions[0].id;
        let mut list = TodoList::default();
        let sending = |list: &mut TodoList| {
            list.sending = Some(Sending {
                todo: id,
                session,
                message: String::new(),
                focus: true,
                error: None,
            })
        };

        // Enter with nothing typed sends the todo with the short message.
        sending(&mut list);
        let frame = |list: &mut TodoList, sessions: &[Target], events| {
            draw_with(&ctx, list, &workspace, owner, sessions, SIZE, events)
        };
        frame(&mut list, &sessions, vec![]);
        let (_, output, action) = frame(&mut list, &sessions, vec![]);
        assert_eq!(action, None);
        assert!(text_rect(&output, "Send to Builder").is_some());
        let (.., action) = frame(&mut list, &sessions, key(egui::Key::Enter));
        assert_eq!(
            action,
            Some(Action::Send(
                session,
                "Take a look at this task: Write the tests".into()
            ))
        );
        // The box stays until the message has gone, so a failure can be read and retried.
        assert!(list.sending.is_some());

        // What is typed goes first, and the button sends as Enter does.
        // Shift+Enter is a new line in the message, and sends nothing.
        frame(
            &mut list,
            &sessions,
            vec![egui::Event::Text("After".into())],
        );
        let (.., action) = frame(
            &mut list,
            &sessions,
            key_with(egui::Modifiers::SHIFT, egui::Key::Enter),
        );
        assert_eq!(action, None);
        assert_eq!(list.sending.as_ref().unwrap().message, "After\n");
        frame(
            &mut list,
            &sessions,
            vec![egui::Event::Text("the build".into())],
        );
        let (_, output, _) = frame(&mut list, &sessions, vec![]);
        let (.., action) = frame(&mut list, &sessions, click(rect(&output, "Send").center()));
        assert_eq!(
            action,
            Some(Action::Send(
                session,
                "After\nthe build\n\nTask: Write the tests".into()
            ))
        );

        // A session that got busy meanwhile says so, and is sent nothing.
        sessions[0].ready = false;
        sessions[0].state = "Working";
        frame(&mut list, &sessions, vec![]);
        let (_, output, _) = frame(&mut list, &sessions, vec![]);
        assert!(
            texts(&output)
                .iter()
                .any(|(text, _)| text.contains("not ready for a message (working)"))
        );
        let (.., action) = frame(&mut list, &sessions, key(egui::Key::Enter));
        assert_eq!(action, None);
        let (.., action) = frame(&mut list, &sessions, click(rect(&output, "Send").center()));
        assert_eq!(action, None);

        // Cancel closes the box and sends nothing.
        let (.., action) = frame(
            &mut list,
            &sessions,
            click(rect(&output, "Cancel").center()),
        );
        assert!(action.is_none() && list.sending.is_none());
        let (_, output, _) = frame(&mut list, &sessions, vec![]);
        assert!(text_rect(&output, "Send to Builder").is_none());

        // The box goes with its session, or with its todo.
        sending(&mut list);
        frame(&mut list, &[], vec![]);
        assert!(list.sending.is_none());
        sending(&mut list);
        list.sending.as_mut().unwrap().todo = Uuid::new_v4();
        frame(&mut list, &sessions, vec![]);
        assert!(list.sending.is_none());
    }

    #[test]
    fn long_titles_and_details_stay_inside_wide_and_narrow_panes() {
        let title = "A very long todo title that has to wrap onto several lines in a narrow split pane without pushing its menu out of view";
        let details = "Details ".repeat(200);
        for size in [egui::vec2(240.0, 520.0), egui::vec2(1400.0, 800.0)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let (mut workspace, owner) = fixture();
            workspace
                .add_todo(owner, TodoKind::Todo, title, &details)
                .unwrap();
            add(&mut workspace, owner, TodoKind::Note, "Short note");
            let mut list = TodoList {
                draft: "Something typed".into(),
                ..Default::default()
            };
            draw(&ctx, &mut list, &workspace, owner, size, vec![]);
            let (area, output, _) = draw(&ctx, &mut list, &workspace, owner, size, vec![]);
            let texts = texts(&output);
            for label in ["Add todo", "Add note", "Short note", DESCRIPTION_HINT] {
                assert!(
                    texts.iter().any(|(text, _)| text == label),
                    "{label} at {size}"
                );
            }
            // The list fills a narrow pane and sits in the middle of a wide one.
            let width = area.width().min(MAX_WIDTH);
            let left = area.left() + ((area.width() - width) / 2.0).round();
            for (text, rect) in &texts {
                assert!(
                    rect.left() >= left - 0.5 && rect.right() <= left + width + 0.5,
                    "{text:?} leaves the list's column at {size}: {rect:?} in {area:?}"
                );
            }
            if area.width() > MAX_WIDTH {
                assert!(left - area.left() > 200.0, "Room on both sides at {size}");
                let edge = |label: &str| {
                    let (_, rect) = texts.iter().find(|(text, _)| text == label).unwrap();
                    *rect
                };
                let (typed, add_note) = (edge("Something typed"), edge("Add note"));
                assert!(
                    typed.left() - left < 24.0 && left + width - add_note.right() < 24.0,
                    "The line to add an item spans the column: {typed:?} to {add_note:?}"
                );
            }
            // Only the start of long details is shown under the title.
            let shown = texts
                .iter()
                .find(|(text, _)| text.starts_with("Details "))
                .expect("Details under the title");
            assert!(shown.1.height() < 60.0, "{:?}", shown.1);
        }
    }
}
