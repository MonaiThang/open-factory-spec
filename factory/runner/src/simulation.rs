//! A local rehearsal. Neither plan text nor worker output supplies commands.

use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::change_review::SavedReview;
use crate::checkout;
use crate::failover::{Contributors, Dispatch, Outcome};
use crate::settings::Settings;
use crate::store::{Plan, Store};
use crate::worktree::{self, Checkpoint, Prepared};

pub const CHECK: &str = "git apply --check --index";

#[derive(PartialEq, Eq)]
pub struct Simulation {
    pub patch: String,
    pub exit_code: i32,
}

// Generate a small, reproducible new-file diff. No repository contents or
// free-form user input enter the patch, including the proposed filename.
fn implement(plan: &Plan) -> String {
    format!(
        "diff --git a/factory-simulation.txt b/factory-simulation.txt\n\
         new file mode 100644\n\
         --- /dev/null\n\
         +++ b/factory-simulation.txt\n\
         @@ -0,0 +1,3 @@\n\
         +Simulated workflow {} revision {}\n\
         +Plan SHA-256 {}\n\
         +Base {}\n",
        plan.id,
        plan.revision,
        plan.digest(),
        plan.target.base
    )
}

impl Simulation {
    // Bind the stored bytes to this approval. Resuming an older run must not
    // depend on the template used to generate new patches.
    pub fn digest(&self, plan: &Plan, attempts_digest: Option<&str>) -> String {
        let record = format!(
            "{}\0{}\0{}\0{}\0{CHECK}\0{}\0{}",
            plan.id,
            plan.revision,
            plan.digest(),
            plan.target.base,
            self.exit_code,
            self.patch
        );
        let mut digest = Sha256::new_with_prefix(record);
        // Earlier simulations have no dispatch history. Only their original
        // digest is valid without a matching attempt record.
        if let Some(attempts) = attempts_digest {
            digest.update(b"\0attempts\0");
            digest.update(attempts);
        }
        format!("{:x}", digest.finalize())
    }

    pub fn validate(&self, plan: &Plan, attempts: Option<&str>, digest: &str) -> Result<()> {
        ensure!(
            matches!(self.exit_code, 0 | 1)
                && !self.patch.is_empty()
                && self.digest(plan, attempts) == digest,
            "The saved simulation failed its integrity check."
        );
        Ok(())
    }

    pub fn summary(&self) -> String {
        let outcome = if self.exit_code == 0 {
            "passed"
        } else {
            "failed"
        };
        format!(
            "{CHECK} {outcome} (exit {}).\n\
             No patch was applied. Project checks have not run.",
            self.exit_code
        )
    }
}

#[derive(PartialEq, Eq)]
pub struct PausedImplementation {
    pub attempts_digest: String,
    pub stopped: bool,
}

pub struct Report {
    pub dispatch: Option<Dispatch>,
    pub pause: Option<PausedImplementation>,
    pub check: Option<Simulation>,
    pub evidence: Option<String>,
    pub change: Option<SavedReview>,
    pub contributors: Contributors,
}

impl Report {
    pub fn passed(&self) -> bool {
        self.check
            .as_ref()
            .is_some_and(|check| check.exit_code == 0)
    }

    pub fn attempt_summary(&self) -> String {
        let attempts = self.dispatch.as_ref().map_or_else(
            || "Earlier simulation. No attempts were recorded.".to_owned(),
            Dispatch::summary,
        );
        format!(
            "Simulation only. No agent ran.\n{attempts}\n{}",
            self.contributors.summary()
        )
    }

    pub fn summary(&self) -> String {
        let mut summary = self.attempt_summary();
        if let Some(pause) = &self.pause {
            if pause.stopped {
                summary.push_str("\nSimulated implementation stopped. This workflow is closed.");
            } else {
                summary.push_str("\nSimulated implementation paused. Run review-change with this run ID to stop.");
            }
        } else if let Some(check) = &self.check {
            summary.push('\n');
            summary.push_str(&check.summary());
            if let Some(change) = &self.change {
                summary.push_str(&format!("\nSimulated change {}", change.state));
            } else {
                summary.push_str("\nRun review-change with this run ID for simulated review.");
            }
        }
        summary
    }
}

pub fn prepared(settings: &Settings, store: &Store, plan: &Plan) -> Result<Prepared> {
    match worktree::checkpoint(settings, store, plan)? {
        Checkpoint::Ready(tree) => Ok(tree),
        Checkpoint::Paused(reason) => bail!("{reason}"),
    }
}

pub fn run(
    settings: &Settings,
    store: &mut Store,
    plan: &Plan,
    outcomes: &[Outcome],
) -> Result<Report> {
    let tree = prepared(settings, store, plan)?;
    if let Some(saved) = store.simulation(plan, &tree)? {
        if !outcomes.is_empty() {
            ensure!(
                saved
                    .dispatch
                    .as_ref()
                    .is_some_and(|attempts| attempts.matches(outcomes)),
                "This revision already has a different simulation. Use resume."
            );
        }
        return Ok(saved);
    }

    let dispatch = Dispatch::simulate(settings.profile, outcomes)?;
    let check = if dispatch.produced_patch() {
        let patch = implement(plan);
        let exit_code = checkout::check_patch(&tree.path, &patch)?;
        Some(Simulation { patch, exit_code })
    } else {
        None
    };

    // Never hold a database write lock over Git. Recheck the checkout before
    // associating a result with it, even when Git rejected the patch.
    ensure!(
        prepared(settings, store, plan)? == tree,
        "The worktree changed during simulation."
    );
    store.save_simulation(plan, &tree, &dispatch, check.as_ref())
}
