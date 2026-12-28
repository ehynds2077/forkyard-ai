//! Short, in-memory history of comparable provider reports. Changes in the
//! reset time, a falling counter or a reporting gap start a new series.
use super::super::{Chart, Plot, Point, Tone, duration};
use super::{Provider, Window, period};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Pace {
    reset: Option<u64>,
    samples: VecDeque<(u64, f64)>,
}

impl Pace {
    pub fn observe(&mut self, w: &Window, at: u64) {
        if self.reset != w.resets_at
            || self
                .samples
                .back()
                .is_some_and(|&(time, used)| at < time || at - time > 600 || w.used < used)
        {
            self.samples.clear();
        }
        self.reset = w.resets_at;
        if self
            .samples
            .back()
            .is_some_and(|&(t, _)| at.saturating_sub(t) < 15)
        {
            return;
        }
        self.samples.retain(|&(time, _)| at - time <= 3600);
        self.samples.push_back((at, w.used));
    }

    fn rate(&self, now: u64) -> Option<f64> {
        let &(first, initial) = self.samples.front()?;
        let &(last, used) = self.samples.back()?;
        if self.samples.len() < 3
            || last - first < 600
            || now.checked_sub(last)? > 300
            || used <= initial
        {
            return None;
        }
        Some((used - initial) * 3600. / (last - first) as f64)
    }

    pub fn estimate(&self, now: u64) -> Option<String> {
        let &(end, used) = self.samples.back()?;
        let rate = self.rate(now)?;
        let reset = self.reset.filter(|&t| t > now)?;
        let seconds = ((100. - used) * 3600. / rate) as u64;
        let at = end.saturating_add(seconds);
        Some(if used >= 100. {
            "Limit reached".into()
        } else if at >= reset {
            "Reset first".into()
        } else if at <= now {
            "Awaiting update".into()
        } else {
            format!("≈ {} to limit", duration(at - now))
        })
    }

    pub fn chart(&self, provider: Provider, w: &Window, now: u64, tone: Tone) -> Option<Chart> {
        let &(start, _) = self.samples.front()?;
        let &(end, used) = self.samples.back()?;
        if start == end || now.saturating_sub(end) > 600 || w.resets_at.is_some_and(|t| t <= now) {
            return None;
        }
        let points = self
            .samples
            .iter()
            .map(|&(at, y)| Point {
                age_secs: now.saturating_sub(at) as u32,
                value: (y * 100.).round() as u64,
                label: format!("{y:.1}% used"),
            })
            .collect();
        let (peak, detail) = if let Some(rate) = self.rate(now) {
            let forecast = self
                .estimate(now)
                .map(|label| {
                    if label.ends_with("to limit") || label == "Reset first" {
                        format!("{label} at this pace")
                    } else {
                        label
                    }
                })
                .unwrap_or_else(|| "Observed usage".into());
            (format!("{rate:.1}% per hour"), forecast)
        } else {
            (
                format!("{} reports", self.samples.len()),
                "Reported usage".into(),
            )
        };
        Some(Chart {
            label: format!("{} · {}", provider.label(), period(w.minutes)),
            value: format!("{used:.1}% used"),
            detail,
            peak,
            plot: Plot {
                tone,
                span_secs: now.saturating_sub(start).max(1) as u32,
                maximum: 10000,
                points,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn estimates_need_fresh_samples_in_the_same_window() {
        let mut pace = Pace::default();
        let mut w = Window {
            minutes: 300,
            used: 10.,
            resets_at: Some(20000),
        };
        for (i, percent) in [10., 15., 20.].into_iter().enumerate() {
            w.used = percent;
            pace.observe(&w, 1000 + i as u64 * 300);
            pace.observe(&w, 1000 + i as u64 * 300);
        }
        assert_eq!(pace.samples.len(), 3);
        assert_eq!(pace.rate(1600), Some(60.));
        assert_eq!(
            pace.chart(Provider::Codex, &w, 1600, Tone::Live)
                .unwrap()
                .detail,
            "≈ 1h 20m to limit at this pace"
        );
        assert_eq!(pace.rate(1910), None);
        w.resets_at = Some(20100);
        pace.observe(&w, 1700);
        assert_eq!(pace.samples.len(), 1);
        w.used = 1.;
        pace.observe(&w, 1760);
        assert_eq!(pace.samples.len(), 1);
        pace.observe(&w, 2700);
        assert_eq!(pace.samples.len(), 1);
    }
}
