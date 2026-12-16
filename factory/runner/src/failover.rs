//! Retry policy shared by live planning and the simulated workflow.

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

    pub fn name(self) -> String {
        self.to_possible_value().unwrap().get_name().to_owned()
    }
}

pub fn retry_policy() -> Result<Vec<Outcome>> {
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
    GrokBuild,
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
            Self::GrokBuild => "grok-build",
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
fn candidates(profile: Profile, role: &str) -> Result<Vec<Candidate>> {
    let yaml = match profile {
        Profile::Enterprise => include_str!("../../profiles/enterprise.yaml"),
        Profile::Experiment => include_str!("../../profiles/experiment.yaml"),
    };
    let settings = parse_yaml_mapping(yaml).context("Invalid simulation profile.")?;
    if role == "reviewer" {
        let expected = match profile {
            Profile::Enterprise => "different-tool",
            Profile::Experiment => "fresh-session",
        };
        ensure!(
            settings["review"].as_str() == Some(expected),
            "Unsupported review policy."
        );
    }
    let route = settings["routes"][role]
        .as_sequence()
        .context("Missing simulation route.")?;
    if role == "automation" {
        ensure!(
            profile == Profile::Enterprise
                && settings["retryBy"].as_str() == Some("tool")
                && route.len() == 1
                && route[0].as_str() == Some("grok-build"),
            "Specialist rehearsals require Grok Build as the only candidate."
        );
        return Ok(vec![Candidate::GrokBuild]);
    }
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
            _ => bail!("Unsupported simulation route."),
        }
    }
    let mut seen = BTreeSet::new();
    ensure!(
        !candidates.is_empty() && candidates.iter().all(|c| seen.insert(c.name())),
        "Missing or duplicate simulation candidate."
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
    pub fn simulate(profile: Profile, specialist: bool, outcomes: &[Outcome]) -> Result<Self> {
        let role = if specialist {
            "automation"
        } else {
            "implementer"
        };
        Self::try_candidates(profile, candidates(profile, role)?, outcomes)
    }

    pub fn review(
        profile: Profile,
        contributors: &Contributors,
        outcomes: &[Outcome],
    ) -> Result<Self> {
        let eligible: Vec<_> = candidates(profile, "reviewer")?
            .into_iter()
            .filter(|candidate| {
                !contributors.unknown
                    && (profile != Profile::Enterprise
                        || !contributors.tools.contains(candidate.tool()))
            })
            .collect();
        // An empty route is a durable pause without any reviewer session.
        if eligible.is_empty() {
            ensure!(
                outcomes.is_empty(),
                "No eligible reviewer. Omit reviewer outcomes."
            );
            return Ok(Self(Vec::new()));
        }
        Self::try_candidates(profile, eligible, outcomes)
    }

    fn try_candidates(
        profile: Profile,
        candidates: Vec<Candidate>,
        outcomes: &[Outcome],
    ) -> Result<Self> {
        let retry_on = retry_policy().context("Invalid factory failover policy.")?;
        let mut attempts = Vec::new();
        for (index, candidate) in candidates.into_iter().enumerate() {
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

    pub fn validate(&self, profile: Profile, specialist: bool) -> Result<()> {
        // Validate historical attempts without replaying today's route or policy.
        let mut seen = BTreeSet::new();
        ensure!(!self.0.is_empty(), "Missing simulated attempts.");
        for (index, attempt) in self.0.iter().enumerate() {
            let experiment = profile == Profile::Experiment;
            ensure!(
                (attempt.candidate.tool() == "opencode") == experiment
                    && (attempt.candidate != Candidate::GrokBuild
                        || (specialist && self.len() == 1))
                    && (experiment || attempt.outcome != Outcome::CliUnavailable)
                    && seen.insert(attempt.candidate.name())
                    && (index + 1 == self.0.len() || attempt.outcome.clean_failure()),
                "Invalid saved simulation attempts."
            );
        }
        Ok(())
    }

    pub fn validate_review(&self, profile: Profile, contributors: &Contributors) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        ensure!(
            !contributors.unknown,
            "Cannot review with unknown attribution."
        );
        self.validate(profile, false)?;
        ensure!(
            profile != Profile::Enterprise
                || self
                    .0
                    .iter()
                    .all(|attempt| !contributors.tools.contains(attempt.candidate.tool())),
            "The saved reviewer contributed to this run."
        );
        Ok(())
    }

    pub fn reviewer(&self) -> Option<&'static str> {
        self.0
            .last()
            .filter(|attempt| attempt.outcome == Outcome::Success)
            .map(|attempt| attempt.candidate.tool())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    fn attempt_lines(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|attempt| format!("{} {}", attempt.candidate.name(), attempt.outcome.name()))
            .collect()
    }

    pub fn review_summary(&self) -> String {
        // The same attempts remain visible after the owner stops a paused review.
        if self.0.is_empty() {
            return "No eligible reviewer.".to_owned();
        }
        self.attempt_lines().join("\n")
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
        let mut lines = self.attempt_lines();
        if !self.produced_patch() {
            let reason = match self.last() {
                Outcome::Partial => "Inspect the partial contribution",
                Outcome::Uncertain => "The effects are uncertain",
                Outcome::Denied => "Permission was denied",
                Outcome::CliUnavailable => "The OpenCode CLI is unavailable",
                Outcome::Failed => "Implementation failed",
                _ => "No eligible candidates remain",
            };
            lines.push(format!("{reason}. No patch check ran."));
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
    pub fn attribution(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = self.tools.iter().copied().collect();
        if self.unknown {
            names.push("unknown");
        }
        names
    }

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
        let mut names = self.attribution();
        if names.is_empty() {
            names.push("none");
        }
        format!("Simulated contributors  {}", names.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_excludes_all_enterprise_contributors() {
        let mut contributors = Contributors::default();
        contributors.include(Some(
            &Dispatch::simulate(Profile::Enterprise, false, &[]).unwrap(),
        ));
        let review = Dispatch::review(Profile::Enterprise, &contributors, &[]).unwrap();
        assert_eq!(review.reviewer(), Some("claude-code"));
        assert!(
            review
                .validate_review(Profile::Enterprise, &contributors)
                .is_ok()
        );
        contributors.include(Some(
            &Dispatch::simulate(
                Profile::Enterprise,
                false,
                &[Outcome::Unavailable, Outcome::Success],
            )
            .unwrap(),
        ));
        let paused = Dispatch::review(Profile::Enterprise, &contributors, &[]).unwrap();
        assert_eq!(paused.len(), 0);
        assert_eq!(paused.reviewer(), None);
        assert_eq!(paused.review_summary(), "No eligible reviewer.");
        assert!(
            review
                .validate_review(Profile::Enterprise, &contributors)
                .is_err()
        );
    }

    #[test]
    fn review_retries_only_clean_failures() {
        let contributors = Contributors::default();
        let review =
            Dispatch::review(Profile::Experiment, &contributors, &[Outcome::RateLimited]).unwrap();
        assert_eq!(review.len(), 2);
        assert_eq!(review.reviewer(), Some("opencode"));
        assert!(
            review
                .review_summary()
                .contains("opencode/simulated-a rate-limited\nopencode/simulated-b success")
        );
        assert!(
            review
                .validate_review(Profile::Experiment, &contributors)
                .is_ok()
        );
        let paused =
            Dispatch::review(Profile::Enterprise, &contributors, &[Outcome::Denied]).unwrap();
        assert_eq!(paused.len(), 1);
        assert!(paused.reviewer().is_none());
        assert_eq!(paused.review_summary(), "claude-code denied");
        assert!(
            Dispatch::review(
                Profile::Enterprise,
                &contributors,
                &[Outcome::Denied, Outcome::Success]
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_attribution_pauses_review() {
        let mut contributors = Contributors::default();
        contributors.include(None);
        for profile in [Profile::Enterprise, Profile::Experiment] {
            let paused = Dispatch::review(profile, &contributors, &[]).unwrap();
            assert_eq!(paused.len(), 0);
            assert!(paused.reviewer().is_none());
        }
    }
}
