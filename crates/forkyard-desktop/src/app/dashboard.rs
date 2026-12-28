//! The factory floor and the sessions grouped by what their agents are doing.
mod floor;

use super::history;
use crate::{
    app::navigation::Action,
    session::activity::{self, Activity, Group, dashboard_eligible},
    shared::{
        art::{self, Agent, Icon},
        controller::Controller,
        theme::{self, Weight},
    },
};
use eframe::egui::{self, Align2, Rect, RichText, Sense, Ui, pos2, vec2};
use forkyard_core::SessionId;
use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant, SystemTime},
};

/// The room on either side of the page.
const PAD: f32 = 40.0;
/// Keep the session columns close enough to read across.
const WIDEST: f32 = 1200.0;
const HEADING: f32 = 36.0;
const ROW: f32 = 38.0;
/// How long a session's last message time is trusted before it is read again.
const HEARD_FOR: Duration = Duration::from_secs(5);

/// The lists, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Waiting,
    Working,
    Lounging,
    Other,
}

impl Section {
    const ALL: [Self; 4] = [Self::Waiting, Self::Working, Self::Lounging, Self::Other];

    fn title(self) -> &'static str {
        match self {
            Self::Waiting => "Waiting for you",
            Self::Working => "Working",
            Self::Lounging => "Lounging",
            Self::Other => "Other sessions",
        }
    }

    /// Waiting here is what the sidebar and the Dock count as waiting.
    fn of(activity: &Activity) -> Self {
        if activity.waiting_for_user() {
            Self::Waiting
        } else if activity.working {
            Self::Working
        } else if activity.lounging() {
            Self::Lounging
        } else {
            Self::Other
        }
    }
}

struct Entry {
    id: SessionId,
    project: String,
    /// A coordinator, which belongs to Manager and not to a folder.
    manager: bool,
    title: String,
    activity: Activity,
    /// What the session is doing or asking, in a few words.
    summary: String,
    can_pause: bool,
}

impl Entry {
    fn section(&self) -> Section {
        Section::of(&self.activity)
    }

    fn open_label(&self) -> String {
        let status = if self.activity.lounging() {
            self.activity.status_label()
        } else {
            self.summary.as_str().into()
        };
        format!("{}, {}, {status}. Open session", self.title, self.project)
    }
}

/// One line of what `activity` says: a question as it was asked, and
/// otherwise the name of the state.
fn summary(activity: &Activity, asked: bool) -> String {
    if asked {
        let line = activity
            .detail
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !line.is_empty() {
            return line;
        }
    }
    activity.label.to_owned()
}

fn entries(controller: &mut Controller) -> Vec<Entry> {
    let mut entries = vec![];
    for session in controller
        .workspace
        .sessions
        .iter()
        .filter(|s| dashboard_eligible(&controller.workspace, s))
    {
        let mut activity = activity::for_session(controller, session);
        let mut asked = activity.label == "Question for you";
        if activity.label == "Needs input"
            && let Ok(Some(reason)) = controller.runtime.input_reason(session.id)
            && !reason.trim().is_empty()
            && !reason.trim_start().starts_with(['{', '['])
        {
            activity.detail = reason;
            asked = true;
        }
        let project = controller
            .workspace
            .projects
            .iter()
            .find(|p| p.id == session.project_id);
        entries.push(Entry {
            id: session.id,
            project: project.map_or_else(|| "Project".into(), |p| p.name.clone()),
            manager: project.is_some_and(|p| p.manager),
            title: session.title.clone(),
            summary: summary(&activity, asked),
            can_pause: controller.can_pause_session(session.id),
            activity,
        });
    }
    // Stable ordering keeps rows still when new output arrives.
    entries.sort_by_key(|entry| {
        (
            entry.project.to_lowercase(),
            entry.title.to_lowercase(),
            entry.id,
        )
    });
    entries
}

