use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Decision, Plan, Store, digest, has_table, insert_one};
use crate::change_review::{Review, SavedReview};
use crate::failover::{Contributors, Dispatch, Outcome};
use crate::settings::Profile;
use crate::simulation::{Report, Simulation};
use crate::worktree::Prepared;

fn review_digest(evidence: &str, contributors: &Contributors, review: &str) -> String {
    digest(
        format!(
            "{evidence}\0{}\0{review}",
            contributors.attribution().join(",")
        )
        .as_bytes(),
    )
}

fn has_request_stops(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('change_reviews') WHERE name='stopped_at')",
        [],
        |row| row.get(0),
    )
    .context("Cannot check change review storage.")
}

fn stop_change_request(tx: &Transaction<'_>, plan: &Plan, review: &SavedReview) -> Result<usize> {
    // Only upgrade an older database as part of a committed stop. Its existing
    // CHECK permits feedback only on an open request, so preserve it separately.
    if !has_request_stops(tx)? {
        tx.execute_batch(
            "ALTER TABLE change_reviews ADD COLUMN stopped_at TEXT
                 CHECK (stopped_at IS NULL OR state='stopped');
             ALTER TABLE change_reviews ADD COLUMN stopped_feedback TEXT
                 CHECK ((stopped_feedback IS NULL) = (stopped_at IS NULL));",
        )
        .context("Cannot update change review storage.")?;
    }
    tx.execute(
        "UPDATE change_reviews SET state='stopped', stopped_at=CURRENT_TIMESTAMP,
             stopped_feedback=feedback, feedback=NULL
         WHERE run_id=? AND revision=? AND review_sha256=? AND state='revision_requested'",
        params![plan.id.to_string(), plan.revision, review.digest],
    )
    .context("Cannot stop the change revision request.")
}

pub(super) fn load(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    check: Option<&Simulation>,
    evidence: Option<&str>,
    contributors: &Contributors,
) -> Result<Option<SavedReview>> {
    if !has_table(db, "change_reviews")? {
        return Ok(None);
    }
    let request_columns = if has_request_stops(db)? {
        "COALESCE(feedback, stopped_feedback), stopped_at"
    } else {
        "feedback, NULL"
    };
    let row = db
        .query_row(
            &format!(
                "SELECT review, review_sha256, state, decided_at, {request_columns}
                 FROM change_reviews WHERE run_id=? AND revision=?"
            ),
            params![plan.id.to_string(), plan.revision],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()
        .context("Cannot read the change review.")?;
    let Some((raw, digest, state, decided_at, feedback, stopped_at)) = row else {
        return Ok(None);
    };
    let evidence = evidence.context("Missing reviewed evidence.")?;
    ensure!(
        review_digest(evidence, contributors, &raw) == digest,
        "The saved review does not match this evidence."
    );
    let review: Review = serde_yaml_ng::from_str(&raw).context("Invalid saved review.")?;
    review.attempts.validate_review(profile, contributors)?;
    review.validate(plan, check.context("Missing reviewed patch.")?)?;
    ensure!(
        matches!(
            state.as_str(),
            "pending" | "paused" | "approved" | "revision_requested" | "stopped"
        ) && (state == "stopped" || (state == "paused") == review.attempts.reviewer().is_none())
            && (state != "approved" || review.may_approve()),
        "Invalid saved change decision."
    );
    let has_request = state == "revision_requested" || stopped_at.is_some();
    ensure!(
        (stopped_at.is_none() || state == "stopped")
            && has_request == feedback.is_some()
            && (!has_request || (decided_at.is_some() && review.attempts.reviewer().is_some())),
        "Invalid saved change revision request."
    );
    Ok(Some(SavedReview {
        review,
        digest,
        state,
        feedback,
        decided_at,
        stopped_at,
    }))
}

// Verify Git first. Use a single snapshot for replay or an immediate transaction for writes.
pub(super) fn current(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
) -> Result<Report> {
    super::require_active(db, plan.id)?;
    let valid: bool = db
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM plans JOIN workflow_runs USING (run_id, profile)
                   JOIN worktrees USING (run_id, profile, revision, digest, repository, base)
                 WHERE run_id=?1 AND revision=?2 AND profile=?3 AND state='approved'
                   AND decided_at=?4 AND plan=?5 AND digest=?6 AND base=?7
                   AND repository=?8 AND checkout=?9 AND path=?10 AND git_dir=?11
                   AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=?1 AND revision>?2)
             )",
            params![
                plan.id.to_string(),
                plan.revision,
                profile.name(),
                plan.decided_at,
                plan.bytes,
                plan.digest(),
                plan.target.base,
                plan.target.repository,
                plan.target.path,
                tree.path.to_str(),
                tree.git_dir
            ],
            |r| r.get(0),
        )
        .context("Cannot confirm the approved workflow.")?;
    ensure!(valid, "The approved workflow changed. Check resume.");
    Store::simulation_at(db, profile, plan, tree)?
        .context("Run simulate before reviewing a change.")
}

