//! Subscription windows are shared across sessions. Model context and token
//! counts belong to a particular conversation and must never be summed into a quota.
mod allowance;
mod pace;
use super::{performance::tail, *};
use forkyard_agents::usage::{self, ContextUsage, Report, Window};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Tokens {
    pub provider: Option<Provider>,
    pub context_first: bool,
    pub trends: bool,
    pub totals: bool,
    pub inspected: Option<SessionId>,
    history: HashMap<(Provider, u64, bool), pace::Pace>,
    reports: Feed<Vec<SessionReport>>,
    claude: Feed<Option<(u64, Vec<Window>)>>,
    limits: Feed<(u64, Vec<Window>)>,
}

#[derive(Clone)]
struct Saved {
    path: PathBuf,
    modified: SystemTime,
    report: Report,
    recent: Vec<u64>,
}

struct SessionReport {
    id: SessionId,
    title: String,
    provider: Provider,
    running: bool,
    thread: Option<String>,
    live: Option<ContextUsage>,
    saved: Option<Saved>,
}

fn modified(path: &Path) -> Option<SystemTime> {
    let meta = path.symlink_metadata().ok()?;
    meta.is_file().then(|| meta.modified().ok())?
}

// Reuse unchanged files and only resolve missing Codex threads. Match exact
// conversation IDs before opening a rollout. No prompts enter the UI model.
fn collect(
    root: &Path,
    codex_home: Option<&Path>,
    mut sessions: Vec<SessionReport>,
) -> Vec<SessionReport> {
    let mut missing = HashMap::new();
    for (i, s) in sessions.iter_mut().enumerate() {
        if let Some(old) = &s.saved
            && modified(&old.path) == Some(old.modified)
            && (s.provider == Provider::Codex || old.path.ends_with("usage.json"))
        {
            continue;
        }
        let dir = root.join("sessions").join(s.id.to_string());
        if s.provider == Provider::Codex {
            if let Some(old) = &s.saved
                && let Some(new) = saved(&old.path, rollout)
            {
                s.saved = Some(new);
                continue;
            }
            s.saved = None;
            if let Some(id) = s
                .thread
                .as_deref()
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
            {
                missing.insert(id.to_string(), i);
            }
        } else {
            s.saved = saved(&dir.join("usage.json"), |path| {
                let report = serde_json::from_slice(&tail(path, 16 * 1024)?).ok()?;
                let recent = if s.provider == Provider::Claude {
                    event_usage(&dir.join("events.jsonl"), s.provider)
                        .map(|(_, recent)| recent)
                        .unwrap_or_default()
                } else {
                    vec![]
                };
                Some((report, recent))
            })
            .or_else(|| {
                if !matches!(s.provider, Provider::Claude | Provider::Pi) {
                    return None;
                }
                let path = dir.join("events.jsonl");
                if let Some(old) = &s.saved
                    && old.path == path
                    && modified(&path) == Some(old.modified)
                {
                    return s.saved.clone();
                }
                saved(&path, |path| event_usage(path, s.provider))
            });
        }
    }
    if let Some(home) = codex_home
        && !missing.is_empty()
    {
        for entry in walkdir::WalkDir::new(home.join("sessions"))
            .max_depth(4)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(file) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix("rollout-"))
                .and_then(|n| n.strip_suffix(".jsonl"))
            else {
                continue;
            };
            let Some(id) = file.get(file.len().saturating_sub(36)..) else {
                continue;
            };
            if let Some(i) = missing.remove(id) {
                sessions[i].saved = saved(entry.path(), rollout);
                if missing.is_empty() {
                    break;
                }
            }
        }
    }
    sessions.sort_by_key(|s| (!s.running, s.provider));
    sessions
}

fn saved(path: &Path, parse: impl FnOnce(&Path) -> Option<(Report, Vec<u64>)>) -> Option<Saved> {
    let modified = modified(path)?;
    let (report, recent) = parse(path)?;
    Some(Saved {
        path: path.to_owned(),
        modified,
        report,
        recent,
    })
}

