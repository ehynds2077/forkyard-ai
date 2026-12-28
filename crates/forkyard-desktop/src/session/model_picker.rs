use crate::shared::theme;
use eframe::egui::{self, RichText};
use forkyard_agents::{EffortLevel, ModelCatalog};
use forkyard_core::{ModelOptions, Provider};
use std::sync::{Arc, mpsc};

/// Asks the backend what an agent's CLI offers. Run on a thread of the picker's.
pub type ModelLoader = Arc<dyn Fn(Provider) -> Result<ModelCatalog, String> + Send + Sync>;

/// Offered while a list is loading and when the CLI could not give one.
const USUAL_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The radius of the effort slider's knob.
const KNOB: f32 = 7.0;

/// One dialog is open at a time, so its slider can be found by name.
fn effort_id() -> egui::Id {
    egui::Id::unique("launch_effort")
}

/// The line the slider's levels sit on, inside the room the slider is given:
/// the knob stays inside that room at either end.
fn effort_track(slider: egui::Rect) -> egui::Rangef {
    egui::Rangef::new(slider.left() + KNOB + 1.0, slider.right() - KNOB - 1.0)
}

/// Where level `index` of `count` sits on the track, lowest first.
fn level_x(track: egui::Rangef, index: usize, count: usize) -> f32 {
    if count < 2 {
        return track.center();
    }
    egui::lerp(track.min..=track.max, index as f32 / (count - 1) as f32)
}

fn nearest_level(track: egui::Rangef, x: f32, count: usize) -> usize {
    if count < 2 || track.span() <= 0.0 {
        return 0;
    }
    let along = ((x - track.min) / track.span()).clamp(0.0, 1.0);
    (along * (count - 1) as f32).round() as usize
}

/// Green for the lightest level a model takes, through amber, to orange for
/// the heaviest: the further along, the longer and costlier a turn.
fn level_color(index: usize, count: usize) -> egui::Color32 {
    let along = if count < 2 {
        0.5
    } else {
        index as f32 / (count - 1) as f32
    };
    if along < 0.5 {
        theme::live().lerp_to_gamma(theme::wait(), along * 2.0)
    } else {
        theme::wait().lerp_to_gamma(theme::orange(), along * 2.0 - 1.0)
    }
}

enum Listing {
    Loading(mpsc::Receiver<Result<ModelCatalog, String>>),
    Ready(ModelCatalog),
    Failed(String),
}

/// The model and effort of a new session. The choices are the agent's own:
/// its CLI is asked for them when the dialog opens or the agent changes, and
/// changing agents drops the earlier answer and the choice made from it.
#[derive(Default)]
pub struct ModelPicker {
    loader: Option<ModelLoader>,
    provider: Option<Provider>,
    listing: Option<Listing>,
    /// Empty leaves the agent's own default.
    model: String,
    effort: String,
    query: String,
    focus_search: bool,
}

impl ModelPicker {
    pub fn new(loader: ModelLoader) -> Self {
        Self {
            loader: Some(loader),
            ..Default::default()
        }
    }

    /// Start from a saved choice. The agent's list loads when the picker is
    /// first shown.
    pub fn with_choice(mut self, provider: Provider, options: Option<ModelOptions>) -> Self {
        self.choose(provider, options);
        self
    }

    /// Put a saved choice in the picker. Another agent's list loads when the
    /// picker is next shown.
    pub fn choose(&mut self, provider: Provider, options: Option<ModelOptions>) {
        if self.provider != Some(provider) {
            self.listing = None;
            self.query.clear();
        }
        let options = options.unwrap_or_default();
        self.provider = Some(provider);
        self.model = options.model.unwrap_or_default();
        self.effort = options.reasoning_effort.unwrap_or_default();
    }

    /// The chosen model as the agent's list names it, or as it was typed.
    /// `None` leaves the agent's default.
    pub fn model_name(&self) -> Option<&str> {
        let model = self.model.trim();
        (!model.is_empty()).then(|| {
            self.catalog()
                .and_then(|catalog| catalog.models.iter().find(|m| m.id == model))
                .map_or(model, |model| model.name.as_str())
        })
    }

