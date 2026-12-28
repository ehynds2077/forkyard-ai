//! A project's saved commands: the Commands tab of its page, where the user
//! writes them and sees which are running, and the Run button a session's
//! toolbar starts, shows and stops them from.
use crate::shared::{controller::Controller, theme};
use eframe::egui::{self, RichText};
use forkyard_core::{
    MAX_COMMAND_LINE, MAX_COMMAND_NAME, Project, ProjectCommand, ProjectId, SessionId,
};
use std::collections::HashMap;
use uuid::Uuid;

/// As wide as the list gets. A wider page has it in the middle, as its todos are.
const MAX_WIDTH: f32 = 900.0;
/// The height of the line a new command is typed into, and of its button.
const ROW: f32 = 26.0;
/// The space the play mark takes at the start of a row.
const MARK: egui::Vec2 = egui::vec2(20.0, 22.0);
const LINE_SIZE: f32 = 12.0;
const NAME_HINT: &str = "Name, such as Dev server";
const LINE_HINT: &str = "Command, such as yarn dev";

/// What is typed but not yet saved, kept for each project while the window is open.
#[derive(Default)]
pub struct Commands {
    lists: HashMap<ProjectId, CommandList>,
}

impl Commands {
    /// Returns the session and terminal tab of a running command the user
    /// asked to see.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        controller: &mut Controller,
        project: ProjectId,
    ) -> Option<(SessionId, Uuid)> {
        let project = controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == project)
            .cloned()?;
        let running = running(controller, project.id, None);
        let list = self.lists.entry(project.id).or_default();
        match list.show(ui, &project, &running)? {
            Event::Save(change) => {
                match controller.set_project_commands(project.id, &change.commands, change.default)
                {
                    Ok(()) => list.saved(change.from),
                    // What was typed stays in place to correct and save again.
                    Err(error) => controller.notice = Some(format!("{error:#}")),
                }
                None
            }
            Event::Show(session, terminal) => Some((session, terminal)),
            Event::Stop(session, terminal) => {
                if let Err(error) = controller.close_terminal(session, terminal) {
                    controller.notice = Some(format!("{error:#}"));
                }
                None
            }
        }
    }
}

/// A project command that is starting or still going in one of its sessions.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub session: SessionId,
    /// The terminal tab it runs in.
    pub terminal: Uuid,
    /// The command it was started from. The user may have deleted it since.
    pub command: Uuid,
    /// The command's name when it was started, which its tab still carries.
    pub name: String,
    pub session_title: String,
}

/// What is running in the project's sessions, or in one of them, in the
/// order of the sessions and their tabs.
pub fn running(
    controller: &Controller,
    project: ProjectId,
    session: Option<SessionId>,
) -> Vec<Running> {
    let workspace = &controller.workspace;
    workspace
        .sessions
        .iter()
        .filter(|owner| owner.project_id == project && session.is_none_or(|only| only == owner.id))
        .flat_map(|owner| {
            workspace.session_terminals(owner.id).filter_map(|tab| {
                let command = tab.command?;
                controller
                    .runtime
                    .shells
                    .get(&tab.id)?
                    .is_running_command()
                    .then(|| Running {
                        session: owner.id,
                        terminal: tab.id,
                        command,
                        name: tab.title.clone(),
                        session_title: owner.title.clone(),
                    })
            })
        })
        .collect()
}

/// What the Commands tab asks of whoever shows it.
#[derive(Debug, PartialEq)]
enum Event {
    Save(Change),
    /// Show the terminal tab of a running command, in its session.
    Show(SessionId, Uuid),
    /// Stop a running command and close its terminal tab.
    Stop(SessionId, Uuid),
}

/// Where an edit was made, so that only what it came from is cleared once it is saved.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Composer,
    Editor,
    Menu,
}

/// A project's commands as one edit leaves them.
#[derive(Debug, PartialEq)]
struct Change {
    commands: Vec<ProjectCommand>,
    default: Option<Uuid>,
    from: Source,
}

impl Change {
    /// The commands as they are, with the Run button's command named. Until a
    /// default is chosen it is the first, and an edit must not move it.
    fn of(project: &Project, from: Source) -> Self {
        Self {
            commands: project.commands.clone(),
            default: project.default_command().map(|command| command.id),
            from,
        }
    }
}

struct Editing {
    id: Uuid,
    name: String,
    line: String,
    focus: bool,
}

/// What a row's menu, or a click on it, asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowAction {
    Edit,
    MakeDefault,
    MoveUp,
    MoveDown,
    Delete,
}

#[derive(Default)]
struct CommandList {
    name: String,
    line: String,
    editing: Option<Editing>,
}