// A session can have a context reading before it has account limits.
// Only look in session directories associated with this Claude workspace.
fn claude_limits(root: &Path, sessions: &[SessionId]) -> Option<(u64, Vec<Window>)> {
    let mut candidates: Vec<_> = sessions
        .iter()
        .filter_map(|id| {
            let path = root
                .join("sessions")
                .join(id.to_string())
                .join("claude-limits.json");
            Some((modified(&path)?, path))
        })
        .collect();
    candidates.sort_unstable_by_key(|(at, _)| std::cmp::Reverse(*at));
    candidates.into_iter().find_map(|(at, path)| {
        let windows: Vec<Window> = serde_json::from_slice(&tail(&path, 16 * 1024)?).ok()?;
        if windows.is_empty() {
            return None;
        }
        Some((at.duration_since(UNIX_EPOCH).ok()?.as_secs(), windows))
    })
}

const HISTORY: usize = 32;

fn rollout(path: &Path) -> Option<(Report, Vec<u64>)> {
    let mut recent = Vec::new();
    let mut previous_total = None;
    let bytes = tail(path, 512 * 1024)?;
    let mut report = Report::default();
    for line in bytes.rsplit(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        if !line.contains("\"token_count\"") {
            continue;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let payload = &event["payload"];
        if event["type"] != "event_msg" || payload["type"] != "token_count" {
            continue;
        }
        let data = usage::codex_rollout(payload);
        if recent.len() < HISTORY
            && let Some(n) = data.context.tokens
            && (data.context.total.is_none() || data.context.total != previous_total)
        {
            recent.push(n);
            previous_total = data.context.total;
        }
        if !report.context.reported() {
            report.context = data.context;
        }
        if report.limits.is_empty()
            && payload["rate_limits"]["limit_id"]
                .as_str()
                .is_none_or(|id| id == "codex")
        {
            report.limits = data.limits;
        }
        if recent.len() == HISTORY && !report.limits.is_empty() {
            break;
        }
    }
    recent.reverse();
    Some((report, recent))
}

fn event_usage(path: &Path, provider: Provider) -> Option<(Report, Vec<u64>)> {
    let bytes = tail(path, 512 * 1024)?;
    let mut report = Report::default();
    let mut recent = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in bytes.rsplit(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let raw = &event["raw"];
        if provider != Provider::Claude {
            report.context.last_request = usage::last_request(provider, raw);
            if report.context.last_request.is_some() {
                break;
            }
            continue;
        }
        if raw["isSidechain"] == true {
            continue;
        }
        let Some(context) = usage::claude_message(raw) else {
            continue;
        };
        if let Some(id) = raw["requestId"]
            .as_str()
            .or_else(|| raw["message"]["id"].as_str())
            && !seen.insert(id.to_owned())
        {
            continue;
        }
        if let Some(tokens) = context.tokens {
            recent.push(tokens);
        }
        if !report.context.reported() {
            report.context = context;
        }
        if recent.len() >= HISTORY {
            break;
        }
    }
    recent.reverse();
    Some((report, recent))
}

fn period(minutes: u64) -> String {
    match minutes {
        10080 => "Weekly".into(),
        n if n.is_multiple_of(60) => format!("{}h", n / 60),
        n => format!("{n}m"),
    }
}

fn window(w: &Window, now: u64) -> Reading {
    let label = if w.minutes == 10080 {
        period(w.minutes)
    } else {
        format!("{} window", period(w.minutes))
    };
    if w.resets_at.is_some_and(|t| t <= now) {
        return reading(&label, "—".into(), "Awaiting update");
    }
    let remaining = (100. - w.used).clamp(0., 100.);
    let detail = w
        .resets_at
        .map(|t| format!("Resets in {}", duration(t - now)))
        .unwrap_or_else(|| "Reset time unavailable".into());
    let value = if remaining > 0. && remaining < 1. {
        "<1% left".to_owned()
    } else {
        format!("{remaining:.0}% left")
    };
    let mut gauge = reading(&label, value, &detail);
    gauge.percent = Some(remaining.round() as u8);
    gauge.tone = if remaining <= 20. {
        Tone::Waiting
    } else {
        Tone::Live
    };
    gauge
}

fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{:.1}k", n as f64 / 1000.),
        _ => format!("{:.2}M", n as f64 / 1_000_000.),
    }
}