/// How long ago, as a few words.
pub(crate) fn ago(since: Duration) -> String {
    let minutes = since.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".into(),
        1..60 => (minutes, "min"),
        60..1440 => (minutes / 60, "hr"),
        1440..20160 => (minutes / 1440, "day"),
        20160..525600 => (minutes / 10080, "wk"),
        _ => (minutes / 525600, "yr"),
    };
    let plural = if unit == "day" && count != 1 { "s" } else { "" };
    format!("{count} {unit}{plural} ago")
}

/// How the columns share a row `width` wide. A narrow page gives up the
/// project first: the tree beside it says the same.
#[derive(Clone, Copy)]
struct Columns {
    session: f32,
    activity: f32,
    project: f32,
}

impl Columns {
    /// The room at each end of a row.
    const INSET: f32 = 4.0;

    fn for_width(width: f32) -> Self {
        let inner = width - 2.0 * Self::INSET;
        let time = 86.0;
        let project = match inner {
            w if w >= 760.0 => 172.0,
            w if w >= 560.0 => 132.0,
            _ => 0.0,
        };
        let session = (inner * 0.307)
            .clamp(170.0, 292.0)
            .min((inner - time).max(0.0));
        Self {
            session,
            activity: (inner - session - project - time).max(0.0),
            project,
        }
    }
}

#[derive(Default)]
pub struct Dashboard {
    /// When each session's agent was last heard from, and when that was read.
    heard: HashMap<SessionId, (Instant, Option<SystemTime>)>,
}

impl Dashboard {
    /// When the agent of `session` last said or did anything: its history is
    /// written to as it goes.
    fn heard(&mut self, root: &Path, session: SessionId) -> Option<SystemTime> {
        let now = Instant::now();
        if let Some((read, heard)) = self.heard.get(&session)
            && now.duration_since(*read) < HEARD_FOR
        {
            return *heard;
        }
        let history = root
            .join("sessions")
            .join(session.to_string())
            .join("events.jsonl");
        let heard = std::fs::metadata(history)
            .and_then(|file| file.modified())
            .ok();
        self.heard.insert(session, (now, heard));
        heard
    }

    pub fn show(&mut self, ui: &mut Ui, controller: &mut Controller) -> Option<Action> {
        let entries = entries(controller);
        self.heard
            .retain(|id, _| entries.iter().any(|entry| entry.id == *id));
        let root = controller.data_root.clone();
        let now = SystemTime::now();
        let times: HashMap<SessionId, String> = entries
            .iter()
            .filter_map(|entry| {
                let heard = self.heard(&root, entry.id)?;
                Some((entry.id, ago(now.duration_since(heard).unwrap_or_default())))
            })
            .collect();
        // The times are told in minutes.
        ui.ctx().request_repaint_after(Duration::from_secs(30));
        match page(ui, &entries, &times)? {
            Asked::Import => Some(Action::ImportSession),
            Asked::Open(session) => Some(Action::AgentTerminal(session)),
            Asked::Pause(session, paused) => {
                if let Err(error) = controller.set_session_paused(session, paused) {
                    controller.notice = Some(format!("{error:#}"));
                }
                None
            }
        }
    }
}

/// The dashboard over a workspace that exists only to be looked at: a
/// Preview's sample sessions. Nothing on it does anything.
pub(crate) fn sample(
    ui: &mut Ui,
    workspace: &forkyard_core::Workspace,
    activity: impl Fn(&forkyard_core::Session) -> Activity,
) {
    let entries: Vec<Entry> = workspace
        .sessions
        .iter()
        .map(|session| {
            let project = workspace
                .projects
                .iter()
                .find(|p| p.id == session.project_id);
            let coordinator = session.role == forkyard_core::SessionRole::Coordinator;
            let activity = activity(session);
            Entry {
                id: session.id,
                project: if coordinator {
                    "Manager".into()
                } else {
                    project.map_or_else(String::new, |p| p.name.clone())
                },
                manager: coordinator,
                title: session.title.clone(),
                summary: summary(&activity, false),
                can_pause: false,
                activity,
            }
        })
        .collect();
    let times = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let minutes = [0, 4, 12, 75, 600, 4000][index % 6];
            (entry.id, ago(Duration::from_secs(minutes * 60)))
        })
        .collect();
    header(ui, &mut history::Controls::default());
    page(ui, &entries, &times);
}