impl CommandList {
    fn saved(&mut self, from: Source) {
        match from {
            Source::Composer => {
                self.name.clear();
                self.line.clear();
            }
            Source::Editor => self.editing = None,
            Source::Menu => {}
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, project: &Project, running: &[Running]) -> Option<Event> {
        let mut change = None;
        let mut event = None;
        // Another window can delete the command being edited.
        if let Some(editing) = &self.editing
            && !project.commands.iter().any(|c| c.id == editing.id)
        {
            self.editing = None;
        }
        egui::ScrollArea::vertical()
            .id_salt("commands")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let pane = ui.available_rect_before_wrap();
                let width = pane.width().min(MAX_WIDTH);
                let left = pane.left() + ((pane.width() - width) / 2.0).round();
                let column = egui::Rect::from_x_y_ranges(left..=left + width, pane.y_range());
                ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
                    self.items(ui, project, running, &mut change, &mut event);
                });
            });
        change.map(Event::Save).or(event)
    }

    fn items(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        running: &[Running],
        change: &mut Option<Change>,
        event: &mut Option<Event>,
    ) {
        ui.spacing_mut().item_spacing.y = 2.0;
        self.composer(ui, project, change);
        ui.add_space(10.0);
        let about = |ui: &mut egui::Ui, text: &str| {
            ui.add(egui::Label::new(RichText::new(text).color(theme::subtle())).wrap());
        };
        let heading = |ui: &mut egui::Ui, text: &str| {
            ui.label(
                RichText::new(text)
                    .size(11.5)
                    .strong()
                    .color(theme::subtle()),
            );
            ui.add_space(2.0);
        };
        // What is going right now comes first: it is what there is to stop.
        if !running.is_empty() {
            heading(ui, "Running");
            for run in running {
                if let Some(asked) = ui.push_id(run.terminal, |ui| running_row(ui, run)).inner {
                    *event = Some(asked);
                }
            }
            ui.add_space(12.0);
            if !project.commands.is_empty() {
                heading(ui, "Commands");
            }
        }
        if project.commands.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("No commands yet").strong());
            about(
                ui,
                "Save what you run in this project, such as its dev server, its build or its tests. A session’s Run button starts a command in that session’s folder, in a terminal tab of its own, and what is still running is listed here. Agents working in the project can list these commands and start them too.",
            );
            return;
        }
        let default = project.default_command().map(|command| command.id);
        let last = project.commands.len() - 1;
        for (index, command) in project.commands.iter().enumerate() {
            let action = ui
                .push_id(command.id, |ui| {
                    if self.editing.as_ref().is_some_and(|e| e.id == command.id) {
                        self.editor(ui, project, command, change);
                        None
                    } else {
                        row(
                            ui,
                            command,
                            default == Some(command.id),
                            running
                                .iter()
                                .filter(|run| run.command == command.id)
                                .count(),
                            index == 0,
                            index == last,
                        )
                    }
                })
                .inner;
            let Some(action) = action else {
                continue;
            };
            let mut next = Change::of(project, Source::Menu);
            match action {
                RowAction::Edit => {
                    self.editing = Some(Editing {
                        id: command.id,
                        name: command.name.clone(),
                        line: command.command.clone(),
                        focus: true,
                    });
                    continue;
                }
                RowAction::MakeDefault => next.default = Some(command.id),
                RowAction::MoveUp => next.commands.swap(index, index - 1),
                RowAction::MoveDown => next.commands.swap(index, index + 1),
                RowAction::Delete => {
                    next.commands.remove(index);
                    // The first command takes a deleted default's place.
                    next.default = next.default.filter(|id| *id != command.id);
                }
            }
            *change = Some(next);
        }
        ui.add_space(10.0);
        about(
            ui,
            "A session’s Run button starts these in that session’s folder, each in a terminal tab of its own. What is still running is listed here and in that button’s menu. Agents working in the project can list, start and stop them too.",
        );
    }

    /// A line for the name and one for what it runs. Enter in either adds the command.
    fn composer(&mut self, ui: &mut egui::Ui, project: &Project, change: &mut Option<Change>) {
        let name_id = ui.make_persistent_id(("new_command_name", project.id));
        let line_id = ui.make_persistent_id(("new_command_line", project.id));
        let (in_name, in_line) =
            ui.memory(|memory| (memory.has_focus(name_id), memory.has_focus(line_id)));
        let named = !self.name.trim().is_empty();
        let ready = named && !self.line.trim().is_empty();
        let enter = (in_name || in_line) && ui.input_mut(theme::submit_key);
        // Enter after the name goes on to what it runs.
        if enter && in_name && named && !ready {
            ui.memory_mut(|memory| memory.request_focus(line_id));
        }
        let mut add = enter && ready;
        egui::Frame::new()
            .fill(theme::surface())
            .stroke(egui::Stroke::new(1.0, theme::edge()))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
                ui.spacing_mut().interact_size.y = ROW;
                let name = |ui: &mut egui::Ui, text: &mut String, width: f32| {
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .id(name_id)
                            .frame(egui::Frame::NONE)
                            .hint_text(NAME_HINT)
                            .char_limit(MAX_COMMAND_NAME)
                            .align(egui::Align2::LEFT_CENTER)
                            .desired_width(width),
                    );
                };
                let line = |ui: &mut egui::Ui, text: &mut String, width: f32| {
                    ui.add(
                        egui::TextEdit::singleline(text)
                            .id(line_id)
                            .frame(egui::Frame::NONE)
                            .hint_text(LINE_HINT)
                            .char_limit(MAX_COMMAND_LINE)
                            .align(egui::Align2::LEFT_CENTER)
                            .font(egui::FontId::monospace(LINE_SIZE))
                            .desired_width(width),
                    );
                };
                let button = |ui: &mut egui::Ui| {
                    ui.add_enabled(ready, egui::Button::new("Add command"))
                        .on_hover_text("Add it to this project’s commands (Enter)")
                        .on_disabled_hover_text("Give the command a name and say what it runs")
                        .clicked()
                };
                // A narrow window has no room for both fields and the button in one row.
                if ui.available_width() < 520.0 {
                    name(ui, &mut self.name, ui.available_width());
                    line(ui, &mut self.line, ui.available_width());
                    add |= button(ui);
                } else {
                    ui.horizontal(|ui| {
                        // Left to right, so that Tab goes from the name to what it runs.
                        let label = ui.painter().layout_no_wrap(
                            "Add command".into(),
                            egui::TextStyle::Button.resolve(ui.style()),
                            theme::title(),
                        );
                        let spacing = ui.spacing().item_spacing.x;
                        let button_width = label.size().x + 2.0 * ui.spacing().button_padding.x;
                        let fields = ui.available_width() - button_width - 3.0 * spacing - 1.0;
                        let name_width = (fields * 0.3).clamp(130.0, 230.0);
                        name(ui, &mut self.name, name_width);
                        let (divider, _) = ui
                            .allocate_exact_size(egui::vec2(1.0, ROW - 8.0), egui::Sense::hover());
                        ui.painter().rect_filled(divider, 0, theme::edge());
                        line(ui, &mut self.line, (fields - name_width).max(80.0));
                        add |= button(ui);
                    });
                }
            });
        if add {
            let mut next = Change::of(project, Source::Composer);
            next.commands.push(ProjectCommand {
                id: Uuid::new_v4(),
                name: self.name.trim().to_owned(),
                command: self.line.trim().to_owned(),
            });
            *change = Some(next);
            // Ready for the next command's name.
            ui.memory_mut(|memory| memory.request_focus(name_id));
        }
    }

    /// The row opened up: its name and what it runs, saved together.
    fn editor(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        command: &ProjectCommand,
        change: &mut Option<Change>,
    ) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        let name_id = ui.make_persistent_id("name");
        let line_id = ui.make_persistent_id("line");
        let focused = ui.memory(|memory| memory.has_focus(name_id) || memory.has_focus(line_id));
        let cancel = focused
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut save = focused && ui.input_mut(theme::submit_key);
        let mut close = cancel;
        egui::Frame::new()
            .fill(theme::surface())
            .stroke(egui::Stroke::new(1.0, theme::edge()))
            .corner_radius(8)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let name = ui.add(
                    egui::TextEdit::singleline(&mut editing.name)
                        .id(name_id)
                        .hint_text("Name")
                        .char_limit(MAX_COMMAND_NAME)
                        .desired_width(f32::INFINITY),
                );
                // A long command wraps here, though it is still one line to the shell.
                ui.add(
                    egui::TextEdit::multiline(&mut editing.line)
                        .id(line_id)
                        .hint_text("Command")
                        .char_limit(MAX_COMMAND_LINE)
                        .font(egui::FontId::monospace(LINE_SIZE))
                        .desired_rows(1)
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut editing.focus) {
                    name.request_focus();
                }
                ui.horizontal(|ui| {
                    let valid = !editing.name.trim().is_empty() && !editing.line.trim().is_empty();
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
                    save &= valid;
                });
            });
        if close {
            self.editing = None;
        } else if save {
            let (name, line) = (editing.name.trim(), editing.line.trim());
            if name == command.name && line == command.command {
                self.editing = None;
                return;
            }
            let mut next = Change::of(project, Source::Editor);
            if let Some(saved) = next.commands.iter_mut().find(|c| c.id == command.id) {
                saved.name = name.to_owned();
                saved.command = line.to_owned();
            }
            *change = Some(next);
        }
    }
}