fn record(session: &SessionReport) -> Record<Event> {
    let empty = ContextUsage::default();
    let c = usage(session).unwrap_or(&empty);
    let tokens = match (c.tokens, c.capacity) {
        (Some(used), Some(size)) => format!("{} / {}", count(used), count(size)),
        (Some(used), None) => count(used),
        _ => "—".into(),
    };
    let percent = c
        .used_percent()
        .map(|p| format!("{}{p:.0}%", if c.estimated { "≈" } else { "" }))
        .unwrap_or_else(|| "—".into());
    let source = if session.live.is_some() {
        "Live"
    } else if !c.reported() {
        "No report"
    } else if session.provider == Provider::Claude && c.estimated {
        "Last input"
    } else {
        "Saved"
    };
    let mut row = Record::new(
        vec![
            session.title.clone(),
            percent,
            tokens,
            c.total.map(count).unwrap_or_else(|| "—".into()),
            c.last_request.map(count).unwrap_or_else(|| "—".into()),
            source.into(),
        ],
        Some(Event::Open(session.id)),
    )
    .mark(
        0,
        Mark::Avatar {
            id: session.id,
            subtitle: session.provider.label().into(),
        },
    )
    .mark(
        5,
        Mark::Badge(if session.live.is_some() {
            Tone::Live
        } else {
            Tone::Muted
        }),
    );
    if let Some(percent) = c.used_percent() {
        row = row.mark(
            1,
            Mark::Meter {
                percent: percent.round().clamp(0., 100.) as u8,
                tone: if percent >= 90. {
                    Tone::Danger
                } else if percent >= 75. {
                    Tone::Waiting
                } else {
                    Tone::Live
                },
            },
        );
    }
    row
}

fn context_row(s: &SessionReport) -> Record<Event> {
    let mut row = record(s);
    let recent = s
        .saved
        .as_ref()
        .map(|r| r.recent.as_slice())
        .unwrap_or_default();
    // Keep the meter and identity, moving totals onto their own tab.
    row.cells.drain(3..5);
    row.marks.retain(|(column, _)| *column < 3);
    let n = recent.len();
    row.cells.insert(
        3,
        if n < 2 {
            "—".into()
        } else {
            format!("{n} readings")
        },
    );
    let tone = match s.provider {
        Provider::Codex => Tone::Live,
        Provider::Claude => Tone::Orange,
        _ => Tone::Blue,
    };
    if n >= 2 {
        row.cell_actions.push((
            3,
            "Inspect recent readings".into(),
            Event::Inspect(Some(s.id)),
        ));
        row = row.mark(
            3,
            Mark::History {
                samples: recent.to_vec(),
                unit: "tokens".into(),
                tone,
            },
        );
    }
    row
}

fn usage(session: &SessionReport) -> Option<&ContextUsage> {
    session
        .live
        .as_ref()
        .or_else(|| session.saved.as_ref().map(|s| &s.report.context))
}

impl Tokens {
    fn sort_control(&self) -> Panel {
        Panel::Choice {
            selected: Event::ContextFirst(self.context_first),
            options: vec![
                ("Running first".into(), Event::ContextFirst(false)),
                ("Highest use".into(), Event::ContextFirst(true)),
            ],
        }
    }

    pub fn refresh(&mut self) {
        self.limits.last = None;
        self.claude.last = None;
        self.reports.last = None;
    }