/// What the user asked for on the page.
enum Asked {
    Import,
    Open(SessionId),
    /// Set this session aside, or bring it back.
    Pause(SessionId, bool),
}

fn page(ui: &mut Ui, entries: &[Entry], times: &HashMap<SessionId, String>) -> Option<Asked> {
    let mut asked = None;
    egui::ScrollArea::vertical()
        .id_salt("dashboard")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = (ui.available_width() - 2.0 * PAD).clamp(240.0, WIDEST);
            let page = Rect::from_min_size(
                ui.cursor().min + vec2(PAD, 0.0),
                vec2(width, ui.available_height()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.add_space(24.0);
                if let Some(id) = floor::show(ui, width, entries) {
                    asked = Some(Asked::Open(id));
                }
                ui.add_space(18.0);
                if entries.is_empty() {
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new("Bring your agents together")
                            .font(theme::font(16.0, Weight::Semibold))
                            .color(theme::title()),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Start a session, or import a conversation you started outside Forkyard.",
                        )
                        .color(theme::subtle()),
                    );
                    ui.add_space(14.0);
                    if ui.button("Import a session").clicked() {
                        asked = Some(Asked::Import);
                    }
                }
                let columns = Columns::for_width(width);
                let mut first = true;
                for section in Section::ALL {
                    let rows: Vec<_> = entries
                        .iter()
                        .filter(|entry| entry.section() == section)
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    if !first {
                        ui.add_space(14.0);
                    }
                    first = false;
                    heading(ui, width, section, rows.len());
                    for (index, entry) in rows.iter().enumerate() {
                        let time = times.get(&entry.id).map(String::as_str);
                        let last = index + 1 == rows.len();
                        let response = row(ui, entry, width, columns, time, last);
                        let paused = entry.activity.group == Group::Paused;
                        if paused || entry.can_pause {
                            theme::context_menu(&response).show(|ui| {
                                let name = if paused { "Mark active" } else { "Pause" };
                                let hint = if paused {
                                    "Return this session to your active agents."
                                } else {
                                    "Set this session aside. New activity brings it back."
                                };
                                if ui.button(name).on_hover_text(hint).clicked() {
                                    asked = Some(Asked::Pause(entry.id, !paused));
                                    ui.close();
                                }
                            });
                        }
                        if response.clicked() {
                            asked = Some(Asked::Open(entry.id));
                        }
                    }
                }
                ui.add_space(34.0);
            });
        });
    asked
}

/// The page's name, and the button that starts a session. Returns the button.
pub(super) fn header(ui: &mut Ui, navigation: &mut history::Controls) -> egui::Response {
    let right = (ui.available_width() - PAD - WIDEST).max(PAD);
    navigation.header(ui, right, title_and_button)
}

