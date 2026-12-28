//! A run has a stable address in the window history. Its view is independent
//! of the draft editor so visiting a worker never replaces an unsaved graph.
use super::*;
use crate::shared::art;

impl Editor {
    pub(in crate::app::extensions) fn details(
        &mut self,
        ui: &mut Ui,
        id: Uuid,
        input: &Input<'_>,
        navigation: &mut super::super::super::Controls,
    ) -> Option<Event> {
        let Some((workflow, run)) = input
            .workflows
            .iter()
            .find_map(|w| w.runs.iter().find(|r| r.id == id).map(|r| (w, r)))
        else {
            navigation.header(ui, 12., |ui| {
                ui.horizontal_centered(|ui| {
                    ui.heading("Run unavailable");
                });
            });
            ui.label("This workflow run is no longer available.");
            return None;
        };
        if self.history != Some(id) {
            *self = Self {
                project: Some(workflow.project),
                doc: Document::open(workflow),
                history: Some(id),
                detail_page: true,
                ..Default::default()
            };
        }
        self.doc.revision = workflow.revision;
        let wide = ui.available_width() >= 690.;
        navigation.header(ui, 16., |ui| {
            ui.horizontal_centered(|ui| {
                let (tile, _) = ui.allocate_exact_size(vec2(31., 31.), Sense::hover());
                ui.painter()
                    .rect_filled(tile, 9, theme::violet().gamma_multiply(0.14));
                glyph(
                    ui.painter(),
                    tile.center(),
                    1.,
                    Kind::Branch,
                    theme::violet(),
                );
                if wide {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if run.active()
                            && ui
                                .add_enabled(!input.sample, egui::Button::new("Cancel run…"))
                                .clicked()
                        {
                            self.stop = true;
                        }
                        ui.selectable_value(&mut self.detail_canvas, true, "Canvas");
                        ui.selectable_value(&mut self.detail_canvas, false, "Overview");
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            title(ui, &run.graph.name);
                        });
                    });
                } else {
                    title(ui, &run.graph.name);
                }
            });
        });
        if !wide {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.detail_canvas, false, "Overview");
                ui.selectable_value(&mut self.detail_canvas, true, "Canvas");
                if run.active()
                    && ui
                        .add_enabled(!input.sample, egui::Button::new("Cancel run…"))
                        .clicked()
                {
                    self.stop = true;
                }
            });
        }
        if self.stop && run.active() {
            ui.horizontal_wrapped(|ui| {
                ui.label("One-shot results are discarded. Sessions, checks and merges continue.");
                if ui.button("Keep running").clicked() {
                    self.stop = false;
                }
                if ui.button("Cancel run").clicked() {
                    self.update(Op::Cancel);
                }
            });
        }
        if let Some(error) = self.error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(theme::red(), error);
                if ui.button("Dismiss").clicked() {
                    self.error = None;
                }
            });
        }
        let area = ui.available_rect_before_wrap();
        ui.painter()
            .hline(area.x_range(), area.top(), Stroke::new(1., theme::fine()));
        let (main, aside) = if wide {
            let mut left = area;
            left.max.x -= (area.width() * 0.31).clamp(275., 340.);
            (left, Rect::from_min_max(left.right_top(), area.max))
        } else {
            let mut top = area;
            top.set_height(area.height() * 0.52);
            (top, Rect::from_min_max(top.left_bottom(), area.max))
        };
        let mut body = child(
            ui,
            main.shrink(14.),
            "run-stages",
            Layout::top_down(Align::Min),
        );
        if self.detail_canvas {
            body.horizontal(|ui| {
                if ui.button("−").clicked() {
                    self.canvas.scale(Vec2::ZERO, 1. / 1.2);
                }
                if ui.button("+").clicked() {
                    self.canvas.scale(Vec2::ZERO, 1.2);
                }
                if ui.button("Fit").clicked() {
                    self.canvas.fit();
                }
            });
            let rect = body.available_rect_before_wrap();
            let prev = self.doc.single();
            let mut graph = child(&mut body, rect, "run-canvas", Layout::top_down(Align::Min));
            if let Err(e) = self.canvas.show(
                &mut graph,
                rect,
                &mut self.doc,
                Some(run),
                None,
                input.sessions,
            ) {
                self.error = Some(e);
            }
            if self.doc.single() != prev {
                self.notes.clear();
            }
        } else {
            egui::ScrollArea::vertical()
                .id_salt(("overview", id))
                .auto_shrink([false, false])
                .show(&mut body, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.;
                    let project = input
                        .projects
                        .iter()
                        .find(|p| p.id == workflow.project)
                        .map_or("Workflow", |p| p.name.as_str());
                    label(ui, &format!("{project}   /   Workflow run"));
                    ui.add(
                        egui::Label::new(
                            RichText::new(&run.task)
                                .font(theme::font(20., Weight::Semibold))
                                .color(theme::title()),
                        )
                        .wrap(),
                    );
                    let (done, total) = run.progress();
                    let workers = run.agents().count();
                    note(
                        ui,
                        format!("{done} of {total} steps finished   ·   {workers} sessions"),
                    );
                    let (track, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 5.), Sense::hover());
                    let mut finished = track;
                    finished.set_width(track.width() * done as f32 / total.max(1) as f32);
                    ui.painter().rect_filled(track, 3, theme::edge());
                    ui.painter().rect_filled(
                        finished,
                        3,
                        if run.cancelled {
                            theme::dim()
                        } else {
                            theme::live()
                        },
                    );
                    ui.add_space(8.);
                    for layer in run.graph.layers() {
                        if layer.len() > 1 {
                            label(ui, &format!("{} parallel steps", layer.len()));
                        }
                        for step in layer {
                            self.step_row(ui, run, run.graph.node(step).unwrap(), input);
                        }
                    }
                });
        }
        ui.painter().rect_filled(aside, 0, theme::surface());
        let mut panel = child(
            ui,
            aside.shrink(16.),
            "run-step",
            Layout::top_down(Align::Min),
        );
        panel.spacing_mut().item_spacing.y = 8.;
        panel.spacing_mut().text_edit_width = panel.available_width();
        egui::ScrollArea::vertical()
            .id_salt(("run-side", id, self.focus(run)))
            .auto_shrink([false, false])
            .show(&mut panel, |ui| {
                self.run_panel(ui, run, input, false);
                if self.focus(run).is_none() {
                    note(ui, "Choose a step to inspect its results.");
                }
            });
        self.event.take()
    }

    fn step_row(&mut self, ui: &mut Ui, r: &Run, n: &Node, input: &Input<'_>) {
        let step = &r.steps[&n.id];
        let current = &step.current;
        let session = current
            .session
            .and_then(|id| input.sessions.iter().find(|s| s.id == id));
        let (name, tint) = run_status(r, n, session);
        let subtitle = match n.kind {
            Kind::Agent if n.one_shot() => format!(
                "{}  ·  {}",
                n.options.mode.label(),
                n.preset.as_deref().unwrap_or(n.provider.label())
            ),
            Kind::Agent => {
                let provider = n.preset.as_deref().unwrap_or(n.provider.label());
                if let Some(s) = session {
                    let provider = s
                        .model_options
                        .as_ref()
                        .and_then(|m| m.model.as_deref())
                        .unwrap_or(provider);
                    let branch = s.worktree.as_ref().map_or("", |w| w.branch.as_str());
                    format!(
                        "{}  ·  {}{}{}",
                        provider,
                        s.status.label(),
                        if branch.is_empty() { "" } else { "  ·  " },
                        branch
                    )
                } else if current.session.is_some() {
                    format!("{provider}  ·  Session removed")
                } else {
                    provider.to_owned()
                }
            }
            Kind::Start => "Trigger".into(),
            Kind::Join => format!("Join  ·  {} inputs", r.graph.parents(n.id).count()),
            _ if !current.result.is_empty() => {
                current.result.lines().next().unwrap_or("").to_owned()
            }
            _ => n.kind.label().into(),
        };
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 63.), Sense::click());
        let selected = self.focus(r) == Some(n.id);
        let p = ui.painter();
        let outer = if selected {
            theme::violet()
        } else {
            theme::edge()
        };
        p.rect(
            rect,
            10,
            if selected {
                theme::violet().gamma_multiply(0.1)
            } else if response.hovered() {
                theme::hover()
            } else {
                theme::surface()
            },
            Stroke::new(1., outer),
            egui::StrokeKind::Inside,
        );
        let tile = Rect::from_center_size(rect.left_center() + vec2(28., 0.), vec2(32., 32.));
        if n.kind == Kind::Agent {
            art::Agent::of(session.map_or(Uuid::from_u128(n.id as u128), |s| s.id))
                .tile(ui, tile, 8., 0.93);
        } else {
            let c = color(n.kind);
            p.rect_filled(tile, 8, c.gamma_multiply(0.13));
            glyph(p, tile.center(), 1., n.kind, c);
        }
        let right = if rect.width() > 276. {
            let tag = p.text(
                rect.right_center() - vec2(13., 0.),
                Align2::RIGHT_CENTER,
                name,
                theme::mono_medium(11.5),
                tint,
            );
            p.circle_filled(tag.left_center() - vec2(8., 0.), 3., tint);
            tag.left() - 22.
        } else {
            p.circle_filled(rect.right_center() - vec2(14., 0.), 3., tint);
            rect.right() - 24.
        };
        let at = rect.min + vec2(54., 11.);
        let width = right - at.x;
        let title = n.display_title();
        let text = theme::one_line(
            ui,
            &title,
            theme::font(14., Weight::Semibold),
            theme::title(),
            width,
        );
        p.galley(at, text, theme::title());
        let line = theme::one_line(
            ui,
            &subtitle,
            theme::font(12., Weight::Regular),
            theme::subtle(),
            width,
        );
        p.galley(at + vec2(0., 22.), line, theme::subtle());
        if response.clicked() {
            self.doc.selected = [n.id].into();
            self.notes.clear();
        }
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::Button,
                true,
                selected,
                format!("{title} · {name}"),
            )
        });
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("{title}\n{subtitle} · {name}"));
    }
}
fn title(ui: &mut Ui, name: &str) {
    ui.add(
        egui::Label::new(RichText::new(name).font(theme::font(18., Weight::Semibold))).truncate(),
    );
}
