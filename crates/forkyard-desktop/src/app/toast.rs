use crate::shared::theme;
use eframe::egui::{self, RichText};
use std::time::{Duration, Instant};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct Toast {
    dismissed: Option<Uuid>,
}

pub struct Notice {
    pub id: Uuid,
    pub title: &'static str,
    pub message: String,
    pub created_at: Instant,
}

impl Notice {
    pub fn new(message: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            title: "Forkyard",
            message,
            created_at: Instant::now(),
        }
    }
}

impl Toast {
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        notice: &Notice,
        top: f32,
    ) -> Option<egui::Response> {
        self.show_at(ctx, notice, top, Instant::now())
    }

    fn show_at(
        &mut self,
        ctx: &egui::Context,
        notice: &Notice,
        top: f32,
        now: Instant,
    ) -> Option<egui::Response> {
        let elapsed = now.saturating_duration_since(notice.created_at);
        if self.dismissed == Some(notice.id) || elapsed >= LIFETIME {
            return None;
        }
        ctx.request_repaint_after(LIFETIME - elapsed);
        let width = (ctx.content_rect().width() - 56.0).clamp(0.0, 440.0);
        let mut dismissed = false;
        let response = egui::Area::new(egui::Id::unique(("notice_toast", notice.id)))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, top))
            .movable(false)
            .sense(egui::Sense::hover())
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::surface())
                    .stroke(egui::Stroke::new(1.0, theme::edge()))
                    .corner_radius(10)
                    .shadow(ui.visuals().window_shadow)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(notice.title).strong().color(theme::wait()),
                                )
                                .wrap(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    dismissed = ui
                                        .add(
                                            egui::Button::new("×")
                                                .frame(false)
                                                .min_size(egui::vec2(24.0, 24.0)),
                                        )
                                        .on_hover_text("Dismiss notification")
                                        .clicked();
                                },
                            );
                        });
                        egui::ScrollArea::vertical()
                            .max_height(
                                (ctx.content_rect().height() - top - 94.0).clamp(40.0, 180.0),
                            )
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(&notice.message).wrap());
                            });
                    });
            })
            .response;
        if dismissed {
            self.dismissed = Some(notice.id);
            ctx.request_repaint();
        }
        Some(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGE: &str = "Terminal input interrupted: This console has exited. Pending input was discarded; check the terminal before continuing.";

    #[test]
    fn toast_expires_without_resizing_content_or_taking_keyboard_focus() {
        for width in [320.0, 1120.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut toast = Toast::default();
            let start = Instant::now();
            let notice = Notice {
                id: Uuid::new_v4(),
                title: "Forkyard",
                message: "Session tools: Resource temporarily unavailable (os error 35)".into(),
                created_at: start,
            };
            let mut content = None;
            let mut input = String::new();
            for seconds in [0, 1, 5, 6, 20] {
                let mut bounds = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 640.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let rect = ui.max_rect();
                            assert_eq!(*content.get_or_insert(rect), rect);
                            let edit = ui.text_edit_singleline(&mut input);
                            edit.request_focus();
                            bounds = toast
                                .show_at(&ctx, &notice, 16.0, start + Duration::from_secs(seconds))
                                .map(|r| r.rect);
                            assert!(edit.has_focus());
                        });
                    },
                );
                output.textures_delta.clear();
                assert_eq!(bounds.is_some(), seconds < 6);
                if let Some(rect) = bounds {
                    assert!(rect.width() <= width, "{rect:?}");
                    assert!(rect.right() <= width, "{rect:?}");
                    assert!(rect.left() >= 0.0, "{rect:?}");
                }
            }
        }
    }

    #[test]
    fn app_and_terminal_notices_stack_without_overlapping() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let app =
            Notice::new("Session tools: Resource temporarily unavailable (os error 35)".into());
        let terminal = Notice {
            id: Uuid::new_v4(),
            title: "Terminal input interrupted",
            message: MESSAGE.into(),
            created_at: app.created_at,
        };
        let mut app_toast = Toast::default();
        let mut terminal_toast = Toast::default();
        for _ in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 640.0),
                    )),
                    ..Default::default()
                },
                |_| {
                    let first = app_toast.show_at(&ctx, &app, 16.0, app.created_at).unwrap();
                    let second = terminal_toast
                        .show_at(
                            &ctx,
                            &terminal,
                            16.0 + first.rect.height() + 8.0,
                            app.created_at,
                        )
                        .unwrap();
                    assert!(!first.rect.intersects(second.rect));
                    assert!(second.rect.bottom() <= 640.0);
                },
            );
            output.textures_delta.clear();
        }
    }
}
