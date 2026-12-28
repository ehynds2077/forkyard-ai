//! Provider metrics are optional. Only numbers cross into Forkyard's snapshots.
//! A model context, a request's tokens, and an account allowance are distinct.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextUsage {
    pub tokens: Option<u64>,
    pub capacity: Option<u64>,
    pub percent: Option<f64>,
    pub total: Option<u64>,
    pub last_request: Option<u64>,
    pub estimated: bool,
}

impl ContextUsage {
    pub fn used_percent(&self) -> Option<f64> {
        self.percent
            .filter(|n| n.is_finite() && *n >= 0.)
            .or_else(|| {
                let size = self.capacity.filter(|n| *n > 0)?;
                Some(100.0 * self.tokens? as f64 / size as f64)
            })
    }

    pub fn reported(&self) -> bool {
        self.tokens.is_some()
            || self.used_percent().is_some()
            || self.total.is_some()
            || self.last_request.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub minutes: u64,
    pub used: f64,
    pub resets_at: Option<u64>,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub context: ContextUsage,
    pub limits: Vec<Window>,
}

fn window(minutes: u64, used: &Value, reset: &Value) -> Option<Window> {
    let used = used.as_f64()?;
    (minutes > 0 && used.is_finite() && used >= 0.).then(|| Window {
        minutes,
        used,
        resets_at: reset.as_u64().filter(|t| *t != 0),
    })
}

pub fn codex_limits(result: &Value) -> Vec<Window> {
    let limits = result["rateLimitsByLimitId"]
        .get("codex")
        .unwrap_or(&result["rateLimits"]);
    ["primary", "secondary"]
        .iter()
        .filter_map(|key| {
            let w = &limits[*key];
            window(
                w["windowDurationMins"].as_u64()?,
                &w["usedPercent"],
                &w["resetsAt"],
            )
        })
        .collect()
}

pub fn codex_context(usage: &Value) -> ContextUsage {
    ContextUsage {
        tokens: usage["last"]["totalTokens"].as_u64(),
        capacity: usage["modelContextWindow"].as_u64(),
        total: usage["total"]["totalTokens"].as_u64(),
        ..Default::default()
    }
}

/// A saved Codex rollout can predate the live viewer connection.
pub fn codex_rollout(payload: &Value) -> Report {
    let info = &payload["info"];
    let limits = &payload["rate_limits"];
    Report {
        context: ContextUsage {
            tokens: info["last_token_usage"]["total_tokens"].as_u64(),
            capacity: info["model_context_window"].as_u64(),
            total: info["total_token_usage"]["total_tokens"].as_u64(),
            ..Default::default()
        },
        limits: ["primary", "secondary"]
            .iter()
            .filter_map(|key| {
                let w = &limits[*key];
                window(
                    w["window_minutes"].as_u64()?,
                    &w["used_percent"],
                    &w["resets_at"],
                )
            })
            .collect(),
    }
}

fn claude_input(usage: &Value) -> Option<u64> {
    usage["input_tokens"]
        .as_u64()?
        .checked_add(
            usage["cache_read_input_tokens"]
                .as_u64()
                .unwrap_or_default(),
        )?
        .checked_add(
            usage["cache_creation_input_tokens"]
                .as_u64()
                .unwrap_or_default(),
        )
}

/// Claude reports the input context (including cache reads and writes)
/// separately from output. A transcript alone does not tell us capacity.
pub fn claude_message(raw: &Value) -> Option<ContextUsage> {
    let usage = &raw["message"]["usage"];
    let input = claude_input(usage)?;
    Some(ContextUsage {
        tokens: Some(input),
        last_request: input.checked_add(usage["output_tokens"].as_u64()?),
        estimated: true,
        ..Default::default()
    })
}

pub fn claude_status(input: &Value) -> Report {
    let context = &input["context_window"];
    let rates = &input["rate_limits"];
    Report {
        context: ContextUsage {
            tokens: claude_input(&context["current_usage"]),
            total: context["total_input_tokens"]
                .as_u64()
                .zip(context["total_output_tokens"].as_u64())
                .and_then(|(input, output)| input.checked_add(output)),
            last_request: claude_input(&context["current_usage"])
                .zip(context["current_usage"]["output_tokens"].as_u64())
                .and_then(|(input, output)| input.checked_add(output)),
            capacity: context["context_window_size"].as_u64(),
            percent: context["used_percentage"].as_f64(),
            ..Default::default()
        },
        limits: [("five_hour", 300), ("seven_day", 10080)]
            .iter()
            .filter_map(|(key, minutes)| {
                let w = &rates[*key];
                window(*minutes, &w["used_percentage"], &w["resets_at"])
            })
            .collect(),
    }
}

/// For older sessions, show the last request as such. A single call is
/// insufficient to infer either remaining subscription or window capacity.
pub fn last_request(provider: forkyard_core::Provider, raw: &Value) -> Option<u64> {
    use forkyard_core::Provider::*;
    let usage = &raw["message"]["usage"];
    match provider {
        Claude => claude_input(usage)?.checked_add(usage["output_tokens"].as_u64()?),
        Pi => usage["totalTokens"].as_u64(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usage_scopes_are_distinct_and_windows_can_be_absent() {
        let ctx = codex_context(
            &json!({"last":{"totalTokens":200},"total":{"totalTokens":9000},"modelContextWindow":800}),
        );
        assert_eq!(ctx.used_percent(), Some(25.));
        assert_eq!(ctx.total, Some(9000));
        let limits = codex_limits(
            &json!({"rateLimitsByLimitId":{"codex":{"primary":{"windowDurationMins":300,"usedPercent":14,"resetsAt":600},"secondary":null}}}),
        );
        assert_eq!(
            limits,
            vec![Window {
                minutes: 300,
                used: 14.,
                resets_at: Some(600)
            }]
        );
        let claude = claude_status(
            &json!({"rate_limits":{"seven_day":{"used_percentage":0}}, "context_window":{"used_percentage":34.5,"current_usage":{"input_tokens":20,"cache_read_input_tokens":30,"cache_creation_input_tokens":10},"context_window_size":200}}),
        );
        assert_eq!(claude.context.tokens, Some(60));
        assert_eq!(claude.context.used_percent(), Some(34.5));
        assert_eq!(claude.limits[0].minutes, 10080);
        assert!(claude_status(&json!({})).limits.is_empty());
        assert_eq!(codex_context(&Value::Null).used_percent(), None);
    }
}
