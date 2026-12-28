//! A workflow is one project row. Expand it to use the usual session
//! controls without changing any worker's actual parent or lifecycle.
use super::*;
use crate::app::sidebar::model::RunRow;
use forkyard_core::workflow::Phase;

impl View<'_> {
    fn selected_run(&self, row: &RunRow<'_>) -> bool {
        self.model.layouts.view == WorkspaceView::WorkflowRun(row.run.id)
    }
    fn contains_active(&self, row: &RunRow<'_>) -> bool {
        row.agents.iter().any(|s| Some(s.id) == self.model.active)
    }
    pub(super) fn past_runs(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>) {
        let past = || rows.runs.iter().filter(|r| r.past);
        let count = past().count();
        if count == 0 {
            return;
        }
        let selected = past().any(|r| self.selected_run(r) || self.contains_active(r));
        let mut state = CollapsingState::load_with_default_open(
            ui.ctx(),
            self.tree_id.with(("past_runs", rows.project.id)),
            selected,
        );
        reveal(ui, &mut state, selected);
        let (rect, response) = row(ui, 30., Sense::click());
        if response.clicked() {
            state.toggle(ui);
        }
        if hot(&response) {
            ui.painter().rect_filled(rect, 6, theme::hover());
        }
        let pos = rect.left_center() + vec2(23., 0.);
        triangle(ui, pos, state.openness(ui.ctx()), theme::dim());
        ui.painter().text(
            pos + vec2(13., 0.),
            Align2::LEFT_CENTER,
            format!("Past runs  ·  {count}"),
            theme::font(12., Weight::Medium),
            theme::subtle(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                true,
                state.is_open(),
                "Past workflow runs",
            )
        });
        state.show_body_unindented(ui, |ui| {
            for r in past() {
                self.run_row(ui, rows, r);
            }
        });
    }

    pub(super) fn run_row(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>, team: &RunRow<'_>) {
        let run = team.run;
        let active = self.selected_run(team);
        let child_active = self.contains_active(team);
        let mut state = CollapsingState::load_with_default_open(
            ui.ctx(),
            self.tree_id.with(("workflow", run.id)),
            child_active,
        );
        reveal(ui, &mut state, child_active);
        let (rect, _) = row(ui, 52., Sense::hover());
        let fold_pos = rect.left_center() + vec2(if team.past { 33. } else { 23. }, 0.);
        if !team.agents.is_empty() {
            let fold = ui.interact(
                Rect::from_center_size(fold_pos, vec2(23., 35.)),
                state.id(),
                Sense::click(),
            );
            if fold.clicked() {
                state.toggle(ui);
            }
            if self.todo_from == Some(rows.project.id) && ui.rect_contains_pointer(rect) {
                state.set_open(true);
            }
            if hot(&fold) {
                ui.painter().rect_filled(fold.rect, 6, theme::hover());
            }
            triangle(ui, fold_pos, state.openness(ui.ctx()), theme::subtle());
            fold.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    state.is_open(),
                    "Workflow agents",
                )
            });
            fold.on_hover_text("Show or hide workflow agents");
        }
        let mut link = rect.shrink2(vec2(0., 2.));
        link.min.x = fold_pos.x + 12.;
        let open = ui.interact(link, ui.scope_id().with(("run", run.id)), Sense::click());
        let (done, total) = run.progress();
        let failed = run.steps.keys().any(|&id| run.retryable(id));
        let attention = run
            .steps
            .values()
            .any(|s| matches!(s.phase, Phase::Ready | Phase::Starting));
        let (status, tint) = if failed {
            ("Needs retry", theme::red())
        } else if run.cancelled {
            ("Cancelled", theme::dim())
        } else if !run.active() {
            ("Complete", theme::live())
        } else if attention {
            ("Ready", theme::accent())
        } else {
            ("Running", theme::violet())
        };
        if active || hot(&open) || child_active {
            ui.painter().rect_filled(
                link,
                7,
                if active {
                    theme::select()
                } else {
                    theme::hover()
                },
            );
        }
        let center = link.left_center() + vec2(15., 0.);
        ui.painter().rect_filled(
            Rect::from_center_size(center, vec2(25., 25.)),
            7,
            tint.gamma_multiply(0.12),
        );
        let source = center - vec2(6., 0.);
        for y in [-5., 5.] {
            let end = center + vec2(5., y);
            ui.painter().add(egui::Shape::line(
                vec![source, center - vec2(2., 0.), end],
                egui::Stroke::new(1.5, tint),
            ));
            ui.painter().circle_filled(end, 2.3, tint);
        }
        ui.painter().circle_filled(source, 2.3, tint);
        let mut text = link;
        text.min.x += 35.;
        text.max.x -= 10.;
        let mut title = text;
        title.max.x -= 17.;
        let first = run.task.trim().lines().next().unwrap_or("");
        line(
            ui,
            title.translate(vec2(0., -9.)),
            &run.graph.name,
            theme::font(13., Weight::Semibold),
            if active {
                theme::accent()
            } else {
                theme::title()
            },
        );
        line(
            ui,
            text.translate(vec2(0., 9.)),
            first,
            theme::font(11.5, Weight::Regular),
            theme::subtle(),
        );
        let mark = text.right_center() - vec2(6., 9.);
        if team.waiting {
            art::waiting(ui, mark);
        } else if team.working {
            art::working(ui, mark, 12.);
        } else {
            ui.painter().circle_filled(mark, 3., tint);
        }
        open.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                true,
                active,
                format!("{} · {first} · {status}", run.graph.name),
            )
        });
        if open.clicked() {
            self.navigate(Action::WorkflowRun(run.id));
        }
        open.on_hover_text(format!(
            "{}\n{}\n{} · {done}/{total} steps · {} sessions",
            run.graph.name,
            first,
            status,
            team.agents.len()
        ));
        state.show_body_unindented(ui, |ui| {
            for session in &team.agents {
                self.session_branch(ui, rows, session, 1);
            }
        });
    }
}

// Reveal a newly focused child once. A manual fold afterwards should stick.
fn reveal(ui: &Ui, state: &mut CollapsingState, selected: bool) {
    let last = ui.data_mut(|data| {
        let was = data
            .get_temp::<bool>(state.id().with("focus"))
            .unwrap_or_default();
        data.insert_temp(state.id().with("focus"), selected);
        was
    });
    if selected && !last {
        state.set_open(true);
    }
}
