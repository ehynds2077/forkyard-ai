use crate::{
    app::{navigation::Action, sidebar::style},
    session::activity::{self, Activity, Group, dashboard_eligible},
    settings::view::SidebarAppearance,
    shared::{controller::Controller, theme},
};
use agency_core::{Project, ProjectId, SessionId};
use eframe::egui::{self, AtomExt, RichText};
use std::collections::BTreeMap;

/// A single navigation target with separate attention and ongoing-work counts.
pub fn navigation_button(
    ui: &mut egui::Ui,
    appearance: SidebarAppearance,
    selected: bool,
    waiting: usize,
    working: usize,
) -> egui::Response {
    let navy = appearance == SidebarAppearance::Navy;
    let response = if navy {
        style::nav_row(ui, style::Nav::Dashboard, selected)
    } else {
        ui.scope(|ui| {
            // A neutral selection surface lets the two status colors read as one
            // family without competing with a third, saturated row color.
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = theme::SURFACE;
            visuals.selection.stroke = egui::Stroke::new(1.0, theme::BORDER);
            visuals.widgets.active.bg_fill = theme::HOVER;
            visuals.widgets.active.weak_bg_fill = theme::HOVER;
            visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, theme::BORDER);
            ui.add_sized(
                [ui.available_width(), 36.0],
                egui::Button::new("")
                    .selected(selected)
                    .frame_when_inactive(selected),
            )
        })
        .inner
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            format!("Dashboard, {working} working, {waiting} waiting for you"),
        )
    });
    // Leave room for the Dashboard label when both counts are visible in a
    // narrow sidebar. Keep both status symbols even without the capsule fills.
    let compact =
        navy && response.rect.width() < style::COMPACT_WIDTH && waiting > 0 && working > 0;
    let (font_size, padding, icon_width, gap) = match appearance {
        SidebarAppearance::Classic => (13.0, 6.0, 14.0, 6.0),
        _ if compact => (11.0, 0.0, 12.0, 5.0),
        _ => (12.0, 5.0, 12.0, 4.0),
    };
    let mut right = response.rect.right() - 8.0;
    for (value, is_working) in [(waiting, false), (working, true)] {
        if value == 0 {
            continue;
        }
        let color = if is_working { theme::GREEN } else { theme::RED };
        let count = ui.painter().layout_no_wrap(
            if value > 99 {
                "99+".into()
            } else {
                value.to_string()
            },
            egui::FontId::proportional(font_size),
            color,
        );
        let width = count.size().x + icon_width + 2.0 * padding;
        let badge = egui::Rect::from_center_size(
            egui::pos2(right - width / 2.0, response.rect.center().y),
            egui::vec2(width, if navy { 21.0 } else { 24.0 }),
        );
        if !navy {
            ui.painter().rect(
                badge,
                12.0,
                color.gamma_multiply(0.12),
                egui::Stroke::new(1.0, color.gamma_multiply(0.22)),
                egui::StrokeKind::Inside,
            );
        } else if !compact {
            ui.painter()
                .rect_filled(badge, 11, egui::Color32::from_black_alpha(68));
        }
        let icon_center = egui::pos2(
            badge.left() + padding + if navy { 4.0 } else { 5.0 },
            badge.center().y,
        );
        if is_working {
            theme::paint_working(ui, icon_center, 11.0);
        } else {
            ui.painter().circle_filled(icon_center, 3.0, color);
        }
        let count_center = badge.center() + egui::vec2(icon_width / 2.0, 0.0);
        ui.painter()
            .galley(count_center - count.size() / 2.0, count, color);
        right = badge.left() - gap;
    }
    let left = if navy {
        style::title_left(response.rect.width())
    } else {
        8.0
    };
    let title_rect = egui::Rect::from_min_max(
        response.rect.left_top() + egui::vec2(left, 0.0),
        egui::pos2(right, response.rect.bottom()),
    );
    let mut title = egui::text::LayoutJob::simple(
        "Dashboard".into(),
        egui::FontId::proportional(if compact && title_rect.width() < 68.0 {
            13.0
        } else {
            14.0
        }),
        theme::TEXT,
        title_rect.width(),
    );
    title.wrap.max_rows = 1;
    let title = ui.fonts_mut(|fonts| fonts.layout_job(title));
    ui.painter()
        .with_clip_rect(title_rect.intersect(ui.clip_rect()))
        .galley(
            egui::pos2(
                title_rect.left(),
                title_rect.center().y - title.size().y / 2.0,
            ),
            title,
            theme::TEXT,
        );
    response.on_hover_text(format!(
        "{working} working · {waiting} waiting for you across active projects\nCommand/Ctrl+Shift+D"
    ))
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    Active,
    Waiting,
    Attention,
    Working,
    Ready,
    Paused,
    #[default]
    All,
}

