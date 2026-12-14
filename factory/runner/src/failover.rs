//! The simulator chooses candidates. Inputs can only describe their outcomes.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use factory::parse_yaml_mapping;
use serde::{Deserialize, Serialize};

use crate::settings::Profile;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Success,
    Unavailable,
    RateLimited,
    TransientError,
    Denied,
    Failed,
    Partial,
    Uncertain,
    CliUnavailable,
}

impl Outcome {
    // These three fixtures explicitly model failure before any side effects.
    fn clean_failure(self) -> bool {
        matches!(
            self,
            Self::Unavailable | Self::RateLimited | Self::TransientError
        )
    }

    fn name(self) -> String {
        self.to_possible_value().unwrap().get_name().to_owned()
    }
}

fn retry_policy() -> Result<Vec<Outcome>> {
    let factory = parse_yaml_mapping(include_str!("../../factory.yaml"))?;
    let policy = &factory["x-local"]["failover"];
    let reasons: Vec<Outcome> = serde_yaml_ng::from_value(policy["retryOn"].clone())?;
    ensure!(
        policy["requireNoSideEffects"].as_bool() == Some(true)
            && reasons.iter().all(|reason| reason.clean_failure()),
        "Only failures without side effects may be retried."
    );
    Ok(reasons)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Candidate {
    Codex,
    ClaudeCode,
    #[serde(rename = "opencode/simulated-a")]
    OpenCodeA,
    #[serde(rename = "opencode/simulated-b")]
    OpenCodeB,
}

impl Candidate {
    fn tool(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::OpenCodeA | Self::OpenCodeB => "opencode",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::OpenCodeA => "opencode/simulated-a",
            Self::OpenCodeB => "opencode/simulated-b",
            _ => self.tool(),
        }
    }
}

// Bundle the public profiles in the standalone binary. These synthetic model
// slots never identify an actual provider model or authorise a live call.
fn candidates(profile: Profile) -> Result<Vec<Candidate>> {
    let yaml = match profile {
        Profile::Enterprise => include_str!("../../profiles/enterprise.yaml"),
        Profile::Experiment => include_str!("../../profiles/experiment.yaml"),
    };
    let settings = parse_yaml_mapping(yaml).context("Invalid implementation profile.")?;
    let route = settings["routes"]["implementer"]
        .as_sequence()
        .context("Missing implementation route.")?;
    let mut candidates = Vec::new();
    for tool in route {
        match (profile, settings["retryBy"].as_str(), tool.as_str()) {
            (Profile::Enterprise, Some("tool"), Some("codex")) => candidates.push(Candidate::Codex),
            (Profile::Enterprise, Some("tool"), Some("claude-code")) => {
                candidates.push(Candidate::ClaudeCode)
            }
            (Profile::Experiment, Some("model"), Some("opencode"))
                if settings["models"]["freeOnly"].as_bool() == Some(true) =>
            {
                candidates.extend([Candidate::OpenCodeA, Candidate::OpenCodeB]);
            }
            _ => bail!("Unsupported implementation route."),
        }
    }
    let mut seen = BTreeSet::new();
    ensure!(
        !candidates.is_empty() && candidates.iter().all(|c| seen.insert(c.name())),
        "Missing or duplicate implementation candidate."
    );
    Ok(candidates)
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    candidate: Candidate,
    outcome: Outcome,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Dispatch(Vec<Attempt>);

impl Dispatch {
    pub fn simulate(profile: Profile, outcomes: &[Outcome]) -> Result<Self> {
        let retry_on = retry_policy().context("Invalid factory failover policy.")?;
        let mut attempts = Vec::new();
        for (index, candidate) in candidates(profile)?.into_iter().enumerate() {
            let outcome = outcomes.get(index).copied().unwrap_or(Outcome::Success);
            ensure!(
                outcome != Outcome::CliUnavailable || profile == Profile::Experiment,
                "Use unavailable for an unavailable enterprise tool."
            );
            attempts.push(Attempt { candidate, outcome });
            if !retry_on.contains(&outcome) {
                break;
            }
        }
        ensure!(
            outcomes.len() <= attempts.len(),
            "Unused simulation outcomes. Supply one outcome per attempted candidate."
        );
        Ok(Self(attempts))
    }

    pub fn validate(&self, profile: Profile) -> Result<()> {
        // Validate historical attempts without replaying today's route or policy.
        let mut seen = BTreeSet::new();
        ensure!(!self.0.is_empty(), "Missing simulated attempts.");
        for (index, attempt) in self.0.iter().enumerate() {
            let experiment = profile == Profile::Experiment;
            ensure!(
                (attempt.candidate.tool() == "opencode") == experiment
                    && (experiment || attempt.outcome != Outcome::CliUnavailable)
                    && seen.insert(attempt.candidate.name())
                    && (index + 1 == self.0.len() || attempt.outcome.clean_failure()),
                "Invalid saved simulation attempts."
            );
        }
        Ok(())
    }

    pub fn matches(&self, outcomes: &[Outcome]) -> bool {
        outcomes.len() <= self.0.len()
            && self.0.iter().enumerate().all(|(index, attempt)| {
                attempt.outcome == outcomes.get(index).copied().unwrap_or(Outcome::Success)
            })
    }

    fn last(&self) -> Outcome {
        self.0.last().expect("validated nonempty route").outcome
    }

    pub fn produced_patch(&self) -> bool {
        self.last() == Outcome::Success
    }

    pub fn summary(&self) -> String {
        let mut lines = self
            .0
            .iter()
            .map(|attempt| format!("{} {}", attempt.candidate.name(), attempt.outcome.name()))
            .collect::<Vec<_>>();
        if !self.produced_patch() {
            let reason = match self.last() {
                Outcome::Partial => "Inspect the partial contribution",
                Outcome::Uncertain => "The effects are uncertain",
                Outcome::Denied => "Permission was denied",
                Outcome::CliUnavailable => "The OpenCode CLI is unavailable",
                Outcome::Failed => "Implementation failed",
                _ => "No eligible candidates remain",
            };
            lines.push(format!("Simulation paused. {reason}. No patch check ran."));
        }
        lines.join("\n")
    }
}

#[derive(Default, PartialEq, Eq)]
pub struct Contributors {
    tools: BTreeSet<&'static str>,
    unknown: bool,
}

impl Contributors {
    pub fn include(&mut self, dispatch: Option<&Dispatch>) {
        let Some(dispatch) = dispatch else {
            // Pre-failover checks never recorded a tool. Do not guess one.
            self.unknown = true;
            return;
        };
        for attempt in &dispatch.0 {
            match attempt.outcome {
                Outcome::Success | Outcome::Partial => {
                    self.tools.insert(attempt.candidate.tool());
                }
                Outcome::Uncertain => self.unknown = true,
                _ => {}
            }
        }
    }

    pub fn summary(&self) -> String {
        let mut names: Vec<_> = self.tools.iter().copied().collect();
        if self.unknown {
            names.push("unknown");
        }
        if names.is_empty() {
            names.push("none");
        }
        format!("Simulated contributors  {}", names.join(", "))
    }
}