    pub fn set_provider(&mut self, provider: Provider, ctx: &egui::Context) {
        if self.provider != Some(provider) {
            self.provider = Some(provider);
            self.model.clear();
            self.effort.clear();
            self.query.clear();
            self.load(ctx);
        }
    }

    /// Whether the chosen agent can be started with a model at all.
    pub fn offered(&self) -> bool {
        self.provider
            .is_some_and(|provider| forkyard_agents::adapter(provider).takes_model_options())
    }

    fn load(&mut self, ctx: &egui::Context) {
        self.listing = None;
        let (Some(loader), Some(provider), true) =
            (self.loader.clone(), self.provider, self.offered())
        else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        self.listing = Some(Listing::Loading(receiver));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(loader(provider));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(Listing::Loading(receiver)) = &self.listing else {
            return;
        };
        self.listing = Some(match receiver.try_recv() {
            Ok(Ok(catalog)) => Listing::Ready(catalog),
            Ok(Err(error)) => Listing::Failed(error),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Listing::Failed("The lookup stopped".into()),
        });
    }

    /// What `provider` is started with, or `None` to leave its defaults.
    pub fn options(&self, provider: Provider) -> Option<ModelOptions> {
        let model = self.model.trim();
        // A level chosen for another model is dropped when the menu is next
        // drawn; never send one this model does not take before then.
        let effort = self
            .efforts()
            .into_iter()
            .find(|effort| effort.id == self.effort)
            .map(|effort| effort.id);
        (self.provider == Some(provider)
            && self.offered()
            && (!model.is_empty() || effort.is_some()))
        .then(|| ModelOptions {
            model: (!model.is_empty()).then(|| model.to_owned()),
            reasoning_effort: effort,
        })
    }

    fn catalog(&self) -> Option<&ModelCatalog> {
        match &self.listing {
            Some(Listing::Ready(catalog)) => Some(catalog),
            _ => None,
        }
    }

