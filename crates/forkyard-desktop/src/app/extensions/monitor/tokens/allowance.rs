//! Account controls composed entirely from the extension UI vocabulary.
use super::super::super::ui::{Face, Layer, Pos, Scene};
use super::*;

type Ink = Layer<Event>;
fn label(
    value: impl Into<String>,
    from: Pos,
    to: Pos,
    face: Face,
    size: u8,
    tone: Tone,
    right: bool,
) -> Ink {
    Ink::Text {
        value: value.into(),
        suffix: None,
        from,
        to,
        face,
        size,
        tone,
        right,
    }
}

fn identity(provider: Provider, tone: Tone, note: &str, active: bool) -> Panel {
    let mut layers = vec![Ink::Rect {
        from: Pos(0, 4, 16),
        to: Pos(0, 46, 58),
        radius: 13,
        tone,
        opacity: 30,
    }];
    if provider == Provider::Codex {
        for points in [
            vec![Pos(0, 15, 29), Pos(0, 23, 37), Pos(0, 15, 45)],
            vec![Pos(0, 25, 44), Pos(0, 36, 44)],
        ] {
            layers.push(Ink::Path {
                points,
                width: 3,
                tone,
                closed: false,
            });
        }
    } else {
        for i in 0..14 {
            let a = std::f32::consts::TAU * i as f32 / 14.;
            let at = |r: f32| {
                Pos(
                    0,
                    25 + (a.cos() * r).round() as i16,
                    37 + (a.sin() * r).round() as i16,
                )
            };
            layers.push(Ink::Path {
                points: vec![at(1.), at(if i % 3 == 0 { 15. } else { 13. })],
                width: 3,
                tone,
                closed: false,
            });
        }
    }
    layers.push(label(
        provider.label(),
        Pos(0, 56, 27),
        Pos(1000, -2, 27),
        Face::Strong,
        17,
        Tone::Normal,
        false,
    ));
    layers.push(label(
        note,
        Pos(0, 56, 48),
        Pos(1000, -2, 48),
        Face::Body,
        12,
        Tone::Muted,
        false,
    ));
    layers.push(Ink::Region {
        from: Pos(0, 0, 6),
        to: Pos(1000, 0, 68),
        label: if active {
            "Show all agents".into()
        } else {
            format!("Show only {} sessions", provider.label())
        },
        action: Some(Event::Provider((!active).then_some(provider))),
    });
    Panel::Canvas(Scene {
        key: format!("{provider:?}-filter"),
        height: 74,
        navigable: false,
        layers,
    })
}

fn allowance(
    provider: Provider,
    reading: &Reading,
    tone: Tone,
    history: bool,
    forecast: Option<&str>,
) -> Panel {
    let value = reading.value.trim_end_matches(" left");
    let color = match reading.percent {
        Some(0..=5) => Tone::Danger,
        Some(_) => tone,
        None => Tone::Muted,
    };
    let layers = vec![
        label(
            &reading.label,
            Pos(0, 4, 11),
            Pos(0, 96, 11),
            Face::Strong,
            13,
            Tone::Normal,
            false,
        ),
        label(
            &reading.detail,
            Pos(0, 98, 11),
            Pos(1000, -4, 11),
            Face::Body,
            12,
            Tone::Muted,
            true,
        ),
        Ink::Text {
            from: Pos(0, 3, 37),
            to: Pos(0, 116, 37),
            value: value.into(),
            face: Face::Number,
            size: 30,
            tone: Tone::Normal,
            right: false,
            suffix: Some(
                if reading.percent.is_some() {
                    "left"
                } else {
                    "ended"
                }
                .into(),
            ),
        },
        label(
            forecast.unwrap_or(""),
            Pos(0, 118, 40),
            Pos(1000, -4, 40),
            Face::Strong,
            12,
            if forecast.is_some_and(|f| f.contains("to limit")) {
                Tone::Waiting
            } else {
                color
            },
            true,
        ),
        Ink::Meter {
            from: Pos(0, 4, 61),
            to: Pos(1000, -4, 75),
            value: u16::from(reading.percent.unwrap_or(0)) * 100,
            tone: color,
            spacing: 6,
        },
        Ink::Region {
            from: Pos(0, 0, 0),
            to: Pos(1000, 0, 82),
            label: format!(
                "{} · {} · {}\n{}\n{}",
                provider.label(),
                reading.label,
                reading.value,
                reading.detail,
                if history {
                    "Show session context"
                } else {
                    "View limit history"
                }
            ),
            action: Some(Event::Trends(!history)),
        },
    ];
    Panel::Canvas(Scene {
        key: format!("{provider:?}-{}", reading.label),
        height: 82,
        navigable: false,
        layers,
    })
}

