//! A local rehearsal. Neither plan text nor worker output supplies commands.

use anyhow::{Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::checkout;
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
    pub fn digest(&self, plan: &Plan) -> String {
        let record = format!(
            "{}\0{}\0{}\0{}\0{CHECK}\0{}\0{}",
            plan.id,
            plan.revision,
            plan.digest(),
            plan.target.base,
            self.exit_code,
            self.patch
        );
        format!("{:x}", Sha256::digest(record.as_bytes()))
    }

    pub fn validate(&self, plan: &Plan, digest: &str) -> Result<()> {
        ensure!(
            matches!(self.exit_code, 0 | 1)
                && !self.patch.is_empty()
                && self.digest(plan) == digest,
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
            "Simulation only. {CHECK} {outcome} (exit {}).\n\
             No patch was applied. No agent ran. Project checks and change approval are pending.",
            self.exit_code
        )
    }
}

fn prepared(settings: &Settings, store: &Store, plan: &Plan) -> Result<Prepared> {
    match worktree::checkpoint(settings, store, plan)? {
        Checkpoint::Ready(tree) => Ok(tree),
        Checkpoint::Paused(reason) => bail!("{reason}"),
    }
}

pub fn run(settings: &Settings, store: &mut Store, plan: &Plan) -> Result<Simulation> {
    let tree = prepared(settings, store, plan)?;
    if let Some(saved) = store.simulation(plan, &tree)? {
        return Ok(saved);
    }

    let patch = implement(plan);
    let exit_code = checkout::check_patch(&tree.path, &patch)?;
    let result = Simulation { patch, exit_code };

    // Never hold a database write lock over Git. Recheck the checkout before
    // associating a result with it, even when Git rejected the patch.
    ensure!(
        prepared(settings, store, plan)? == tree,
        "The worktree changed during simulation."
    );
    store.save_simulation(plan, &tree, &result)?;
    Ok(result)
}