impl Filter {
    fn matches(self, activity: &Activity) -> bool {
        let group = activity.group;
        match self {
            Self::Active => matches!(group, Group::Attention | Group::Working | Group::Ready),
            Self::Waiting => activity.waiting_for_user(),
            Self::Attention => group == Group::Attention,
            Self::Working => activity.working,
            Self::Ready => group == Group::Ready,
            Self::Paused => group == Group::Paused,
            Self::All => true,
        }
    }
}

struct Card {
    id: SessionId,
    project_id: ProjectId,
    project: String,
    project_color: egui::Color32,
    title: String,
    provider: &'static str,
    activity: Activity,
    can_pause: bool,
}

pub(crate) fn project_colors(projects: &[Project]) -> BTreeMap<ProjectId, egui::Color32> {
    agency_core::project_colors(projects)
        .into_iter()
        .map(|(id, [r, g, b])| (id, egui::Color32::from_rgb(r, g, b)))
        .collect()
}

impl Card {
    fn matches(&self, project: Option<ProjectId>, query: &str) -> bool {
        if project.is_some_and(|id| id != self.project_id) {
            return false;
        }
        let text = format!(
            "{} {} {} {} {}",
            self.title, self.project, self.provider, self.activity.label, self.activity.detail
        )
        .to_lowercase();
        query.split_whitespace().all(|word| text.contains(word))
    }
}

