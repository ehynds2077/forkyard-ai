//! Only the visible dashboard requests work. One outstanding sample per
//! source keeps provider calls and filesystem walks off the UI thread.
mod performance;
mod tokens;

use super::{
    Builtin, renderer,
    ui::{Chart, Gauge, Mark, Part, Plot, Point, Reading, Record, Tone, View},
};
use crate::{app::navigation::Action, shared::controller::Controller};
use eframe::egui;
use forkyard_core::{Provider, SessionId};
use serde::{Deserialize, Serialize};
use std::{
    sync::mpsc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub struct Monitor {
    performance: performance::Performance,
    tokens: tokens::Tokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
enum Tab {
    #[default]
    Agents,
    Processes,
    Tools,
    Storage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Event {
    Open(SessionId),
    Tab(Tab),
    Range(u32),
    Order(Order),
    Branch(u32),
    ContextFirst(bool),
    Trends(bool),
    Totals,
    Inspect(Option<SessionId>),
    Refresh,
    Provider(Option<Provider>),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize, Default)]
enum Order {
    #[default]
    Cpu,
    Memory,
    Tree,
}

type Panel = View<Event>;

impl Monitor {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        id: Builtin,
        controller: &Controller,
        navigation: &mut super::Controls,
    ) -> Option<Action> {
        let ctx = ui.ctx();
        let tokens;
        let view = match id {
            Builtin::Performance => self.performance.view(ctx, controller),
            Builtin::TokenUsage => {
                tokens = self.tokens.view(ctx, controller);
                &tokens
            }
            Builtin::ProjectOverview | Builtin::Workflow => return None,
        };
        let message = ui
            .push_id(id, |ui| renderer::show(ui, view, navigation))
            .inner?;
        self.dispatch(ui, id, message, Some(controller))
    }

    pub fn sample(
        &mut self,
        ui: &mut egui::Ui,
        id: Builtin,
        sessions: &[forkyard_core::Session],
        navigation: &mut super::Controls,
    ) {
        let view = match id {
            Builtin::Performance => self.performance.preview(sessions),
            Builtin::TokenUsage => self.tokens.preview(sessions),
            Builtin::ProjectOverview | Builtin::Workflow => return,
        };
        if let Some(message) = ui
            .push_id(id, |ui| renderer::show(ui, &view, navigation))
            .inner
        {
            self.dispatch(ui, id, message, None);
        }
    }

    fn dispatch(
        &mut self,
        ui: &mut egui::Ui,
        id: Builtin,
        message: Event,
        controller: Option<&Controller>,
    ) -> Option<Action> {
        if id == Builtin::Performance {
            self.performance.invalidate();
        }
        match message {
            Event::Open(id)
                if let Some(controller) = controller
                    && controller
                        .workspace
                        .session(id)
                        .is_ok_and(crate::session::activity::eligible) =>
            {
                return Some(Action::Session(id));
            }
            Event::Open(_) => {}
            Event::Tab(tab) => {
                self.performance.tab = tab;
                if tab == Tab::Tools {
                    self.performance.refresh();
                }
            }
            Event::Range(range) => self.performance.range = Some(range),
            Event::Order(sort) => self.performance.sort = sort,
            Event::Branch(pid) => self.performance.toggle(pid),
            Event::Inspect(id) => self.tokens.inspected = id,
            Event::Trends(show) => {
                self.tokens.inspected = None;
                self.tokens.trends = show;
                self.tokens.totals = false;
            }
            Event::Totals => {
                self.tokens.inspected = None;
                self.tokens.trends = false;
                self.tokens.totals = true;
            }
            Event::ContextFirst(by_context) => self.tokens.context_first = by_context,
            Event::Provider(provider) => {
                self.tokens.provider = provider;
                self.tokens.inspected = None;
                self.tokens.trends = false;
            }
            Event::Refresh if id == Builtin::Performance => self.performance.refresh(),
            Event::Refresh => self.tokens.refresh(),
        }
        ui.ctx().request_repaint();
        None
    }
}

struct Feed<T> {
    last: Option<Instant>,
    result: Option<T>,
    pending: Option<mpsc::Receiver<(Instant, T)>>,
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self {
            last: None,
            result: None,
            pending: None,
        }
    }
}

impl<T: Send + 'static> Feed<T> {
    fn tick(
        &mut self,
        ctx: &egui::Context,
        seconds: u64,
        job: impl FnOnce(Option<&T>) -> Box<dyn FnOnce() -> T + Send>,
    ) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((completed, sample)) => {
                    self.last = Some(completed);
                    self.result = Some(sample);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_secs(1));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = None;
                    self.last = Some(Instant::now());
                }
            }
            self.pending = None;
        }
        let interval = Duration::from_secs(seconds);
        if let Some(last) = self.last
            && last.elapsed() < interval
        {
            ctx.request_repaint_after(interval.saturating_sub(last.elapsed()));
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        let read = job(self.result.as_ref());
        std::thread::spawn(move || {
            let sample = read();
            let _ = tx.send((Instant::now(), sample));
            ctx.request_repaint();
        });
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => "<1m".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d {}h", seconds / 86400, seconds / 3600 % 24),
    }
}

fn table(headers: &[(&str, u16)], rows: Vec<Record<Event>>) -> Panel {
    View::Table {
        headers: headers
            .iter()
            .map(|(name, w)| (name.to_string(), *w))
            .collect(),
        rows,
    }
}

fn reading(label: &str, value: String, detail: &str) -> Reading {
    Reading {
        label: label.into(),
        value,
        detail: detail.into(),
        percent: None,
        tone: Tone::Normal,
    }
}

fn refresh(pending: bool) -> Panel {
    if pending {
        Panel::Label("Refreshing…".into())
    } else {
        Panel::Button {
            label: "Refresh".into(),
            action: Event::Refresh,
        }
    }
}