    pub fn view(&mut self, ctx: &egui::Context, controller: &Controller) -> Panel {
        let includes = |provider| self.provider.is_none_or(|p| p == provider);
        if includes(Provider::Codex) {
            self.limits.tick(ctx, 180, |_| {
                let root = controller.data_root.clone();
                Box::new(move || {
                    let windows = forkyard_agents::account_limits(&root).unwrap_or_default();
                    (now(), windows)
                })
            });
        }
        if includes(Provider::Claude) {
            self.claude.tick(ctx, 10, |_| {
                let root = controller.data_root.clone();
                let ids: Vec<_> = controller
                    .workspace
                    .sessions
                    .iter()
                    .filter(|s| s.provider == Provider::Claude)
                    .map(|s| s.id)
                    .collect();
                Box::new(move || claude_limits(&root, &ids))
            });
        }
        self.reports.tick(ctx, 10, |previous| {
            let root = controller.data_root.clone();
            let cache: HashMap<_, _> = previous.into_iter().flatten().map(|s| (s.id, s)).collect();
            let sessions = controller
                .workspace
                .sessions
                .iter()
                .filter(|s| crate::session::activity::eligible(s))
                .map(|s| {
                    let saved = cache
                        .get(&s.id)
                        .filter(|old| {
                            old.provider == s.provider && old.thread == s.provider_session_id
                        })
                        .and_then(|old| old.saved.clone());
                    let running = controller.runtime.is_running(s.id);
                    let live = if running {
                        controller
                            .runtime
                            .chat_state(s.id)
                            .and_then(|state| state.usage)
                    } else {
                        None
                    };
                    SessionReport {
                        id: s.id,
                        title: s.title.clone(),
                        provider: s.provider,
                        running,
                        thread: s.provider_session_id.clone(),
                        live,
                        saved,
                    }
                })
                .collect();
            Box::new(move || {
                let home = forkyard_agents::conversation_store(Provider::Codex)
                    .and_then(|store| store.home())
                    .ok();
                collect(&root, home.as_deref(), sessions)
            })
        });
        self.panel()
    }

    pub(super) fn preview(&mut self, sessions: &[forkyard_core::Session]) -> Panel {
        if self.reports.result.is_none() {
            let limits = |used: f64| {
                vec![
                    Window {
                        minutes: 300,
                        used,
                        resets_at: Some(now() + 7300),
                    },
                    Window {
                        minutes: 10080,
                        used: used * 0.6,
                        resets_at: Some(now() + 294000),
                    },
                ]
            };
            for (provider, used) in [(Provider::Codex, 33.), (Provider::Claude, 82.)] {
                for mut w in limits(used) {
                    let end = w.used;
                    for i in (1..=10).rev() {
                        w.used = end * (1. - i as f64 * 0.068);
                        self.history
                            .entry((provider, w.minutes, provider == Provider::Codex))
                            .or_default()
                            .observe(&w, now() - i * 180);
                    }
                }
            }
            self.limits.result = Some((now(), limits(33.)));
            self.limits.last = Some(Instant::now());
            self.reports.result = Some(
                sessions
                    .iter()
                    .zip([55, 83, 32, 94, 12, 46])
                    .map(|(s, percent)| {
                        let context = ContextUsage {
                            tokens: Some(2000 * percent),
                            capacity: Some(200000),
                            total: Some(30000 * percent),
                            last_request: Some(1540 * percent),
                            ..Default::default()
                        };
                        let live = s.provider == Provider::Codex;
                        SessionReport {
                            id: s.id,
                            title: s.title.clone(),
                            provider: s.provider,
                            running: true,
                            thread: None,
                            live: live.then_some(context.clone()),
                            saved: Some(Saved {
                                recent: (1..=32)
                                    .map(|i| {
                                        let step = (i + ((i * percent) % 5)).min(32);
                                        let step = if percent % 2 == 1 && i < 19 {
                                            step + 10
                                        } else {
                                            step
                                        };
                                        2000 * percent * step / 32
                                    })
                                    .collect(),
                                path: PathBuf::new(),
                                modified: SystemTime::now(),
                                report: Report {
                                    context,
                                    limits: if live { vec![] } else { limits(82.) },
                                },
                            }),
                        }
                    })
                    .collect(),
            );
        }
        self.panel()
    }

