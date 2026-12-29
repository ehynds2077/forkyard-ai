//! The user's todos and notes for one project or one session. Agents read
//! these lists and claim todos; everything here is the user's own editing.
mod assign;
pub mod images;
pub(crate) mod reorder;
mod sections;

use crate::{
    app::panes::{SessionPane, SessionView},
    session::activity,
    shared::{
        controller::Controller,
        file_drop::{file_drag_position, is_image_path},
        theme,
    },
};
pub use assign::{project_row, session_row};
use eframe::egui::{self, RichText};
use forkyard_core::{
    MAX_TODO_DETAILS, MAX_TODO_TITLE, ProjectId, SessionId, SessionStatus, Todo, TodoKind,
    TodoOwner, TodoSection, Workspace,
};
use forkyard_protocol::agent::ChatPhase;
use forkyard_protocol::backend::{NewTodoImage, TodoImageChanges};
use images::{Images, NewImage, Place};
use reorder::{
    drag_position, held_over, insertion, paint_drag_preview, paint_grip, paint_insertion,
    paint_target, quick_drag_origin, scroll_near_edge,
};
use sections::{Adding, DraggedSection, Naming, Typed};
pub use sections::{folded as folded_sections, set_folded as set_folded_sections};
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

/// A session the user asked to start from a todo. The app opens its form for
/// a new session with this filled in, so the agent and the worktree can still
/// be chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct StartSession {
    pub project: ProjectId,
    /// The todo's title, its description, then where its images are: the
    /// session's first prompt.
    pub prompt: String,
    /// The todo, when the session can have it: an open todo on the project's
    /// list moves to the list of the session started for it.
    pub todo: Option<Uuid>,
}

impl StartSession {
    fn of(workspace: &Workspace, todo: Uuid, data_root: &Path) -> Option<Self> {
        let todo = workspace.todos.iter().find(|item| item.id == todo)?;
        let project = project_of(workspace, todo.owner)?;
        let mut prompt = todo.title.clone();
        push_body(&mut prompt, todo, data_root);
        Some(Self {
            project,
            prompt,
            todo: for_new_session(todo, project).then_some(todo.id),
        })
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

/// Whether a session started in a project now would be given this todo: one
/// that is still to do, on the project's own list.
pub fn for_new_session(todo: &Todo, project: ProjectId) -> bool {
    todo.is_open() && todo.owner == TodoOwner::Project(project)
}

/// The project a list belongs to: its own, or its session's.
fn project_of(workspace: &Workspace, owner: TodoOwner) -> Option<ProjectId> {
    match owner {
        TodoOwner::Project(project) => Some(project),
        TodoOwner::Session(session) => Some(workspace.session(session).ok()?.project_id),
    }
}

/// The project the todo being dragged can be dropped on, as can its sessions,
/// for whatever lists them to bring them into view.
pub fn dragged_to_sessions_of(ctx: &egui::Context) -> Option<ProjectId> {
    egui::DragAndDrop::payload::<DraggedTodo>(ctx)?.project
}

/// What a list does with the pointer, for the tests of what lists sessions.
#[cfg(test)]
pub mod testing {
    use super::*;

    /// Holds an item as its list does while it is dragged.
    pub fn hold(ctx: &egui::Context, todo: &Todo) {
        egui::DragAndDrop::set_payload(ctx, DraggedTodo::of(todo));
    }

    pub use super::assign::Place;

    /// What the row stands for that a todo let go of at a position is dropped on.
    pub fn dropped_on(ctx: &egui::Context, pos: egui::Pos2) -> Option<Place> {
        assign::row_at(ctx, pos).map(|row| row.place)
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
            Action::Place(id, section, before) => controller.place_todo(*id, *section, *before),
            Action::AddTo(section, title) => controller
                .add_todo_to_section(owner, *section, title)
                .map(drop),
            Action::AddSection(name) => controller.add_todo_section(owner, name).map(drop),
            Action::RenameSection(id, name) => controller.rename_todo_section(*id, name),
            Action::MoveSection(id, before) => controller.move_todo_section(*id, *before),
            Action::DeleteSection(id) => controller.delete_todo_section(*id),
            Action::Complete(id, done) => controller.complete_todo(*id, *done),
            Action::Delete(id) => controller.delete_todo(*id),
            Action::Send(session, text) => controller.send_message(*session, text),
            Action::Assign(id, session) => {
                let todo = controller.workspace.todos.iter().find(|t| t.id == *id);
                match todo.map(|todo| message_for(todo, "", &controller.data_root)) {
                    Some(text) => controller.assign_todo(*id, *session, &text),
                    None => Ok(()),
                }
            }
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
            // The line stays for the next todo of the section.
            (Ok(()), Action::AddTo(..)) => {
                if let Some(adding) = &mut list.adding {
                    adding.title.clear();
                    adding.focus = true;
                }
            }
            (Ok(()), Action::AddSection(_) | Action::RenameSection(..)) => list.naming = None,
            // The name stays in its field, to change and enter again.
            (Err(error), Action::AddSection(_) | Action::RenameSection(..)) => {
                if let Some(naming) = &mut list.naming {
                    naming.focus = true;
                }
                controller.notice = Some(format!("{error:#}"));
            }
            // The todo has left this list, so say where it went.
            (Ok(()), Action::Assign(_, session)) => {
                if let Ok(session) = controller.workspace.session(session) {
                    controller.notice = Some(format!(
                        "Sent to {}. The todo is on its list now.",
                        session.title
                    ));
                }
            }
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
    /// Put an item in front of another, or last, without changing its section.
    Move(Uuid, Option<Uuid>),
    /// File an item under a section, or under none, in front of another item
    /// filed there or after them all.
    Place(Uuid, Option<Uuid>, Option<Uuid>),
    /// Add a todo with this title under a section.
    AddTo(Uuid, String),
    /// Add a section with this name after those the list has.
    AddSection(String),
    RenameSection(Uuid, String),
    /// Put a section in front of another, or last.
    MoveSection(Uuid, Option<Uuid>),
    /// Take a section off the list. What is filed under it stays.
    DeleteSection(Uuid),
    Complete(Uuid, bool),
    Delete(Uuid),
    /// Start a session with this todo as its task.
    Start(Uuid),
    /// A session was chosen to send this todo to. The list asks for a message next.
    Pick(Uuid, SessionId),
    /// Send this text to a session.
    Send(SessionId, String),
    /// Move this todo to a session's list, and ask its agent to look at it.
    Assign(Uuid, SessionId),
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

/// The item being dragged: to another place in its list, or to a session.
struct DraggedTodo {
    id: Uuid,
    /// The project whose sessions can be given it. They take what their agents
    /// could claim: a todo on the project's list.
    project: Option<ProjectId>,
}

impl DraggedTodo {
    fn of(todo: &Todo) -> Self {
        let project = match todo.owner {
            TodoOwner::Project(project) if todo.kind == TodoKind::Todo => Some(project),
            _ => None,
        };
        Self {
            id: todo.id,
            project,
        }
    }
}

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
    /// The sections of the list, which an item can be filed under.
    sections: &'a [&'a TodoSection],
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
    /// The section whose name is being typed.
    naming: Option<Naming>,
    /// The section a todo is being typed under.
    adding: Option<Adding>,
    /// What was asked for in a frame that had something else to do first.
    later: Option<Action>,
    /// The finished todos are showing. They start folded away.
    show_done: bool,
}

/// As wide as the list gets. A wider pane has it in the middle.
const MAX_WIDTH: f32 = 900.0;
/// How far a row's background runs into the page's margin on each side, so
/// that the marks and the words of the list line up with the tabs over it.
const BLEED: f32 = 20.0;
/// The room at the start of a row before its mark, which holds its grip.
const LEAD: f32 = 20.0;
/// The room at the end of a row after its ⋯, whose dots end short of the
/// edge the list's words run to.
const TRAIL: f32 = 16.0;
/// The height of the line to type a new item into, and of its buttons.
const ROW: f32 = 26.0;
/// How close to the top or bottom of the list a dragged item scrolls it.
const EDGE: f32 = 36.0;
/// The width of the grip that shows a row can be dragged, just before its mark.
const GRIP: f32 = 16.0;
/// The space a todo's circle or a note's page takes at the start of its row.
const MARK: egui::Vec2 = egui::vec2(16.0, 22.0);
/// The room between a mark and the words beside it.
const GAP: f32 = 10.0;
/// The width of the ⋯ at the end of a row.
const MORE: f32 = 24.0;
/// How round the corners of a row's background are.
const ROUND: u8 = 8;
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

/// The room around what is in a row: its background starts ahead of the mark
/// and ends past the ⋯. `pad` is the room above and below.
fn row_margin(z: f32, pad: i8) -> egui::Margin {
    egui::Margin {
        left: (LEAD * z).round() as i8,
        right: (TRAIL * z).round() as i8,
        top: pad,
        bottom: pad,
    }
}

/// The room around the line a new item is typed into, whose buttons sit
/// close to its end.
fn field_margin(z: f32) -> egui::Margin {
    egui::Margin {
        left: (LEAD * z).round() as i8,
        right: 6,
        top: 5,
        bottom: 5,
    }
}

/// From a row's mark to the end of its ⋯ column: where the words of the
/// list are, without the room its background takes on each side.
fn words(row: egui::Rect, z: f32) -> egui::Rect {
    row.shrink2(egui::vec2(LEAD * z, 0.0))
}

/// Lays out something under a row's words, not under its mark.
fn under_words<R>(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut rect = ui.available_rect_before_wrap();
    rect.min.x += (MARK.x + GAP) * zoom(ui.ctx());
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), contents)
        .inner
}