    /// The levels the chosen model takes. A model typed by hand, or one whose
    /// list has not arrived, is offered every level and its CLI decides.
    fn efforts(&self) -> Vec<EffortLevel> {
        let Some(catalog) = self.catalog() else {
            // A saved level the usual ones leave out stays until the list says
            // whether the model takes it.
            return USUAL_EFFORTS
                .into_iter()
                .chain(
                    Some(self.effort.as_str())
                        .filter(|saved| !saved.is_empty() && !USUAL_EFFORTS.contains(saved)),
                )
                .map(|id| EffortLevel {
                    id: id.into(),
                    description: String::new(),
                })
                .collect();
        };
        if let Some(model) = catalog.models.iter().find(|m| m.id == self.model) {
            return model.efforts.clone();
        }
        if self.model.is_empty() && !catalog.default_efforts.is_empty() {
            return catalog.default_efforts.clone();
        }
        let mut every: Vec<EffortLevel> = vec![];
        for effort in catalog.models.iter().flat_map(|model| &model.efforts) {
            if !every.iter().any(|known| known.id == effort.id) {
                every.push(effort.clone());
            }
        }
        every
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.listing.is_none() {
            self.load(ui.ctx());
        }
        self.poll();
        if ui.available_width() >= 320.0 {
            ui.columns(2, |columns| {
                self.model_menu(&mut columns[0]);
                self.effort_slider(&mut columns[1]);
            });
        } else {
            self.model_menu(ui);
            self.effort_slider(ui);
        }
        if let (Some(Listing::Failed(error)), Some(provider)) = (&self.listing, self.provider) {
            let message = format!(
                "Couldn’t list {} models, but you can still type a model ID. {error}",
                provider.label()
            );
            let mut retry = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(message).small().color(theme::wait()));
                retry = ui.small_button("Retry").clicked();
            });
            if retry {
                self.load(ui.ctx());
            }
        }
    }

    fn model_menu(&mut self, ui: &mut egui::Ui) {
        let label = theme::field_label(ui, theme::FieldIcon::Model, "Model");
        let agent = self.provider.map_or("the agent", Provider::label);
        let Self {
            listing,
            model: chosen,
            query,
            focus_search,
            ..
        } = self;
        let listing = &*listing;
        let models = match listing {
            Some(Listing::Ready(catalog)) => catalog.models.as_slice(),
            _ => &[],
        };
        let loading = matches!(listing, Some(Listing::Loading(_)));
        let selected = if chosen.is_empty() {
            "Default"
        } else {
            models
                .iter()
                .find(|model| model.id == *chosen)
                .map_or(chosen.as_str(), |model| model.name.as_str())
        }
        .to_owned();
        let popup = theme::search_combo_box("launch_model")
            .selected_text(selected)
            .width(ui.available_width())
            .height(280.0)
            .truncate()
            .show_ui(ui, |ui| {
                let search = ui.add(
                    egui::TextEdit::singleline(query)
                        .hint_text("Search or type a model ID…")
                        .desired_width(f32::INFINITY),
                );
                if *focus_search {
                    search.request_focus();
                    *focus_search = false;
                }
                let typed = query.trim().to_owned();
                let needle = typed.to_lowercase();
                let mut any = "default".contains(&needle);
                if any
                    && ui
                        .selectable_label(chosen.is_empty(), "Default")
                        .on_hover_text(format!("The model {agent} is set up to use"))
                        .clicked()
                {
                    chosen.clear();
                    ui.close();
                }
                for model in models.iter().filter(|model| {
                    model.name.to_lowercase().contains(&needle)
                        || model.id.to_lowercase().contains(&needle)
                }) {
                    any = true;
                    let hover = if model.description.is_empty() {
                        model.id.clone()
                    } else {
                        format!("{}\n{}", model.description, model.id)
                    };
                    if ui
                        .selectable_label(*chosen == model.id, &model.name)
                        .on_hover_text(hover)
                        .clicked()
                    {
                        *chosen = model.id.clone();
                        ui.close();
                    }
                }
                if loading {
                    ui.label(RichText::new("Loading models…").color(theme::subtle()));
                } else if !any {
                    ui.label(RichText::new("No matching models").color(theme::subtle()));
                }
                if !typed.is_empty() && !models.iter().any(|model| model.id == typed) {
                    ui.separator();
                    if ui.button(format!("Use “{typed}”")).clicked() {
                        *chosen = typed;
                        ui.close();
                    }
                }
            });
        if popup.inner.is_none() {
            *focus_search = true;
            query.clear();
        }
        popup.response.labelled_by(label.id);
    }

    /// A slider rather than a fourth dropdown: the levels are few and in
    /// order, lowest first as the CLI lists them. "Default" is no level at
    /// all, so it is a choice beside the slider and not a place on it.
    fn effort_slider(&mut self, ui: &mut egui::Ui) {
        let efforts = self.efforts();
        if !efforts.iter().any(|effort| effort.id == self.effort) {
            self.effort.clear();
        }
        let count = efforts.len();
        let agent = self.provider.map_or("the agent", Provider::label);
        let label = theme::field_label(ui, theme::FieldIcon::Effort, "Effort");
        // The level's name goes at the end of the label's line.
        let name_at = egui::pos2(ui.max_rect().right(), label.rect.center().y);
        let mut chosen = efforts.iter().position(|effort| effort.id == self.effort);
        ui.add_enabled_ui(count > 0, |ui| {
            let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            let (row, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let y = row.center().y;
            let font = egui::TextStyle::Button.resolve(ui.style());
            let default_name =
                ui.painter()
                    .layout_no_wrap("Default".into(), font.clone(), theme::title());
            let pill = egui::Rect::from_center_size(
                egui::pos2(row.left() + default_name.size().x / 2.0 + 11.0, y),
                egui::vec2(default_name.size().x + 22.0, 24.0),
            );
            let default = ui
                .interact(pill, effort_id().with("default"), egui::Sense::click())
                .on_hover_text(format!("The level {agent} is set up to use"))
                .on_disabled_hover_text("This model has no effort setting");
            let slider =
                egui::Rect::from_min_max(egui::pos2(pill.right() + 8.0, row.top()), row.max);
            let track = effort_track(slider);
            let response = ui
                .interact(slider, effort_id(), egui::Sense::click_and_drag())
                .labelled_by(label.id)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_disabled_hover_text("This model has no effort setting");

            if default.clicked() {
                chosen = None;
            }
            if count > 0 {
                if let Some(pointer) = response.interact_pointer_pos() {
                    chosen = Some(nearest_level(track, pointer.x, count));
                }
                if response.has_focus() {
                    // Left and right move the knob, not the focus. Default
                    // comes before the lowest level.
                    ui.memory_mut(|memory| {
                        memory.set_focus_lock_filter(
                            response.id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                ..Default::default()
                            },
                        );
                    });
                    let (down, up) = ui.input(|input| {
                        (
                            input.num_presses(egui::Key::ArrowLeft),
                            input.num_presses(egui::Key::ArrowRight),
                        )
                    });
                    let place = (chosen.map_or(0, |level| level + 1) + up)
                        .saturating_sub(down)
                        .min(count);
                    chosen = place.checked_sub(1);
                }
            }
            self.effort = chosen.map_or_else(String::new, |level| efforts[level].id.clone());
            default.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::RadioButton,
                    count > 0,
                    chosen.is_none(),
                    "Default",
                )
            });
            response.widget_info(|| {
                egui::WidgetInfo::slider(
                    count > 0,
                    chosen.map_or(0.0, |level| level as f64 + 1.0),
                    "Effort",
                )
            });
            let hovered = response
                .hover_pos()
                .filter(|_| count > 0)
                .map(|pointer| nearest_level(track, pointer.x, count));

            let painter = ui.painter();
            let (fill, outline, text) = if chosen.is_none() {
                (theme::select(), theme::accent(), theme::title())
            } else if default.hovered() {
                (theme::hover(), theme::subtle(), theme::title())
            } else {
                (egui::Color32::TRANSPARENT, theme::edge(), theme::subtle())
            };
            painter.rect(
                pill,
                12,
                fill,
                egui::Stroke::new(1.0, outline),
                egui::StrokeKind::Inside,
            );
            painter.galley_with_override_text_color(
                pill.center() - default_name.size() / 2.0,
                default_name,
                text,
            );

            let rail = |from: f32, to: f32, color| {
                painter.rect_filled(
                    egui::Rect::from_min_max(egui::pos2(from, y - 2.0), egui::pos2(to, y + 2.0)),
                    2,
                    color,
                );
            };
            rail(track.min - 2.0, track.max + 2.0, theme::edge());
            let color = chosen.map(|level| level_color(level, count));
            if let (Some(level), Some(color)) = (chosen, color) {
                rail(track.min - 2.0, level_x(track, level, count), color);
            }
            for level in 0..count {
                let reached = color.filter(|_| chosen.is_some_and(|chosen| level <= chosen));
                painter.circle_filled(
                    egui::pos2(level_x(track, level, count), y),
                    3.0,
                    reached.unwrap_or(theme::subtle().gamma_multiply(0.55)),
                );
            }
            // Where a click would put the knob.
            if let Some(level) = hovered.filter(|level| Some(*level) != chosen) {
                painter.circle_stroke(
                    egui::pos2(level_x(track, level, count), y),
                    KNOB - 1.0,
                    egui::Stroke::new(1.5, level_color(level, count)),
                );
            }
            if let (Some(level), Some(color)) = (chosen, color) {
                let knob = egui::pos2(level_x(track, level, count), y);
                // A gap in the dialog's own colour lifts the knob off the rail.
                painter.circle_filled(knob, KNOB + 2.0, ui.visuals().window_fill);
                painter.circle_filled(knob, KNOB, color);
            }
            // Reached with Tab: there may be no knob to mark, so mark it all.
            for (focused, rect) in [
                (default.has_focus(), pill.expand(2.0)),
                (response.has_focus(), slider.shrink2(egui::vec2(0.0, 4.0))),
            ] {
                if focused {
                    painter.rect_stroke(
                        rect,
                        14,
                        egui::Stroke::new(1.0, theme::accent()),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            // While the pointer is over the slider, the level it would choose.
            if let Some(level) = hovered.or(chosen) {
                painter.text(
                    name_at,
                    egui::Align2::RIGHT_CENTER,
                    &efforts[level].id,
                    font,
                    level_color(level, count),
                );
            }
            if let Some(effort) = hovered.map(|level| &efforts[level])
                && !effort.description.is_empty()
            {
                // Under the slider: at the pointer it would cover the levels.
                response.on_hover_text(&effort.description);
            }
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use forkyard_agents::AgentModel;

    fn levels(ids: &[&str]) -> Vec<EffortLevel> {
        ids.iter()
            .map(|id| EffortLevel {
                id: (*id).into(),
                description: format!("{id} reasoning"),
            })
            .collect()
    }

    /// What a CLI answers, as fast as a test needs it.
    pub(crate) fn loader() -> ModelLoader {
        Arc::new(|provider| match provider {
            Provider::Claude => Ok(ModelCatalog {
                models: vec![
                    AgentModel {
                        id: "opus".into(),
                        name: "Opus 5.5".into(),
                        description: "For complex work".into(),
                        efforts: levels(&["low", "medium", "high", "xhigh", "max"]),
                    },
                    AgentModel {
                        id: "fable".into(),
                        name: "Fable 5.2".into(),
                        description: String::new(),
                        efforts: levels(&["low", "high"]),
                    },
                    AgentModel {
                        id: "claude-haiku-4-5".into(),
                        name: "Haiku 4.5".into(),
                        description: String::new(),
                        efforts: vec![],
                    },
                ],
                default_efforts: levels(&["low", "medium", "high"]),
            }),
            Provider::Codex => Ok(ModelCatalog {
                models: vec![
                    AgentModel {
                        id: "gpt-6.3-astra".into(),
                        name: "GPT-6.3-Astra".into(),
                        description: String::new(),
                        efforts: levels(&["low", "ultra", "persistent"]),
                    },
                    AgentModel {
                        id: "gpt-6-luna".into(),
                        name: "GPT-6-Luna".into(),
                        description: String::new(),
                        efforts: levels(&["low", "max"]),
                    },
                ],
                default_efforts: vec![],
            }),
            _ => Err("No model list".into()),
        })
    }

    fn loaded(provider: Provider) -> ModelPicker {
        let ctx = egui::Context::default();
        let mut picker = ModelPicker::new(loader());
        picker.set_provider(provider, &ctx);
        while matches!(picker.listing, Some(Listing::Loading(_))) {
            std::thread::yield_now();
            picker.poll();
        }
        picker
    }

    /// Where a click puts the effort slider, as last drawn, on `level` of
    /// the `count` it offers.
    pub(crate) fn effort_stop(ctx: &egui::Context, level: usize, count: usize) -> egui::Pos2 {
        let slider = ctx
            .read_response(effort_id())
            .expect("The effort slider is drawn")
            .rect;
        egui::pos2(
            level_x(effort_track(slider), level, count),
            slider.center().y,
        )
    }

    fn ids(efforts: Vec<EffortLevel>) -> Vec<String> {
        efforts.into_iter().map(|effort| effort.id).collect()
    }

    #[test]
    fn effort_levels_follow_the_chosen_model() {
        let mut picker = loaded(Provider::Claude);
        assert!(picker.options(Provider::Claude).is_none());
        // No model chosen: the levels of the one the CLI starts by default.
        assert_eq!(ids(picker.efforts()), ["low", "medium", "high"]);
        picker.model = "fable".into();
        assert_eq!(ids(picker.efforts()), ["low", "high"]);
        picker.model = "claude-haiku-4-5".into();
        assert!(picker.efforts().is_empty());
        // A model typed by hand is offered every level its CLI knows.
        picker.model = "claude-next".into();
        assert_eq!(
            ids(picker.efforts()),
            ["low", "medium", "high", "xhigh", "max"]
        );
        picker.effort = "max".into();
        assert_eq!(
            picker.options(Provider::Claude),
            Some(ModelOptions {
                model: Some("claude-next".into()),
                reasoning_effort: Some("max".into()),
            })
        );
        // A choice never follows the session to another agent.
        assert!(picker.options(Provider::Codex).is_none());
        picker.set_provider(Provider::Codex, &egui::Context::default());
        assert!(picker.model.is_empty() && picker.effort.is_empty());

        // Codex names no default model here: every level is offered, and the
        // names are Codex's own.
        let picker = loaded(Provider::Codex);
        assert_eq!(ids(picker.efforts()), ["low", "ultra", "persistent", "max"]);
    }

    #[test]
    fn the_effort_slider_follows_a_drag_and_the_arrow_keys() {
        let ctx = egui::Context::default();
        // Codex's levels here, lowest first: low, ultra, persistent, max.
        let mut picker = loaded(Provider::Codex);
        let draw = |picker: &mut ModelPicker, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(520.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| picker.show(ui),
            );
            output.textures_delta.clear();
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for _ in 0..3 {
            draw(&mut picker, vec![]);
        }
        assert!(picker.effort.is_empty());

        // Pressing sets the level under the pointer, and it follows a drag.
        let stop = |level| effort_stop(&ctx, level, 4);
        draw(
            &mut picker,
            vec![egui::Event::PointerMoved(stop(2)), button(stop(2), true)],
        );
        assert_eq!(picker.effort, "persistent");
        draw(&mut picker, vec![egui::Event::PointerMoved(stop(0))]);
        assert_eq!(picker.effort, "low");
        // Let go between two levels: the nearer one.
        let between = stop(2) + (stop(3) - stop(2)) * 0.8;
        draw(&mut picker, vec![egui::Event::PointerMoved(between)]);
        draw(&mut picker, vec![button(between, false)]);
        assert_eq!(picker.effort, "max");

        // With the keyboard on it, the arrows step through the levels.
        // Default comes before the lowest, and neither end wraps around.
        ctx.memory_mut(|memory| memory.request_focus(effort_id()));
        draw(&mut picker, vec![]);
        draw(&mut picker, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(picker.effort, "max");
        draw(&mut picker, vec![key(egui::Key::ArrowLeft)]);
        assert_eq!(picker.effort, "persistent");
        for _ in 0..2 {
            draw(&mut picker, vec![key(egui::Key::ArrowLeft)]);
        }
        assert_eq!(picker.effort, "low");
        draw(&mut picker, vec![key(egui::Key::ArrowLeft)]);
        assert!(picker.effort.is_empty());
        draw(&mut picker, vec![key(egui::Key::ArrowLeft)]);
        assert!(picker.effort.is_empty() && picker.options(Provider::Codex).is_none());
        draw(&mut picker, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(picker.effort, "low");
    }

    #[test]
    fn an_agent_without_a_model_list_is_still_given_a_typed_model() {
        // No list yet, or none at all: the usual levels and any model ID.
        let mut picker = ModelPicker::default();
        picker.set_provider(Provider::Codex, &egui::Context::default());
        assert!(picker.offered() && picker.listing.is_none());
        assert_eq!(ids(picker.efforts()), USUAL_EFFORTS);
        picker.model = " gpt-next ".into();
        assert_eq!(
            picker.options(Provider::Codex).unwrap().model.as_deref(),
            Some("gpt-next")
        );
        let mut failing = ModelPicker::new(Arc::new(|_| Err("Codex is not installed".into())));
        failing.set_provider(Provider::Codex, &egui::Context::default());
        while matches!(failing.listing, Some(Listing::Loading(_))) {
            std::thread::yield_now();
            failing.poll();
        }
        assert!(
            matches!(&failing.listing, Some(Listing::Failed(error)) if error == "Codex is not installed")
        );
        assert_eq!(ids(failing.efforts()), USUAL_EFFORTS);
        // An agent Forkyard cannot choose a model for is never asked, and a
        // choice left in the picker is not sent to it.
        let mut picker = ModelPicker::new(Arc::new(|_| panic!("Never asked")));
        picker.set_provider(Provider::Antigravity, &egui::Context::default());
        picker.model = "anything".into();
        assert!(!picker.offered() && picker.listing.is_none());
        assert!(picker.options(Provider::Antigravity).is_none());
    }
}