    fn panel(&mut self) -> Panel {
        let includes = |provider| self.provider.is_none_or(|p| p == provider);
        let mut options = vec![("All agents".into(), Event::Provider(None))];
        options.extend(forkyard_agents::adapters().iter().map(|a| {
            (
                a.provider().label().into(),
                Event::Provider(Some(a.provider())),
            )
        }));
        let pending = self.reports.pending.is_some()
            || (includes(Provider::Claude) && self.claude.pending.is_some())
            || (includes(Provider::Codex) && self.limits.pending.is_some());
        let sessions = self.reports.result.as_deref().unwrap_or_default();
        let mut visible: Vec<_> = sessions.iter().filter(|s| includes(s.provider)).collect();
        let pressure =
            |s: &SessionReport| usage(s).and_then(ContextUsage::used_percent).unwrap_or(-1.);
        let full = visible.iter().filter(|s| pressure(s) >= 75.).count();
        let mut body = vec![Panel::Header {
            title: "Token usage".into(),
            caption: if visible.is_empty() {
                "Account limits and conversation context".into()
            } else {
                format!(
                    "{} open sessions   ·   {full} at 75% context or higher",
                    visible.len()
                )
            },
            controls: vec![
                refresh(pending),
                Panel::Select {
                    key: "providers".into(),
                    selected: Event::Provider(self.provider),
                    options,
                },
            ],
        }];
        let mut bands = vec![];
        let mut trends = vec![];
        let now = now();
        for provider in [Provider::Codex, Provider::Claude]
            .into_iter()
            .filter(|p| includes(*p))
        {
            let codex = provider == Provider::Codex;
            let live = self
                .limits
                .result
                .as_ref()
                .filter(|(_, windows)| codex && !windows.is_empty());
            let saved = sessions
                .iter()
                .filter(|s| s.provider == provider)
                .filter_map(|s| s.saved.as_ref())
                .filter(|r| !r.report.limits.is_empty())
                .max_by_key(|r| r.modified);
            let account = self
                .claude
                .result
                .as_ref()
                .and_then(Option::as_ref)
                .filter(|(at, _)| {
                    !codex
                        && saved.is_none_or(|s| {
                            s.modified
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs()
                                <= *at
                        })
                });
            let (limits, note, updated) = if let Some((updated, limits)) = live.or(account) {
                let age = now.saturating_sub(*updated);
                (
                    limits.as_slice(),
                    format!(
                        "{} {} ago",
                        if codex { "Checked" } else { "Saved" },
                        duration(age)
                    ),
                    *updated,
                )
            } else if let Some(saved) = saved {
                let age = saved.modified.elapsed().unwrap_or_default().as_secs();
                (
                    saved.report.limits.as_slice(),
                    format!("Saved {} ago", duration(age)),
                    saved
                        .modified
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs()
                        .min(now),
                )
            } else {
                (
                    &[][..],
                    if pending {
                        "Checking…".into()
                    } else {
                        "No limits yet".into()
                    },
                    0,
                )
            };
            let tone = if codex { Tone::Live } else { Tone::Orange };
            let mut windows = Vec::new();
            let mut forecasts = Vec::new();
            for w in limits.iter().take(2) {
                windows.push(window(w, now));
                let pace = self
                    .history
                    .entry((provider, w.minutes, live.is_some()))
                    .or_default();
                pace.observe(w, updated);
                forecasts.push(pace.estimate(now));
                if self.trends
                    && let Some(chart) = pace.chart(provider, w, now, tone)
                {
                    trends.push(chart);
                }
            }
            let hint = if pending && limits.is_empty() {
                "Checking for usage reports…".into()
            } else if codex {
                "Sign in to the local Codex CLI to see account limits.".into()
            } else if sessions.iter().any(|s| {
                s.provider == provider
                    && s.saved
                        .as_ref()
                        .is_some_and(|f| f.path.ends_with("usage.json"))
            }) {
                "Claude sent context only. Eligible plans share limits after a reply.".into()
            } else {
                "Start or resume Claude in Forkyard. Limits appear after a reply on supported plans.".into()
            };
            if !bands.is_empty() {
                bands.push(allowance::separator());
            }
            bands.push(allowance::band(
                provider,
                Gauge {
                    title: provider.label().into(),
                    tone,
                    note,
                    windows,
                    hint,
                },
                self.provider.is_some(),
                self.trends,
                &forecasts,
            ));
        }
        let accounts = !bands.is_empty();
        if accounts {
            body.push(Panel::Surface {
                inset: 18,
                gap: 14,
                children: bands,
            });
        }
        let mut tabs = vec![
            ("Session context".into(), Event::Trends(false)),
            ("Token counts".into(), Event::Totals),
        ];
        let history = self.trends && accounts;
        if accounts {
            tabs.push(("Limit history".into(), Event::Trends(true)));
        }
        let detail = visible.iter().copied().find(|s| {
            Some(s.id) == self.inspected
                && s.saved.as_ref().is_some_and(|data| data.recent.len() > 1)
        });
        body.push(Panel::Tabs {
            selected: if history {
                Event::Trends(true)
            } else if self.totals {
                Event::Totals
            } else {
                Event::Trends(false)
            },
            options: tabs,
            aside: if detail.is_some() {
                Some(Box::new(Panel::Button {
                    label: "Back to sessions".into(),
                    action: Event::Inspect(None),
                }))
            } else {
                (!history && !visible.is_empty()).then(|| Box::new(self.sort_control()))
            },
        });
        if history {
            if trends.is_empty() {
                body.push(Panel::Empty {
                    title: "Waiting for another reading".into(),
                    detail:
                        "Keep this view open to compare fresh reports within the same limit window."
                            .into(),
                });
            } else {
                body.push(Panel::Charts(trends));
                body.push(Panel::Label("Up to one hour of reports while this view is open. Estimates need at least ten minutes of rising usage and assume the same pace continues.".into()));
            }
            return Panel::Column(body);
        }
        if let Some(s) = detail {
            body.push(allowance::detail(s));
            return Panel::Column(body);
        }
        if visible.is_empty() {
            if self.reports.result.is_none() {
                body.push(Panel::Label("Reading session reports…".into()));
            } else {
                body.push(Panel::Empty {
                    title: "No conversations yet".into(),
                    detail:
                        "Open an agent session or choose a different filter to see context usage."
                            .into(),
                });
            }
        } else {
            if self.context_first {
                visible.sort_by(|a, b| pressure(b).total_cmp(&pressure(a)));
            }
            if self.totals {
                body.push(table(
                    &[
                        ("Session", 200),
                        ("Context", 177),
                        ("Used / size", 124),
                        ("Total", 75),
                        ("Last call", 83),
                        ("Source", 94),
                    ],
                    visible.into_iter().map(record).collect(),
                ));
                body.push(Panel::Label("Total counts tokens across requests. Last call covers one request. A dash means no reading.".into()));
            } else {
                body.push(table(
                    &[
                        ("Session", 218),
                        ("Context", 169),
                        ("Used / size", 124),
                        ("Recent inputs", 140),
                        ("Source", 91),
                    ],
                    visible.into_iter().map(context_row).collect(),
                ));
                body.push(Panel::Label("Select a graph to inspect up to 32 readings. Claude’s last input includes cached tokens. A dash means no reading.".into()));
            }
        }
        Panel::Column(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn a_pending_refresh_keeps_the_last_reading_time() {
        let mut tokens = Tokens::default();
        let at = now() - 140;
        tokens.limits.result = Some((
            at,
            vec![Window {
                minutes: 300,
                used: 20.,
                resets_at: None,
            }],
        ));
        tokens.limits.last = Some(Instant::now());
        tokens.refresh();
        let Panel::Column(body) = tokens.panel() else {
            panic!()
        };
        assert!(
            serde_json::to_string(&body)
                .unwrap()
                .contains("Checked 2m ago")
        );
    }

    #[test]
    fn remaining_and_reset_follow_the_reported_period() {
        let mut w = Window {
            minutes: 300,
            used: 73.,
            resets_at: Some(4600),
        };
        let gauge = window(&w, 1000);
        assert_eq!(gauge.percent, Some(27));
        assert_eq!(gauge.label, "5h window");
        assert_eq!(gauge.detail, "Resets in 1h 0m");
        assert_eq!(window(&w, 4600).percent, None);
        w.minutes = 10080;
        w.used = 124.;
        w.resets_at = None;
        let gauge = window(&w, 1000);
        assert_eq!(gauge.label, "Weekly");
        assert_eq!(gauge.percent, Some(0));
        assert_eq!(gauge.detail, "Reset time unavailable");
    }

    fn session(provider: Provider) -> SessionReport {
        SessionReport {
            id: SessionId::new_v4(),
            title: "Test".into(),
            provider,
            running: false,
            thread: Some(SessionId::new_v4().to_string()),
            live: None,
            saved: None,
        }
    }

    #[test]
    fn saved_usage_only_matches_the_linked_thread_and_live_context_wins() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sessions/2026/01/02");
        fs::create_dir_all(&dir).unwrap();
        let codex = session(Provider::Codex);
        let thread = codex.thread.as_ref().unwrap();
        let limits = json!({"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"window_minutes":300,"used_percent":7}}}});
        let usage = json!({"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":15},"model_context_window":100,"total_token_usage":{"total_tokens":314}}}});
        fs::write(
            dir.join(format!("rollout-time-{thread}.jsonl")),
            format!("{usage}\n{limits}\nbroken"),
        )
        .unwrap();
        let mut sessions = collect(
            root.path(),
            Some(root.path()),
            vec![codex, session(Provider::Codex)],
        );
        let report = &sessions[0].saved.as_ref().unwrap().report;
        assert_eq!(report.limits[0].used, 7.);
        assert_eq!(report.context.total, Some(314));
        assert_eq!(record(&sessions[0]).cells[1], "15%");
        assert!(sessions[1].saved.is_none());
        sessions[0].live = Some(ContextUsage {
            percent: Some(64.),
            ..Default::default()
        });
        assert_eq!(record(&sessions[0]).cells[1], "64%");
    }

