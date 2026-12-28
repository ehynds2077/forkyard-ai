//! Read-only project view. Queue settings and actions stay in the project menu.
use super::{RECENT, closed_commits, commits, status, target_label};
use crate::{
    app::dashboard::ago,
    shared::{
        art::{Agent, Icon},
        theme::{self, Weight},
    },
};
use eframe::egui::{self, RichText, Sense, Stroke, Ui, pos2, vec2};
use forkyard_core::{
    DeploymentMode, IntegrationJob, IntegrationStatus, MergeAgentSettings, MergeRepairKind,
    MergeWork, ProjectId, Workspace,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn title<'a>(workspace: &'a Workspace, job: &IntegrationJob) -> &'a str {
    workspace
        .session(job.session_id)
        .map_or("Session", |s| &s.title)
}

fn elapsed(work: &MergeWork) -> Option<Duration> {
    if work.state_since == 0 {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(now.saturating_sub(Duration::from_secs(work.state_since)))
}

pub fn show(ui: &mut Ui, workspace: &Workspace, project: ProjectId) {
    let Some(project) = workspace.projects.iter().find(|p| p.id == project) else {
        return;
    };
    let jobs: Vec<_> = workspace.merge_queue(project.id).collect();
    let mut queued = Vec::new();
    let mut blocked = Vec::new();
    let mut recent = Vec::new();
    let mut active = None;
    for &job in &jobs {
        match job.status {
            IntegrationStatus::Queued => queued.push(job),
            IntegrationStatus::Blocked => blocked.push(job),
            IntegrationStatus::Landed | IntegrationStatus::Superseded => recent.push(job),
            _ => active = Some(job),
        }
    }
    recent.reverse();
    recent.sort_by_key(|j| std::cmp::Reverse(j.merge.as_ref().map(|w| w.state_since)));
    let target = target_label(&jobs, &project.target_branch);
    ui.ctx()
        .request_repaint_after(Duration::from_secs(if active.is_some() { 1 } else { 30 }));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Merge queue")
                        .font(theme::font(30., Weight::Semibold))
                        .color(theme::title()),
                );
                if !target.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let width = (ui.available_width() - 30.).max(0.);
                        let text =
                            theme::one_line(ui, &target, theme::mono(12.), theme::subtle(), width);
                        ui.label(text).on_hover_text(&target);
                        let (icon, _) = ui.allocate_exact_size(vec2(17., 17.), Sense::hover());
                        Icon::BRANCH.paint(ui, icon.center(), 17., theme::subtle());
                    });
                }
            });
            ui.add_space(18.);
            if let Some(job) = active {
                current(ui, job, title(workspace, job), &project.merge_agent);
            } else if queued.is_empty() && blocked.is_empty() {
                panel().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (icon, _) = ui.allocate_exact_size(vec2(32., 68.), Sense::hover());
                        Icon::CHECKED.paint(ui, icon.center(), 22., theme::live());
                        ui.vertical(|ui| {
                            ui.add_space(12.);
                            ui.label(heading("Queue is empty"));
                            ui.add_space(4.);
                            ui.label(
                                RichText::new("New submissions will appear here.")
                                    .color(theme::subtle()),
                            );
                        });
                    });
                });
            }
            if !queued.is_empty() {
                section(ui, "Up next", queued.len());
                let warning = project.merge_agent.ready().err().map(|e| format!("{e:#}"));
                for (i, job) in queued.iter().enumerate() {
                    let Some(work) = &job.merge else { continue };
                    let detail = match &warning {
                        Some(message) => message.clone(),
                        None if !work.step.is_empty() => work.step.clone(),
                        None if i == 0 => "Next in line".into(),
                        None => format!("After {}", title(workspace, queued[i - 1])),
                    };
                    row(ui, job, title(workspace, job), &detail);
                }
            }
            if !blocked.is_empty() {
                section(ui, "Blocked", blocked.len());
                for job in blocked {
                    row(
                        ui,
                        job,
                        title(workspace, job),
                        job.last_error.as_deref().unwrap_or("Needs attention"),
                    );
                }
            }
            if !recent.is_empty() {
                section(ui, "Recent", recent.len());
                let key = ui.scope_id().with("all_history");
                let all = ui.data(|d| d.get_temp::<bool>(key).unwrap_or_default());
                for job in recent.iter().take(if all { recent.len() } else { RECENT }) {
                    let Some(work) = &job.merge else { continue };
                    let detail =
                        if job.status == IntegrationStatus::Superseded || work.summary.is_empty() {
                            work.result.as_deref().unwrap_or(&work.summary)
                        } else {
                            &work.summary
                        };
                    row(ui, job, title(workspace, job), detail);
                }
                if recent.len() > RECENT {
                    ui.add_space(8.);
                    if ui
                        .link(if all {
                            "Show fewer".into()
                        } else {
                            format!("Show all {}", recent.len())
                        })
                        .clicked()
                    {
                        ui.data_mut(|d| d.insert_temp(key, !all));
                    }
                }
            }
        });
}

