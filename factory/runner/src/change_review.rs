//! Human review of a simulated result. A decision here cannot authorise live work.

use std::collections::HashSet;
use std::io::{self, IsTerminal, Write};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::failover::{Dispatch, Outcome};
use crate::settings::Settings;
use crate::simulation::{self, Report, Simulation};
use crate::store::{Decision, Plan, Store, display_text};
use crate::worktree::{self, Checkpoint};
use crate::{ask_decision, confirm, prompt};

pub const HISTORY_NOTICE: &str =
    "Historical decision (read-only). The source HEAD differs from the approved base.";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Finding {
    Incomplete,
    UnexpectedPatch,
    Rejected,
    NoBlockers,
}

impl Finding {
    fn text(&self) -> &'static str {
        match self {
            Self::Incomplete => "No independent review completed.",
            Self::UnexpectedPatch => {
                "Blocking. The patch exceeds the simulated one-file scope or identifies a different plan."
            }
            Self::Rejected => {
                "Blocking. Git rejected the simulated file addition. Inspect the target path for a conflict."
            }
            Self::NoBlockers => {
                "No blockers for the synthetic patch. Behaviour and project tests remain unverified."
            }
        }
    }
}

// Inspect the saved diff, independently of the simulator that generated it.
fn assess(plan: &Plan, check: &Simulation, attempts: &Dispatch) -> Finding {
    if attempts.reviewer().is_none() {
        return Finding::Incomplete;
    }
    let lines: Vec<_> = check.patch.lines().collect();
    if lines
        != [
            "diff --git a/factory-simulation.txt b/factory-simulation.txt",
            "new file mode 100644",
            "--- /dev/null",
            "+++ b/factory-simulation.txt",
            "@@ -0,0 +1,3 @@",
            &format!("+Simulated workflow {} revision {}", plan.id, plan.revision),
            &format!("+Plan SHA-256 {}", plan.digest()),
            &format!("+Base {}", plan.target.base),
        ]
    {
        Finding::UnexpectedPatch
    } else if check.exit_code != 0 {
        Finding::Rejected
    } else {
        Finding::NoBlockers
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub attempts: Dispatch,
    sessions: Vec<String>,
    finding: Finding,
}

impl Review {
    pub fn new(plan: &Plan, check: &Simulation, attempts: Dispatch) -> Self {
        let sessions = (0..attempts.len())
            .map(|_| Uuid::new_v4().to_string())
            .collect();
        let finding = assess(plan, check, &attempts);
        Self {
            attempts,
            sessions,
            finding,
        }
    }

    pub fn validate(&self, plan: &Plan, check: &Simulation) -> Result<()> {
        let mut ids = HashSet::new();
        ensure!(
            self.sessions.len() == self.attempts.len()
                && self
                    .sessions
                    .iter()
                    .all(|id| Uuid::parse_str(id).is_ok_and(|uuid| ids.insert(uuid)))
                && self.finding == assess(plan, check, &self.attempts),
            "The saved reviewer sessions or findings are inconsistent."
        );
        Ok(())
    }

    pub fn may_approve(&self) -> bool {
        self.finding == Finding::NoBlockers && self.attempts.reviewer().is_some()
    }
}

pub struct SavedReview {
    pub review: Review,
    pub digest: String,
    pub state: String,
    pub feedback: Option<String>,
    pub decided_at: Option<String>,
    pub stopped_at: Option<String>,
}

fn show_review(
    output: &mut impl Write,
    plan: &Plan,
    report: &Report,
    saved: &SavedReview,
) -> Result<()> {
    let check = report.check.as_ref().context("Missing patch check.")?;
    let evidence = report
        .evidence
        .as_deref()
        .context("Missing verification evidence.")?;
    let review = &saved.review;
    let proposal = plan.text()?;
    let patch = display_text(check.patch.as_bytes())?;
    let reviewer = review.attempts.reviewer().unwrap_or("none");
    let sessions = if review.sessions.is_empty() {
        "none".to_owned()
    } else {
        review.sessions.join(", ")
    };
    writeln!(
        output,
        "Simulated change review for {} revision {}\nRepository {:?}\nBase {}\nPlan SHA-256 {}\n\n\
         --- Approved plan ---\n{proposal}\n--- End of plan ---\n\n\
         --- Synthetic patch ---\n{patch}--- End of patch ---\n\n\
         {}\nEvidence SHA-256 {evidence}\nSimulated reviewer  {reviewer}\nReviewer attempts\n{}\n\
         Fresh simulated sessions  {sessions}\nFindings  {}\nReview SHA-256 {}\n\
         Approval covers only this simulation. It cannot apply or publish a change.",
        plan.id,
        plan.revision,
        plan.target.repository,
        plan.target.base,
        plan.digest(),
        report.summary(),
        review.attempts.review_summary(),
        review.finding.text(),
        saved.digest
    )
    .context("Cannot display the simulated change review.")?;
    if let Some(feedback) = &saved.feedback {
        let requested = saved
            .decided_at
            .as_deref()
            .context("Missing request time.")?
            .escape_debug();
        writeln!(
            output,
            "Revision requested at {requested} UTC.\nFeedback {feedback:?}"
        )
        .context("Cannot display change feedback.")?;
        if let Some(stopped) = &saved.stopped_at {
            writeln!(output, "Run stopped at {} UTC.", stopped.escape_debug())
                .context("Cannot display the revision request.")?;
        }
    }
    output
        .flush()
        .context("Cannot display the simulated change review.")
}

fn ask_to_stop(output: &mut impl Write, message: &str) -> Result<Option<Decision>> {
    match prompt(&mut io::stdin().lock(), output, message)?.as_str() {
        "" => Ok(None),
        "stop" => Ok(Some(Decision::Stop)),
        _ => anyhow::bail!("No decision recorded."),
    }
}

fn show_report(output: &mut impl Write, plan: &Plan, report: &Report) -> Result<()> {
    if let Some(pause) = &report.pause {
        let summary = if pause.stopped {
            report.summary()
        } else {
            report.attempt_summary()
        };
        return writeln!(
            output,
            "Simulated implementation for {} revision {}\n{summary}",
            plan.id, plan.revision
        )
        .and_then(|()| output.flush())
        .context("Cannot display the implementation attempts.");
    }
    let saved = report.change.as_ref().context("Missing change review.")?;
    show_review(output, plan, report, saved)
}

fn review_decision(plan: &Plan, report: &Report) -> Result<Option<Decision>> {
    let mut output = io::stdout().lock();
    show_report(&mut output, plan, report)?;
    if let Some(pause) = &report.pause {
        if pause.stopped {
            return Ok(None);
        }
        return ask_to_stop(
            &mut output,
            "Press Enter to leave the implementation paused or type stop > ",
        );
    }

    let saved = report.change.as_ref().context("Missing change review.")?;
    match saved.state.as_str() {
        "pending" => ask_decision(
            &mut io::stdin().lock(),
            &mut output,
            saved.review.may_approve(),
        )
        .map(Some),
        "paused" => ask_to_stop(
            &mut output,
            "Press Enter to leave the review paused or type stop > ",
        ),
        "revision_requested" => ask_to_stop(
            &mut output,
            "Use revise to submit a replacement plan.\n\
             Press Enter to keep the request open or type stop > ",
        ),
        _ => Ok(None),
    }
}

pub fn run(
    settings: &Settings,
    store: &mut Store,
    plan: &Plan,
    outcomes: &[Outcome],
) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Change review requires an interactive terminal for input and output."
    );
    let checkpoint = worktree::checkpoint(settings, store, plan)?;
    if let Checkpoint::Historical(tree) = checkpoint {
        ensure!(
            outcomes.is_empty(),
            "Omit reviewer outcomes to read a historical decision."
        );
        let report = store.recorded_decision(plan, &tree)?;
        let mut output = io::stdout().lock();
        writeln!(output, "{HISTORY_NOTICE}").context("Cannot display the historical decision.")?;
        return show_report(&mut output, plan, &report);
    }
    let tree = checkpoint.require_ready()?;
    let report = store.open_change(plan, &tree, outcomes)?;
    let Some(decision) = review_decision(plan, &report)? else {
        return Ok(());
    };

    // Never retain a write transaction while the owner reads the evidence.
    let current = Settings::load()?;
    ensure!(
        current.profile == settings.profile && current.state == settings.state,
        "The selected profile changed. No decision recorded."
    );
    ensure!(
        simulation::prepared(&current, store, plan)? == tree,
        "The worktree changed. No decision recorded."
    );
    let summary = store.decide_change(plan, &tree, &report, decision)?;
    confirm(&summary);
    Ok(())
}