    #[test]
    fn claude_events_provide_input_counts_and_status_can_supersede_them() {
        let root = tempfile::tempdir().unwrap();
        let claude = session(Provider::Claude);
        let dir = root.path().join("sessions").join(claude.id.to_string());
        fs::create_dir_all(&dir).unwrap();
        let event = json!({"raw":{"message":{"usage":{"input_tokens":80,"output_tokens":10,"cache_read_input_tokens":40}}}});
        fs::write(dir.join("events.jsonl"), event.to_string()).unwrap();
        let sessions = collect(root.path(), None, vec![claude]);
        let row = record(&sessions[0]);
        assert_eq!(&row.cells[1..], ["—", "120", "—", "130", "Last input"]);
        assert_eq!(sessions[0].saved.as_ref().unwrap().recent, [120]);
        let report = usage::claude_status(
            &json!({"context_window":{"used_percentage":35.,"total_input_tokens":2000,"total_output_tokens":500},"rate_limits":{"five_hour":{"used_percentage":30.},"seven_day":{"used_percentage":40.}}}),
        );
        fs::write(dir.join("usage.json"), serde_json::to_vec(&report).unwrap()).unwrap();
        let updated = collect(root.path(), None, sessions);
        assert_eq!(
            &record(&updated[0]).cells[1..],
            ["35%", "—", "2.5k", "—", "Saved"]
        );
        assert_eq!(updated[0].saved.as_ref().unwrap().report.limits.len(), 2);
    }