/// One command as a line of the list: its name, then what it runs. Clicking
/// it opens it for editing.
fn row(
    ui: &mut egui::Ui,
    command: &ProjectCommand,
    default: bool,
    running: usize,
    first: bool,
    last: bool,
) -> Option<RowAction> {
    let mut action = None;
    let background = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = MARK.y;
            ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (mark, _) = ui.allocate_exact_size(MARK, egui::Sense::hover());
                theme::paint_play(
                    ui.painter(),
                    mark.center(),
                    9.0,
                    if default {
                        theme::title()
                    } else {
                        theme::subtle()
                    },
                );
                let width = (ui.available_width() - 32.0).max(40.0);
                let text = ui.allocate_ui_with_layout(
                    egui::vec2(width, MARK.y),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        // Centre the name on the mark beside it.
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&command.name)
                                        .size(14.0)
                                        .color(theme::title()),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            if default {
                                ui.label(
                                    RichText::new("Default").size(11.0).color(theme::subtle()),
                                )
                                .on_hover_text("What a session’s Run button starts");
                            }
                            if running > 0 {
                                let label = if running == 1 {
                                    "Running".to_owned()
                                } else {
                                    format!("Running in {running} sessions")
                                };
                                ui.label(RichText::new(label).size(11.0).color(theme::live()));
                            }
                        });
                        command_line(ui, &command.command, width);
                    },
                );
                let text = ui
                    .interact(
                        text.response.rect,
                        ui.make_persistent_id("open"),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if text.clicked() {
                    action = Some(RowAction::Edit);
                }
                theme::context_menu(&text).show(|ui| menu(ui, default, first, last, &mut action));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    let (response, _) = theme::menu_button(
                        egui::Button::new("")
                            .min_size(egui::vec2(24.0, MARK.y))
                            .frame_when_inactive(false),
                    )
                    .ui(ui, |ui| menu(ui, default, first, last, &mut action));
                    for x in [-4.0, 0.0, 4.0] {
                        ui.painter().circle_filled(
                            response.rect.center() + egui::vec2(x, 0.0),
                            1.2,
                            theme::subtle(),
                        );
                    }
                    let label = format!("Actions for {}", command.name);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
                    });
                    response.on_hover_text("Edit, reorder or delete");
                });
            });
        });
    if ui.rect_contains_pointer(frame.response.rect) {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(frame.response.rect, 6, theme::hover()),
        );
    }
    action
}

/// A command that is going: its name and the session it runs in, with what
/// shows it and what stops it. Clicking the row shows it too.
fn running_row(ui: &mut egui::Ui, run: &Running) -> Option<Event> {
    let mut event = None;
    let background = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().interact_size.y = MARK.y;
            ui.spacing_mut().button_padding = egui::vec2(8.0, 2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (mark, _) = ui.allocate_exact_size(MARK, egui::Sense::hover());
                theme::paint_running(ui.painter(), mark.center(), theme::live());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("Stop")
                        .on_hover_text("Stop it and close its terminal tab")
                        .clicked()
                    {
                        event = Some(Event::Stop(run.session, run.terminal));
                    }
                    if ui
                        .button("Show")
                        .on_hover_text("Open its terminal tab, in its session")
                        .clicked()
                    {
                        event = Some(Event::Show(run.session, run.terminal));
                    }
                    // The name and its session take the room that is left.
                    let text =
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&run.name).size(14.0).color(theme::title()),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("in {}", run.session_title))
                                        .color(theme::subtle()),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        });
                    let text = ui
                        .interact(
                            text.response.rect,
                            ui.make_persistent_id("show"),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if text.clicked() {
                        event = Some(Event::Show(run.session, run.terminal));
                    }
                });
            });
        });
    if ui.rect_contains_pointer(frame.response.rect) {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(frame.response.rect, 6, theme::hover()),
        );
    }
    event
}

/// The menu behind a row's ⋯ and its right click.
fn menu(ui: &mut egui::Ui, default: bool, first: bool, last: bool, action: &mut Option<RowAction>) {
    ui.set_min_width(140.0);
    let mut item = |ui: &mut egui::Ui, enabled: bool, label: &str, chosen: RowAction| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            *action = Some(chosen);
            ui.close();
        }
    };
    item(ui, true, "Edit…", RowAction::Edit);
    item(ui, !default, "Make default", RowAction::MakeDefault);
    ui.separator();
    item(ui, !first, "Move up", RowAction::MoveUp);
    item(ui, !last, "Move down", RowAction::MoveDown);
    ui.separator();
    item(ui, true, "Delete", RowAction::Delete);
}