pub(super) fn band(
    provider: Provider,
    gauge: Gauge,
    active: bool,
    history: bool,
    forecasts: &[Option<String>],
) -> Panel {
    let contents = if gauge.windows.is_empty() {
        Panel::Surface {
            inset: 15,
            gap: 0,
            children: vec![Panel::Label(gauge.hint)],
        }
    } else {
        Panel::Grid {
            columns: 2,
            min_width: 215,
            gap: 26,
            items: gauge
                .windows
                .iter()
                .zip(forecasts)
                .map(|(reading, estimate)| {
                    allowance(provider, reading, gauge.tone, history, estimate.as_deref())
                })
                .collect(),
        }
    };
    Panel::Split {
        width: 186,
        breakpoint: 710,
        gap: 18,
        first: Box::new(identity(provider, gauge.tone, &gauge.note, active)),
        rest: Box::new(contents),
    }
}

pub(super) fn separator() -> Panel {
    Panel::Canvas(Scene {
        key: "divider".into(),
        height: 1,
        navigable: false,
        layers: vec![Ink::Rect {
            from: Pos(0, 0, 0),
            to: Pos(1000, 0, 1),
            radius: 0,
            tone: Tone::Muted,
            opacity: 44,
        }],
    })
}

/// One point per distinct provider reading, ordered by request, never time.
pub(super) fn detail(s: &SessionReport) -> Panel {
    let samples = &s.saved.as_ref().expect("selected a saved series").recent;
    let n = samples.len();
    let peak = samples.iter().copied().max().unwrap_or_default();
    let tone = if s.provider == Provider::Claude {
        Tone::Orange
    } else {
        Tone::Live
    };
    let mut layers = Vec::new();
    for y in [12, 50, 88, 126] {
        layers.push(Ink::Rect {
            from: Pos(0, 0, y),
            to: Pos(1000, 0, y + 1),
            radius: 0,
            tone: Tone::Muted,
            opacity: 36,
        });
    }
    let edge = |i: usize| (1000 * i / n) as i16;
    let mut path = vec![];
    for (i, &value) in samples.iter().enumerate() {
        let height = (112. * value as f64 / peak.max(1) as f64).round() as i16;
        let at = Pos((edge(i) + edge(i + 1)) / 2, 0, 126 - height);
        path.push(at);
        layers.push(Ink::Rect {
            from: Pos(edge(i), 2, at.2),
            to: Pos(edge(i + 1), -2, 126),
            radius: 3,
            tone,
            opacity: 44,
        });
        layers.push(Ink::Circle {
            center: at,
            radius: 3,
            tone,
            opacity: 255,
        });
        let delta = if i == 0 {
            String::new()
        } else {
            format!(
                "\n{:+} since previous",
                i128::from(value) - i128::from(samples[i - 1])
            )
        };
        layers.push(Ink::Region {
            from: Pos(edge(i), 0, 0),
            to: Pos(edge(i + 1), 0, 132),
            label: format!("Reading {} of {n}\n{value} tokens{delta}", i + 1),
            action: None,
        });
    }
    layers.push(Ink::Path {
        points: path,
        width: 2,
        tone,
        closed: false,
    });
    let summary = format!(
        "{n} readings   ·   Peak {}   ·   Latest {}",
        count(peak),
        count(samples[n - 1])
    );
    Panel::Surface {
        inset:16,
        gap:10,
        children:vec![
            Panel::Toolbar(vec![
                Panel::Section(s.title.clone()),
                Panel::Button {
                    label:"Open session".into(),
                    action:Event::Open(s.id),
                }
            ]),
            Panel::Label(summary),
            Panel::Canvas(Scene{
                key:format!("input-{}",s.id),
                height:134,
                navigable:true,
                layers,
            }),
            Panel::Label("Oldest to newest. Hover for exact values, pinch to zoom, drag to pan or double-click to reset.".into()),
        ],
    }
}
