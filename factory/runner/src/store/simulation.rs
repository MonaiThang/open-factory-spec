use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, named_params, params};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Plan, Store, has_table, insert_one};
use crate::failover::{Contributors, Dispatch};
use crate::settings::Profile;
use crate::simulation::{CHECK, PausedImplementation, Report, Simulation};
use crate::worktree::Prepared;

struct History {
    current: Option<(Dispatch, String)>,
    contributors: Contributors,
}

// A rehearsal fixes the mode for the entire run. Older databases can
// contain simulated patches without a separate dispatch record.
pub(super) fn exists(db: &Connection, id: Uuid) -> Result<bool> {
    for table in ["simulation_dispatches", "simulations"] {
        if has_table(db, table)?
            && db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE run_id=?)"),
                [id.to_string()],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// Only attempts without a patch can have an implementation stop.
pub(super) fn implementation_pause(
    unpatched_attempts: Option<String>,
    stop: Option<String>,
) -> Result<Option<PausedImplementation>> {
    ensure!(
        stop.is_none() || stop == unpatched_attempts,
        "The implementation stop does not match the saved attempts."
    );
    Ok(
        unpatched_attempts.map(|attempts_digest| PausedImplementation {
            attempts_digest,
            stopped: stop.is_some(),
        }),
    )
}

// Check the original serialised bytes so a future change to YAML formatting
// cannot change the identity of a saved attempt list.
fn attempts_digest(
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
    revision: i64,
    digest: &str,
    approval: &str,
    attempts: &str,
) -> String {
    let record = format!(
        "{}\0{}\0{revision}\0{digest}\0{approval}\0{}\0{}\0{attempts}",
        profile.name(),
        plan.id,
        plan.target.base,
        tree.git_dir
    );
    format!("{:x}", Sha256::digest(record))
}

fn history(db: &Connection, profile: Profile, plan: &Plan, tree: &Prepared) -> Result<History> {
    let mut history = History {
        current: None,
        contributors: Contributors::default(),
    };
    if !has_table(db, "simulation_dispatches")? {
        return Ok(history);
    }
    // A new revision gets new candidates, but retains every earlier contributor.
    let mut query = db
        .prepare(
            "SELECT revision, p.digest, p.decided_at, d.attempts, d.attempts_sha256,
                    p.profile=? AND p.base=?
             FROM simulation_dispatches d JOIN plans p USING (run_id, revision)
             WHERE run_id=? AND revision<=? ORDER BY revision",
        )
        .context("Cannot read simulation attempts.")?;
    let mut rows = query
        .query(params![
            profile.name(),
            plan.target.base,
            plan.id.to_string(),
            plan.revision
        ])
        .context("Cannot query simulation attempts.")?;
    while let Some(row) = rows.next().context("Cannot read simulation attempts.")? {
        let revision: i64 = row.get(0)?;
        let digest: String = row.get(1)?;
        let approval: String = row.get(2)?;
        let attempts: String = row.get(3)?;
        let saved: String = row.get(4)?;
        ensure!(
            row.get::<_, bool>(5)?
                && saved
                    == attempts_digest(
                        profile, plan, tree, revision, &digest, &approval, &attempts
                    ),
            "The saved simulation attempts failed their integrity check."
        );
        let dispatch: Dispatch =
            serde_yaml_ng::from_str(&attempts).context("Cannot decode simulated attempts.")?;
        dispatch.validate(profile)?;
        history.contributors.include(Some(&dispatch));
        if revision == plan.revision {
            ensure!(
                digest == plan.digest() && plan.decided_at.as_ref() == Some(&approval),
                "Simulation approval changed."
            );
            history.current = Some((dispatch, saved));
        }
    }
    if plan.revision > 1 && has_table(db, "simulations")? {
        let unattributed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM simulations s
             LEFT JOIN simulation_dispatches d USING (run_id, revision)
             WHERE s.run_id=? AND s.revision<? AND d.run_id IS NULL)",
            params![plan.id.to_string(), plan.revision],
            |row| row.get(0),
        )?;
        if unattributed {
            history.contributors.include(None);
        }
    }
    Ok(history)
}

impl Store {
    pub fn has_simulation(&self, id: Uuid) -> Result<bool> {
        exists(&self.db, id)
    }

    pub fn simulation(&self, plan: &Plan, tree: &Prepared) -> Result<Option<Report>> {
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot read simulation storage.")?;
        Self::simulation_at(&snapshot, self.profile, plan, tree)
    }