fn cards(controller: &mut Controller) -> Vec<Card> {
    let mut cards = vec![];
    let colors = project_colors(&controller.workspace.projects);
    for session in controller
        .workspace
        .sessions
        .iter()
        .filter(|s| dashboard_eligible(&controller.workspace, s))
    {
        let mut activity = activity::for_session(controller, session);
        if activity.label == "Needs input"
            && let Ok(Some(reason)) = controller.runtime.input_reason(session.id)
            && !reason.trim().is_empty()
            && !reason.trim_start().starts_with(['{', '['])
        {
            activity.detail = reason;
        }
        cards.push(Card {
            id: session.id,
            project_id: session.project_id,
            project_color: colors
                .get(&session.project_id)
                .copied()
                .unwrap_or(theme::ACCENT),
            project: controller
                .workspace
                .projects
                .iter()
                .find(|p| p.id == session.project_id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Project".into()),
            title: session.title.clone(),
            provider: session.provider.label(),
            can_pause: controller.can_pause_session(session.id),
            activity,
        });
    }
    // Stable ordering keeps cards still when new output arrives.
    cards.sort_by_key(|card| {
        (
            card.project.to_lowercase(),
            card.title.to_lowercase(),
            card.id,
        )
    });
    cards
}

#[derive(Default)]
pub struct Dashboard {
    filter: Filter,
    query: String,
    project: Option<ProjectId>,
}

impl Dashboard {
    fn show_filters(&mut self, ui: &mut egui::Ui, cards: &[Card], projects: &[Project]) {
        let colors = project_colors(projects);
        if self
            .project
            .is_some_and(|id| !projects.iter().any(|p| p.id == id && !p.inactive))
        {
            self.project = None;
        }
        let query = self.query.to_lowercase();
        let searched = cards
            .iter()
            .filter(|card| card.matches(None, &query))
            .collect::<Vec<_>>();
        let project_label_width = (ui.available_width() - 20.0).clamp(0.0, 220.0);
        ui.scope(|ui| {
            ui.spacing_mut().button_padding = egui::vec2(9.0, 4.0);
            ui.spacing_mut().interact_size.y = 25.0;
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.style_mut()
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(12.0));
            ui.horizontal_wrapped(|ui| {
                for (filter, label) in [
                    (Filter::All, "All agents"),
                    (Filter::Active, "Active"),
                    (Filter::Waiting, "Waiting for you"),
                    (Filter::Attention, "Needs attention"),
                    (Filter::Ready, "Ready"),
                    (Filter::Working, "Working"),
                    (Filter::Paused, "Paused"),
                ] {
                    let count = searched
                        .iter()
                        .filter(|card| {
                            self.project.is_none_or(|id| card.project_id == id)
                                && filter.matches(&card.activity)
                        })
                        .count();
                    ui.selectable_value(&mut self.filter, filter, format!("{label}  {count}"));
                }
            });
            ui.horizontal_wrapped(|ui| {
                // Each row counts the results of the other filters, so switching
                // projects preserves the selected status and search.
                let matching = searched
                    .iter()
                    .filter(|card| self.filter.matches(&card.activity))
                    .collect::<Vec<_>>();
                ui.selectable_value(
                    &mut self.project,
                    None,
                    format!("All projects  {}", matching.len()),
                );
                for project in projects.iter().filter(|project| !project.inactive) {
                    let count = matching
                        .iter()
                        .filter(|card| card.project_id == project.id)
                        .count();
                    ui.selectable_value(
                        &mut self.project,
                        Some(project.id),
                        RichText::new(format!("{}  {count}", project.name))
                            .color(colors[&project.id])
                            .atom_max_width(project_label_width),
                    )
                    .on_hover_text(&project.name);
                }
            });
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, controller: &mut Controller) -> Option<Action> {
        let cards = cards(controller);
        let mut action = None;
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            let inline_search = ui.available_width() >= 600.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Dashboard").size(20.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(theme::primary("New agent")).clicked() {
                        action = Some(Action::NewAgent);
                    }
                    if inline_search {
                        ui.add(egui::TextEdit::singleline(&mut self.query)
                            .hint_text("Find an agent or project…")
                            .desired_width(ui.available_width().min(280.0)));
                    }
                });
            });
            if !inline_search {
                ui.add(egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find an agent or project…")
                    .desired_width(f32::INFINITY));
            }
            self.show_filters(ui, &cards, &controller.workspace.projects);
            let query = self.query.to_lowercase();
            let matching = cards.iter().filter(|card| card.matches(self.project, &query)).collect::<Vec<_>>();
            ui.separator();
            egui::ScrollArea::vertical().id_salt("dashboard_agents").auto_shrink([false, false]).show(ui, |ui| {
                let visible = matching.iter().filter(|card| self.filter.matches(&card.activity)).count();
                if visible == 0 {
                    ui.add_space(32.0);
                    let (title, detail) = if cards.is_empty() {
                        ("Bring your agents together", "Start an agent, or import a conversation you started outside Agency.")
                    } else if !self.query.trim().is_empty() || self.project.is_some() {
                        ("No agents match these filters", "Clear the search or choose another project.")
                    } else if self.filter == Filter::Waiting {
                        ("No agents waiting for you", "Finished, stopped, or blocked agents will appear here.")
                    } else if self.filter == Filter::Attention {
                        ("Nothing needs your attention", "Questions, permission requests, and errors will appear here.")
                    } else if self.filter == Filter::Paused {
                        ("No paused agents", "Pause a session to acknowledge it and set it aside without archiving it.")
                    } else {
                        ("No agents in this view", "Choose All agents to find saved sessions, or start a new agent.")
                    };
                    ui.label(RichText::new(title).size(20.0));
                    ui.weak(detail);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if cards.is_empty() {
                            if ui.button("Import a session").clicked() {
                                action = Some(Action::ImportSession);
                            }
                        } else if !self.query.is_empty() || self.project.is_some() {
                            if ui.button("Clear filters").clicked() {
                                self.query.clear();
                                self.project = None;
                                self.filter = Filter::All;
                            }
                        } else if ui.button("Show all agents").clicked() {
                            self.filter = Filter::All;
                        }
                    });
                }
                for group in Group::ALL {
                    let items = matching.iter().filter(|card| card.activity.group == group && self.filter.matches(&card.activity)).collect::<Vec<_>>();
                    if items.is_empty() { continue; }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        if group == Group::Working {
                            theme::working_indicator(ui);
                        } else {
                            theme::dot(ui, group.color());
                        }
                        ui.label(RichText::new(group.label()).size(12.0).strong());
                        ui.label(RichText::new(items.len().to_string()).size(12.0).color(theme::MUTED));
                    });
                    let columns = ((ui.available_width() + 6.0) / 206.0).floor().max(1.0) as usize;
                    let width = (ui.available_width() - 6.0 * (columns - 1) as f32) / columns as f32;
                    for row in items.chunks(columns) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for card in row {
                                let (response, toggle_pause) = card_ui(ui, card, width);
                                if toggle_pause {
                                    if let Err(error) = controller.set_session_paused(card.id, card.activity.group != Group::Paused) {
                                        controller.notice = Some(format!("{error:#}"));
                                    }
                                } else if response.clicked() {
                                    action = Some(Action::AgentTerminal(card.id));
                                }
                            }
                        });
                    }
                }
            });
        });
        action
    }
}