    #[test]
    fn journal_ignores_duplicate_calls_sidechains_and_incomplete_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("events.jsonl");
        let event = |id: &str, input: u64, side: bool| json!({"raw":{"requestId":id,"isSidechain":side,"message":{"usage":{"input_tokens":input,"output_tokens":10}}}});
        let lines = [
            event("a", 12, false),
            event("a", 14, false),
            event("b", 23, true),
            event("c", 42, false),
        ];
        fs::write(
            &path,
            format!(
                "bad\n{}\nbad",
                lines
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        )
        .unwrap();
        let (report, recent) = event_usage(&path, Provider::Claude).unwrap();
        assert_eq!(recent, [14, 42]);
        assert_eq!(report.context.tokens, Some(42));
        assert_eq!(report.context.last_request, Some(52));
        assert!(report.context.used_percent().is_none());
        assert!(report.limits.is_empty());
    }

    #[test]
    fn account_reading_outlives_context_only_updates_and_filters_to_known_sessions() {
        let root = tempfile::tempdir().unwrap();
        let id = SessionId::new_v4();
        let dir = root.path().join("sessions").join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("claude-limits.json"),
            r#"[{"minutes":300,"used":29,"resets_at":null}]"#,
        )
        .unwrap();
        assert!(claude_limits(root.path(), &[SessionId::new_v4()]).is_none());
        let mut tokens = Tokens {
            provider: Some(Provider::Claude),
            ..Default::default()
        };
        tokens.claude.result = Some(claude_limits(root.path(), &[id]));
        let view = tokens.panel();
        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains("71%"));
        assert_eq!(serde_json::from_str::<Panel>(&json).unwrap(), view);
    }
}