fn heading(label: &str) -> RichText {
    RichText::new(label)
        .font(theme::font(16., Weight::Semibold))
        .color(theme::title())
}

fn panel() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::inset())
        .stroke(Stroke::new(1., theme::edge()))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(20, 18))
}

fn section(ui: &mut Ui, name: &str, count: usize) {
    ui.add_space(22.);
    let rect = ui
        .horizontal(|ui| {
            ui.set_min_size(vec2(ui.available_width(), 36.));
            ui.add_space(4.);
            ui.label(heading(name));
            let number = ui.painter().layout_no_wrap(
                count.to_string(),
                theme::mono_medium(12.),
                theme::subtle(),
            );
            let (chip, _) =
                ui.allocate_exact_size(vec2(number.size().x + 12., 20.), Sense::hover());
            ui.painter().rect_filled(chip, 5, theme::surface());
            ui.painter()
                .galley(chip.center() - number.size() / 2., number, theme::subtle());
        })
        .response
        .rect;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1., theme::edge()),
    );
}

fn avatar(ui: &mut Ui, job: &IntegrationJob) {
    let (tile, _) = ui.allocate_exact_size(vec2(32., 30.), Sense::hover());
    Agent::of(job.session_id).tile(ui, tile, 5., 1.);
}

/// Keep hashes and statuses aligned even when titles vary. On a narrow
/// project page, move the description under the title.
fn row(ui: &mut Ui, job: &IntegrationJob, title: &str, detail: &str) {
    let Some(work) = &job.merge else { return };
    let width = ui.available_width();
    let compact = width < 600.;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, if compact { 62. } else { 52. }), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let (label, color) = status(job.status);
    let detail_color = if job.status == IntegrationStatus::Blocked {
        theme::wait()
    } else {
        theme::subtle()
    };
    let hashes = if job.status.is_closed() {
        closed_commits(work)
    } else {
        commits(work)
    };
    let age = elapsed(work).map(ago).unwrap_or_default();
    let painter = ui.painter();
    let left = rect.left() + 4.;
    let right = rect.right() - 4.;
    let y = if compact {
        rect.top() + 19.
    } else {
        rect.center().y
    };
    let text = |x: f32, y: f32, end: f32, value: &str, font, color| {
        let galley = theme::one_line(ui, value, font, color, end - x);
        painter.galley(pos2(x, y - galley.size().y / 2.), galley, color);
    };
    let tile = egui::Rect::from_center_size(pos2(left + 16., y), vec2(32., 30.));
    Agent::of(job.session_id).tile(ui, tile, 5., 1.);
    let status_x = left
        + if compact {
            (width - 190.).max(110.)
        } else {
            (width * 0.30).min(296.)
        };
    let hash_x = right - if compact { 68. } else { 170. };
    text(
        left + 44.,
        y,
        status_x - 12.,
        title,
        theme::font(14., Weight::Medium),
        theme::title(),
    );
    let chip = painter.layout_no_wrap(label.into(), theme::font(13., Weight::Medium), color);
    let slot = egui::Rect::from_min_size(pos2(status_x, y - 12.), vec2(chip.size().x + 16., 24.));
    painter.rect_filled(slot, 5, theme::surface());
    painter.galley(slot.center() - chip.size() / 2., chip, color);
    let (start, line_y, end) = if compact {
        (left + 44., rect.bottom() - 16., right - 96.)
    } else {
        (status_x + 110., y, hash_x - 16.)
    };
    text(
        start,
        line_y,
        end,
        detail,
        theme::font(13., Weight::Regular),
        detail_color,
    );
    if hash_x > slot.right() + 6. {
        text(
            hash_x,
            y,
            hash_x + 68.,
            &hashes,
            theme::mono(12.),
            theme::subtle(),
        );
    }
    painter.text(
        pos2(right, line_y),
        egui::Align2::RIGHT_CENTER,
        &age,
        theme::mono(12.),
        theme::subtle(),
    );
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1., theme::fine()),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!("{title}, {label}, {detail}, {hashes}, {age}"),
        )
    });
    response.on_hover_text(format!("{title}  {hashes}\n{detail}"));
}

