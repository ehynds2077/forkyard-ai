//! Composition only. Every layout uses the same sections, tree and action handlers.
use super::*;
use crate::app::sidebar::style::nav_icon;
use egui::{Align, Align2, FontId, Layout, Rect, Stroke, StrokeKind, vec2};

fn region(ui: &mut Ui, rect: Rect, layout: Layout, body: impl FnOnce(&mut Ui)) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        ui.set_min_size(rect.size());
        body(ui);
    });
}

impl View<'_> {
    pub(super) fn original(&mut self, ui: &mut Ui) {
        let navy = self.style == Style::Navy;
        ui.add_space(4.0);
        self.brand(ui);
        ui.add_space(12.0);
        let dashboard = crate::app::dashboard::navigation_button(
            ui,
            self.style,
            self.selected(Nav::Dashboard),
            self.model.waiting,
            self.model.working,
        );
        self.nav_action(Nav::Dashboard, dashboard);
        for item in SidebarItem::ALL {
            if self.settings.is_hidden(item) {
                continue;
            }
            let nav = Nav::Tab(item);
            let tab = self
                .style
                .tab(ui, item, item == SidebarItem::Git && self.selected(nav))
                .on_hover_text(item.description());
            self.nav_action(nav, tab);
        }
        self.managers(ui);
        if navy {
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(2.0);
        } else {
            ui.add_space(10.0);
        }
        self.heading(ui);
        self.projects(ui);
    }

    fn brand(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let navy = self.style == Style::Navy;
            if navy {
                ui.add_space(5.0);
            }
            theme::brand_mark(ui, 30.0);
            ui.add_space(if navy { 5.0 } else { 3.0 });
            ui.label(
                RichText::new("Agency")
                    .size(if navy { 19.0 } else { 21.0 })
                    .strong(),
            );
            if self.preview && ui.available_width() >= 128.0 {
                theme::badge(ui, "Preview", theme::AMBER);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.workspace_tools(ui)
            });
        });
    }

    fn heading(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let filter = self.model.layouts.project_filter;
            let title = if matches!(self.style, Style::Outline | Style::Focus)
                && filter == ProjectFilter::Active
            {
                "Projects".to_owned()
            } else {
                format!("{} projects", filter.label())
            };
            let label = if self.style.has_agents() {
                ui.add_space(10.);
                RichText::new(title).font(agents::font(12., true))
            } else if self.style == Style::Navy {
                ui.add_space(6.0);
                RichText::new(title.to_uppercase())
                    .size(11.0)
                    .extra_letter_spacing(0.7)
            } else {
                if self.style.is_new() {
                    ui.add_space(6.0);
                }
                RichText::new(title).size(12.0)
            };
            ui.add(egui::Label::new(label.color(self.style.muted())).truncate());
            self.project_tools(ui);
        });
    }

    pub(super) fn agents(&mut self, ui: &mut Ui) {
        let panel = ui.available_rect_before_wrap();
        ui.expand_to_include_rect(panel);
        let marked = self.style == Style::AgentMark;
        agents::background(ui.painter(), panel, marked);
        let mut content = panel.shrink2(vec2(12., 0.));
        // On short windows give the project tree priority over decoration.
        if panel.height() >= 440. {
            let (list, footer) = content.split_top_bottom_at_y(content.bottom() - 76.);
            content = list;
            agents::footer(ui, footer.expand2(vec2(12., 0.)));
        }
        let (head, body) = content.split_top_bottom_at_y(content.top() + 60.);
        let mut head = head;
        if marked {
            head.max.y -= 10.;
        }
        agents::brand(ui, head, marked);
        region(ui, head, Layout::right_to_left(Align::Center), |ui| {
            self.workspace_tools(ui);
        });
        region(ui, body, Layout::top_down(Align::Min), |ui| {
            self.navigation(ui, false);
            self.managers(ui);
            ui.add_space(15.);
            let (divider, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 1.), egui::Sense::hover());
            ui.painter().rect_filled(
                divider.shrink2(vec2(8., 0.)),
                0,
                Color32::from_rgb(42, 52, 69),
            );
            ui.add_space(11.);
            self.heading(ui);
            self.projects(ui);
        });
    }

    pub(super) fn outline(&mut self, ui: &mut Ui) {
        let (list, footer) = split_footer(ui);
        region(ui, list, Layout::top_down(Align::Min), |ui| {
            self.navigation(ui, false);
            ui.add_space(16.0);
            self.managers(ui);
            self.heading(ui);
            self.projects(ui);
        });
        region(ui, footer, Layout::right_to_left(Align::Center), |ui| {
            self.workspace_tools(ui);
        });
    }

    pub(super) fn focus(&mut self, ui: &mut Ui) {
        let (list, footer) = split_footer(ui);
        region(ui, list, Layout::top_down(Align::Min), |ui| {
            let Some(rows) = self.model.focused_project() else {
                self.heading(ui);
                self.managers(ui);
                self.projects(ui);
                return;
            };
            self.project_switcher(ui, rows);
            ui.add_space(10.0);
            let project = rows.project;
            let (rect, title) =
                ui.allocate_exact_size(vec2(ui.available_width(), 36.0), egui::Sense::click());
            let label = if project.miscellaneous {
                "Miscellaneous"
            } else {
                &project.name
            };
            looks::title(
                ui,
                Rect::from_min_max(rect.min + vec2(22.0, 0.0), rect.max),
                label,
                FontId::proportional(23.0),
                if title.hovered() || title.has_focus() {
                    Color32::WHITE
                } else {
                    looks::text(self.style)
                },
            );
            title.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            if !project.miscellaneous {
                self.project_action(title, rows);
                let (rect, add) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 32.0), egui::Sense::click());
                let ink = if add.hovered() || add.has_focus() {
                    theme::TEXT
                } else {
                    self.style.muted()
                };
                let center = rect.left_center() + vec2(28.0, 0.0);
                looks::plus(ui.painter(), center, 5.0, Stroke::new(1.35, ink), 0.0);
                ui.painter().text(
                    center + vec2(15.0, 0.0),
                    Align2::LEFT_CENTER,
                    "New session",
                    FontId::proportional(13.5),
                    ink,
                );
                add.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "New session")
                });
                if add.clicked() {
                    self.send(Event::NewSession(project.id));
                }
            }
            ui.add_space(10.0);
            self.managers(ui);
            egui::ScrollArea::vertical()
                .id_salt(("focus_sessions", project.id))
                .min_scrolled_height(0.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.style.project_list(ui);
                    if rows.count == 0 {
                        ui.label(
                            RichText::new("No sessions yet")
                                .size(13.0)
                                .color(self.style.muted()),
                        );
                    }
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 13,
                            ..Default::default()
                        })
                        .show(ui, |ui| self.sessions(ui, rows, None));
                });
        });
        region(ui, footer, Layout::left_to_right(Align::Center), |ui| {
            self.navigation(ui, true);
            self.workspace_tools(ui);
        });
    }

    fn project_switcher(&mut self, ui: &mut Ui, rows: &ProjectRows<'_>) {
        let (rect, switch) = ui.allocate_exact_size(vec2(133.0, 32.0), egui::Sense::click());
        let ink = if switch.hovered() || switch.has_focus() {
            theme::TEXT
        } else {
            self.style.muted()
        };
        let c = rect.left_center() + vec2(28.0, 0.0);
        let stroke = Stroke::new(1.25, ink);
        for scale in [-1.0, 1.0] {
            let point = |x: f32, y: f32| c + vec2(x, y) * scale;
            ui.painter().add(egui::Shape::line(
                vec![point(-6.0, -2.5), point(6.0, -2.5), point(3.0, -5.5)],
                stroke,
            ));
        }
        ui.painter().text(
            c + vec2(15.0, 0.0),
            Align2::LEFT_CENTER,
            "All projects",
            FontId::proportional(13.0),
            ink,
        );
        switch.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "All projects"));
        theme::popup_menu(&switch).show(|ui| {
            ui.set_min_width(178.0);
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    for project in &self.model.projects {
                        let p = project.project;
                        if ui
                            .selectable_label(rows.project.id == p.id, &p.name)
                            .clicked()
                        {
                            self.navigate(Action::Project(p.id));
                            ui.close();
                        }
                    }
                });
            ui.separator();
            if ui.button("Add project…").clicked() {
                self.navigate(Action::NewProject);
                ui.close();
            }
            ui.menu_button("Project filters", |ui| self.project_filters(ui));
        });
        switch.on_hover_text("Switch projects");
    }

    fn navigation(&mut self, ui: &mut Ui, compact: bool) {
        let items = SidebarItem::ALL
            .into_iter()
            .filter(|item| !self.settings.is_hidden(*item));
        let slot = 28.0;
        let dashboard_width = if compact {
            ui.available_width()
                - (slot + ui.spacing().item_spacing.x) * (items.clone().count() + 1) as f32
        } else {
            ui.available_width()
        };
        let buttons = std::iter::once(Nav::Dashboard).chain(items.map(Nav::Tab));
        for nav in buttons {
            let dashboard = nav == Nav::Dashboard;
            let (label, tooltip) = match nav {
                Nav::Dashboard => (
                    "Dashboard",
                    format!(
                        "Dashboard · {} working · {} waiting",
                        self.model.working, self.model.waiting
                    ),
                ),
                Nav::Tab(item) => (
                    item.label(),
                    format!("{} — {}", item.label(), item.description()),
                ),
            };
            let selected = self.selected(nav);
            let response = if self.style.has_agents() {
                let response = agents::navigation(ui, self.style, nav, label, selected, self.model);
                if dashboard {
                    ui.add_space(7.0);
                }
                response
            } else {
                let width = if dashboard {
                    dashboard_width
                } else if compact {
                    slot
                } else {
                    ui.available_width()
                };
                self.nav_button(ui, nav, label, selected, width, compact)
            };
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, selected, label)
            });
            self.nav_action(nav, response.on_hover_text(tooltip));
        }
    }

    fn nav_button(
        &self,
        ui: &mut Ui,
        nav: Nav,
        label: &str,
        selected: bool,
        width: f32,
        compact: bool,
    ) -> Response {
        let dashboard = nav == Nav::Dashboard;
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, if dashboard { 36.0 } else { 30.0 }),
            egui::Sense::click(),
        );
        let hot = response.hovered() || response.has_focus();
        let bg = if selected || (hot && dashboard) {
            looks::selected(self.style)
        } else if hot || dashboard {
            looks::hover(self.style)
        } else {
            looks::surface(self.style)
        };
        let rim = if dashboard {
            Stroke::new(1.0, Color32::from_white_alpha(24))
        } else {
            Stroke::NONE
        };
        let ink = if selected || hot {
            Color32::WHITE
        } else {
            looks::text(self.style)
        };
        ui.painter().rect(rect, 7, bg, rim, StrokeKind::Inside);
        let icon_color = if selected || hot {
            ink
        } else {
            self.style.muted()
        };
        if compact {
            if dashboard {
                if width > 110.0 {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(14.0),
                        ink,
                    );
                } else if width >= 72.0 {
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(12.5),
                        ink,
                    );
                } else {
                    nav_icon(ui.painter(), nav, rect.center(), ink, bg);
                }
            } else {
                nav_icon(ui.painter(), nav, rect.center(), icon_color, bg);
            }
        } else {
            let center = rect.left_center() + vec2(17.0, 0.0);
            nav_icon(ui.painter(), nav, center, icon_color, bg);
            ui.painter().text(
                center + vec2(18.0, 0.0),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(14.0),
                ink,
            );
            if dashboard && self.model.waiting > 0 {
                ui.painter().text(
                    rect.right_center() - vec2(13.0, 0.0),
                    Align2::RIGHT_CENTER,
                    self.model.waiting,
                    FontId::proportional(12.0),
                    self.style.muted(),
                );
            }
        }
        response
    }
}

fn split_footer(ui: &mut Ui) -> (Rect, Rect) {
    let rect = ui.available_rect_before_wrap();
    ui.expand_to_include_rect(rect);
    let y = (rect.bottom() - 38.0).max(rect.top());
    let (mut list, footer) = rect.split_top_bottom_at_y(y);
    list.max.y = (list.max.y - 10.0).max(list.min.y);
    (list, footer)
}