fn title_and_button(ui: &mut Ui) -> egui::Response {
    let rect = ui.max_rect();
    let compact = rect.width() < 320.0;
    let mut title = egui::text::LayoutJob::single_section(
        "Dashboard".into(),
        egui::TextFormat {
            font_id: theme::font(if compact { 22.0 } else { 30.0 }, Weight::Semibold),
            color: theme::title(),
            extra_letter_spacing: -1.15,
            ..Default::default()
        },
    );
    title.wrap.max_width = (rect.width() - if compact { 46.0 } else { 152.0 }).max(0.0);
    title.wrap.max_rows = 1;
    let title = ui.painter().layout_job(title);
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - title.size().y / 2.0),
        title,
        theme::title(),
    );

    let label = ui.painter().layout_no_wrap(
        "New session".into(),
        theme::font(13.0, Weight::Semibold),
        theme::ink(),
    );
    let size = vec2(
        if compact {
            38.0
        } else {
            14.0 + 18.0 + 6.0 + label.size().x + 14.0
        },
        38.0,
    );
    let button = Rect::from_min_size(
        pos2(rect.right() - size.x, rect.center().y - size.y / 2.0),
        size,
    );
    let response = ui.interact(button, ui.scope_id().with("new_session"), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New session")
    });
    let fill = if response.is_pointer_button_down_on() {
        theme::yellow().lerp_to_gamma(theme::ink(), 0.12)
    } else if response.hovered() {
        theme::yellow().lerp_to_gamma(egui::Color32::WHITE, 0.22)
    } else {
        theme::yellow()
    };
    ui.painter().rect_filled(button, 7, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            button.expand(2.0),
            9,
            egui::Stroke::new(1.5, theme::accent()),
            egui::StrokeKind::Outside,
        );
    }
    Icon::ADD.paint(
        ui,
        if compact {
            button.center()
        } else {
            pos2(button.left() + 14.0 + 9.0, button.center().y)
        },
        18.0,
        theme::ink(),
    );
    if compact {
        return response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("New session");
    }
    ui.painter().galley(
        pos2(
            button.left() + 14.0 + 18.0 + 6.0,
            button.center().y - label.size().y / 2.0,
        ),
        label,
        theme::ink(),
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A list's name and how many sessions are in it, over a rule.
fn heading(ui: &mut Ui, width: f32, section: Section, count: usize) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEADING), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Heading,
            true,
            format!("{}, {count}", section.title()),
        )
    });
    let middle = rect.center().y;
    let slot = pos2(rect.left() + 8.0, middle);
    match section {
        Section::Waiting => art::waiting(ui, slot),
        Section::Working => art::working(ui, slot, 17.0),
        Section::Lounging => art::lounging(ui, slot),
        Section::Other => {
            ui.painter().circle_filled(slot, 3.0, theme::dim());
        }
    }
    let title = ui.painter().text(
        pos2(rect.left() + 24.0, middle),
        Align2::LEFT_CENTER,
        section.title(),
        theme::font(16.0, Weight::Semibold),
        theme::title(),
    );
    let number =
        ui.painter()
            .layout_no_wrap(count.to_string(), theme::mono_medium(12.0), theme::subtle());
    let chip = Rect::from_min_size(
        pos2(title.right() + 8.0, middle - 10.0),
        vec2((number.size().x + 12.0).max(22.0), 20.0),
    );
    ui.painter().rect_filled(chip, 5, theme::raised());
    ui.painter()
        .galley(chip.center() - number.size() / 2.0, number, theme::subtle());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, theme::edge()),
    );
}