// A job keeps the policy it was claimed with, even if settings change mid-run.
fn current(ui: &mut Ui, job: &IntegrationJob, title: &str, settings: &MergeAgentSettings) {
    let Some(work) = &job.merge else { return };
    let policy = work.policy.as_ref().unwrap_or(settings);
    let key = ui.scope_id().with(("checks", job.id));
    let mut expanded = ui.data(|d| d.get_temp::<bool>(key).unwrap_or_default());
    panel().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.set_min_height(30.);
            avatar(ui, job);
            let wide = ui.available_width() >= 500.;
            let check = policy.check_command.trim();
            let reserve = if check.is_empty() { 0. } else { 120. } + if wide { 210. } else { 0. };
            let available = (ui.available_width() - reserve).max(40.);
            let name = theme::one_line(
                ui,
                title,
                theme::font(16., Weight::Semibold),
                theme::title(),
                available,
            );
            ui.label(name).on_hover_text(title);
            if wide {
                let ids = commits(work);
                ui.label(theme::one_line(
                    ui,
                    &ids,
                    theme::mono(12.),
                    theme::subtle(),
                    100.,
                ))
                .on_hover_text(ids);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !check.is_empty()
                    && ui
                        .add_sized(
                            vec2(112., 30.),
                            egui::Button::new(if expanded {
                                "Hide checks"
                            } else {
                                "Show checks"
                            }),
                        )
                        .clicked()
                {
                    expanded = !expanded;
                    ui.data_mut(|d| d.insert_temp(key, expanded));
                }
                if wide && let Some(time) = elapsed(work) {
                    let seconds = time.as_secs();
                    ui.label(
                        RichText::new(format!("{}m {:02}s", seconds / 60, seconds % 60))
                            .font(theme::mono_medium(12.))
                            .color(theme::subtle()),
                    );
                    let (icon, _) = ui.allocate_exact_size(vec2(16., 16.), Sense::hover());
                    Icon::CLOCK.paint(ui, icon.center(), 14., theme::subtle());
                }
            });
        });
        ui.add_space(16.);
        progress(ui, job.status, work, policy.deployment);
        if job.status == IntegrationStatus::Resolving
            || (job.status == IntegrationStatus::ReadyToLand && work.next_poll > 0)
        {
            ui.add_space(8.);
            ui.label(RichText::new(&work.step).color(theme::subtle()));
        }
        if expanded {
            ui.add_space(16.);
            egui::Frame::new()
                .fill(theme::canvas())
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(14, 9))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(policy.check_command.trim()).font(theme::mono(12.)),
                        )
                        .wrap(),
                    );
                });
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Merge,
    Check,
    Publish,
    Deploy,
    Verify,
}