/// What a command runs, under its name: the start of it. Editing shows all of it.
fn command_line(ui: &mut egui::Ui, text: &str, width: f32) {
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::FontId::monospace(LINE_SIZE),
        theme::subtle(),
        width,
    );
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let (rect, response) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley, theme::subtle());
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
}

/// What a session's Run button asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RunAction {
    /// Start this command in the session, in place of a run of it there.
    Run(Uuid),
    /// Show the terminal tab a command is running in.
    Show(Uuid),
    /// Stop the command running in this terminal tab, and close the tab.
    Stop(Uuid),
    /// Open the project's Commands tab, to add or change them.
    Edit,
}

/// The Run button of a session's toolbar: one click starts the project's
/// default command, or shows it when it is already running there, and the
/// part beside it lists every command with what is running. A project
/// without commands has one button, which offers to add some.
pub struct RunButton {
    label: std::sync::Arc<egui::Galley>,
    split: bool,
}

/// A longer name ends in an ellipsis, so the session's title keeps its room.
const MAX_LABEL: f32 = 170.0;
/// The room a menu row keeps for the dot of a running command.
const GUTTER: f32 = 14.0;

impl RunButton {
    pub fn new(ui: &egui::Ui, project: &Project, max_width: f32) -> Self {
        let name = project
            .default_command()
            .map_or("Run", |command| command.name.as_str());
        let split = !project.commands.is_empty();
        Self {
            label: theme::one_line(
                ui,
                name,
                egui::TextStyle::Button.resolve(ui.style()),
                theme::title(),
                (max_width - theme::split_button_width(0.0, split)).min(MAX_LABEL),
            ),
            split,
        }
    }

    /// The room the button takes, for a toolbar that sizes its title first.
    pub fn width(&self) -> f32 {
        theme::split_button_width(self.label.size().x, self.split)
    }

    /// `running` is what is going in the session the button belongs to.
    pub fn show(
        self,
        ui: &mut egui::Ui,
        project: &Project,
        running: &[Running],
        enabled: bool,
    ) -> Option<RunAction> {
        let mut action = None;
        let default = project.default_command();
        let live = |command: &ProjectCommand| running.iter().find(|run| run.command == command.id);
        let default_live = default.and_then(live);
        ui.add_enabled_ui(enabled, |ui| {
            let button = theme::split_button(ui, "run_command", &self.label, self.split);
            let (run, menu) = (button.main, button.menu);
            // Something other than the button's own command is going here.
            if self.split && running.len() > usize::from(default_live.is_some()) {
                ui.painter().circle_filled(
                    button.menu_rect.right_top() + egui::vec2(-5.0, 5.0),
                    2.5,
                    theme::live(),
                );
            }
            if default_live.is_some() {
                theme::paint_running(ui.painter(), button.icon, theme::live());
            } else {
                let ink = if ui.is_enabled() {
                    theme::body()
                } else {
                    theme::faint()
                };
                crate::shared::art::Icon::PLAY.paint(ui, button.icon, theme::SPLIT_ICON, ink);
            }

            let described = match (default, default_live) {
                (Some(command), Some(_)) => format!("Show {}, which is running", command.name),
                (Some(command), None) => format!("Run {}", command.name),
                (None, _) => "Run a command".to_owned(),
            };
            run.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &described)
            });
            if let Some(command) = default {
                if run.clicked() {
                    action = Some(match default_live {
                        Some(live) => RunAction::Show(live.terminal),
                        None => RunAction::Run(command.id),
                    });
                }
                menu.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        ui.is_enabled(),
                        "Choose a command to run",
                    )
                });
                run.on_hover_ui(|ui| {
                    ui.label(if default_live.is_some() {
                        format!(
                            "{} is running in this session. Click to show it",
                            command.name
                        )
                    } else {
                        format!(
                            "Run {} in this session’s folder, in a terminal tab of its own",
                            command.name
                        )
                    });
                    ui.label(
                        RichText::new(&command.command)
                            .font(egui::FontId::monospace(LINE_SIZE))
                            .color(theme::subtle()),
                    );
                })
                .on_disabled_hover_text("Select a ready session to run a command");
            } else {
                run.on_hover_text(
                    "Save commands for this project, such as its dev server, to run them here",
                )
                .on_disabled_hover_text("Select a ready session to run a command");
            }
            let menu = if self.split {
                menu.on_hover_text(match running.len() {
                    0 => "Run another command".to_owned(),
                    1 => "1 command is running here. Run, show or stop a command".to_owned(),
                    count => format!("{count} commands are running here. Run, show or stop a command"),
                })
            } else {
                menu
            };
            theme::popup_menu(&menu).show(|ui| {
                // A command the user has since deleted may still be running.
                let deleted = running
                    .iter()
                    .filter(|run| !project.commands.iter().any(|c| c.id == run.command))
                    .collect::<Vec<_>>();
                let font = egui::TextStyle::Button.resolve(ui.style());
                let wide = |text: &str| {
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), font.clone(), theme::title())
                        .size()
                        .x
                };
                let padding = ui.spacing().button_padding.x;
                let names = project
                    .commands
                    .iter()
                    .map(|command| command.name.as_str())
                    .chain(deleted.iter().map(|run| run.name.as_str()))
                    .map(|name| wide(name).min(220.0))
                    .fold(0.0, f32::max);
                let beside = if running.is_empty() {
                    wide("Default") + 12.0
                } else {
                    GUTTER + wide("Restart") + wide("Stop") + 4.0 * padding + 24.0
                };
                ui.set_width((names + beside + 2.0 * padding).clamp(200.0, 400.0));
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for command in &project.commands {
                            let is_default = default.is_some_and(|d| d.id == command.id);
                            let Some(live) = live(command) else {
                                let note = if is_default { "Default" } else { "" };
                                let hint = format!("Run {}", command.command);
                                let (clicked, _) = menu_row(
                                    ui,
                                    &command.name,
                                    &hint,
                                    note,
                                    (!running.is_empty()).then_some(false),
                                    &[],
                                );
                                if clicked {
                                    action = Some(RunAction::Run(command.id));
                                    ui.close();
                                }
                                continue;
                            };
                            let (clicked, chosen) = menu_row(
                                ui,
                                &command.name,
                                "Running in this session. Click to show it",
                                "",
                                Some(true),
                                &[
                                    ("Restart", "Stop it and start it afresh"),
                                    ("Stop", "Stop it and close its terminal tab"),
                                ],
                            );
                            let asked = match (clicked, chosen) {
                                (true, _) => RunAction::Show(live.terminal),
                                (_, Some(0)) => RunAction::Run(command.id),
                                (_, Some(_)) => RunAction::Stop(live.terminal),
                                _ => continue,
                            };
                            action = Some(asked);
                            ui.close();
                        }
                        for run in &deleted {
                            let (clicked, chosen) = menu_row(
                                ui,
                                &run.name,
                                "Running in this session, though no longer on the project’s list. Click to show it",
                                "",
                                Some(true),
                                &[("Stop", "Stop it and close its terminal tab")],
                            );
                            if clicked {
                                action = Some(RunAction::Show(run.terminal));
                            } else if chosen.is_some() {
                                action = Some(RunAction::Stop(run.terminal));
                            } else {
                                continue;
                            }
                            ui.close();
                        }
                    });
                if project.commands.is_empty() {
                    ui.label(
                        RichText::new("This project has no commands yet")
                            .small()
                            .color(theme::subtle()),
                    );
                } else {
                    ui.separator();
                }
                let edit = if project.commands.is_empty() {
                    "Add a command…"
                } else {
                    "Edit commands…"
                };
                if ui.button(edit).clicked() {
                    action = Some(RunAction::Edit);
                    ui.close();
                }
            });
        });
        action
    }
}