/// One session: who is on it, what it is doing, where, and when it was last
/// heard from. The whole row opens the session.
fn row(
    ui: &mut Ui,
    entry: &Entry,
    width: f32,
    columns: Columns,
    time: Option<&str>,
    last: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), entry.open_label())
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let body = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - 1.0));
    let highlighted = response.hovered() || response.has_focus();
    if highlighted {
        ui.painter().rect_filled(body, 6, theme::raised());
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            body,
            6,
            egui::Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    if !last {
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            egui::Stroke::new(1.0, theme::fine()),
        );
    }
    let middle = body.center().y;
    let painter = ui.painter().with_clip_rect(body.intersect(ui.clip_rect()));
    // Text that starts at `x` and has `room`, on one line.
    let text = |x: f32, room: f32, content: &str, font: egui::FontId, color| {
        if room < 12.0 {
            return;
        }
        let galley = theme::one_line(ui, content, font, color, room);
        painter.galley(pos2(x, middle - galley.size().y / 2.0), galley, color);
    };

    let mut x = rect.left() + Columns::INSET;
    let tile = Rect::from_min_size(pos2(x, middle - 15.0), vec2(32.0, 30.0));
    Agent::of(entry.id).tile(ui, tile, 6.0, 1.0);
    let section = entry.section();
    if matches!(section, Section::Waiting | Section::Lounging) {
        let dot = tile.right_bottom() - vec2(1.0, 2.0);
        let background = if highlighted {
            theme::raised()
        } else {
            theme::canvas()
        };
        painter.circle_filled(dot, 5.0, background);
        if section == Section::Lounging {
            art::lounging(ui, dot);
        } else {
            art::waiting(ui, dot);
        }
    }
    text(
        x + 44.0,
        columns.session - 44.0 - 12.0,
        &entry.title,
        theme::font(14.0, Weight::Medium),
        theme::body(),
    );
    x += columns.session;

    let tone = if section == Section::Waiting || entry.activity.group == Group::Attention {
        theme::body()
    } else if entry.activity.group == Group::Paused {
        theme::dim()
    } else {
        theme::subtle()
    };
    text(
        x,
        columns.activity - 16.0,
        &entry.summary,
        theme::font(13.0, Weight::Regular),
        tone,
    );
    x += columns.activity;

    if columns.project > 0.0 {
        let icon = if entry.manager {
            Icon::MANAGER
        } else {
            Icon::FOLDER
        };
        icon.paint(ui, pos2(x + 8.0, middle), 16.0, theme::dim());
        text(
            x + 23.0,
            columns.project - 23.0 - 8.0,
            &entry.project,
            theme::font(13.0, Weight::Regular),
            theme::subtle(),
        );
    }
    if let Some(time) = time {
        painter.text(
            pos2(rect.right() - Columns::INSET, middle),
            Align2::RIGHT_CENTER,
            time,
            theme::mono(12.0),
            theme::dim(),
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{}\n{}\n{}",
            entry.title, entry.project, entry.activity.detail
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::activity::eligible;
    use forkyard_core::{
        Project, Provider, Session, SessionKind, SessionRole, SessionStatus, Workspace,
    };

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

    fn text_rects(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    Some((
                        text.galley.text().into(),
                        egui::Rect::from_min_size(text.pos, text.galley.size()),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }

    fn entry(project: &Project, group: Group) -> Entry {
        let activity = Activity {
            group,
            working: group == Group::Working,
            label: "Needs permission",
            detail: "Approve the command to run the project's audio regression checks".into(),
            seen: false,
        };
        Entry {
            id: uuid::Uuid::new_v4(),
            project: project.name.clone(),
            manager: false,
            title: "Fix audio routing and restore the saved output device".into(),
            summary: summary(&activity, true),
            activity,
            can_pause: group != Group::Working,
        }
    }

    /// Count actual sprites, including in the compact view without labels.
    fn draw_floor(
        ctx: &egui::Context,
        width: f32,
        entries: &[Entry],
        time: f64,
        events: Vec<egui::Event>,
    ) -> (Vec<Rect>, Option<SessionId>) {
        let costumes = Agent::ALL.map(|agent| agent.texture(ctx).id());
        let mut opened = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width + 32.0, 300.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| opened = floor::show(ui, width, entries),
        );
        output.textures_delta.clear();
        let figures = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Mesh(mesh) = &shape.shape
                    && costumes.contains(&mesh.texture_id)
                {
                    let bounds = mesh.calc_bounds();
                    assert!(shape.clip_rect.expand(0.5).contains_rect(bounds));
                    Some(bounds)
                } else {
                    None
                }
            })
            .collect();
        (figures, opened)
    }

    #[test]
    fn the_floor_fits_every_worker_once_at_every_width() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut workspace = Workspace::default();
        workspace
            .add_project("Studio", "/tmp/studio".into(), "")
            .unwrap();
        let mut entries: Vec<_> = (0..100)
            .map(|i| {
                let mut worker = entry(&workspace.projects[0], Group::Working);
                worker.id = SessionId::from_u128(i);
                worker
            })
            .collect();
        let check = |entries: &[Entry]| {
            for width in [240.0, 420.0, 880.0, 1200.0] {
                for count in [0, 1, 5, 10, 17, 100] {
                    let (figures, _) = draw_floor(&ctx, width, &entries[..count], 1.0, vec![]);
                    assert_eq!(figures.len(), count, "width {width}");
                    for (i, figure) in figures.iter().enumerate() {
                        assert!(
                            figures[i + 1..]
                                .iter()
                                .all(|other| !figure.intersects(*other))
                        );
                    }
                }
            }
        };
        check(&entries);
        for (index, entry) in entries.iter_mut().enumerate() {
            if index % 3 != 0 {
                entry.activity.working = false;
                entry.activity.group = Group::Ready;
                entry.activity.seen = index % 3 == 2;
            }
        }
        check(&entries);
    }

    #[test]
    fn the_floor_tracks_activity_and_opens_the_right_session() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut workspace = Workspace::default();
        workspace
            .add_project("Studio", "/tmp/studio".into(), "")
            .unwrap();
        let mut entries = [
            Group::Ready,
            Group::Paused,
            Group::Attention,
            Group::Ready,
            Group::Offline,
        ]
        .map(|group| entry(&workspace.projects[0], group));
        entries[0].activity.seen = true;
        entries[2].activity.working = true; // An asynchronous question.
        let draw = |entries: &[Entry], time, events| draw_floor(&ctx, 880.0, entries, time, events);
        let (figures, _) = draw(&entries, 0.0, vec![]);
        assert_eq!(figures.len(), 4);
        // The agent with the question is still at a desk. The seen session
        // sits in a chair after the waiting agents. Only the paused one is absent.
        assert!(figures[0].bottom() < figures[1].bottom());
        assert!(figures[3].bottom() < figures[1].bottom());
        for (figure, index) in figures.iter().zip([2, 3, 4, 0]) {
            let (_, opened) = draw(&entries, 0.1, click(figure.center()));
            assert_eq!(opened, Some(entries[index].id));
        }
        entries[2].activity.working = false;
        entries[3].activity.seen = true;
        let (stopped, _) = draw(&entries, 0.2, vec![]);
        assert_eq!(stopped.len(), 4);
        assert!(stopped[0].bottom() > figures[0].bottom());
        assert!(stopped[3].bottom() < figures[1].bottom());
        assert_eq!(stopped, draw(&entries, 6.2, vec![]).0);
        assert_eq!(
            draw(&entries, 6.2, click(stopped[3].center())).1,
            Some(entries[3].id)
        );
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        assert_eq!(draw(&entries, 6.3, vec![]).0, draw(&entries, 8.5, vec![]).0);
    }

    #[test]
    fn sessions_are_listed_by_who_has_to_act_next() {
        let mut activity = Activity {
            group: Group::Attention,
            working: false,
            label: "Needs input",
            detail: String::new(),
            seen: false,
        };
        for group in [Group::Attention, Group::Ready, Group::Offline] {
            activity.group = group;
            assert_eq!(Section::of(&activity), Section::Waiting);
        }
        // A session the user has looked at since it stopped waits for nobody.
        activity.group = Group::Ready;
        activity.seen = true;
        assert_eq!(Section::of(&activity), Section::Lounging);
        activity.seen = false;
        activity.group = Group::Paused;
        assert_eq!(Section::of(&activity), Section::Other);
        // An agent that asked something and kept going is still working, as
        // the counts beside Dashboard have it.
        activity.group = Group::Attention;
        activity.working = true;
        assert_eq!(Section::of(&activity), Section::Working);
        activity.group = Group::Working;
        assert_eq!(Section::of(&activity), Section::Working);
    }

    #[test]
    fn a_row_says_what_was_asked_and_otherwise_names_the_state() {
        let mut activity = Activity {
            group: Group::Attention,
            working: false,
            label: "Question for you",
            detail: "Which icon weight\n  should the sidebar use?".into(),
            seen: false,
        };
        assert_eq!(
            summary(&activity, true),
            "Which icon weight should the sidebar use?"
        );
        activity.label = "Working";
        activity.detail = "The agent is working on your request.".into();
        assert_eq!(summary(&activity, false), "Working");
        activity.detail = "  ".into();
        assert_eq!(summary(&activity, true), "Working");
    }

    #[test]
    fn the_last_message_is_told_as_how_long_ago() {
        for (seconds, expected) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 min ago"),
            (59 * 60, "59 min ago"),
            (3600, "1 hr ago"),
            (23 * 3600, "23 hr ago"),
            (86400, "1 day ago"),
            (3 * 86400, "3 days ago"),
            (14 * 86400, "2 wk ago"),
            (400 * 86400, "1 yr ago"),
        ] {
            assert_eq!(ago(Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn the_columns_fill_the_row_at_every_width() {
        let drawn = Columns::for_width(960.0);
        // What is left over is the time's: 86 of the 960 as drawn.
        assert_eq!(
            (drawn.session, drawn.activity, drawn.project),
            (292.0, 402.0, 172.0)
        );
        for width in [240.0, 420.0, 600.0, 760.0, 880.0, 1200.0] {
            let columns = Columns::for_width(width);
            let sum = columns.session + columns.activity + columns.project + 86.0;
            assert!(sum <= width - 2.0 * Columns::INSET + 0.01, "{width}");
            assert!(columns.session >= 170.0 || width < 420.0);
        }
        assert_eq!(Columns::for_width(420.0).project, 0.0);
    }

    #[test]
    fn rows_keep_their_text_apart_and_open_the_session_at_every_width() {
        let mut workspace = Workspace::default();
        workspace
            .add_project("A project with a very long name", "/tmp/studio".into(), "")
            .unwrap();
        for width in [420.0, 600.0, 760.0, 960.0, 1200.0] {
            for group in [
                Group::Attention,
                Group::Ready,
                Group::Paused,
                Group::Working,
            ] {
                let mut entry = entry(&workspace.projects[0], group);
                entry.activity.seen = group == Group::Ready;
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let draw = |events| {
                    let mut response = None;
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width + 32.0, 200.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                            let columns = Columns::for_width(width);
                            response =
                                Some(row(ui, &entry, width, columns, Some("23 days ago"), false));
                        },
                    );
                    output.textures_delta.clear();
                    let has_dot = |color| {
                        output.shapes.iter().any(|shape| {
                            matches!(&shape.shape, egui::Shape::Circle(dot) if dot.fill == color)
                        })
                    };
                    assert_eq!(has_dot(theme::wait()), group == Group::Attention);
                    assert_eq!(has_dot(theme::lounge()), group == Group::Ready);
                    (text_rects(&output), response.unwrap())
                };
                for _ in 0..3 {
                    draw(vec![]);
                }
                let (labels, response) = draw(vec![]);
                assert!(labels.iter().any(|(label, _)| label == "23 days ago"));
                for (index, (label, rect)) in labels.iter().enumerate() {
                    assert!(
                        response.rect.expand(0.5).contains_rect(*rect),
                        "{width}: {label} outside its row"
                    );
                    assert!(
                        labels[index + 1..]
                            .iter()
                            .all(|(_, other)| !rect.intersects(*other)),
                        "{width}: {label} overlaps another label"
                    );
                }
                let (_, opened) = draw(click(response.rect.center()));
                assert!(opened.clicked());
            }
        }
    }

    #[test]
    fn the_header_and_headings_fit_and_the_button_starts_a_session() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for width in [240.0, 600.0, 960.0] {
            let draw = |events| {
                let mut button = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width + 2.0 * PAD, 300.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                        button = Some(header(ui, &mut history::Controls::default()));
                        for section in Section::ALL {
                            heading(ui, width, section, 128);
                        }
                    },
                );
                output.textures_delta.clear();
                (text_rects(&output), button.unwrap())
            };
            for _ in 0..3 {
                draw(vec![]);
            }
            let (labels, button) = draw(vec![]);
            for expected in [
                "Dashboard",
                "Waiting for you",
                "Working",
                "Lounging",
                "Other sessions",
            ] {
                assert!(
                    labels.iter().any(|(label, _)| label == expected),
                    "{width}: {expected}"
                );
            }
            for (index, (label, rect)) in labels.iter().enumerate() {
                assert!(
                    labels[index + 1..]
                        .iter()
                        .all(|(_, other)| !rect.intersects(*other)),
                    "{width}: {label} overlaps another label"
                );
            }
            assert_eq!(button.rect.height(), 38.0);
            assert_eq!(button.rect.center().y, history::HEIGHT / 2.0);
            assert_eq!(
                labels.iter().any(|(label, _)| label == "New session"),
                width > 240.0
            );
            let (_, button) = draw(click(button.rect.center()));
            assert!(button.clicked());
        }
    }

    #[test]
    fn dashboard_and_badges_follow_project_activity_changes() {
        let directory = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::default();
        let active = workspace
            .add_project("Active", directory.path().join("active"), "")
            .unwrap();
        let inactive = workspace
            .add_project("Inactive", directory.path().join("inactive"), "")
            .unwrap();
        workspace.projects[1].inactive = true;
        for project in [active, inactive] {
            for (title, status, kind) in [
                ("Stopped", SessionStatus::Interrupted, SessionKind::Agent),
                ("Question", SessionStatus::NeedsInput, SessionKind::Agent),
                ("Archived", SessionStatus::Archived, SessionKind::Agent),
                ("Shell", SessionStatus::Idle, SessionKind::Terminal),
            ] {
                let id = workspace
                    .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
                    .unwrap();
                let session = workspace.session_mut(id).unwrap();
                session.status = status;
                session.kind = kind;
                if title == "Question" {
                    workspace.ask_user(id, "Choose an approach".into()).unwrap();
                }
            }
        }
        forkyard_core::Store::new(directory.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let _host =
            forkyard_session_host::HostThread::start(directory.path(), Default::default()).unwrap();
        let server = forkyard_backend::server::Server::bind(
            directory.path(),
            &std::env::current_exe().unwrap(),
        )
        .unwrap();
        let endpoint = server.endpoint.clone();
        let control = forkyard_protocol::service::ServiceControl::default();
        let worker_control = control.clone();
        let worker = std::thread::spawn(move || server.run(worker_control));
        let mut controller = Controller::connect(
            directory.path().into(),
            endpoint,
            std::sync::Arc::new(|| {}),
        )
        .unwrap();
        for (project, is_active, expected) in [
            (active, true, 2),
            (inactive, true, 4),
            (active, false, 2),
            (inactive, false, 0),
            (active, true, 2),
        ] {
            controller.set_project_active(project, is_active).unwrap();
            let cards = entries(&mut controller);
            assert_eq!(cards.len(), expected);
            assert_eq!(activity::waiting_count(&controller), expected);
            assert!(cards.iter().all(|card| {
                let shown = controller.workspace.session(card.id).unwrap().project_id;
                controller
                    .workspace
                    .projects
                    .iter()
                    .any(|project| project.id == shown && !project.inactive)
            }));
            // Changing visibility preserves all saved sessions and questions.
            assert_eq!(controller.workspace.sessions.len(), 8);
            assert_eq!(controller.workspace.questions.len(), 2);
        }
        drop(controller);
        control
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        worker.join().unwrap().unwrap();
    }

    fn session() -> Session {
        let mut workspace = Workspace::default();
        let project = workspace
            .add_project("Project", "/tmp/project".into(), "")
            .unwrap();
        let id = workspace
            .create_session(project, "Agent", "", Provider::Codex, SessionRole::Worker)
            .unwrap();
        workspace.session(id).unwrap().clone()
    }

    #[test]
    fn dashboard_excludes_archives_and_shells() {
        let mut session = session();
        assert!(eligible(&session));
        session.kind = SessionKind::Terminal;
        assert!(!eligible(&session));
        session.kind = SessionKind::Agent;
        session.status = SessionStatus::Archived;
        assert!(!eligible(&session));
    }
}