fn card_ui(ui: &mut egui::Ui, card: &Card, width: f32) -> (egui::Response, bool) {
    ui.push_id(card.id, |ui| {
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 108.0), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!(
                    "{}, {}, {}. {}. Open session",
                    card.title, card.project, card.activity.label, card.activity.detail
                ),
            )
        });
        let color = card.activity.color();
        ui.painter().rect_filled(
            rect,
            5,
            if response.hovered() {
                theme::HOVER
            } else {
                theme::SURFACE
            },
        );
        ui.painter().rect_stroke(
            rect,
            5,
            egui::Stroke::new(
                1.0,
                if response.has_focus() {
                    theme::ACCENT
                } else if response.hovered() {
                    theme::MUTED
                } else {
                    theme::BORDER.gamma_multiply(0.65)
                },
            ),
            egui::StrokeKind::Inside,
        );
        let text = |content: &str,
                    size: f32,
                    offset: egui::Vec2,
                    color: egui::Color32,
                    max_rows: usize,
                    max_width: f32| {
            let mut job = egui::text::LayoutJob::simple(
                content.into(),
                egui::FontId::proportional(size),
                color,
                max_width.max(0.0),
            );
            job.wrap.max_rows = max_rows;
            job.wrap.break_anywhere = false;
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            ui.painter().with_clip_rect(rect.shrink(4.0).intersect(ui.clip_rect()))
                .galley(rect.min + offset, galley, color);
        };
        let provider = ui.painter().layout_no_wrap(
            card.provider.into(),
            egui::FontId::proportional(10.5),
            theme::MUTED,
        );
        // Reserve the provider's actual width so the project gets as much of
        // the header as possible, with a single-line ellipsis for long names.
        let mut project = egui::text::LayoutJob::simple(
            card.project.clone(),
            egui::FontId::proportional(14.0),
            theme::SIDEBAR,
            (width - 18.0 - provider.size().x - 8.0 - 14.0).max(0.0),
        );
        project.wrap.max_rows = 1;
        project.wrap.break_anywhere = false;
        let project = ui.fonts_mut(|fonts| fonts.layout_job(project));
        let badge = egui::Rect::from_min_size(
            rect.min + egui::vec2(9.0, 7.0),
            egui::vec2(project.size().x + 14.0, 24.0),
        );
        let painter = ui.painter().with_clip_rect(rect.shrink(4.0).intersect(ui.clip_rect()));
        painter.rect_filled(badge, 5, card.project_color);
        painter.galley(
            egui::pos2(badge.left() + 7.0, badge.center().y - project.size().y / 2.0),
            project,
            theme::SIDEBAR,
        );
        painter.galley(
            egui::pos2(rect.right() - 9.0 - provider.size().x, badge.center().y - provider.size().y / 2.0),
            provider,
            theme::MUTED,
        );
        text(&card.title, 13.0, egui::vec2(9.0, 35.0), theme::TEXT, 2, width - 18.0);
        let detail = card
            .activity
            .detail
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        text(&detail, 11.0, egui::vec2(9.0, 68.0), theme::MUTED, 1, width - 18.0);
        let indicator = rect.min + egui::vec2(12.0, 95.0);
        if card.activity.working {
            theme::paint_working_colored(ui, indicator, 9.0, color);
        } else {
            ui.painter().circle_filled(indicator, 2.5, color);
        }
        let paused = card.activity.group == Group::Paused;
        let show_toggle = paused || card.can_pause;
        let button_width = if paused { 74.0 } else if show_toggle { 48.0 } else { 0.0 };
        text(card.activity.label, 10.5, egui::vec2(20.0, 88.0), color, 1, width - button_width - 36.0);
        let button_rect = egui::Rect::from_min_size(
            rect.right_bottom() - egui::vec2(button_width + 6.0, 23.0), egui::vec2(button_width, 20.0));
        let toggled = show_toggle && ui.scope_builder(egui::UiBuilder::new().max_rect(button_rect), |ui| {
            ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
            ui.spacing_mut().interact_size.y = 20.0;
            ui.add(egui::Button::new(RichText::new(if paused { "Mark active" } else { "Pause" }).size(11.0))
                    .frame(false)
                    .min_size(button_rect.size()))
                .on_hover_text(if paused { "Return this session to your active agents." }
                    else { "Acknowledge this session and set it aside without badge alerts. New activity brings it back." })
                .clicked()
        }).inner;
        (response.on_hover_text(format!("{}\n{}\n{}", card.title, card.project, card.activity.detail)), toggled)
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::activity::eligible;
    use agency_core::{Provider, Session, SessionKind, SessionRole, SessionStatus, Workspace};

    #[test]
    fn shared_colors_preserve_the_desktop_palette_and_additional_hues() {
        let mut workspace = Workspace::default();
        for index in 0..32 {
            workspace
                .add_project(
                    format!("Project {index}"),
                    format!("/tmp/project-{index}").into(),
                    "",
                )
                .unwrap();
            // Force preferred-color collisions and exercise the overflow hues.
            workspace.projects[index].id = uuid::Uuid::from_u128(index as u128 * 8);
        }
        let colors = project_colors(&workspace.projects);
        assert_eq!(
            colors[&workspace.projects[0].id],
            egui::Color32::from_rgb(144, 191, 255)
        );
        assert_eq!(
            colors[&workspace.projects[7].id],
            egui::Color32::from_rgb(134, 218, 238)
        );
        for index in 8..32 {
            assert_eq!(
                colors[&workspace.projects[index].id],
                egui::Color32::from(egui::ecolor::Hsva::new(
                    (index as f32 * 0.618_034).fract(),
                    0.45,
                    0.95,
                    1.0
                ))
            );
        }
        workspace.projects[0].name = "Renamed".into();
        workspace.projects[1].inactive = true;
        assert_eq!(project_colors(&workspace.projects), colors);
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

    fn test_card(project: &Project, group: Group) -> Card {
        Card {
            id: uuid::Uuid::new_v4(),
            project_id: project.id,
            project: project.name.clone(),
            project_color: project_colors(std::slice::from_ref(project))[&project.id],
            title: "Fix audio routing and restore the saved output device".into(),
            provider: "Claude Code",
            activity: Activity {
                group,
                working: group == Group::Working,
                label: "Needs permission",
                detail: "Approve the command to run the project's audio regression checks".into(),
                seen: false,
            },
            can_pause: group != Group::Working,
        }
    }

    #[test]
    fn project_buttons_combine_filters_and_reset_deleted_or_inactive_projects() {
        let mut workspace = Workspace::default();
        let studio = workspace
            .add_project("Studio", "/tmp/studio".into(), "")
            .unwrap();
        let agency = workspace
            .add_project("Agency", "/tmp/agency".into(), "")
            .unwrap();
        workspace
            .add_project("Empty", "/tmp/empty".into(), "")
            .unwrap();
        let cards = vec![
            test_card(&workspace.projects[0], Group::Working),
            test_card(&workspace.projects[0], Group::Ready),
            test_card(&workspace.projects[1], Group::Working),
        ];
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut dashboard = Dashboard {
            query: "AUDIO".into(),
            ..Default::default()
        };
        let draw = |dashboard: &mut Dashboard, projects: &[Project], events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| dashboard.show_filters(ui, &cards, projects),
            );
            output.textures_delta.clear();
            text_rects(&output)
        };
        for _ in 0..3 {
            draw(&mut dashboard, &workspace.projects, vec![]);
        }
        for (button, expected_project, expected_filter) in [
            ("Studio  2", Some(studio), Filter::All),
            ("Working  1", Some(studio), Filter::Working),
            ("Agency  1", Some(agency), Filter::Working),
            ("Empty  0", Some(workspace.projects[2].id), Filter::Working),
            ("All projects  2", None, Filter::Working),
        ] {
            let labels = draw(&mut dashboard, &workspace.projects, vec![]);
            let pos = labels
                .iter()
                .find(|(label, _)| label == button)
                .unwrap()
                .1
                .center();
            draw(&mut dashboard, &workspace.projects, click(pos));
            assert_eq!(dashboard.project, expected_project, "{button}");
            assert!(dashboard.filter == expected_filter, "{button}");
            assert_eq!(dashboard.query, "AUDIO");
        }
        let labels = draw(&mut dashboard, &workspace.projects, vec![]);
        for expected in [
            "All agents  3",
            "Working  2",
            "All projects  2",
            "Studio  1",
            "Agency  1",
            "Empty  0",
        ] {
            assert!(
                labels.iter().any(|(label, _)| label == expected),
                "Missing {expected}"
            );
        }
        dashboard.query = "studio".into();
        let labels = draw(&mut dashboard, &workspace.projects, vec![]);
        assert!(labels.iter().any(|(label, _)| label == "Agency  0"));
        dashboard.project = Some(agency);
        draw(&mut dashboard, &workspace.projects[..1], vec![]);
        assert!(dashboard.project.is_none());
        assert!(dashboard.filter == Filter::Working);
        dashboard.project = Some(agency);
        workspace.projects[1].inactive = true;
        let labels = draw(&mut dashboard, &workspace.projects, vec![]);
        assert!(dashboard.project.is_none());
        assert!(
            !labels
                .iter()
                .any(|(label, _)| label.starts_with("Agency  "))
        );
        workspace.projects[1].inactive = false;
        let labels = draw(&mut dashboard, &workspace.projects, vec![]);
        assert!(labels.iter().any(|(label, _)| label == "Agency  0"));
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
        agency_core::Store::new(directory.path().join("workspace.json"))
            .save(&workspace)
            .unwrap();
        let _host =
            agency_session_host::HostThread::start(directory.path(), Default::default()).unwrap();
        let server = agency_backend::server::Server::bind(
            directory.path(),
            &std::env::current_exe().unwrap(),
        )
        .unwrap();
        let endpoint = server.endpoint.clone();
        let control = agency_protocol::service::ServiceControl::default();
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
            let cards = cards(&mut controller);
            assert_eq!(cards.len(), expected);
            assert_eq!(activity::waiting_count(&controller), expected);
            assert!(cards.iter().all(|card| {
                controller
                    .workspace
                    .projects
                    .iter()
                    .any(|project| project.id == card.project_id && !project.inactive)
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

    #[test]
    fn filter_rows_fit_narrow_views_and_long_project_names() {
        let mut workspace = Workspace::default();
        for (index, name) in [
            "Studio",
            "A project with a name much longer than a narrow dashboard",
            "Agency",
            "Empty",
        ]
        .iter()
        .enumerate()
        {
            workspace
                .add_project(*name, format!("/tmp/project-{index}").into(), "")
                .unwrap();
        }
        for width in [220.0, 360.0, 600.0, 1000.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut dashboard = Dashboard::default();
            for _ in 0..3 {
                let mut bounds = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let available = ui.max_rect();
                        dashboard.show_filters(ui, &[], &workspace.projects);
                        bounds = Some((available, ui.min_rect()));
                    },
                );
                output.textures_delta.clear();
                let labels = text_rects(&output);
                let (available, actual) = bounds.unwrap();
                assert!(
                    actual.right() <= available.right() + 0.5,
                    "Filters overflow at {width}: {actual:?}, available {available:?}, labels {labels:?}"
                );
                assert_eq!(labels.len(), 12, "Every status and project remains visible");
                for (index, (label, rect)) in labels.iter().enumerate() {
                    assert!(
                        labels[index + 1..]
                            .iter()
                            .all(|(_, other)| !rect.intersects(*other)),
                        "{width}: {label} overlaps another filter"
                    );
                }
            }
        }
    }

    #[test]
    fn compact_cards_keep_text_and_actions_separate_at_narrow_widths() {
        let mut workspace = Workspace::default();
        workspace
            .add_project("A project with a very long name", "/tmp/studio".into(), "")
            .unwrap();
        for width in [200.0, 250.0, 320.0, 600.0] {
            for group in [Group::Attention, Group::Paused, Group::Working] {
                let card = test_card(&workspace.projects[0], group);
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
                        |ui| response = Some(card_ui(ui, &card, width)),
                    );
                    output.textures_delta.clear();
                    (text_rects(&output), response.unwrap())
                };
                for _ in 0..3 {
                    draw(vec![]);
                }
                let (labels, (response, _)) = draw(vec![]);
                for (index, (label, rect)) in labels.iter().enumerate() {
                    assert!(
                        response.rect.contains_rect(*rect),
                        "{width}: {label} outside card"
                    );
                    assert!(
                        labels[index + 1..]
                            .iter()
                            .all(|(_, other)| !rect.intersects(*other)),
                        "{width}: {label} overlaps another label"
                    );
                }
                let action = if group == Group::Paused {
                    "Mark active"
                } else {
                    "Pause"
                };
                if group == Group::Working {
                    assert!(!labels.iter().any(|(label, _)| label == action));
                } else {
                    let pos = labels
                        .iter()
                        .find(|(label, _)| label == action)
                        .unwrap()
                        .1
                        .center();
                    let (_, (opened, toggled)) = draw(click(pos));
                    assert!(toggled);
                    assert!(
                        !opened.clicked(),
                        "The pause action must not open the session"
                    );
                }
                let (_, (opened, toggled)) = draw(click(response.rect.center()));
                assert!(opened.clicked());
                assert!(!toggled);
            }
        }
    }

    #[test]
    fn navy_dashboard_label_fits_with_the_fallback_font_and_both_counts_at_their_limit() {
        // The bundled font can be wider than the macOS system font.
        let ctx = egui::Context::default();
        for width in [175.0, style::COMPACT_WIDTH, 219.0] {
            let mut frame = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(width);
                navigation_button(ui, SidebarAppearance::Navy, true, 1234, 1234);
            });
            frame.textures_delta.clear();
            assert!(frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "Dashboard" && !t.galley.elided)
            }), "Truncated Dashboard at width {width}");
        }
    }

    #[test]
    fn navigation_badges_fit_narrow_sidebars_and_keep_the_whole_row_clickable() {
        check_navigation_badges(SidebarAppearance::Classic, true);
        check_navigation_badges(SidebarAppearance::Navy, false);
    }

    fn check_navigation_badges(appearance: SidebarAppearance, selected: bool) {
        let navy = appearance == SidebarAppearance::Navy;
        let widths = if navy {
            [175.0, 219.0, 335.0]
        } else {
            [168.0, 212.0, 328.0]
        };
        for width in widths {
            for (waiting, working) in [(0, 0), (2, 0), (0, 3), (2, 3), (1234, 1234)] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let draw = |events| {
                    let mut row = None;
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(400.0, 100.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            ui.set_width(width);
                            row = Some(navigation_button(
                                ui, appearance, selected, waiting, working,
                            ));
                        },
                    );
                    output.textures_delta.clear();
                    (output, row.unwrap())
                };
                for _ in 0..3 {
                    draw(vec![]);
                }
                let (output, row) = draw(vec![]);
                if navy {
                    assert!(output.shapes.iter().any(|shape| {
                        matches!(&shape.shape, egui::Shape::Rect(bg) if bg.rect == row.rect && bg.fill != egui::Color32::TRANSPARENT)
                    }), "Dashboard should look like a button even when another view is selected");
                }
                let text_rects = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape
                            && !text.galley.text().is_empty()
                        {
                            if navy {
                                assert!(
                                    !text.galley.elided,
                                    "Truncated {} at width {width}",
                                    text.galley.text()
                                );
                            }
                            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                            assert!(
                                row.rect.contains_rect(rect),
                                "Text outside row at width {width}: {rect:?}"
                            );
                            assert!(
                                shape.clip_rect.contains_rect(rect),
                                "Text clipped at width {width}: {}",
                                text.galley.text()
                            );
                            Some(rect)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    text_rects.len(),
                    1 + usize::from(waiting > 0) + usize::from(working > 0)
                );
                for (i, rect) in text_rects.iter().enumerate() {
                    assert!(
                        text_rects[i + 1..]
                            .iter()
                            .all(|other| !rect.intersects(*other))
                    );
                }
                let pos = row.rect.right_center() - egui::vec2(15.0, 0.0);
                let (_, clicked) = draw(vec![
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
                ]);
                assert!(clicked.clicked(), "Badge area must open the dashboard");
            }
        }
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
    fn dashboard_excludes_archives_and_shells_and_filters_across_projects() {
        let mut session = session();
        assert!(eligible(&session));
        session.kind = SessionKind::Terminal;
        assert!(!eligible(&session));
        session.kind = SessionKind::Agent;
        session.status = SessionStatus::Archived;
        assert!(!eligible(&session));
        let card = Card {
            id: session.id,
            project_id: session.project_id,
            project: "Studio".into(),
            project_color: theme::ACCENT,
            title: "Fix audio routing".into(),
            provider: "Claude Code",
            activity: Activity {
                group: Group::Attention,
                working: false,
                label: "Needs input",
                detail: "Approve a command".into(),
                seen: false,
            },
            can_pause: true,
        };
        assert!(card.matches(None, "studio claude audio"));
        assert!(!card.matches(Some(uuid::Uuid::new_v4()), ""));
        assert!(!card.matches(None, "codex"));
        assert!(Filter::Attention.matches(&card.activity));
        assert!(!Filter::Working.matches(&card.activity));
        let mut activity = card.activity;
        for group in [Group::Attention, Group::Ready, Group::Offline] {
            activity.group = group;
            assert!(Filter::Waiting.matches(&activity));
        }
        for group in [Group::Working, Group::Archived, Group::Paused] {
            activity.group = group;
            assert!(!Filter::Waiting.matches(&activity));
        }
        assert!(!Filter::Active.matches(&activity));
        assert!(Filter::Paused.matches(&activity));
        assert!(Filter::All.matches(&activity));
        activity.group = Group::Attention;
        activity.working = true;
        assert!(Filter::Attention.matches(&activity));
        assert!(Filter::Working.matches(&activity));
        assert!(!Filter::Waiting.matches(&activity));
    }
}