/// Something a held item can be dropped on: where it is, and what draws
/// behind it.
#[derive(Clone, Copy)]
struct Landing {
    rect: egui::Rect,
    background: egui::layers::ShapeIdx,
}

/// The yellow square with a plus that starts the line a new item is typed
/// into. It takes the room of a mark, and hangs over it a little on each side.
fn add_mark(ui: &mut egui::Ui) -> egui::Response {
    let z = zoom(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(MARK.x, ROW) * z, egui::Sense::click());
    let square = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(20.0 * z));
    ui.painter().rect_filled(square, 6.0 * z, theme::yellow());
    let stroke = egui::Stroke::new(1.6 * z, theme::ink());
    for arm in [egui::vec2(4.5, 0.0), egui::vec2(0.0, 4.5)] {
        let arm = arm * z;
        ui.painter()
            .line_segment([square.center() - arm, square.center() + arm], stroke);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// What draws behind a line while it is typed into: a field, outlined in the
/// accent colour.
fn field_shape(rect: egui::Rect) -> egui::epaint::RectShape {
    egui::epaint::RectShape::new(
        rect,
        ROUND,
        theme::inset(),
        egui::Stroke::new(1.0, theme::accent()),
        egui::StrokeKind::Inside,
    )
}

/// "Add todo": the one coloured button of the page, once there is something
/// to add.
fn add_todo_button(ui: &mut egui::Ui, ready: bool) -> egui::Response {
    if !ready {
        return ui.add_enabled(false, egui::Button::new("Add todo"));
    }
    let label = RichText::new("Add todo")
        .font(theme::font(13.0 * zoom(ui.ctx()), theme::Weight::Semibold))
        .color(theme::ink());
    ui.add(
        egui::Button::new(label)
            .fill(theme::yellow())
            .stroke(egui::Stroke::NONE),
    )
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
        let sections = workspace.todo_sections(owner).collect::<Vec<_>>();
        // Another window can take a section away while this one types in it.
        let listed = |id: Uuid| sections.iter().any(|section| section.id == id);
        if self
            .naming
            .as_ref()
            .is_some_and(|naming| naming.section.is_some_and(|id| !listed(id)))
        {
            self.naming = None;
        }
        if self
            .adding
            .as_ref()
            .is_some_and(|adding| !listed(adding.section))
        {
            self.adding = None;
        }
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
        let offers = Offers {
            start,
            targets,
            sections: &sections,
        };
        // The backgrounds of the rows run into the page's margin on each side,
        // as far as the pane this is in has room for them.
        let page = ui.available_rect_before_wrap();
        let pane = ui.clip_rect();
        let outer = egui::Rect::from_x_y_ranges(
            (page.left() - BLEED).max(pane.left()).min(page.left())
                ..=(page.right() + BLEED).min(pane.right()).max(page.right()),
            page.y_range(),
        );
        let margin = (page.left() - outer.left(), outer.right() - page.right());
        let mut area = ui.new_child(egui::UiBuilder::new().id_salt("todos").max_rect(outer));
        egui::ScrollArea::vertical()
            .id_salt("todos")
            .auto_shrink([false, false])
            .show(&mut area, |ui| {
                let z = zoom(ui.ctx());
                crate::settings::view::scale_style(ui, z);
                // A column of a readable width, in the middle of a wide pane.
                let pane = ui.available_rect_before_wrap();
                let room = pane.width() - margin.0 - margin.1;
                let width = room.min(MAX_WIDTH * z);
                let left = pane.left() + margin.0 + ((room - width) / 2.0).round();
                // Each row starts ahead of the column, where its grip is.
                let rows = egui::Rect::from_x_y_ranges(
                    (left - LEAD * z).max(pane.left())
                        ..=(left + width + LEAD * z).min(pane.right()),
                    pane.y_range(),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(rows), |ui| {
                    self.items(ui, &todos, owner, offers, &mut action, &mut open);
                });
            });
        ui.allocate_rect(page, egui::Sense::hover());
        if action.is_none()
            && let Some(later) = self.later.take()
        {
            action = Some(later);
            ui.ctx().request_repaint();
        }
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

    /// Asks for something to be done, now or once what was asked for first in
    /// this frame has been done.
    fn ask(&mut self, action: &mut Option<Action>, wanted: Action) {
        if action.is_none() {
            *action = Some(wanted);
        } else {
            self.later = Some(wanted);
        }
    }

    /// The line to add an item, then the items: those in no section, each
    /// section under its heading, and the finished ones folded away.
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
        if todos.is_empty() && offers.sections.is_empty() {
            self.drop_files(ui, composer, &[]);
            ui.add_space(14.0 * z);
            // Its words start where the marks of a list would be.
            let column = words(ui.available_rect_before_wrap(), z);
            ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                ui.label(RichText::new("Nothing here yet").strong());
                ui.add(
                    egui::Label::new(
                        RichText::new(match owner {
                            TodoOwner::Project(_) => {
                                "Todos and notes for this project. An agent working in the project can read them and claim a todo for its session. Drag a todo onto a session in the sidebar to give it to that session, or onto the project to start a new session for it."
                            }
                            TodoOwner::Session(_) => {
                                "Todos and notes for this session. Its agent can read them, and can claim todos from the project's list."
                            }
                        })
                        .color(theme::subtle()),
                    )
                    .wrap(),
                );
            });
            ui.add_space(8.0 * z);
            self.add_section(ui, action);
            return;
        }
        let current = todos.iter().filter(|todo| !todo.done).collect::<Vec<_>>();
        let filed = |todo: &Todo| section_of(todo, offers.sections);
        let mut groups = Vec::with_capacity(offers.sections.len() + 1);
        let mut loose = Group::starting(ui.cursor().top(), None);
        for todo in current.iter().filter(|todo| filed(todo).is_none()) {
            let rect = self.item(ui, todo, offers, action, open);
            loose.push(todo, rect);
        }
        groups.push(loose);
        let mut folded = sections::folded(ui.ctx());
        for section in offers.sections {
            let items = current
                .iter()
                .filter(|todo| filed(todo) == Some(section.id))
                .map(|todo| **todo)
                .collect::<Vec<_>>();
            ui.add_space(10.0 * z);
            let group = ui
                .push_id(("section", section.id), |ui| {
                    self.section(ui, section, &items, &mut folded, offers, action, open)
                })
                .inner;
            groups.push(group);
        }
        ui.add_space(6.0 * z);
        self.add_section(ui, action);
        if let Some(refused) = drag_todo(ui, &groups, offers, action) {
            self.error = Some(refused);
        }
        drag_section(ui, &groups, action);
        let mut places = groups
            .iter()
            .flat_map(|group| group.rows.iter().map(|(todo, rect)| (todo.id, *rect)))
            .collect::<Vec<_>>();
        let done = todos.iter().filter(|todo| todo.done).collect::<Vec<_>>();
        if !done.is_empty() {
            ui.add_space(6.0 * z);
            if sections::plain_header(ui, "Done", done.len(), !self.show_done) {
                self.show_done = !self.show_done;
            }
            if self.show_done {
                ui.add_space(2.0 * z);
                for todo in done {
                    places.push((todo.id, self.item(ui, todo, offers, action, open)));
                }
            }
        }
        self.drop_files(ui, composer, &places);
    }

    /// One section: its heading, then what is filed under it unless it is folded.
    #[allow(clippy::too_many_arguments)]
    fn section<'a>(
        &mut self,
        ui: &mut egui::Ui,
        section: &'a TodoSection,
        items: &[&'a Todo],
        folded: &mut std::collections::BTreeSet<Uuid>,
        offers: Offers<'_>,
        action: &mut Option<Action>,
        open: &mut Option<(Uuid, Field)>,
    ) -> Group<'a> {
        let z = zoom(ui.ctx());
        let held = egui::DragAndDrop::payload::<DraggedSection>(ui.ctx())
            .is_some_and(|drag| drag.id == section.id);
        if held {
            ui.multiply_opacity(0.45);
        }
        let mut group = Group::starting(ui.cursor().top() - 4.0 * z, Some(section));
        let naming = self
            .naming
            .as_mut()
            .filter(|naming| naming.section == Some(section.id));
        let header = sections::header(
            ui,
            section,
            items.len(),
            folded.contains(&section.id),
            naming,
        );
        group.header = Some(header.place);
        group.bottom = header.place.rect.bottom();
        match header.named {
            Typed::Entered(name) if name != section.name => {
                self.ask(action, Action::RenameSection(section.id, name));
            }
            Typed::Entered(_) | Typed::Closed => self.naming = None,
            Typed::Typing => {}
        }
        let mut fold = None;
        if header.toggled {
            fold = Some(!folded.contains(&section.id));
        }
        match header.choice {
            Some(sections::Choice::Add) => {
                self.adding = Some(Adding {
                    section: section.id,
                    title: String::new(),
                    focus: true,
                });
                fold = Some(false);
            }
            Some(sections::Choice::Rename) => self.naming = Some(Naming::new(Some(section))),
            Some(sections::Choice::Delete) => *action = Some(Action::DeleteSection(section.id)),
            None => {}
        }
        if let Some(fold) = fold {
            if fold {
                folded.insert(section.id);
            } else {
                folded.remove(&section.id);
            }
            sections::set_folded(ui.ctx(), folded.clone());
        }
        group.folded = folded.contains(&section.id);
        if group.folded {
            return group;
        }
        ui.add_space(2.0 * z);
        for todo in items {
            let rect = self.item(ui, todo, offers, action, open);
            group.push(todo, rect);
        }
        if let Some(adding) = self
            .adding
            .as_mut()
            .filter(|adding| adding.section == section.id)
        {
            let (typed, rect) = sections::adding_row(ui, adding, &section.name);
            group.bottom = rect.bottom();
            match typed {
                Typed::Entered(title) => self.ask(action, Action::AddTo(section.id, title)),
                Typed::Closed => self.adding = None,
                Typed::Typing => {}
            }
        } else if group.rows.is_empty() {
            let place = sections::placeholder(ui);
            group.placeholder = Some(place);
            group.bottom = place.rect.bottom();
        }
        group
    }

    /// The line that adds a section, or the heading of one whose name is
    /// being typed.
    fn add_section(&mut self, ui: &mut egui::Ui, action: &mut Option<Action>) {
        let Some(naming) = self.naming.as_mut().filter(|n| n.section.is_none()) else {
            if sections::add_button(ui) {
                self.naming = Some(Naming::new(None));
            }
            return;
        };
        match sections::new_section(ui, naming) {
            Typed::Entered(name) => self.ask(action, Action::AddSection(name)),
            Typed::Closed => self.naming = None,
            Typed::Typing => {}
        }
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
        // At rest it is a plus and a few words. From the first click it is a
        // field with its buttons, for as long as it is typed into or holds
        // anything. A click on one of the buttons takes the keyboard from the
        // line, but only once this frame has drawn them for it to land on.
        let open = in_title
            || in_details
            || !self.draft.is_empty()
            || !self.draft_details.is_empty()
            || !self.draft_images.is_empty();
        let z = zoom(ui.ctx());
        let background = ui.painter().add(egui::Shape::Noop);
        let frame = egui::Frame::new()
            .inner_margin(field_margin(z))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0) * z;
                ui.spacing_mut().interact_size.y = ROW * z;
                ui.spacing_mut().item_spacing.x = 6.0 * z;
                let field = |ui: &mut egui::Ui, draft: &mut String| {
                    ui.add(
                        egui::TextEdit::singleline(draft)
                            .id(id)
                            .frame(egui::Frame::NONE)
                            .hint_text(
                                RichText::new("Add a todo or a note…").color(theme::subtle()),
                            )
                            .char_limit(MAX_TODO_TITLE)
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(ui.available_width()),
                    );
                };
                // A split pane can be too narrow for the field and its buttons.
                let narrow = ui.available_width() < 380.0 * z;
                // The plus, then the rest of the line where a row has its words.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = GAP * z;
                    let mark = add_mark(ui);
                    mark.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            ui.is_enabled(),
                            "Add a todo or a note",
                        )
                    });
                    if mark.clicked() {
                        ui.memory_mut(|memory| memory.request_focus(id));
                    }
                    if narrow {
                        field(ui, &mut self.draft);
                        return;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0 * z;
                        // The buttons take their width first; the field gets the rest.
                        if open {
                            add = add_buttons(ui, ready).or(add);
                            attach = attach_button(ui);
                        }
                        field(ui, &mut self.draft);
                    });
                });
                if open {
                    under_words(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.draft_details)
                                .id(details_id)
                                .frame(egui::Frame::NONE)
                                .hint_text(DESCRIPTION_HINT)
                                .char_limit(MAX_TODO_DETAILS)
                                .font(egui::FontId::proportional(DETAILS_SIZE * z))
                                .return_key(NEW_LINE)
                                .desired_rows(1)
                                .desired_width(ui.available_width()),
                        );
                        if narrow {
                            ui.horizontal(|ui| {
                                attach = attach_button(ui);
                                add = add_buttons(ui, ready).or(add);
                            });
                        }
                    });
                }
                if !self.draft_images.is_empty() {
                    let removed =
                        under_words(ui, |ui| self.images.editable(ui, &[], &self.draft_images));
                    if let Some(id) = removed {
                        self.draft_images.retain(|image| image.id != id);
                    }
                }
            });
        if open {
            ui.painter()
                .set(background, field_shape(frame.response.rect));
        }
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