    pub(super) fn simulation_at(
        snapshot: &Connection,
        profile: Profile,
        plan: &Plan,
        tree: &Prepared,
    ) -> Result<Option<Report>> {
        let mut history = history(snapshot, profile, plan, tree)
            .context("Cannot validate the saved simulation history.")?;
        let stop = if has_table(snapshot, "implementation_stops")? {
            snapshot
                .query_row(
                    "SELECT attempts_sha256 FROM implementation_stops WHERE run_id=? AND revision=?",
                    params![plan.id.to_string(), plan.revision],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .context("Cannot read the implementation stop.")?
        } else {
            None
        };
        if !has_table(snapshot, "simulations")? {
            ensure!(
                history.current.is_none() && stop.is_none(),
                "Missing simulation storage."
            );
            return Ok(None);
        }
        let saved = snapshot
            .query_row(
                "SELECT profile=? AND plan_digest=? AND approved_at=? AND base=?
                     AND git_dir=? AND check_name=?, patch, exit_code, evidence_sha256
                 FROM simulations WHERE run_id=? AND revision=?",
                params![
                    profile.name(),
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
        let (check, evidence) = if let Some((matches, result, digest)) = saved {
            ensure!(
                matches,
                "The simulation differs from this approved workflow."
            );
            let attempts = history.current.as_ref().map(|(_, digest)| digest.as_str());
            result.validate(plan, attempts, &digest)?;
            (Some(result), Some(digest))
        } else {
            (None, None)
        };
        if history.current.is_none() && check.is_some() {
            history.contributors.include(None);
        }
        let change = super::change::load(
            snapshot,
            profile,
            plan,
            check.as_ref(),
            evidence.as_deref(),
            &history.contributors,
        )?;
        let (dispatch, digest) = history.current.unzip();
        if let Some(attempts) = &dispatch {
            ensure!(
                attempts.produced_patch() == check.is_some(),
                "The simulation attempts and patch check disagree."
            );
        }
        let pause = implementation_pause(digest.filter(|_| check.is_none()), stop)?;
        if dispatch.is_none() && check.is_none() {
            return Ok(None);
        }
        Ok(Some(Report {
            dispatch,
            pause,
            check,
            evidence,
            change,
            contributors: history.contributors,
        }))
    }

    pub fn save_simulation(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        dispatch: &Dispatch,
        check: Option<&Simulation>,
    ) -> Result<Report> {
        let attempts =
            serde_yaml_ng::to_string(dispatch).context("Cannot encode simulation attempts.")?;
        let digest = attempts_digest(
            self.profile,
            plan,
            tree,
            plan.revision,
            plan.digest(),
            plan.decided_at.as_deref().context("Missing approval.")?,
            &attempts,
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open simulation storage.")?;
        super::require_active(&tx, plan.id)?;
        tx.execute_batch(include_str!("../schema.sql"))
            .context("Cannot initialise simulation storage.")?;
        ensure!(
            !super::live::exists(&tx, plan.id)?,
            "Start a separate workflow for a rehearsal."
        );
        let inserted = tx
            .execute(
                "INSERT INTO simulation_dispatches (run_id, revision, attempts, attempts_sha256)
                 SELECT run_id, revision, :attempts, :attempts_digest
                 FROM plans JOIN workflow_runs USING (run_id, profile)
                     JOIN worktrees USING (run_id, profile, revision, digest, repository, base)
                 WHERE run_id=:id AND revision=:revision AND profile=:profile
                   AND state='approved' AND decided_at=:approval AND digest=:digest AND plan=:plan
                   AND checkout=:source AND repository=:repository AND base=:base
                   AND path=:path AND git_dir=:admin
                   AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=:id AND revision>:revision)
                   AND NOT EXISTS (SELECT 1 FROM simulations WHERE run_id=:id AND revision=:revision)
                 ON CONFLICT(run_id, revision) DO NOTHING",
                named_params! {
                    ":id": plan.id.to_string(), ":revision": plan.revision,
                    ":profile": self.profile.name(), ":approval": plan.decided_at,
                    ":digest": plan.digest(), ":plan": plan.bytes,
                    ":source": plan.target.path, ":repository": plan.target.repository,
                    ":base": plan.target.base, ":path": tree.path.to_str(), ":admin": tree.git_dir,
                    ":attempts": attempts, ":attempts_digest": digest,
                },
            )
            .context("Cannot save the simulation. Check resume before retrying.")?;
        if inserted == 1
            && let Some(result) = check
        {
            insert_one(
                &tx,
                "INSERT INTO simulations (run_id, revision, profile, plan_digest, approved_at,
                    base, git_dir, patch, check_name, exit_code, evidence_sha256)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    plan.id.to_string(),
                    plan.revision,
                    self.profile.name(),
                    plan.digest(),
                    plan.decided_at,
                    plan.target.base,
                    tree.git_dir,
                    result.patch,
                    CHECK,
                    result.exit_code,
                    result.digest(plan, Some(&digest))
                ],
            )
            .context("Cannot save the simulation. Check resume before retrying.")?;
        }
        tx.commit().context("Cannot commit the simulation.")?;
        // A simultaneous simulation can win only once, including paused runs.
        let saved = self
            .simulation(plan, tree)?
            .context("The workflow changed during simulation.")?;
        ensure!(
            saved.dispatch.as_ref() == Some(dispatch) && saved.check.as_ref() == check,
            "This revision already has a different simulation. Use resume."
        );
        Ok(saved)
    }
}