fn phase(status: IntegrationStatus, work: &MergeWork, mode: DeploymentMode) -> Phase {
    match status {
        IntegrationStatus::Resolving
            if work
                .repair
                .as_ref()
                .is_some_and(|r| r.kind == MergeRepairKind::CheckFailed) =>
        {
            Phase::Check
        }
        IntegrationStatus::Checking => Phase::Check,
        IntegrationStatus::ReadyToLand => {
            if mode == DeploymentMode::None
                || work.progress.is_empty()
                || work.progress.iter().any(|p| p.landed.is_none())
            {
                Phase::Publish
            } else if mode == DeploymentMode::Command
                && (work.step == "Deploying"
                    || work
                        .progress
                        .iter()
                        .find(|p| !p.deployed)
                        .is_some_and(|p| !p.deploy_started))
            {
                Phase::Deploy
            } else {
                Phase::Verify
            }
        }
        _ => Phase::Merge,
    }
}

fn progress(ui: &mut Ui, status: IntegrationStatus, work: &MergeWork, mode: DeploymentMode) {
    use Phase::*;
    let current = phase(status, work, mode);
    let steps = [
        (Merge, "Merge", "Merging", "Merged"),
        (Check, "Check", "Checking", "Checked"),
        (Publish, "Publish", "Publishing", "Published"),
        (Deploy, "Deploy", "Deploying", "Deployed"),
        (Verify, "Verify", "Verifying", "Verified"),
    ];
    let steps: Vec<_> = steps
        .into_iter()
        .filter(|(stage, ..)| match stage {
            Deploy => mode == DeploymentMode::Command,
            Verify => mode != DeploymentMode::None,
            _ => true,
        })
        .collect();
    let index = steps
        .iter()
        .position(|step| step.0 == current)
        .unwrap_or_default();
    let compact = ui.available_width() < steps.len() as f32 * 117.;
    let mut labels = Vec::new();
    for (i, (_, future, now, past)) in steps.iter().enumerate() {
        let (text, color) = if i < index {
            (*past, theme::live())
        } else if i > index {
            (*future, theme::subtle())
        } else if status == IntegrationStatus::Resolving {
            ("Repairing", theme::wait())
        } else {
            (*now, theme::accent())
        };
        let font = theme::font(
            14.,
            if i == index {
                Weight::Semibold
            } else {
                Weight::Medium
            },
        );
        let text = if compact && i != index { "" } else { text };
        labels.push((ui.painter().layout_no_wrap(text.into(), font, color), color));
    }
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 24.), Sense::hover());
    let width = labels
        .iter()
        .map(|(g, _)| if g.is_empty() { 20. } else { 27. + g.size().x })
        .sum::<f32>();
    let gap = (rect.width() - width) / (labels.len() - 1) as f32;
    let mut x = rect.left();
    let y = rect.center().y;
    for (i, (galley, color)) in labels.into_iter().enumerate() {
        if i > 0 {
            let inset = (gap * 0.24).min(14.);
            ui.painter().hline(
                x + inset..=x + gap - inset,
                y,
                Stroke::new(
                    2.,
                    if i <= index {
                        theme::live().gamma_multiply(0.65)
                    } else {
                        theme::edge()
                    },
                ),
            );
            x += gap;
        }
        let at = pos2(x + 10., y);
        match i.cmp(&index) {
            std::cmp::Ordering::Less => Icon::CHECKED.paint(ui, at, 16., color),
            std::cmp::Ordering::Equal => Icon::WORKING.spinning(ui, at, 19., color),
            std::cmp::Ordering::Greater => Icon::PENDING.paint(ui, at, 20., theme::dim()),
        };
        x += 20.;
        if !galley.is_empty() {
            let size = galley.size();
            ui.painter()
                .galley(pos2(x + 7., y - size.y / 2.), galley, color);
            x += 7. + size.x;
        }
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &work.step));
    response.on_hover_text(&work.step);
}
