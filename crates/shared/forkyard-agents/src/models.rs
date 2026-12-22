//! The models and effort levels an agent's CLI offers. Each CLI is asked for
//! its own list, so a new model or level needs no change in Forkyard.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCatalog {
    /// Newest first.
    pub models: Vec<AgentModel>,
    /// The levels of the model the CLI starts when none is chosen.
    #[serde(default)]
    pub default_efforts: Vec<EffortLevel>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentModel {
    /// What the CLI takes to choose this model.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Lowest first. Empty for a model with no effort setting.
    #[serde(default)]
    pub efforts: Vec<EffortLevel>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EffortLevel {
    pub id: String,
    #[serde(default)]
    pub description: String,
}

/// The first dotted number in a model's name: "GPT-6.3-Astra" is 6.3.
fn version(name: &str) -> Vec<u32> {
    name.trim_start_matches(|c: char| !c.is_ascii_digit())
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()
        .unwrap_or_default()
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Orders by version, keeping the CLI's own order between equal versions.
pub(crate) fn newest_first(models: &mut [AgentModel]) {
    models.sort_by_cached_key(|model| std::cmp::Reverse(version(&model.name)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_ordered_by_the_version_in_their_name() {
        let mut models: Vec<AgentModel> = [
            "Sonnet 5",
            "Haiku 4.5",
            "GPT-6-Luna",
            "Fable 5.1",
            "Codex Auto Review",
            "GPT-6.3-Astra",
            "GPT-6.1 Terra",
            "Opus 5",
            "claude-opus-4-8",
        ]
        .into_iter()
        .map(|name| AgentModel {
            name: name.into(),
            ..Default::default()
        })
        .collect();
        newest_first(&mut models);
        assert_eq!(
            models.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            [
                "GPT-6.3-Astra",
                "GPT-6.1 Terra",
                "GPT-6-Luna",
                "Fable 5.1",
                "Sonnet 5",
                "Opus 5",
                "Haiku 4.5",
                "claude-opus-4-8",
                "Codex Auto Review",
            ]
        );
    }
}
