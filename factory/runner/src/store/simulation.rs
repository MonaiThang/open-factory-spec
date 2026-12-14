use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, named_params, params};

use super::{Plan, Store, has_table};
use crate::simulation::{CHECK, Simulation};
use crate::worktree::Prepared;

impl Store {
    pub fn simulation(&self, plan: &Plan, tree: &Prepared) -> Result<Option<Simulation>> {
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot read simulation storage.")?;
        if !has_table(&snapshot, "simulations")? {
            return Ok(None);
        }
        let saved = snapshot
            .query_row(
                "SELECT profile=? AND plan_digest=? AND approved_at=? AND base=?
                     AND git_dir=? AND check_name=?, patch, exit_code, evidence_sha256
                 FROM simulations WHERE run_id=? AND revision=?",
                params![
                    self.profile.name(),
                    plan.digest(),
                    plan.decided_at,
                    plan.target.base,
                    tree.git_dir,
                    CHECK,
                    plan.id.to_string(),
                    plan.revision
                ],
                |row| {
                    let result = Simulation {
                        patch: row.get(1)?,
                        exit_code: row.get(2)?,
                    };
                    Ok((row.get::<_, bool>(0)?, result, row.get::<_, String>(3)?))
                },
            )
            .optional()
            .context("Cannot read the saved simulation.")?;
        let Some((matches, result, digest)) = saved else {
            return Ok(None);
        };
        ensure!(
            matches,
            "The simulation differs from this approved workflow."
        );
        result.validate(plan, &digest)?;
        Ok(Some(result))
    }

    pub fn save_simulation(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        result: &Simulation,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open simulation storage.")?;
        tx.execute_batch(include_str!("../schema.sql"))
            .context("Cannot initialise simulation storage.")?;
        let inserted = tx
            .execute(
                "INSERT INTO simulations
                     (run_id, revision, profile, plan_digest, approved_at, base, git_dir,
                      patch, check_name, exit_code, evidence_sha256)
                 SELECT run_id, revision, profile, digest, decided_at, base, git_dir,
                        :patch, :check, :code, :evidence
                 FROM plans JOIN workflow_runs USING (run_id, profile)
                     JOIN worktrees USING (run_id, profile, revision, digest, repository, base)
                 WHERE run_id=:id AND revision=:revision AND profile=:profile
                   AND state='approved' AND decided_at=:approval AND digest=:digest AND plan=:plan
                   AND checkout=:source AND repository=:repository AND base=:base
                   AND path=:path AND git_dir=:admin
                   AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=:id AND revision>:revision)
                 ON CONFLICT(run_id, revision) DO NOTHING",
                named_params! {
                    ":id": plan.id.to_string(), ":revision": plan.revision,
                    ":profile": self.profile.name(), ":approval": plan.decided_at,
                    ":digest": plan.digest(), ":plan": plan.bytes,
                    ":source": plan.target.path, ":repository": plan.target.repository,
                    ":base": plan.target.base, ":path": tree.path.to_str(), ":admin": tree.git_dir,
                    ":patch": result.patch, ":check": CHECK, ":code": result.exit_code,
                    ":evidence": result.digest(plan),
                },
            )
            .context("Cannot save the simulation. Check resume before retrying.")?;
        tx.commit().context("Cannot commit the simulation.")?;
        if inserted == 0 {
            // A simultaneous rehearsal may have committed the identical result.
            ensure!(
                self.simulation(plan, tree)?.as_ref() == Some(result),
                "The workflow changed during simulation. Check resume."
            );
        }
        Ok(())
    }
}