/// Where a todo held over the sidebar would go.
#[derive(Clone, Copy)]
enum Over<'a> {
    /// To one of its project's sessions.
    Session(&'a Target),
    /// To a session started for it, once the user has chosen its agent.
    NewSession,
}

impl Over<'_> {
    /// Whether letting go here does something.
    fn ready(self) -> bool {
        match self {
            Over::Session(target) => target.ready,
            Over::NewSession => true,
        }
    }
}

/// The section of its list an item is filed under. A section the list does
/// not have is none.
fn section_of(todo: &Todo, sections: &[&TodoSection]) -> Option<Uuid> {
    todo.section
        .filter(|id| sections.iter().any(|section| section.id == *id))
}

/// A part of a list as it was drawn: what is in no section, or one section.
struct Group<'a> {
    section: Option<&'a TodoSection>,
    /// The section's heading.
    header: Option<Landing>,
    /// The section's items are not showing.
    folded: bool,
    /// The items that are showing, and where.
    rows: Vec<(&'a Todo, egui::Rect)>,
    /// What stands for the items of a section that has none.
    placeholder: Option<Landing>,
    /// Where it starts: a pointer from here to the next group is in this one.
    top: f32,
    bottom: f32,
}

impl<'a> Group<'a> {
    fn starting(top: f32, section: Option<&'a TodoSection>) -> Self {
        Self {
            section,
            header: None,
            folded: false,
            rows: vec![],
            placeholder: None,
            top,
            bottom: top,
        }
    }

    fn push(&mut self, todo: &'a Todo, rect: egui::Rect) {
        self.bottom = rect.bottom();
        self.rows.push((todo, rect));
    }

    fn id(&self) -> Option<Uuid> {
        self.section.map(|section| section.id)
    }
}

/// Where in a list a held item would go.
enum Slot {
    /// Under a section, after what it has: on its heading, or on the line
    /// that stands for the items of an empty one.
    Section(Landing),
    /// In front of the item at this place among the group's rows, or after
    /// them all.
    Before(usize),
    /// Out of every section, on a list that has nothing there yet.
    Loose,
}

