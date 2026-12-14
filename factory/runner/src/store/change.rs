use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Decision, Plan, Store, digest, has_table};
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
    let row = db
        .query_row(
            "SELECT review, review_sha256, state, feedback FROM change_reviews
             WHERE run_id=? AND revision=?",
            params![plan.id.to_string(), plan.revision],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()
        .context("Cannot read the change review.")?;
    let Some((raw, digest, state, feedback)) = row else {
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
    Ok(Some(SavedReview {
        review,
        digest,
        state,
        feedback,
    }))
}

// Call inside an immediate transaction after verifying Git outside the lock.
pub(super) fn current(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
) -> Result<Report> {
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
        if let Some(saved) = &report.change {
            ensure!(
                outcomes.is_empty() || saved.review.attempts.matches(outcomes),
                "A different review is already saved. Use review-change without outcomes."
            );
            return Ok(report);
        }

        let check = report
            .check
            .as_ref()
            .context("Implementation paused. No patch is ready for review.")?;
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
        tx.execute(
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
        });
        Ok(report)
    }

    pub fn decide_change(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        expected: &str,
        decision: Decision,
    ) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open the change decision.")?;
        let report = current(&tx, self.profile, plan, tree)?;
        let saved = report
            .change
            .as_ref()
            .context("Missing simulated review.")?;
        ensure!(
            saved.digest == expected
                && (saved.state == "pending"
                    || (saved.state == "paused" && matches!(decision, Decision::Stop))),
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
        let changed = tx
            .execute(
                "UPDATE change_reviews SET state=?, feedback=?, decided_at=CURRENT_TIMESTAMP
                 WHERE run_id=? AND revision=? AND review_sha256=? AND state=?",
                params![
                    state,
                    feedback,
                    plan.id.to_string(),
                    plan.revision,
                    expected,
                    saved.state
                ],
            )
            .context("Cannot save the change decision.")?;
        ensure!(changed == 1, "This change review is stale.");
        tx.commit().context("Cannot commit the change decision.")?;
        Ok(format!(
            "{}  revision {}  simulated change {state}",
            plan.id, plan.revision
        ))
    }
}
