//! The original Classic and Navy row widgets.
use super::{model::ProjectRows, style};
use crate::{
    session::activity::{self, Activity},
    settings::view::SidebarAppearance as Style,
    shared::theme,
};
use agency_core::Session;
use eframe::egui::{self, Response, RichText, Ui};

pub(super) fn project(
    ui: &mut Ui,
    style: Style,
    rows: &ProjectRows<'_>,
    on_project_page: bool,
) -> Response {
    let project = rows.project;
    let selected = rows.selected;
    let navy = style == Style::Navy;
    let muted = style.muted();
    let button = egui::Button::new(RichText::new(&project.name).strong().color(
        if (navy || selected) && !project.inactive {
            theme::TEXT
        } else {
            muted
        },
    ))
    .selected(on_project_page)
    .frame_when_inactive(on_project_page && !navy)
    .right_text(if project.inactive {
        RichText::new(format!("Inactive · {}", rows.count))
            .small()
            .color(muted)
    } else if navy {
        RichText::new(rows.count.to_string()).small().color(muted)
    } else {
        RichText::new(rows.count.to_string())
    })
    .truncate();
    let title_width = (ui.available_width() - 34.0 - 2.0 * ui.spacing().item_spacing.x).max(0.0);
    ui.add_sized([title_width, 26.0], button)
}

pub(super) fn session(
    ui: &mut Ui,
    appearance: Style,
    session: &Session,
    activity: &Activity,
    active: bool,
) -> Response {
    let navy = appearance == Style::Navy;
    if navy {
        appearance.selection(ui, active);
        ui.add_space(6.0);
    }
    if activity::eligible(session) && activity.working {
        theme::working_indicator_colored(ui, activity.color()).on_hover_text(&activity.detail);
    } else {
        theme::dot(ui, activity.color());
    }
    let text = match (navy, active) {
        (true, true) => theme::TEXT,
        (true, false) if !session.paused && !session.is_archived() => style::SECONDARY,
        (false, true) => theme::ACCENT,
        _ => appearance.muted(),
    };
    let status = if session.is_archived() {
        session.status.label()
    } else if session.paused {
        "Paused"
    } else {
        ""
    };
    let button = egui::Button::new(RichText::new(&session.title).color(text))
        .selected(active)
        .frame_when_inactive(active && !navy)
        .right_text(if navy {
            RichText::new(status).small().color(style::MUTED)
        } else {
            RichText::new(status)
        })
        .truncate();
    ui.add_sized([(ui.available_width() - 28.0).max(30.0), 24.0], button)
}