/// The group a held item is over, and where in it.
fn slot_at(ui: &egui::Ui, groups: &[Group<'_>], pointer: egui::Pos2) -> (usize, Slot) {
    let index = groups
        .iter()
        .rposition(|group| group.top <= pointer.y)
        .unwrap_or(0);
    let group = &groups[index];
    // The line that shows where it would go is as wide as the list's words.
    let z = zoom(ui.ctx());
    let rows = group
        .rows
        .iter()
        .map(|(_, rect)| words(*rect, z))
        .collect::<Vec<_>>();
    let slot = match (group.header, group.placeholder) {
        (Some(header), _) if group.folded || pointer.y <= header.rect.bottom() => {
            Slot::Section(header)
        }
        (_, Some(placeholder)) => Slot::Section(placeholder),
        (Some(header), None) if rows.is_empty() => Slot::Section(header),
        (None, _) if rows.is_empty() => Slot::Loose,
        _ => Slot::Before(insertion(ui, &rows, pointer)),
    };
    (index, slot)
}

/// Shows where a dragged item would go, and takes it there once it is dropped:
/// to another place in its list, under one of the list's sections, to a
/// session of its project, or to a new session there. Returns why a session
/// could not be given it.
fn drag_todo(
    ui: &mut egui::Ui,
    groups: &[Group<'_>],
    offers: Offers<'_>,
    action: &mut Option<Action>,
) -> Option<String> {
    let drag = egui::DragAndDrop::payload::<DraggedTodo>(ui.ctx())?;
    // The drag may have started in another list that is showing.
    let (home, from) = groups.iter().enumerate().find_map(|(index, group)| {
        let row = group.rows.iter().position(|(todo, _)| todo.id == drag.id)?;
        Some((index, row))
    })?;
    let (todo, row) = groups[home].rows[from];
    // Over the row of its project or of one of the project's sessions, a todo
    // is on its way there.
    let over = drag_position(ui)
        .filter(|_| drag.project.is_some())
        .and_then(|(pointer, dropped)| {
            let row = assign::row_at(ui.ctx(), pointer)?;
            let over = match row.place {
                assign::Place::Session(session) => {
                    Over::Session(offers.targets.iter().find(|t| t.id == session)?)
                }
                assign::Place::Project(project) => {
                    (offers.start && drag.project == Some(project)).then_some(Over::NewSession)?
                }
            };
            Some((over, row, dropped))
        });
    let pane = ui.clip_rect();
    let held = ui.input(|i| i.pointer.hover_pos().filter(|_| i.pointer.primary_down()));
    if let Some(pointer) = held {
        let (cursor, summary) = match over {
            Some((Over::Session(target), ..)) if target.ready => (
                egui::CursorIcon::Grabbing,
                format!("Send to {}", target.title),
            ),
            Some((Over::Session(target), ..)) => (egui::CursorIcon::NoDrop, not_ready(target)),
            Some((Over::NewSession, ..)) => {
                (egui::CursorIcon::Grabbing, "Start a new session".to_owned())
            }
            None => (
                egui::CursorIcon::Grabbing,
                todo.details.lines().next().unwrap_or_default().to_owned(),
            ),
        };
        ui.ctx().set_cursor_icon(cursor);
        paint_drag_preview(ui, pointer, row.width(), &todo.title, &summary);
        scroll_near_edge(ui, pane, pointer, EDGE);
    }
    if let Some((over, row, dropped)) = over {
        row.paint_target(ui.ctx(), over.ready());
        if !dropped {
            return None;
        }
        ui.ctx().request_repaint();
        match over {
            Over::Session(target) if !target.ready => {
                return Some(format!(
                    "{} is {}, so the todo stayed on the project's list. Drop it there once it is ready.",
                    target.title,
                    not_ready(target).to_lowercase()
                ));
            }
            Over::Session(target) => *action = Some(Action::Assign(todo.id, target.id)),
            // As its menu does: the user chooses the agent before it starts.
            Over::NewSession => *action = Some(Action::Start(todo.id)),
        }
        return None;
    }
    let (pointer, dropped) = held_over(ui, pane)?;
    let (index, slot) = slot_at(ui, groups, pointer);
    let group = &groups[index];
    let moved = match slot {
        Slot::Section(place) => {
            paint_target(ui, place.rect, place.background);
            (index != home).then(|| Action::Place(todo.id, group.id(), None))
        }
        Slot::Loose => {
            let z = zoom(ui.ctx());
            let across = groups.iter().find_map(|group| group.header);
            let across = across.map_or(pane.x_range(), |header| words(header.rect, z).x_range());
            paint_insertion(ui, across, group.top + 2.0 * z);
            (index != home).then_some(Action::Place(todo.id, None, None))
        }
        Slot::Before(slot) => {
            let before = group.rows.get(slot).map(|(todo, _)| todo.id);
            if index != home {
                Some(Action::Place(todo.id, group.id(), before))
            } else {
                // Let go beside where it was, it stays.
                (slot != from && slot != from + 1).then_some(Action::Move(todo.id, before))
            }
        }
    };
    if dropped && let Some(moved) = moved {
        *action = Some(moved);
        ui.ctx().request_repaint();
    }
    None
}

/// Shows where a dragged section would go among the list's sections, and
/// takes it there once it is dropped.
fn drag_section(ui: &mut egui::Ui, groups: &[Group<'_>], action: &mut Option<Action>) {
    let Some(drag) = egui::DragAndDrop::payload::<DraggedSection>(ui.ctx()) else {
        return;
    };
    let blocks = groups
        .iter()
        .filter_map(|group| Some((group, group.section?, group.header?.rect)))
        .collect::<Vec<_>>();
    // The drag may have started in another list that is showing.
    let Some(from) = blocks
        .iter()
        .position(|(_, section, _)| section.id == drag.id)
    else {
        return;
    };
    let (group, section, header) = blocks[from];
    let pane = ui.clip_rect();
    let held = ui.input(|i| i.pointer.hover_pos().filter(|_| i.pointer.primary_down()));
    if let Some(pointer) = held {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let summary = match group.rows.len() {
            _ if group.folded => String::new(),
            0 => "Nothing in it".to_owned(),
            1 => "1 item".to_owned(),
            count => format!("{count} items"),
        };
        paint_drag_preview(ui, pointer, header.width(), &section.name, &summary);
        scroll_near_edge(ui, pane, pointer, EDGE);
    }
    let Some((pointer, dropped)) = held_over(ui, pane) else {
        return;
    };
    let middle = |group: &Group<'_>, header: egui::Rect| (header.top() + group.bottom) * 0.5;
    let slot = blocks.partition_point(|(group, _, header)| middle(group, *header) <= pointer.y);
    let gap = 4.0 * zoom(ui.ctx());
    let y = match blocks.get(slot) {
        Some((_, _, header)) => header.top() - gap,
        None => {
            blocks
                .last()
                .map_or(header.top(), |(group, ..)| group.bottom)
                + gap
        }
    };
    paint_insertion(ui, words(header, zoom(ui.ctx())).x_range(), y);
    if dropped && slot != from && slot != from + 1 {
        let before = blocks.get(slot).map(|(_, section, _)| section.id);
        *action = Some(Action::MoveSection(section.id, before));
        ui.ctx().request_repaint();
    }
}

/// Why a todo cannot be sent to a session now.
fn not_ready(target: &Target) -> String {
    format!("Not ready for a message ({})", target.state.to_lowercase())
}

/// The button that chooses image files, by an item's other buttons.
fn attach_button(ui: &mut egui::Ui) -> bool {
    let z = zoom(ui.ctx());
    let response = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(28.0 * z, 0.0))
            .frame_when_inactive(false),
    );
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

/// "Add todo", then "Add note" on its inner side: the button that Enter
/// presses is the first one from the edge the line's buttons are laid out from.
fn add_buttons(ui: &mut egui::Ui, ready: bool) -> Option<TodoKind> {
    let mut add = None;
    for kind in [TodoKind::Todo, TodoKind::Note] {
        let response = match kind {
            TodoKind::Todo => add_todo_button(ui, ready)
                .on_hover_text("Add it to the list as something to do (Enter)"),
            TodoKind::Note => {
                // An outline alone, beside the button that is filled in.
                let button = egui::Button::new("Add note").fill(egui::Color32::TRANSPARENT);
                ui.add_enabled(ready, button)
                    .on_hover_text("Add it as a note: kept in the list, with nothing to complete")
            }
        };
        if response.clicked() {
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
        egui::DragAndDrop::payload::<DraggedTodo>(ui.ctx()).is_some_and(|drag| drag.id == todo.id);
    if dragged {
        ui.multiply_opacity(0.45);
    }
    let mut open = None;
    let mut choice = None;
    let z = zoom(ui.ctx());
    let mark_height = MARK.y * z;
    let quick_press = quick_drag_origin(ui);
    let background = ui.painter().add(egui::Shape::Noop);
    // Where the ⋯ is, and whether it shows without the pointer on the row.
    let mut more = None;
    let frame = egui::Frame::new()
        .inner_margin(row_margin(z, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The mark, a line of title and the menu button share one height.
            ui.spacing_mut().interact_size.y = mark_height;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0) * z;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP * z;
                mark(ui, todo, action);
                let width = (ui.available_width() - (MORE + GAP) * z).max(40.0);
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
                    let (response, open) = theme::menu_button(
                        egui::Button::new("")
                            .min_size(egui::vec2(MORE * z, mark_height))
                            .frame_when_inactive(false),
                    )
                    .ui(ui, |ui| menu(ui, todo, offers, action, &mut choice));
                    more = Some((response.rect, open.is_some() || response.has_focus()));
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
    // Fainter than the band of a heading, which is filled in all the time.
    if hovered {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(rect, ROUND, theme::surface()),
        );
    }
    // The ⋯ shows on the row the pointer is on, and while its menu is open.
    if let Some((more, shown)) = more
        && (hovered || shown)
    {
        sections::paint_more(ui.painter(), more.center(), z, theme::subtle());
    }
    if !todo.done {
        let grip = egui::Rect::from_min_size(
            rect.min + egui::vec2((LEAD - GRIP) * z, 0.0),
            egui::vec2(GRIP * z, mark_height + 12.0),
        );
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
        // A todo an agent could claim can be handed to one of the sessions
        // listed, or to a new one.
        let claimable = DraggedTodo::of(todo).project.is_some();
        let hint = match (
            claimable && offers.start,
            claimable && !offers.targets.is_empty(),
        ) {
            (true, true) => {
                "Drag to reorder. Drop it on one of the project's sessions to send it there, or on the project to start a new session"
            }
            (true, false) => "Drag to reorder, or onto the project to start a new session",
            (false, true) => {
                "Drag to reorder, or onto one of the project's sessions to send it there"
            }
            (false, false) => "Drag to reorder",
        };
        response
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text(hint);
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
        egui::DragAndDrop::set_payload(&response.ctx, DraggedTodo::of(todo));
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
    if !offers.sections.is_empty() {
        let filed = section_of(todo, offers.sections);
        ui.menu_button("Move to section", |ui| {
            crate::settings::view::scale_style(ui, z);
            ui.set_min_width(160.0 * z);
            ui.set_max_width(260.0 * z);
            egui::ScrollArea::vertical()
                .max_height(320.0 * z)
                .show(ui, |ui| {
                    let none = std::iter::once((None, "No section"));
                    let named = offers
                        .sections
                        .iter()
                        .map(|section| (Some(section.id), &*section.name));
                    for (section, name) in none.chain(named) {
                        // Where it is now is marked, and choosing it changes nothing.
                        let here = section == filed;
                        let button = egui::Button::new(name).selected(here).truncate();
                        if ui.add(button).clicked() {
                            if !here {
                                *action = Some(Action::Place(todo.id, section, None));
                            }
                            ui.close();
                        }
                    }
                });
        });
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
        // Something is typed, so the line for a new item shows its buttons.
        let mut list = TodoList {
            draft: "Typed".into(),
            ..Default::default()
        };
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
        // What its tab counts: the todos of this list that are still to do.
        assert_eq!(open_count(&workspace, owner), 1);
        assert_eq!(open_count(&workspace, project), 1);
        workspace.todos.retain(|todo| todo.owner != project);
        assert_eq!(open_count(&workspace, project), 0);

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
        // The finished todos are under a heading of their own, which says how many.
        let done = rect(&output, "DONE");
        let count = rect(&output, "1");
        assert!(count.left() > done.right() && count.top() < done.bottom());
        draw(
            &ctx,
            &mut list,
            &workspace,
            owner,
            SIZE,
            click(done.center()),
        );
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
        // At rest the line is a plus and its words. Its buttons come with the
        // first click.
        assert!(text_rect(&output, "Add todo").is_none());
        assert!(text_rect(&output, "Add note").is_none());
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
        // "Add todo", which Enter presses, ends the line.
        assert!(field.right() < add_note.x && add_note.x < add_todo.x);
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
                sections: &[],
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
                prompt: "Write the tests".into(),
                // It stays with the session that has it.
                todo: None,
            })
        );
        assert_eq!(
            StartSession::of(&workspace, described, Path::new("/data")),
            Some(StartSession {
                project,
                prompt: "Fix the sidebar\n\nHide the gear button.\nKeep the tooltip.".into(),
                // One on the project's list goes to the session started for it.
                todo: Some(described),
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

        // A todo that is done stays where it is.
        workspace.complete_todo(described, true).unwrap();
        let done = StartSession::of(&workspace, described, Path::new("/data")).unwrap();
        assert_eq!(done.todo, None);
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
                sections: &[],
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

    /// The list beside rows of projects and sessions, as the sidebar lists
    /// them. Returns where those rows are.
    fn draw_beside(
        ctx: &egui::Context,
        list: &mut TodoList,
        workspace: &Workspace,
        owner: TodoOwner,
        targets: &[Target],
        places: &[assign::Place],
        events: Vec<egui::Event>,
    ) -> (Vec<egui::Rect>, egui::FullOutput, Option<Action>) {
        let mut rows = vec![];
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
                events,
                ..Default::default()
            },
            |ui| {
                egui::Panel::left("sessions")
                    .exact_size(200.0)
                    .show(ui, |ui| {
                        for place in places {
                            let size = egui::vec2(ui.available_width(), 30.0);
                            let (row, _) = ui.allocate_exact_size(size, egui::Sense::click());
                            match *place {
                                assign::Place::Session(session) => session_row(ui, session, row),
                                assign::Place::Project(project) => project_row(ui, project, row),
                            }
                            rows.push(row);
                        }
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    action = list.show(ui, workspace, owner, targets);
                });
            },
        );
        output.textures_delta.clear();
        (rows, output, action)
    }

    #[test]
    fn a_todo_dropped_on_a_session_of_its_project_goes_to_that_session() {
        let (mut workspace, own) = fixture();
        let project = TodoOwner::Project(workspace.projects[0].id);
        let todo = add(&mut workspace, project, TodoKind::Todo, "Fix the sidebar");
        let note = add(&mut workspace, project, TodoKind::Note, "Uses egui");
        let claimed = add(&mut workspace, own, TodoKind::Todo, "Claimed");
        let targets = [
            target("Builder", "Ready", true),
            target("Reviewer", "Working", false),
        ];
        let (builder, reviewer) = (targets[0].id, targets[1].id);
        // The last row is a session of another project.
        let sessions = [builder, reviewer, Uuid::new_v4()].map(assign::Place::Session);
        let marked = |output: &egui::FullOutput, row: egui::Rect, stroke: egui::Stroke| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Rect(shape)
                    if shape.rect == row && shape.stroke == stroke)
            })
        };
        let inviting = egui::Stroke::new(2.0, theme::accent());
        // The list, what is dragged, the row it is dropped on, and what comes of it.
        for (owner, from, onto, expected) in [
            (
                project,
                "Fix the sidebar",
                0,
                Some(Action::Assign(todo, builder)),
            ),
            // An agent that cannot be told of the todo is not given it.
            (project, "Fix the sidebar", 1, None),
            (project, "Fix the sidebar", 2, None),
            // What no agent could claim stays on its list.
            (project, "Uses egui", 0, None),
            (own, "Claimed", 0, None),
        ] {
            for fast in [false, true] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let mut list = TodoList::default();
                let frame = |list: &mut TodoList, events| {
                    draw_beside(&ctx, list, &workspace, owner, &targets, &sessions, events)
                };
                frame(&mut list, vec![]);
                let (rows, output, _) = frame(&mut list, vec![]);
                let start = rect(&output, from).center();
                let end = rows[onto].center();
                let case = format!("{from} onto row {onto}, fast: {fast}");
                let action = if fast {
                    let press = [egui::Event::PointerMoved(start), button(start, true)];
                    let drop = [egui::Event::PointerMoved(end), button(end, false)];
                    frame(&mut list, [press, drop].concat()).2
                } else {
                    frame(
                        &mut list,
                        vec![egui::Event::PointerMoved(start), button(start, true)],
                    );
                    let nudge = start + egui::vec2(0.0, 10.0);
                    frame(&mut list, vec![egui::Event::PointerMoved(nudge)]);
                    let (_, output, action) =
                        frame(&mut list, vec![egui::Event::PointerMoved(end)]);
                    assert_eq!(action, None, "{case}");
                    // The row says whether it takes the todo, and the todo says where it is going.
                    let held = texts(&output);
                    let says = |text: &str| held.iter().any(|(line, _)| line == text);
                    let offered = owner == project && from == "Fix the sidebar" && onto < 2;
                    assert_eq!(marked(&output, rows[onto], inviting), expected.is_some());
                    assert_eq!(says("Send to Builder"), expected.is_some(), "{case}");
                    assert_eq!(
                        says("Not ready for a message (working)"),
                        offered && expected.is_none(),
                        "{case}"
                    );
                    frame(&mut list, vec![button(end, false)]).2
                };
                assert_eq!(action, expected, "{case}");
                // Only a session that could have been given it says why it was not.
                let refused = list.error.take();
                assert_eq!(
                    refused.is_some(),
                    owner == project && from == "Fix the sidebar" && onto == 1,
                    "{case}: {refused:?}"
                );
                if let Some(refused) = refused {
                    assert_eq!(
                        refused,
                        "Reviewer is not ready for a message (working), so the todo stayed on the project's list. Drop it there once it is ready."
                    );
                }
                let (rows, output, action) = frame(&mut list, vec![]);
                assert!(action.is_none() && list.editing.is_none(), "{case}");
                assert!(!marked(&output, rows[onto], inviting), "{case}");
            }
        }
        assert_eq!(workspace.todos(project).count(), 2);
        assert!(workspace.todos.iter().any(|item| item.id == note));
        assert!(workspace.todos.iter().any(|item| item.id == claimed));
    }

    #[test]
    fn a_todo_dropped_on_its_project_asks_to_start_a_session_for_it() {
        let (mut workspace, own) = fixture();
        let home = workspace.projects[0].id;
        let project = TodoOwner::Project(home);
        let todo = add(&mut workspace, project, TodoKind::Todo, "Fix the sidebar");
        add(&mut workspace, project, TodoKind::Note, "Uses egui");
        add(&mut workspace, own, TodoKind::Todo, "Claimed");
        // The project's own row, then another project's.
        let places = [home, Uuid::new_v4()].map(assign::Place::Project);
        let inviting = egui::Stroke::new(2.0, theme::accent());
        let marked = |output: &egui::FullOutput, row: egui::Rect| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Rect(shape)
                    if shape.rect == row && shape.stroke == inviting)
            })
        };
        // The list, what is dragged, the row it is dropped on, and what comes of it.
        for (owner, from, onto, expected) in [
            (project, "Fix the sidebar", 0, Some(Action::Start(todo))),
            (project, "Fix the sidebar", 1, None),
            // What a new session could not be given stays on its list.
            (project, "Uses egui", 0, None),
            (own, "Claimed", 0, None),
        ] {
            for fast in [false, true] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let mut list = TodoList::default();
                let frame = |list: &mut TodoList, events| {
                    draw_beside(&ctx, list, &workspace, owner, &[], &places, events)
                };
                frame(&mut list, vec![]);
                let (rows, output, _) = frame(&mut list, vec![]);
                let start = rect(&output, from).center();
                let end = rows[onto].center();
                let case = format!("{from} onto row {onto}, fast: {fast}");
                let action = if fast {
                    let press = [egui::Event::PointerMoved(start), button(start, true)];
                    let drop = [egui::Event::PointerMoved(end), button(end, false)];
                    frame(&mut list, [press, drop].concat()).2
                } else {
                    frame(
                        &mut list,
                        vec![egui::Event::PointerMoved(start), button(start, true)],
                    );
                    let nudge = start + egui::vec2(0.0, 10.0);
                    frame(&mut list, vec![egui::Event::PointerMoved(nudge)]);
                    let (_, output, action) =
                        frame(&mut list, vec![egui::Event::PointerMoved(end)]);
                    assert_eq!(action, None, "{case}");
                    // The row invites the todo, and the todo says what dropping it does.
                    let says = texts(&output)
                        .iter()
                        .any(|(line, _)| line == "Start a new session");
                    assert_eq!(marked(&output, rows[onto]), expected.is_some(), "{case}");
                    assert_eq!(says, expected.is_some(), "{case}");
                    frame(&mut list, vec![button(end, false)]).2
                };
                assert_eq!(action, expected, "{case}");
                assert_eq!(list.error.take(), None, "{case}");
                let (rows, output, action) = frame(&mut list, vec![]);
                assert!(action.is_none() && list.editing.is_none(), "{case}");
                assert!(!marked(&output, rows[onto]), "{case}");
            }
        }
        // The todo stays on its list until the session is started.
        assert_eq!(workspace.todos(project).count(), 2);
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
            // The list fills a narrow pane and sits in the middle of a wide
            // one. Its rows start ahead of it and end past it, where the
            // window has the room, and nothing is drawn outside them.
            let width = area.width().min(MAX_WIDTH);
            let left = area.left() + ((area.width() - width) / 2.0).round();
            let rows = (left - LEAD).max(0.0)..=(left + width + LEAD).min(size.x);
            for (text, rect) in &texts {
                assert!(
                    rect.left() >= rows.start() - 0.5 && rect.right() <= rows.end() + 0.5,
                    "{text:?} leaves the list's rows at {size}: {rect:?} in {area:?}"
                );
            }
            let edge = |start: &str| {
                let (_, rect) = texts
                    .iter()
                    .find(|(text, _)| text.starts_with(start))
                    .unwrap();
                *rect
            };
            // What is typed and what is listed start on one edge, after the
            // marks, and the titles end before the ⋯ of their rows.
            let words = rows.start() + LEAD + MARK.x + GAP;
            for start in ["Something typed", "A very long", "Details ", "Short note"] {
                let rect = edge(start);
                assert!(
                    (rect.left() - words).abs() < 0.5 && rect.right() <= rows.end() - LEAD - MORE,
                    "{start:?} at {size}: {rect:?} in {rows:?}"
                );
            }
            if area.width() > MAX_WIDTH {
                assert!(left - area.left() > 200.0, "Room on both sides at {size}");
                let add_todo = edge("Add todo");
                assert!(
                    rows.end() - add_todo.right() < 24.0,
                    "The line to add an item runs to the end of the rows: {add_todo:?}"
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

    /// A list with an item in no section, two under Infrastructure, one under
    /// Urgent and none under Someday.
    struct Sectioned {
        workspace: Workspace,
        owner: TodoOwner,
        loose: Uuid,
        ci: Uuid,
        keys: Uuid,
        sidebar: Uuid,
        infra: Uuid,
        urgent: Uuid,
        someday: Uuid,
    }

    fn sectioned() -> Sectioned {
        let (mut workspace, owner) = fixture();
        let loose = add(&mut workspace, owner, TodoKind::Todo, "Loose");
        let ci = add(&mut workspace, owner, TodoKind::Todo, "Move CI");
        let keys = add(&mut workspace, owner, TodoKind::Note, "Rotate the keys");
        let sidebar = add(&mut workspace, owner, TodoKind::Todo, "Fix the sidebar");
        let mut section = |name| workspace.add_todo_section(owner, name).unwrap();
        let infra = section("Infrastructure");
        let urgent = section("Urgent");
        let someday = section("Someday");
        for (todo, section) in [(ci, infra), (keys, infra), (sidebar, urgent)] {
            workspace.place_todo(todo, Some(section), None).unwrap();
        }
        Sectioned {
            workspace,
            owner,
            loose,
            ci,
            keys,
            sidebar,
            infra,
            urgent,
            someday,
        }
    }

    fn right_click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    /// Where the + of a heading is, given where its name is: before the ⋯
    /// that ends its band, which runs past the column as far as there is room.
    fn plus_of(area: egui::Rect, name: egui::Rect) -> egui::Pos2 {
        let width = area.width().min(MAX_WIDTH);
        let right = area.left() + ((area.width() - width) / 2.0).round() + width;
        let end = (right + LEAD).min(SIZE.x);
        egui::pos2(end - TRAIL - MORE * 1.5 - 4.0, name.center().y)
    }

    #[test]
    fn sections_are_headings_with_their_items_under_them_and_fold_away() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut it = sectioned();
        let owner = it.owner;
        let mut list = TodoList::default();
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let down = [
            "Add a todo or a note…",
            "Loose",
            "INFRASTRUCTURE",
            "Move CI",
            "Rotate the keys",
            "URGENT",
            "Fix the sidebar",
            "SOMEDAY",
            "Drop a todo here",
            "Add section",
        ]
        .map(|label| rect(&output, label));
        assert!(
            down.windows(2)
                .all(|pair| pair[0].bottom() <= pair[1].top()),
            "{down:?}"
        );
        // Items line up under the names of their headings, which count them.
        assert!((down[2].left() - down[3].left()).abs() < 0.5);
        let counts = texts(&output)
            .into_iter()
            .filter(|(text, _)| text.parse::<usize>().is_ok())
            .map(|(text, count)| {
                let heading = down
                    .iter()
                    .find(|name| name.y_range().contains(count.center().y));
                assert!(heading.is_some_and(|name| count.left() > name.right()));
                text
            })
            .collect::<Vec<_>>();
        assert_eq!(counts, ["2", "1", "0"]);

        // A click folds a section in this window, and another unfolds it.
        let heading = down[2].center();
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, click(heading));
        let (_, output, action) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        assert!(action.is_none());
        assert_eq!(folded_sections(&ctx), [it.infra].into());
        for hidden in ["Move CI", "Rotate the keys"] {
            assert!(text_rect(&output, hidden).is_none(), "{hidden}");
        }
        assert!(rect(&output, "URGENT").top() < down[4].top());
        assert!(text_rect(&output, "Fix the sidebar").is_some());
        let heading = rect(&output, "INFRASTRUCTURE").center();
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, click(heading));
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        assert!(folded_sections(&ctx).is_empty());
        assert!(text_rect(&output, "Move CI").is_some());

        // A finished todo leaves its heading for the finished ones, and is
        // back under it when it is to do again.
        it.workspace.complete_todo(it.ci, true).unwrap();
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        assert!(text_rect(&output, "Move CI").is_none());
        let done = rect(&output, "DONE");
        assert!(done.top() > rect(&output, "Add section").bottom());
        draw(
            &ctx,
            &mut list,
            &it.workspace,
            owner,
            SIZE,
            click(done.center()),
        );
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        assert!(rect(&output, "Move CI").top() > done.bottom());

        // A section this list does not have files nothing: the item shows with the rest.
        it.workspace
            .todo_sections
            .retain(|section| section.id != it.urgent);
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        assert!(text_rect(&output, "URGENT").is_none());
        let stray = rect(&output, "Fix the sidebar");
        assert!(stray.top() < rect(&output, "INFRASTRUCTURE").top());
    }

    /// Whether something is marked as where a held item or section would go:
    /// a line between rows, or an outline around a heading.
    fn marks(output: &egui::FullOutput) -> (bool, bool) {
        let accent = |width| egui::Stroke::new(width, theme::accent());
        let line = output.shapes.iter().any(
            |shape| matches!(shape.shape, egui::Shape::LineSegment { stroke, .. } if stroke == accent(2.0)),
        );
        let around = accent(reorder::TARGET_OUTLINE);
        let outline = output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke == around));
        (line, outline)
    }

    /// Drags what is at one place to another, slowly enough to see where it
    /// would go on the way. Returns that, and what letting go asks for.
    fn drag(
        ctx: &egui::Context,
        list: &mut TodoList,
        workspace: &Workspace,
        owner: TodoOwner,
        start: egui::Pos2,
        end: egui::Pos2,
    ) -> ((bool, bool), Option<Action>) {
        let mut frame = |events| draw(ctx, list, workspace, owner, SIZE, events);
        frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
        frame(vec![egui::Event::PointerMoved(
            start + egui::vec2(0.0, 10.0),
        )]);
        let (_, output, action) = frame(vec![egui::Event::PointerMoved(end)]);
        assert!(action.is_none(), "Nothing moves before it is let go");
        let marks = marks(&output);
        let (_, _, action) = frame(vec![button(end, false)]);
        let (_, output, after) = frame(vec![]);
        assert!(after.is_none() && self::marks(&output) == (false, false));
        (marks, action)
    }

    #[test]
    fn dragging_an_item_files_it_under_the_section_it_is_dropped_in() {
        let it = sectioned();
        let (line, outline) = ((true, false), (false, true));
        let above = egui::vec2(0.0, -6.0);
        let below = egui::vec2(0.0, 6.0);
        let none = egui::Vec2::ZERO;
        let place = |todo, section, before| Some(Action::Place(todo, section, before));
        for (from, onto, offset, mark, expected) in [
            // On a heading, under that section after what it has.
            (
                "Loose",
                "INFRASTRUCTURE",
                none,
                outline,
                place(it.loose, Some(it.infra), None),
            ),
            // Among a section's items, at that place.
            (
                "Loose",
                "Rotate the keys",
                above,
                line,
                place(it.loose, Some(it.infra), Some(it.keys)),
            ),
            (
                "Loose",
                "Rotate the keys",
                below,
                line,
                place(it.loose, Some(it.infra), None),
            ),
            (
                "Fix the sidebar",
                "Move CI",
                above,
                line,
                place(it.sidebar, Some(it.infra), Some(it.ci)),
            ),
            // A section with nothing in it has a line to drop on.
            (
                "Loose",
                "Drop a todo here",
                none,
                outline,
                place(it.loose, Some(it.someday), None),
            ),
            (
                "Loose",
                "SOMEDAY",
                none,
                outline,
                place(it.loose, Some(it.someday), None),
            ),
            // Above the first heading, out of every section.
            (
                "Move CI",
                "Loose",
                above,
                line,
                place(it.ci, None, Some(it.loose)),
            ),
            ("Move CI", "Loose", below, line, place(it.ci, None, None)),
            // Within its section an item only changes place.
            (
                "Rotate the keys",
                "Move CI",
                above,
                line,
                Some(Action::Move(it.keys, Some(it.ci))),
            ),
            (
                "Move CI",
                "Rotate the keys",
                below,
                line,
                Some(Action::Move(it.ci, None)),
            ),
            // Where it is already, it stays.
            ("Move CI", "INFRASTRUCTURE", none, outline, None),
            ("Fix the sidebar", "URGENT", none, outline, None),
            ("Move CI", "Rotate the keys", above, line, None),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut list = TodoList::default();
            draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, vec![]);
            let (_, output, _) = draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, vec![]);
            let start = rect(&output, from).center();
            let end = rect(&output, onto).center() + offset;
            let (shown, action) = drag(&ctx, &mut list, &it.workspace, it.owner, start, end);
            assert_eq!(shown, mark, "{from} onto {onto}");
            assert_eq!(action, expected, "{from} onto {onto}");
            assert!(list.editing.is_none() && folded_sections(&ctx).is_empty());
            // What is asked for is something the list can do.
            let mut moved = it.workspace.clone();
            match expected {
                Some(Action::Place(id, section, before)) => {
                    moved.place_todo(id, section, before).unwrap();
                }
                Some(Action::Move(id, before)) => moved.move_todo(id, before).unwrap(),
                _ => {}
            }
        }
    }

    #[test]
    fn an_item_goes_under_a_folded_section_and_out_of_sections_on_a_list_with_none_out() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut it = sectioned();
        let owner = it.owner;
        let mut list = TodoList::default();
        set_folded_sections(&ctx, [it.infra].into());
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let start = rect(&output, "Loose").center();
        // On a folded heading, or under it where its items would be.
        for offset in [0.0, 14.0] {
            let end = rect(&output, "INFRASTRUCTURE").center() + egui::vec2(0.0, offset);
            let (shown, action) = drag(&ctx, &mut list, &it.workspace, owner, start, end);
            assert_eq!(shown, (false, true));
            assert_eq!(action, Some(Action::Place(it.loose, Some(it.infra), None)));
            assert_eq!(folded_sections(&ctx), [it.infra].into(), "It stays folded");
        }

        // With nothing out of the sections, the line to add an item is where
        // one is dropped to take it out of them.
        it.workspace
            .place_todo(it.loose, Some(it.urgent), None)
            .unwrap();
        set_folded_sections(&ctx, Default::default());
        draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let (_, output, _) = draw(&ctx, &mut list, &it.workspace, owner, SIZE, vec![]);
        let start = rect(&output, "Move CI").center();
        let end = rect(&output, "Add a todo or a note…").center();
        let (shown, action) = drag(&ctx, &mut list, &it.workspace, owner, start, end);
        assert_eq!(shown, (true, false));
        assert_eq!(action, Some(Action::Place(it.ci, None, None)));
    }

    #[test]
    fn dragging_a_heading_moves_its_section_among_the_others() {
        let it = sectioned();
        let above = egui::vec2(0.0, -8.0);
        let below = egui::vec2(0.0, 8.0);
        let none = egui::Vec2::ZERO;
        for (from, onto, offset, expected) in [
            (
                "URGENT",
                "INFRASTRUCTURE",
                above,
                Some((it.urgent, Some(it.infra))),
            ),
            (
                "SOMEDAY",
                "Move CI",
                none,
                Some((it.someday, Some(it.infra))),
            ),
            // Past the middle of a section is after it.
            (
                "INFRASTRUCTURE",
                "Fix the sidebar",
                below,
                Some((it.infra, Some(it.someday))),
            ),
            (
                "INFRASTRUCTURE",
                "Drop a todo here",
                below * 4.0,
                Some((it.infra, None)),
            ),
            ("URGENT", "Add section", none, Some((it.urgent, None))),
            // Let go beside where it was, it stays.
            ("URGENT", "Rotate the keys", below, None),
            ("URGENT", "SOMEDAY", above, None),
            ("SOMEDAY", "Add section", none, None),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut list = TodoList::default();
            draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, vec![]);
            let (_, output, _) = draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, vec![]);
            let start = rect(&output, from).center();
            let end = rect(&output, onto).center() + offset;
            let (shown, action) = drag(&ctx, &mut list, &it.workspace, it.owner, start, end);
            assert_eq!(shown, (true, false), "{from} onto {onto}");
            let expected = expected.map(|(id, before)| Action::MoveSection(id, before));
            assert_eq!(action, expected, "{from} onto {onto}");
            assert!(
                folded_sections(&ctx).is_empty(),
                "Dragging does not fold it"
            );
            if let Some(Action::MoveSection(id, before)) = expected {
                it.workspace.clone().move_todo_section(id, before).unwrap();
            }
        }
    }

    #[test]
    fn a_section_is_added_named_and_deleted_from_the_list() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let it = sectioned();
        let mut list = TodoList::default();
        let frame = |list: &mut TodoList, events| {
            let (area, output, action) = draw(&ctx, list, &it.workspace, it.owner, SIZE, events);
            (area, output, action)
        };
        let typed = |text: &str| vec![egui::Event::Text(text.into())];
        frame(&mut list, vec![]);
        let (_, output, _) = frame(&mut list, vec![]);
        let add_section = rect(&output, "Add section").center();

        // The line under the last section becomes a heading to name.
        frame(&mut list, click(add_section));
        frame(&mut list, vec![]);
        let (_, output, _) = frame(&mut list, vec![]);
        assert!(text_rect(&output, "Add section").is_none());
        let field = rect(&output, "Section name");
        assert!(field.top() > rect(&output, "Drop a todo here").bottom());
        // Enter with no name gives it up, and so does Escape with one.
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        assert!(action.is_none() && list.naming.is_none());
        frame(&mut list, vec![]);
        frame(&mut list, click(add_section));
        frame(&mut list, vec![]);
        frame(&mut list, typed("  Later "));
        assert_eq!(list.naming.as_ref().unwrap().name, "  Later ");
        let (_, _, action) = frame(&mut list, key(egui::Key::Escape));
        assert!(action.is_none() && list.naming.is_none());
        frame(&mut list, vec![]);
        frame(&mut list, click(add_section));
        frame(&mut list, vec![]);
        frame(&mut list, typed("  Later "));
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        assert_eq!(action, Some(Action::AddSection("Later".into())));
        // The name stays until it is saved, so a refused one can be changed.
        assert!(list.naming.is_some());
        // Clicking somewhere else keeps the name too.
        let (_, output, _) = frame(&mut list, vec![]);
        let elsewhere = rect(&output, "Loose").right_center() + egui::vec2(200.0, 0.0);
        frame(&mut list, click(elsewhere));
        let (_, _, action) = frame(&mut list, vec![]);
        assert_eq!(action, Some(Action::AddSection("Later".into())));
        list.naming = None;

        // A heading's menu renames its section, in the heading itself.
        let (_, output, _) = frame(&mut list, vec![]);
        let heading = rect(&output, "INFRASTRUCTURE").center();
        let choose = |list: &mut TodoList, item: &str| {
            let (_, output, _) = draw(&ctx, list, &it.workspace, it.owner, SIZE, vec![]);
            let heading = rect(&output, "INFRASTRUCTURE").center();
            draw(
                &ctx,
                list,
                &it.workspace,
                it.owner,
                SIZE,
                right_click(heading),
            );
            let (_, output, _) = draw(&ctx, list, &it.workspace, it.owner, SIZE, vec![]);
            let item = rect(&output, item).center();
            draw(&ctx, list, &it.workspace, it.owner, SIZE, click(item)).2
        };
        assert!(choose(&mut list, "Rename…").is_none());
        frame(&mut list, vec![]);
        let (_, output, _) = frame(&mut list, vec![]);
        assert!(text_rect(&output, "INFRASTRUCTURE").is_none());
        assert!(rect(&output, "Infrastructure").center().distance(heading) < 40.0);
        // Entered as it was, nothing is saved.
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        assert!(action.is_none() && list.naming.is_none());
        choose(&mut list, "Rename…");
        frame(&mut list, vec![]);
        frame(&mut list, vec![]);
        // The old name is selected, so typing replaces it.
        frame(&mut list, typed("Infra"));
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        assert_eq!(
            action,
            Some(Action::RenameSection(it.infra, "Infra".into()))
        );
        list.naming = None;

        // Deleting is asked for at once: what is filed there is kept.
        let action = choose(&mut list, "Delete section");
        assert_eq!(action, Some(Action::DeleteSection(it.infra)));

        // A section another window deleted takes the name being typed with it.
        choose(&mut list, "Rename…");
        assert!(list.naming.is_some());
        let mut gone = it.workspace.clone();
        gone.delete_todo_section(it.infra).unwrap();
        draw(&ctx, &mut list, &gone, it.owner, SIZE, vec![]);
        assert!(list.naming.is_none());
    }

    #[test]
    fn a_todo_is_typed_straight_into_a_section() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let it = sectioned();
        let mut list = TodoList::default();
        let frame =
            |list: &mut TodoList, events| draw(&ctx, list, &it.workspace, it.owner, SIZE, events);
        let typed = |text: &str| vec![egui::Event::Text(text.into())];
        set_folded_sections(&ctx, [it.infra].into());
        frame(&mut list, vec![]);
        let (area, output, _) = frame(&mut list, vec![]);
        let plus = plus_of(area, rect(&output, "INFRASTRUCTURE"));
        // The + of a folded section unfolds it, with a line to type at its end.
        frame(&mut list, click(plus));
        frame(&mut list, vec![]);
        let (_, output, _) = frame(&mut list, vec![]);
        assert!(folded_sections(&ctx).is_empty());
        let line = rect(&output, "Add a todo to Infrastructure…");
        assert!(line.top() > rect(&output, "Rotate the keys").bottom());
        assert!(line.bottom() < rect(&output, "URGENT").top());
        // Enter with nothing typed adds nothing.
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        assert!(action.is_none() && list.adding.is_some());
        frame(&mut list, typed(" Pin the toolchain "));
        let (_, _, action) = frame(&mut list, key(egui::Key::Enter));
        let added = Some(Action::AddTo(it.infra, "Pin the toolchain".into()));
        assert_eq!(action, added);
        // What was typed is cleared by whoever saves it, and Escape puts the line away.
        assert_eq!(list.adding.as_ref().unwrap().title, " Pin the toolchain ");
        let (_, _, action) = frame(&mut list, key(egui::Key::Escape));
        assert!(action.is_none() && list.adding.is_none());

        // In a section with nothing in it, the line takes the place of the one to drop on.
        let (area, output, _) = frame(&mut list, vec![]);
        frame(&mut list, click(plus_of(area, rect(&output, "SOMEDAY"))));
        frame(&mut list, vec![]);
        let (_, output, _) = frame(&mut list, vec![]);
        assert!(text_rect(&output, "Drop a todo here").is_none());
        assert!(text_rect(&output, "Add a todo to Someday…").is_some());
        // Left empty for somewhere else, it goes away.
        let elsewhere = rect(&output, "Loose").right_center() + egui::vec2(200.0, 0.0);
        frame(&mut list, click(elsewhere));
        frame(&mut list, vec![]);
        assert!(list.adding.is_none());
    }

    #[test]
    fn an_items_menu_moves_it_to_another_section() {
        let it = sectioned();
        let sections = it.workspace.todo_sections(it.owner).collect::<Vec<_>>();
        let show = |ctx: &egui::Context,
                    todo: &Todo,
                    sections: &[&TodoSection],
                    events: Vec<egui::Event>| {
            let offers = Offers {
                start: false,
                targets: &[],
                sections,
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
        let todo = |id| {
            it.workspace
                .todos
                .iter()
                .find(|todo| todo.id == id)
                .unwrap()
        };
        // A list with no sections has nowhere to move an item to.
        let ctx = egui::Context::default();
        theme::install(&ctx);
        show(&ctx, todo(it.ci), &[], vec![]);
        let (output, _) = show(&ctx, todo(it.ci), &[], vec![]);
        assert!(text_rect(&output, "Move to section").is_none());

        let names = ["No section", "Infrastructure", "Urgent", "Someday"];
        for (id, name, expected) in [
            (it.ci, 0, Some(Action::Place(it.ci, None, None))),
            // Where it is already.
            (it.ci, 1, None),
            (it.ci, 2, Some(Action::Place(it.ci, Some(it.urgent), None))),
            (it.ci, 3, Some(Action::Place(it.ci, Some(it.someday), None))),
            (it.loose, 0, None),
            (
                it.loose,
                3,
                Some(Action::Place(it.loose, Some(it.someday), None)),
            ),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            show(&ctx, todo(id), &sections, vec![]);
            let (output, _) = show(&ctx, todo(id), &sections, vec![]);
            let submenu = rect(&output, "Move to section").center();
            show(&ctx, todo(id), &sections, click(submenu));
            show(&ctx, todo(id), &sections, vec![]);
            let (output, _) = show(&ctx, todo(id), &sections, vec![]);
            let places = names.map(|name| rect(&output, name));
            assert!(
                places
                    .windows(2)
                    .all(|pair| pair[0].bottom() <= pair[1].top())
            );
            let (_, action) = show(&ctx, todo(id), &sections, click(places[name].center()));
            assert_eq!(action, expected, "{}", names[name]);
        }
    }

    #[test]
    fn a_heading_is_a_band_and_an_item_is_filled_in_only_under_the_pointer() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut it = sectioned();
        let finished = add(&mut it.workspace, it.owner, TodoKind::Todo, "Read the code");
        it.workspace.complete_todo(finished, true).unwrap();
        let mut list = TodoList::default();
        let mut frame = |events| draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, events).1;
        // Whether something is drawn on a background of this colour.
        let on = |output: &egui::FullOutput, fill: egui::Color32, label: &str| {
            let words = rect(output, label);
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Rect(band)
                    if band.fill == fill && band.rect.contains_rect(words))
            })
        };
        frame(vec![]);
        let output = frame(vec![]);
        for heading in ["INFRASTRUCTURE", "URGENT", "SOMEDAY", "DONE"] {
            assert!(on(&output, theme::hover(), heading), "{heading}");
        }
        for item in ["Loose", "Move CI", "Add section", "Drop a todo here"] {
            for fill in [theme::hover(), theme::edge(), theme::surface()] {
                assert!(!on(&output, fill, item), "{item}");
            }
        }
        // Under the pointer a band is lighter, and an item has a fainter one.
        for (label, fill) in [
            ("URGENT", theme::edge()),
            ("DONE", theme::edge()),
            ("Move CI", theme::surface()),
        ] {
            frame(vec![egui::Event::PointerMoved(
                rect(&output, label).center(),
            )]);
            let output = frame(vec![]);
            assert!(on(&output, fill, label), "{label}");
            assert!(
                on(&output, theme::hover(), "SOMEDAY"),
                "The others stay as they were"
            );
        }
    }

    #[test]
    fn a_rows_grip_and_menu_show_only_under_the_pointer() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let it = sectioned();
        let mut list = TodoList::default();
        let mut frame = |events| draw(&ctx, &mut list, &it.workspace, it.owner, SIZE, events).1;
        // The dots a grip and a ⋯ are made of.
        let dots = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Circle(dot) if dot.radius == 1.2 => Some(dot.center),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        frame(vec![]);
        let output = frame(vec![]);
        assert!(
            dots(&output).is_empty(),
            "A list at rest shows its words alone"
        );
        for label in ["Move CI", "INFRASTRUCTURE"] {
            let words = rect(&output, label);
            frame(vec![egui::Event::PointerMoved(words.center())]);
            let shown = dots(&frame(vec![]));
            // The six of a grip ahead of the row, and the three of a ⋯ at its end.
            assert_eq!(shown.len(), 9, "{label}: {shown:?}");
            assert!(
                shown
                    .iter()
                    .all(|dot| (dot.y - words.center().y).abs() < 12.0),
                "{label}: {shown:?}"
            );
            assert_eq!(shown.iter().filter(|dot| dot.x < words.left()).count(), 6);
            assert_eq!(shown.iter().filter(|dot| dot.x > words.right()).count(), 3);
        }
    }

    #[test]
    fn a_click_on_a_button_of_the_line_for_a_new_item_finds_it_there() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let (workspace, owner) = fixture();
        let mut list = TodoList::default();
        let mut frame = |events| draw(&ctx, &mut list, &workspace, owner, SIZE, events).1;
        frame(vec![]);
        let output = frame(vec![]);
        frame(click(rect(&output, "Add a todo or a note…").center()));
        let output = frame(vec![]);
        // A click on one of its buttons takes the keyboard from the line. The
        // buttons are still drawn for the click to land on, as the one for
        // images needs with nothing typed.
        let add_note = rect(&output, "Add note").center();
        let output = frame(click(add_note));
        assert!(text_rect(&output, "Add note").is_some());
        // After it, with nothing typed, the line is at rest again.
        let output = frame(vec![]);
        assert!(text_rect(&output, "Add note").is_none());
        assert!(text_rect(&output, "Add a todo or a note…").is_some());
    }
}