/// One command in the Run button's menu. Its name takes the row; `actions`,
/// each a label and what it does, come after it for a command that is
/// running. `live` is whether to draw the dot of a running command, in a
/// menu that keeps room for one. Returns whether the name was clicked, and
/// which action was.
fn menu_row(
    ui: &mut egui::Ui,
    name: &str,
    hint: &str,
    note: &str,
    live: Option<bool>,
    actions: &[(&str, &str)],
) -> (bool, Option<usize>) {
    let mut chosen = None;
    let clicked = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let font = egui::TextStyle::Button.resolve(ui.style());
            let padding = ui.spacing().button_padding.x;
            let beside: f32 = actions
                .iter()
                .map(|(label, _)| {
                    let label = ui.painter().layout_no_wrap(
                        (*label).to_owned(),
                        font.clone(),
                        theme::title(),
                    );
                    label.size().x + 2.0 * padding + 2.0
                })
                .sum();
            let size = egui::vec2(
                (ui.available_width() - beside).max(60.0),
                ui.spacing().interact_size.y,
            );
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
            if ui.is_rect_visible(rect) {
                let visuals = ui.style().interact(&response);
                if response.hovered() || response.has_focus() {
                    ui.painter()
                        .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
                }
                let mut left = rect.left() + padding;
                if let Some(live) = live {
                    if live {
                        theme::paint_running(
                            ui.painter(),
                            egui::pos2(left + 4.0, rect.center().y),
                            theme::live(),
                        );
                    }
                    left += GUTTER;
                }
                let note = ui.painter().layout_no_wrap(
                    note.to_owned(),
                    egui::TextStyle::Small.resolve(ui.style()),
                    theme::subtle(),
                );
                let note_left = rect.right() - padding - note.size().x;
                let room = note_left - left - if note.is_empty() { 0.0 } else { 8.0 };
                let color = visuals.text_color();
                let name = theme::one_line(ui, name, font, color, room);
                ui.painter().galley(
                    egui::pos2(left, rect.center().y - name.size().y / 2.0),
                    name,
                    color,
                );
                ui.painter().galley(
                    egui::pos2(note_left, rect.center().y - note.size().y / 2.0),
                    note,
                    theme::subtle(),
                );
            }
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name)
            });
            let clicked = response.on_hover_text(hint).clicked();
            for (index, (label, hint)) in actions.iter().enumerate() {
                if ui.button(*label).on_hover_text(*hint).clicked() {
                    chosen = Some(index);
                }
            }
            clicked
        })
        .inner;
    (clicked, chosen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_core::Workspace;

    const SIZE: egui::Vec2 = egui::vec2(900.0, 600.0);

    fn project(commands: &[(&str, &str)]) -> Project {
        let mut workspace = Workspace::default();
        let id = workspace
            .add_project("Forkyard", "/tmp/forkyard".into(), "")
            .unwrap();
        let commands = commands
            .iter()
            .map(|(name, line)| ProjectCommand {
                id: Uuid::new_v4(),
                name: (*name).into(),
                command: (*line).into(),
            })
            .collect::<Vec<_>>();
        workspace.set_project_commands(id, &commands, None).unwrap();
        workspace.projects.remove(0)
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx
    }

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
            events,
            ..Default::default()
        }
    }

    /// The Commands tab with these commands running in the project's sessions.
    fn draw_running(
        ctx: &egui::Context,
        list: &mut CommandList,
        project: &Project,
        running: &[Running],
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Event>) {
        let mut event = None;
        let mut output = ctx.run_ui(input(events), |ui| {
            egui::CentralPanel::default().show(ui, |ui| event = list.show(ui, project, running));
        });
        output.textures_delta.clear();
        (output, event)
    }

    /// The Commands tab with nothing running: all it can ask for is a save.
    fn draw(
        ctx: &egui::Context,
        list: &mut CommandList,
        project: &Project,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<Change>) {
        let (output, event) = draw_running(ctx, list, project, &[], events);
        let change = event.map(|event| match event {
            Event::Save(change) => change,
            other => panic!("Nothing is running, yet the list asked for {other:?}"),
        });
        (output, change)
    }

    /// A session's Run button, with these commands running in that session.
    fn draw_button_running(
        ctx: &egui::Context,
        project: &Project,
        running: &[Running],
        enabled: bool,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<RunAction>) {
        let mut action = None;
        let mut output = ctx.run_ui(input(events), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let button = RunButton::new(ui, project, f32::INFINITY);
                    assert!(button.width() <= MAX_LABEL + 80.0);
                    action = button.show(ui, project, running, enabled);
                });
            });
        });
        output.textures_delta.clear();
        (output, action)
    }

    fn draw_button(
        ctx: &egui::Context,
        project: &Project,
        enabled: bool,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Option<RunAction>) {
        draw_button_running(ctx, project, &[], enabled, events)
    }

    /// A run of one of the project's commands, in a session of this name.
    fn run_of(command: &ProjectCommand, session_title: &str) -> Running {
        Running {
            session: Uuid::new_v4(),
            terminal: Uuid::new_v4(),
            command: command.id,
            name: command.name.clone(),
            session_title: session_title.into(),
        }
    }

    /// Where each piece of text was drawn, in the order it was painted.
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

    fn find(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
        texts(output)
            .into_iter()
            .rev()
            .find_map(|(text, rect)| (text == label).then_some(rect))
    }

    fn rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        find(output, label).unwrap_or_else(|| panic!("Missing text: {label}"))
    }

    fn click_with(pos: egui::Pos2, button: egui::PointerButton) -> Vec<egui::Event> {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        events
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        click_with(pos, egui::PointerButton::Primary)
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    fn typed(text: &str) -> Vec<egui::Event> {
        vec![egui::Event::Text(text.into())]
    }

    fn names(change: &Change) -> Vec<&str> {
        change
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect()
    }

    #[test]
    fn a_name_and_what_it_runs_then_enter_adds_a_command() {
        let ctx = context();
        let project = project(&[]);
        let mut list = CommandList::default();
        draw(&ctx, &mut list, &project, vec![]);
        let (output, change) = draw(&ctx, &mut list, &project, vec![]);
        assert!(change.is_none());
        assert!(find(&output, "No commands yet").is_some());
        let name = rect(&output, NAME_HINT);
        let line = rect(&output, LINE_HINT);
        let add = rect(&output, "Add command").center();
        assert!(name.right() < line.left() && line.right() < add.x);

        // Nothing is added until it has a name and something to run.
        let (_, change) = draw(&ctx, &mut list, &project, click(add));
        assert!(change.is_none());
        draw(&ctx, &mut list, &project, click(name.center()));
        draw(&ctx, &mut list, &project, typed(" Dev server"));
        // Enter after the name goes on to what it runs.
        let (_, change) = draw(&ctx, &mut list, &project, key(egui::Key::Enter));
        assert!(change.is_none());
        draw(&ctx, &mut list, &project, vec![]);
        draw(&ctx, &mut list, &project, typed("yarn dev "));
        assert_eq!((&*list.name, &*list.line), (" Dev server", "yarn dev "));
        let (_, change) = draw(&ctx, &mut list, &project, key(egui::Key::Enter));
        let change = change.expect("Enter adds the command");
        assert_eq!(change.from, Source::Composer);
        assert_eq!(change.default, None, "The first command is the default");
        assert_eq!(change.commands.len(), 1);
        assert_eq!(change.commands[0].name, "Dev server");
        assert_eq!(change.commands[0].command, "yarn dev");
        // What was typed is cleared by whoever saves it, so a refused save loses nothing.
        assert_eq!(list.name, " Dev server");
        let (_, change) = draw(&ctx, &mut list, &project, click(add));
        assert_eq!(names(&change.unwrap()), ["Dev server"]);
        list.saved(Source::Composer);
        assert!(list.name.is_empty() && list.line.is_empty());
        // Typing carries on in the name, ready for the next command.
        draw(&ctx, &mut list, &project, vec![]);
        draw(&ctx, &mut list, &project, typed("Test"));
        assert_eq!(list.name, "Test");
    }

    #[test]
    fn a_narrow_page_stacks_the_fields_of_a_new_command() {
        let ctx = context();
        let project = project(&[]);
        let mut list = CommandList::default();
        let narrow = |list: &mut CommandList| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360.0, 500.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| list.show(ui, &project, &[]));
                },
            );
            output.textures_delta.clear();
            output
        };
        narrow(&mut list);
        let output = narrow(&mut list);
        let name = rect(&output, NAME_HINT);
        let line = rect(&output, LINE_HINT);
        let add = rect(&output, "Add command");
        assert!(name.bottom() <= line.top() && line.bottom() <= add.top());
        assert!(add.right() <= 360.0);
    }

    #[test]
    fn a_command_is_edited_made_default_reordered_and_deleted_from_its_row() {
        let ctx = context();
        let project = project(&[("Dev server", "yarn dev"), ("Test", "cargo test")]);
        let (dev, test) = (project.commands[0].id, project.commands[1].id);
        let mut list = CommandList::default();
        draw(&ctx, &mut list, &project, vec![]);
        let (output, _) = draw(&ctx, &mut list, &project, vec![]);
        assert!(find(&output, "No commands yet").is_none());
        let first = rect(&output, "Dev server");
        let second = rect(&output, "Test");
        assert!(first.top() < second.top());
        assert!(rect(&output, "yarn dev").top() > first.top());
        // The first command is the default until another is chosen.
        let badge = rect(&output, "Default");
        assert!(badge.top() < second.top() && badge.left() > first.right());

        // A right click on a row opens its menu.
        let menu = |list: &mut CommandList, row: egui::Rect, item: &str| {
            // An item that cannot be chosen leaves its menu open.
            draw(&ctx, list, &project, key(egui::Key::Escape));
            draw(&ctx, list, &project, vec![]);
            draw(
                &ctx,
                list,
                &project,
                click_with(row.center(), egui::PointerButton::Secondary),
            );
            draw(&ctx, list, &project, vec![]);
            let (output, _) = draw(&ctx, list, &project, vec![]);
            let (_, change) = draw(&ctx, list, &project, click(rect(&output, item).center()));
            change
        };
        let change = menu(&mut list, second, "Make default").unwrap();
        assert_eq!(change.default, Some(test));
        assert_eq!(names(&change), ["Dev server", "Test"]);
        // What cannot be done is not: the default is already the default.
        assert!(menu(&mut list, first, "Make default").is_none());
        assert!(menu(&mut list, first, "Move up").is_none());

        // Moving a command keeps the Run button on the command it was on.
        let change = menu(&mut list, first, "Move down").unwrap();
        assert_eq!(names(&change), ["Test", "Dev server"]);
        assert_eq!(change.default, Some(dev));
        let change = menu(&mut list, second, "Move up").unwrap();
        assert_eq!(names(&change), ["Test", "Dev server"]);

        // Deleting the default leaves the first command in its place.
        let change = menu(&mut list, first, "Delete").unwrap();
        assert_eq!(names(&change), ["Test"]);
        assert_eq!(change.default, None);
        let change = menu(&mut list, second, "Delete").unwrap();
        assert_eq!(names(&change), ["Dev server"]);
        assert_eq!(change.default, Some(dev));

        // One click opens a row to edit; Enter saves both of its lines.
        let (_, change) = draw(&ctx, &mut list, &project, click(first.center()));
        assert!(change.is_none() && list.editing.is_some());
        draw(&ctx, &mut list, &project, vec![]);
        draw(&ctx, &mut list, &project, typed(" (web)"));
        let (_, change) = draw(&ctx, &mut list, &project, key(egui::Key::Enter));
        let change = change.unwrap();
        assert_eq!(change.from, Source::Editor);
        assert_eq!(names(&change), ["Dev server (web)", "Test"]);
        assert_eq!(change.commands[0].id, dev);
        assert_eq!(change.commands[0].command, "yarn dev");
        // The editor stays open until the save is known to have worked.
        assert!(list.editing.is_some());
        list.saved(Source::Editor);
        assert!(list.editing.is_none());

        // Escape leaves the command as it was, and saving nothing changes nothing.
        draw(&ctx, &mut list, &project, click(second.center()));
        draw(&ctx, &mut list, &project, vec![]);
        draw(&ctx, &mut list, &project, typed("s"));
        let (_, change) = draw(&ctx, &mut list, &project, key(egui::Key::Escape));
        assert!(change.is_none() && list.editing.is_none());
        draw(&ctx, &mut list, &project, click(second.center()));
        draw(&ctx, &mut list, &project, vec![]);
        let (_, change) = draw(&ctx, &mut list, &project, key(egui::Key::Enter));
        assert!(change.is_none() && list.editing.is_none());
    }

    #[test]
    fn the_run_button_starts_the_default_and_lists_the_others() {
        let ctx = context();
        let mut project = project(&[("Dev server", "yarn dev"), ("Test", "cargo test")]);
        let (dev, test) = (project.commands[0].id, project.commands[1].id);
        draw_button(&ctx, &project, true, vec![]);
        let (output, action) = draw_button(&ctx, &project, true, vec![]);
        assert!(action.is_none());
        let label = rect(&output, "Dev server");
        assert!(find(&output, "Test").is_none(), "The menu starts closed");
        let (_, action) = draw_button(&ctx, &project, true, click(label.center()));
        assert_eq!(action, Some(RunAction::Run(dev)));

        // The part beside it lists every command, and where to change them.
        let chevron = egui::pos2(
            label.right() + theme::SPLIT_PADDING + theme::SPLIT_MENU / 2.0,
            label.center().y,
        );
        let open = |project: &Project| {
            draw_button(&ctx, project, true, click(chevron));
            draw_button(&ctx, project, true, vec![]);
            draw_button(&ctx, project, true, vec![]).0
        };
        let output = open(&project);
        let entry = rect(&output, "Test");
        assert!(entry.top() > label.bottom());
        assert!(rect(&output, "Default").top() < entry.top());
        let (_, action) = draw_button(&ctx, &project, true, click(entry.center()));
        assert_eq!(action, Some(RunAction::Run(test)));
        let (output, _) = draw_button(&ctx, &project, true, vec![]);
        assert!(
            find(&output, "Edit commands…").is_none(),
            "Choosing closes the menu"
        );
        let output = open(&project);
        let edit = rect(&output, "Edit commands…").center();
        let (_, action) = draw_button(&ctx, &project, true, click(edit));
        assert_eq!(action, Some(RunAction::Edit));

        // The button is named after the command the user chose for it.
        project.default_command = Some(test);
        draw_button(&ctx, &project, true, vec![]);
        let (output, _) = draw_button(&ctx, &project, true, vec![]);
        let label = rect(&output, "Test");
        assert!(find(&output, "Dev server").is_none());
        let (_, action) = draw_button(&ctx, &project, true, click(label.center()));
        assert_eq!(action, Some(RunAction::Run(test)));

        // Nothing runs in a session that is not ready for a terminal.
        let (_, action) = draw_button(&ctx, &project, false, click(label.center()));
        assert!(action.is_none());
    }

    #[test]
    fn the_run_button_of_a_project_without_commands_offers_to_add_one() {
        let ctx = context();
        let project = project(&[]);
        draw_button(&ctx, &project, true, vec![]);
        let (output, _) = draw_button(&ctx, &project, true, vec![]);
        let label = rect(&output, "Run");
        let (_, action) = draw_button(&ctx, &project, true, click(label.center()));
        assert!(action.is_none());
        draw_button(&ctx, &project, true, vec![]);
        let (output, _) = draw_button(&ctx, &project, true, vec![]);
        assert!(find(&output, "This project has no commands yet").is_some());
        let add = rect(&output, "Add a command…").center();
        let (_, action) = draw_button(&ctx, &project, true, click(add));
        assert_eq!(action, Some(RunAction::Edit));
    }

    #[test]
    fn a_long_name_is_cut_short_on_the_run_button() {
        let ctx = context();
        let long = "Run the whole end to end suite against staging twice";
        let project = project(&[(long, "true")]);
        draw_button(&ctx, &project, true, vec![]);
        let (output, _) = draw_button(&ctx, &project, true, vec![]);
        let drawn = texts(&output)
            .into_iter()
            .find(|(text, _)| text == long)
            .expect("The name is the button's label")
            .1;
        assert!(drawn.width() <= MAX_LABEL + 1.0, "{}", drawn.width());
    }

    #[test]
    fn the_commands_tab_lists_what_is_running_with_what_shows_and_stops_it() {
        let ctx = context();
        let project = project(&[("Dev server", "yarn dev"), ("Test", "cargo test")]);
        let mut list = CommandList::default();
        draw(&ctx, &mut list, &project, vec![]);
        let (output, _) = draw(&ctx, &mut list, &project, vec![]);
        assert!(find(&output, "Running").is_none());
        assert!(find(&output, "Stop").is_none());

        let storefront = run_of(&project.commands[0], "Storefront");
        let checkout = run_of(&project.commands[0], "Checkout");
        // A command deleted from the list goes on running until it is stopped.
        let mut gone = run_of(&project.commands[1], "Docs");
        gone.command = Uuid::new_v4();
        gone.name = "Storybook".into();
        let running = [storefront.clone(), checkout.clone(), gone.clone()];
        let frame =
            |list: &mut CommandList, events| draw_running(&ctx, list, &project, &running, events);
        frame(&mut list, vec![]);
        let (output, event) = frame(&mut list, vec![]);
        assert!(event.is_none());
        let heading = rect(&output, "Running");
        let commands = rect(&output, "Commands");
        let first = rect(&output, "in Storefront");
        let orphan = rect(&output, "Storybook");
        assert!(heading.top() < first.top() && first.top() < orphan.top());
        assert!(
            orphan.bottom() < commands.top(),
            "What runs comes before the list"
        );
        // The command's own row says how many sessions it runs in.
        let note = rect(&output, "Running in 2 sessions");
        assert!(note.top() > commands.top());

        // Each run has its own Show and Stop, and a click on it shows it too.
        let on_row = |label: &str, row: egui::Rect| {
            texts(&output)
                .into_iter()
                .find(|(text, at)| text == label && (at.center().y - row.center().y).abs() < 8.0)
                .unwrap_or_else(|| panic!("No {label} beside the run"))
                .1
                .center()
        };
        let (_, event) = frame(&mut list, click(on_row("Stop", first)));
        assert_eq!(
            event,
            Some(Event::Stop(storefront.session, storefront.terminal))
        );
        let (_, event) = frame(&mut list, click(on_row("Show", orphan)));
        assert_eq!(event, Some(Event::Show(gone.session, gone.terminal)));
        let (_, event) = frame(&mut list, click(on_row("Stop", orphan)));
        assert_eq!(event, Some(Event::Stop(gone.session, gone.terminal)));
        let (_, event) = frame(&mut list, click(rect(&output, "in Checkout").center()));
        assert_eq!(
            event,
            Some(Event::Show(checkout.session, checkout.terminal))
        );

        // What runs is listed for a project whose commands were all deleted.
        let mut emptied = project.clone();
        emptied.commands.clear();
        emptied.default_command = None;
        draw_running(&ctx, &mut list, &emptied, &running, vec![]);
        let (output, _) = draw_running(&ctx, &mut list, &emptied, &running, vec![]);
        assert!(find(&output, "Storybook").is_some());
        assert!(find(&output, "No commands yet").is_some());
        assert!(find(&output, "Commands").is_none());
    }

    #[test]
    fn the_run_button_shows_a_running_default_and_its_menu_restarts_and_stops() {
        let ctx = context();
        let project = project(&[
            ("Dev server", "yarn dev"),
            ("Test", "cargo test"),
            ("Build", "cargo build"),
        ]);
        let [dev, build] = [0, 2].map(|index| project.commands[index].id);
        let serving = run_of(&project.commands[0], "Storefront");
        let testing = run_of(&project.commands[1], "Storefront");
        let mut gone = run_of(&project.commands[2], "Storefront");
        gone.command = Uuid::new_v4();
        gone.name = "Storybook".into();
        let running = [serving.clone(), testing.clone(), gone.clone()];
        let frame = |events| draw_button_running(&ctx, &project, &running, true, events);
        frame(vec![]);
        let (output, action) = frame(vec![]);
        assert!(action.is_none());
        let label = rect(&output, "Dev server");

        // One click on a running default shows it: it does not restart it.
        let (_, action) = frame(click(label.center()));
        assert_eq!(action, Some(RunAction::Show(serving.terminal)));

        let chevron = egui::pos2(
            label.right() + theme::SPLIT_PADDING + theme::SPLIT_MENU / 2.0,
            label.center().y,
        );
        let open = || {
            frame(vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            frame(vec![]);
            frame(click(chevron));
            frame(vec![]);
            frame(vec![]).0
        };
        let output = open();
        // The rows under the button, top to bottom. They are where they were
        // each time the menu opens again.
        let row = |name: &str| {
            texts(&output)
                .into_iter()
                .filter(|(text, at)| text == name && at.top() > label.bottom())
                .map(|(_, at)| at)
                .next()
                .unwrap_or_else(|| panic!("No row for {name}"))
        };
        let beside = |label: &str, row: egui::Rect| {
            texts(&output)
                .into_iter()
                .find(|(text, at)| text == label && (at.center().y - row.center().y).abs() < 8.0)
                .map(|(_, at)| at.center())
        };
        let (dev_row, test_row, build_row, gone_row) = (
            row("Dev server"),
            row("Test"),
            row("Build"),
            row("Storybook"),
        );
        assert!(dev_row.top() < test_row.top() && test_row.top() < build_row.top());
        assert!(build_row.top() < gone_row.top());
        // Only what runs can be stopped, and only what is on the list restarted.
        assert!(beside("Stop", build_row).is_none() && beside("Restart", build_row).is_none());
        assert!(beside("Stop", gone_row).is_some() && beside("Restart", gone_row).is_none());

        let (_, action) = frame(click(beside("Restart", dev_row).unwrap()));
        assert_eq!(action, Some(RunAction::Run(dev)));
        open();
        let (_, action) = frame(click(beside("Stop", row("Test")).unwrap()));
        assert_eq!(action, Some(RunAction::Stop(testing.terminal)));
        open();
        let (_, action) = frame(click(row("Test").center()));
        assert_eq!(action, Some(RunAction::Show(testing.terminal)));
        open();
        let (_, action) = frame(click(row("Build").center()));
        assert_eq!(action, Some(RunAction::Run(build)));
        open();
        let (_, action) = frame(click(beside("Stop", row("Storybook")).unwrap()));
        assert_eq!(action, Some(RunAction::Stop(gone.terminal)));
        open();
        let (_, action) = frame(click(row("Storybook").center()));
        assert_eq!(action, Some(RunAction::Show(gone.terminal)));
    }
}