impl Store {
    pub fn recorded_decision(&self, plan: &Plan, tree: &Prepared) -> Result<Report> {
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot read the saved decision.")?;
        let report = current(&snapshot, self.profile, plan, tree)
            .context("The source base changed. Cannot verify a recorded decision.")?;
        ensure!(
            report.change.as_ref().is_some_and(|review| {
                review.decided_at.is_some()
                    && matches!(
                        review.state.as_str(),
                        "approved" | "stopped" | "revision_requested"
                    )
            }) || report.pause.as_ref().is_some_and(|pause| pause.stopped),
            "The source base changed before a decision was recorded. Start a new run."
        );
        Ok(report)
    }

    pub fn open_change(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        outcomes: &[Outcome],
    ) -> Result<Report> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open change review storage.")?;
        let mut report = current(&tx, self.profile, plan, tree)?;
        if report.pause.is_some() {
            ensure!(
                outcomes.is_empty(),
                "No patch is available. Omit reviewer outcomes."
            );
            return Ok(report);
        }
        if let Some(saved) = &report.change {
            ensure!(
                outcomes.is_empty() || saved.review.attempts.matches(outcomes),
                "A different review is already saved. Use review-change without outcomes."
            );
            return Ok(report);
        }

        let check = report.check.as_ref().context("Missing patch check.")?;
        let evidence = report
            .evidence
            .as_deref()
            .context("Missing verification evidence.")?;
        let attempts = Dispatch::review(self.profile, &report.contributors, outcomes)?;
        let state = if attempts.reviewer().is_some() {
            "pending"
        } else {
            "paused"
        };
        let review = Review::new(plan, check, attempts);
        let raw = serde_yaml_ng::to_string(&review).context("Cannot encode reviewer evidence.")?;
        let digest = review_digest(evidence, &report.contributors, &raw);
        tx.execute_batch(include_str!("../schema.sql"))
            .context("Cannot initialise change reviews.")?;
        insert_one(
            &tx,
            "INSERT INTO change_reviews (run_id, revision, review, review_sha256, state)
             VALUES (?, ?, ?, ?, ?)",
            params![plan.id.to_string(), plan.revision, raw, digest, state],
        )
        .context("Cannot save the simulated review.")?;
        tx.commit().context("Cannot commit the simulated review.")?;
        report.change = Some(SavedReview {
            review,
            digest,
            state: state.to_owned(),
            feedback: None,
            decided_at: None,
            stopped_at: None,
        });
        Ok(report)
    }

    pub fn decide_change(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        displayed: &Report,
        decision: Decision,
    ) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open the change decision.")?;
        let report = current(&tx, self.profile, plan, tree)?;
        if let Some(pause) = &displayed.pause {
            ensure!(
                matches!(decision, Decision::Stop)
                    && !pause.stopped
                    && report.pause.as_ref() == Some(pause)
                    && report.contributors == displayed.contributors,
                "This implementation decision is stale."
            );
            tx.execute_batch(include_str!("../schema.sql"))
                .context("Cannot initialise implementation stops.")?;
            let inserted = tx
                .execute(
                    "INSERT INTO implementation_stops (run_id, revision, attempts_sha256)
                     VALUES (?, ?, ?)",
                    params![plan.id.to_string(), plan.revision, pause.attempts_digest],
                )
                .context("Cannot stop the simulated implementation.")?;
            ensure!(inserted == 1, "The implementation stop was not saved.");
            tx.commit()
                .context("Cannot commit the implementation stop.")?;
            return Ok(format!(
                "{}  revision {}  simulated implementation stopped",
                plan.id, plan.revision
            ));
        }
        let expected = displayed
            .change
            .as_ref()
            .context("Missing displayed review.")?;
        let saved = report
            .change
            .as_ref()
            .context("Missing simulated review.")?;
        ensure!(
            saved.digest == expected.digest
                && saved.state == expected.state
                && saved.feedback == expected.feedback
                && saved.decided_at == expected.decided_at
                && (saved.state == "pending"
                    || (matches!(saved.state.as_str(), "paused" | "revision_requested")
                        && matches!(decision, Decision::Stop))),
            "This change review is stale."
        );
        let (state, feedback) = match decision {
            Decision::Approve => {
                ensure!(
                    report.passed() && saved.review.may_approve(),
                    "Change approval is blocked."
                );
                ("approved", None)
            }
            Decision::Revise(feedback) => ("revision_requested", Some(feedback)),
            Decision::Stop => ("stopped", None),
        };
        let changed = if saved.state == "revision_requested" {
            stop_change_request(&tx, plan, saved)?
        } else {
            tx.execute(
                "UPDATE change_reviews SET state=?, feedback=?, decided_at=CURRENT_TIMESTAMP
                 WHERE run_id=? AND revision=? AND review_sha256=? AND state=?",
                params![
                    state,
                    feedback,
                    plan.id.to_string(),
                    plan.revision,
                    expected.digest,
                    saved.state
                ],
            )
            .context("Cannot save the change decision.")?
        };
        ensure!(changed == 1, "This change review is stale.");
        tx.commit().context("Cannot commit the change decision.")?;
        Ok(format!(
            "{}  revision {}  simulated change {state}",
            plan.id, plan.revision
        ))
    }
}
