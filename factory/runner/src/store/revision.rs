use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    Plan, Store, Submission, change, digest, display_text, fallback_summary, has_table, insert_one,
};
use crate::failover::Outcome;
use crate::issue::Requirements;
use crate::settings::Profile;
use crate::worktree::Prepared;

pub struct Revision {
    pub input: String,
    fingerprint: String,
    pub(super) ticket: Option<Requirements>,
}

pub(super) fn confirm_plan(db: &Connection, profile: Profile, plan: &Plan) -> Result<()> {
    super::require_active(db, plan.id)?;
    ensure!(plan.workflow, "The worker requires a workflow.");
    ensure!(
        matches!(plan.state.as_str(), "revision_requested" | "approved")
            && plan.stopped_at.is_none(),
        "Agent-assisted revision requires an open revision request."
    );
    // Older workflow databases only acquire the stop timestamp if a request is stopped.
    let has_stop_time: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plans') WHERE name='stopped_at')",
        [],
        |row| row.get(0),
    )?;
    let open = if has_stop_time {
        "AND stopped_at IS NULL"
    } else {
        ""
    };
    let current: bool = db
        .query_row(
            &format!(
                "SELECT EXISTS (
                     SELECT 1 FROM plans JOIN workflow_runs USING (run_id, profile)
                     WHERE run_id=?1 AND revision=?2 AND profile=?3 AND state=?4 AND decided_at=?5
                       AND plan=?6 AND digest=?7 AND checkout=?8 AND repository=?9 AND base=?10
                       AND feedback IS ?11 {open}
                       AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=?1 AND revision>?2)
                 )"
            ),
            params![
                plan.id.to_string(),
                plan.revision,
                profile.name(),
                plan.state,
                plan.decided_at,
                plan.bytes,
                plan.digest(),
                plan.target.path,
                plan.target.repository,
                plan.target.base,
                plan.feedback
            ],
            |row| row.get(0),
        )
        .context("Cannot confirm the saved revision request.")?;
    ensure!(current, "This revision request is stale. Check status.");
    Ok(())
}

pub(super) fn confirm_tree(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
) -> Result<()> {
    let ready: bool = db.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM worktrees WHERE run_id=? AND revision=? AND profile=?
               AND digest=? AND repository=? AND base=? AND path=? AND git_dir=?
         )",
        params![
            plan.id.to_string(),
            plan.revision,
            profile.name(),
            plan.digest(),
            plan.target.repository,
            plan.target.base,
            tree.path.to_str(),
            tree.git_dir
        ],
        |row| row.get(0),
    )?;
    ensure!(
        ready,
        "The revision checkout registration changed. Check status."
    );
    Ok(())
}

fn request(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
    ticket: Option<&Requirements>,
) -> Result<Revision> {
    confirm_plan(db, profile, plan)?;
    let previous = plan.text()?;
    let decided_at = plan
        .decided_at
        .as_deref()
        .filter(|time| !time.is_empty())
        .context("Missing plan decision timestamp.")?;
    let (feedback, evidence, excerpt) = if plan.state == "approved"
        && super::live::exists(db, plan.id)?
    {
        let (feedback, digest, excerpt) = super::live::requested(db, profile, plan, tree)?;
        (
            feedback,
            Some((decided_at.to_owned(), "live".to_owned(), digest)),
            excerpt,
        )
    } else if plan.state == "approved" {
        ensure!(plan.feedback.is_none(), "Invalid saved plan approval.");
        let report = change::current(db, profile, plan, tree)?;
        let review = report
            .change
            .context("A new plan requires a revision request.")?;
        ensure!(
            review.state == "revision_requested" && review.stopped_at.is_none(),
            "A new plan requires an open change revision request."
        );
        let feedback = review.feedback.context("Missing saved change feedback.")?;
        let requested_at = review
            .decided_at
            .filter(|time| !time.is_empty())
            .context("Missing change revision request timestamp.")?;
        let check = report.check.context("Missing reviewed patch.")?;
        let patch =
            display_text(check.patch.as_bytes()).context("Invalid saved synthetic patch.")?;
        let excerpt = format!(
            "\nThe owner requested a revision after reviewing a simulation. This patch is synthetic. \
             Use it as context for planning.\n{}\n\n\
             --- Synthetic patch ---\n{patch}\n--- End of synthetic patch ---\n",
            check.summary()
        );
        let evidence = report.evidence.context("Missing reviewed evidence.")?;
        (
            feedback,
            Some((requested_at, review.digest, evidence)),
            excerpt,
        )
    } else {
        let feedback = plan
            .feedback
            .clone()
            .context("Missing saved plan feedback.")?;
        // Revising a replacement plan does not discard the reviewed change
        // from an earlier revision. Bind the retained diff to this request too.
        let patch = super::live::history(db, profile, plan, tree)?.patch;
        let excerpt = if patch.is_empty() {
            String::new()
        } else {
            format!("\nCurrent staged diff:\n{patch}")
        };
        (feedback, None, excerpt)
    };
    let validated =
        display_text(feedback.as_bytes()).context("Invalid saved revision feedback.")?;
    let mut input = format!(
        "--- Previous plan (revision {}) ---\n{previous}\n--- End of previous plan ---\n\n\
         --- Saved revision feedback ---\n{validated}\n--- End of revision feedback ---\n{excerpt}",
        plan.revision
    );
    let linked = super::linked_issue(db, profile, plan.id)?;
    if let Some(ticket) = ticket {
        ensure!(
            linked.is_some_and(|issue| issue.url == ticket.issue.url)
                && super::ticket_version(db, plan.id, plan.revision)?.is_some(),
            "The linked ticket changed. Check status."
        );
        input.push_str("\n\n");
        input.push_str(&ticket.prompt()?);
    } else if let Some(issue) = linked {
        ensure!(
            super::ticket_version(db, plan.id, plan.revision)?.is_none(),
            "Fetch the ticket before revising."
        );
        issue.append_reference(&mut input);
    }
    let path = tree.path.to_str().context("Worktree path must be UTF-8.")?;
    // Bind the exact saved feedback as well as the normalised text sent to the planner.
    let binding = serde_json::to_vec(&(
        plan.id.to_string(),
        plan.revision,
        profile.name(),
        plan.state.as_str(),
        decided_at,
        plan.digest(),
        (
            &plan.target.path,
            &plan.target.repository,
            &plan.target.base,
        ),
        (path, &tree.git_dir),
        feedback,
        evidence,
        &input,
    ))?;
    Ok(Revision {
        input,
        fingerprint: digest(&binding),
        ticket: ticket.cloned(),
    })
}

pub(super) fn has_attempt(db: &Connection, id: Uuid) -> Result<bool> {
    if !has_table(db, "revision_attempts")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM revision_attempts WHERE run_id=?)",
        [id.to_string()],
        |row| row.get(0),
    )
    .context("Cannot check revision planning history.")
}

impl Store {
    pub fn can_request_revision(&self, plan: &Plan) -> Result<bool> {
        if !plan.workflow || plan.state != "revision_requested" {
            return Ok(false);
        }
        if !has_table(&self.db, "revision_attempts")? {
            return Ok(true);
        }
        self.db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM revision_attempts WHERE run_id=? AND revision=?)",
                params![plan.id.to_string(), plan.revision],
                |row| row.get(0),
            )
            .context("Cannot check revision planning history.")
    }

    pub fn begin_revision(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        ticket: Option<&Requirements>,
    ) -> Result<Revision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open revision planning storage.")?;
        // Old experiment databases have an unused enterprise-only table.
        // Retain it intact and refuse to migrate unexpected rows.
        if self.profile == Profile::Experiment && has_table(&tx, "revision_attempts")? {
            let sql: String = tx.query_row(
                "SELECT sql FROM sqlite_schema WHERE name='revision_attempts'",
                [],
                |r| r.get(0),
            )?;
            if !sql.contains("'opencode'") {
                let empty: bool = tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM revision_attempts)",
                    [],
                    |r| r.get(0),
                )?;
                ensure!(
                    empty,
                    "Unexpected legacy experiment revisions. Check the database."
                );
                tx.execute_batch(
                    "ALTER TABLE revision_attempts RENAME TO legacy_enterprise_revisions",
                )?;
            }
        }
        tx.execute_batch(include_str!("../schema.sql"))
            .context("Cannot initialise revision planning storage.")?;
        let attempt = request(&tx, self.profile, plan, tree, ticket)?;
        let existing: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM revision_attempts WHERE run_id=? AND revision=?)",
            params![plan.id.to_string(), plan.revision],
            |row| row.get(0),
        )?;
        ensure!(
            !existing,
            "A revision planning attempt already exists. Check status and use revise --plan to supply a replacement."
        );
        confirm_tree(&tx, self.profile, plan, tree)?;
        insert_one(
            &tx,
            "INSERT INTO revision_attempts (run_id, revision, profile, tool, request_sha256)
             VALUES (?, ?, ?, ?, ?)",
            params![
                plan.id.to_string(),
                plan.revision,
                self.profile.name(),
                if self.profile == Profile::Experiment {
                    "opencode"
                } else {
                    "codex"
                },
                attempt.fingerprint
            ],
        )
        .context("Cannot record the revision planning attempt.")?;
        tx.commit()
            .context("Cannot save the revision planning attempt.")?;
        Ok(attempt)
    }

    pub fn check_revision(
        &self,
        plan: &Plan,
        tree: &Prepared,
        attempt: &Revision,
        fallback: Option<Outcome>,
    ) -> Result<()> {
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot read the revision request.")?;
        check(&snapshot, self.profile, plan, tree, attempt, fallback)
    }

    pub fn revision_fallback(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        attempt: &Revision,
        reason: Outcome,
    ) -> Result<()> {
        ensure!(
            matches!(reason, Outcome::Unavailable | Outcome::TransientError),
            "Unsupported revision planning fallback reason."
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open revision planning storage.")?;
        check(&tx, self.profile, plan, tree, attempt, None)?;
        let changed = tx
            .execute(
                "UPDATE revision_attempts SET fallback_reason=?1, fallback_at=CURRENT_TIMESTAMP
                 WHERE run_id=?2 AND revision=?3 AND fallback_reason IS NULL AND saved_digest IS NULL",
                params![reason.name(), plan.id.to_string(), plan.revision],
            )
            .context("Cannot record the revision fallback. Claude Code was not started.")?;
        ensure!(
            changed == 1,
            "Cannot record the revision fallback. Claude Code was not started."
        );
        tx.commit()
            .context("Cannot save the revision planning fallback.")
    }

    pub fn submit_revision(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        attempt: &Revision,
        bytes: Vec<u8>,
        fallback: Option<Outcome>,
    ) -> Result<String> {
        self.submit(
            plan.id,
            plan.revision + 1,
            &plan.target,
            bytes,
            true,
            Submission::AgentRevision(plan, tree, attempt, fallback),
        )
    }
}

pub(super) fn check(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
    attempt: &Revision,
    fallback: Option<Outcome>,
) -> Result<()> {
    let current = request(db, profile, plan, tree, attempt.ticket.as_ref())?;
    ensure!(
        current.fingerprint == attempt.fingerprint && current.input == attempt.input,
        "This revision request changed since planning began. Check status."
    );
    confirm_tree(db, profile, plan, tree)?;
    let valid: bool = db.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM revision_attempts WHERE run_id=? AND revision=? AND profile=?
               AND request_sha256=? AND ((profile='enterprise' AND tool='codex') OR (profile='experiment' AND tool='opencode' AND fallback_reason IS NULL))
               AND fallback_reason IS ? AND saved_digest IS NULL
         )",
        params![
            plan.id.to_string(),
            plan.revision,
            profile.name(),
            attempt.fingerprint,
            fallback.map(Outcome::name)
        ],
        |row| row.get(0),
    )?;
    ensure!(
        valid,
        "The revision planning attempt changed. Check status."
    );
    Ok(())
}

pub(super) fn save(
    tx: &Transaction<'_>,
    plan: &Plan,
    attempt: &Revision,
    saved: &str,
    fallback: Option<Outcome>,
) -> Result<()> {
    let changed = tx
        .execute(
            "UPDATE revision_attempts SET saved_digest=?1 WHERE run_id=?2 AND revision=?3
             AND request_sha256=?4 AND fallback_reason IS ?5 AND saved_digest IS NULL",
            params![
                saved,
                plan.id.to_string(),
                plan.revision,
                attempt.fingerprint,
                fallback.map(Outcome::name)
            ],
        )
        .context("Cannot record the saved revision plan.")?;
    ensure!(changed == 1, "Cannot record the saved revision plan.");
    Ok(())
}

pub(super) fn summary(
    profile: Profile,
    predecessor: i64,
    fallback: Option<&str>,
    saved: bool,
) -> Result<String> {
    let mut line = match fallback {
        Some(reason) => fallback_summary("revision planning", reason)?,
        None if profile == Profile::Experiment => "  revision planning  opencode".to_owned(),
        None => "  revision planning  codex".to_owned(),
    };
    let outcome = if saved { "plan saved" } else { "no plan saved" };
    line.push_str(&format!("  {outcome} (from revision {predecessor})"));
    Ok(line)
}

pub(super) fn append_status(
    db: &Connection,
    profile: Profile,
    id: Uuid,
    output: &mut String,
) -> Result<()> {
    let mut attempts = db.prepare(
        "SELECT a.revision, a.fallback_reason, a.saved_digest IS NOT NULL,
                a.saved_digest IS NULL OR EXISTS (
                    SELECT 1 FROM plans p WHERE p.run_id=a.run_id AND p.profile=a.profile
                      AND p.revision=a.revision+1 AND p.digest=a.saved_digest
                )
         FROM revision_attempts a WHERE a.run_id=? AND a.profile=? ORDER BY a.revision",
    )?;
    let mut rows = attempts.query(params![id.to_string(), profile.name()])?;
    while let Some(row) = rows.next()? {
        let reason: Option<String> = row.get(1)?;
        ensure!(
            row.get::<_, bool>(3)?,
            "The saved revision plan is missing."
        );
        output.push_str(&summary(
            profile,
            row.get(0)?,
            reason.as_deref(),
            row.get(2)?,
        )?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::Target;
    use crate::failover::Dispatch;
    use crate::simulation::Simulation;
    use crate::store::Decision;

    fn workflow(decision: Decision) -> (Store, Plan, Prepared) {
        workflow_in(Profile::Enterprise, decision)
    }

    fn workflow_in(profile: Profile, decision: Decision) -> (Store, Plan, Prepared) {
        let mut store = Store {
            db: Connection::open_in_memory().unwrap(),
            profile,
        };
        store
            .db
            .execute_batch(include_str!("../schema.sql"))
            .unwrap();
        let id = Uuid::new_v4();
        let target = Target {
            path: "checkout".into(),
            repository: "github/acme/demo".into(),
            base: "a".repeat(40),
        };
        store
            .submit(
                id,
                1,
                &target,
                b"private proposal".to_vec(),
                true,
                Submission::Manual,
            )
            .unwrap();
        store.decide(&store.latest(id).unwrap(), decision).unwrap();
        let tree = Prepared {
            path: "planning".into(),
            git_dir: "checkout/.git/worktrees/planning".into(),
        };
        let plan = store.latest(id).unwrap();
        store.reserve_worktree(&plan, &tree.path).unwrap();
        store
            .finish_worktree(&plan, &tree.path, &tree.git_dir)
            .unwrap();
        (store, plan, tree)
    }

    fn legacy_revision_attempts(store: &Store) {
        store
            .db
            .execute_batch(
                "DROP TABLE revision_attempts;
                 CREATE TABLE revision_attempts (
                     run_id TEXT NOT NULL,
                     revision INTEGER NOT NULL,
                     profile TEXT NOT NULL CHECK (profile='enterprise'),
                     tool TEXT NOT NULL CHECK (tool='codex'),
                     request_sha256 TEXT NOT NULL,
                     started_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                     fallback_reason TEXT CHECK (fallback_reason IN ('unavailable', 'transient-error')),
                     fallback_at TEXT CHECK ((fallback_reason IS NULL) = (fallback_at IS NULL)),
                     saved_digest TEXT,
                     PRIMARY KEY (run_id, revision),
                     FOREIGN KEY (run_id, revision) REFERENCES plans(run_id, revision)
                 );",
            )
            .unwrap();
    }

    #[test]
    fn legacy_experiment_empty_revision_table_migrates_atomically() {
        let (mut store, plan, tree) =
            workflow_in(Profile::Experiment, Decision::Revise("Add tests".into()));
        legacy_revision_attempts(&store);
        let original_schema: String = store
            .db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='revision_attempts'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        // A stale request fails after the migration starts; both DDL and the
        // attempt must roll back together.
        store
            .db
            .execute("UPDATE plans SET feedback='Changed feedback'", [])
            .unwrap();
        assert!(store.begin_revision(&plan, &tree, None).is_err());
        assert!(!has_table(&store.db, "legacy_enterprise_revisions").unwrap());
        let schema_after_failure: String = store
            .db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='revision_attempts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(schema_after_failure, original_schema);
        store
            .db
            .execute("UPDATE plans SET feedback='Add tests'", [])
            .unwrap();

        let attempt = store.begin_revision(&plan, &tree, None).unwrap();
        assert!(has_table(&store.db, "legacy_enterprise_revisions").unwrap());
        let (profile, tool, fingerprint): (String, String, String) = store
            .db
            .query_row(
                "SELECT profile, tool, request_sha256 FROM revision_attempts WHERE run_id=?",
                [plan.id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (profile.as_str(), tool.as_str()),
            ("experiment", "opencode")
        );
        assert_eq!(fingerprint, attempt.fingerprint);
        let old_rows: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM legacy_enterprise_revisions",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_rows, 0);
        store.check_revision(&plan, &tree, &attempt, None).unwrap();
        store
            .submit_revision(&plan, &tree, &attempt, b"replacement".to_vec(), None)
            .unwrap();
        assert_eq!(store.latest(plan.id).unwrap().revision, 2);
        assert!(has_table(&store.db, "legacy_enterprise_revisions").unwrap());
    }

    #[test]
    fn legacy_experiment_revision_rows_are_rejected_without_changes() {
        let (mut store, plan, tree) =
            workflow_in(Profile::Experiment, Decision::Revise("Add tests".into()));
        legacy_revision_attempts(&store);
        store
            .db
            .execute(
                "INSERT INTO revision_attempts (run_id, revision, profile, tool, request_sha256)
                 VALUES (?, ?, 'enterprise', 'codex', 'legacy-private-fingerprint')",
                params![plan.id.to_string(), plan.revision],
            )
            .unwrap();
        let schema: String = store
            .db
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='revision_attempts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        for _ in 0..2 {
            let error = match store.begin_revision(&plan, &tree, None) {
                Ok(_) => panic!("legacy revision row was accepted"),
                Err(error) => error.to_string(),
            };
            assert!(
                error.contains("Unexpected legacy experiment revisions"),
                "{error}"
            );
            assert!(!error.contains("legacy-private-fingerprint"));
            assert!(!has_table(&store.db, "legacy_enterprise_revisions").unwrap());
            let current: String = store
                .db
                .query_row(
                    "SELECT sql FROM sqlite_schema WHERE name='revision_attempts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(current, schema);
            let saved: (String, String, String) = store
                .db
                .query_row(
                    "SELECT profile, tool, request_sha256 FROM revision_attempts WHERE run_id=?",
                    [plan.id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(
                saved,
                (
                    "enterprise".into(),
                    "codex".into(),
                    "legacy-private-fingerprint".into()
                )
            );
            assert_eq!(store.latest(plan.id).unwrap().state, "revision_requested");
        }
    }

    #[test]
    fn stale_feedback_and_stops_invalidate_an_open_attempt() {
        let (mut store, plan, tree) = workflow(Decision::Revise("private feedback".into()));
        store
            .db
            .execute("ALTER TABLE plans DROP COLUMN stopped_at", [])
            .unwrap();
        let attempt = store.begin_revision(&plan, &tree, None).unwrap();
        assert!(attempt.input.contains("private proposal"));
        assert!(attempt.input.contains("private feedback"));
        assert!(store.begin_revision(&plan, &tree, None).is_err());
        store.check_revision(&plan, &tree, &attempt, None).unwrap();

        // A newly loaded plan with identical normalised feedback is still a different request.
        store
            .db
            .execute("UPDATE plans SET feedback=?", ["\u{feff}private feedback"])
            .unwrap();
        let changed = store.latest(plan.id).unwrap();
        assert!(
            store
                .check_revision(&changed, &tree, &attempt, None)
                .is_err()
        );
        assert!(
            store
                .revision_fallback(&changed, &tree, &attempt, Outcome::Unavailable)
                .is_err()
        );
        store.stop_revision_request(&changed).unwrap();
        assert!(
            store
                .submit_revision(&changed, &tree, &attempt, b"replacement".to_vec(), None)
                .is_err()
        );

        let status = &store.status(Some(plan.id)).unwrap()[0];
        assert!(status.contains("stopped"));
        assert!(status.contains("revision planning  codex  no plan saved"));
        for secret in ["private proposal", "private feedback", "planning/.git"] {
            assert!(!status.contains(secret));
        }
    }

    #[test]
    fn a_failed_write_leaves_the_previous_plan_and_checkout_intact() {
        let (mut store, plan, tree) = workflow(Decision::Revise("Add tests".into()));
        store
            .db
            .execute_batch(
                "CREATE TRIGGER skip_attempt BEFORE INSERT ON revision_attempts
                 BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        assert!(store.begin_revision(&plan, &tree, None).is_err());
        assert!(matches!(
            store.worktree(&plan, &tree.path).unwrap(),
            super::super::WorktreeState::Ready(_)
        ));
        store.db.execute("DROP TRIGGER skip_attempt", []).unwrap();
        let attempt = store.begin_revision(&plan, &tree, None).unwrap();
        store
            .revision_fallback(&plan, &tree, &attempt, Outcome::Unavailable)
            .unwrap();
        assert!(
            store
                .revision_fallback(&plan, &tree, &attempt, Outcome::Unavailable)
                .is_err()
        );
        assert!(store.check_revision(&plan, &tree, &attempt, None).is_err());
        let fallback = Some(Outcome::Unavailable);

        store
            .db
            .execute_batch(
                "CREATE TRIGGER skip_completion BEFORE UPDATE OF saved_digest ON revision_attempts
                 BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        assert!(
            store
                .submit_revision(&plan, &tree, &attempt, b"replacement".to_vec(), fallback)
                .is_err()
        );
        assert_eq!(store.latest(plan.id).unwrap().revision, 1);
        store
            .check_revision(&plan, &tree, &attempt, fallback)
            .unwrap();
        assert!(store.status(Some(plan.id)).unwrap()[0].contains("no plan saved"));
        store
            .db
            .execute("DROP TRIGGER skip_completion", [])
            .unwrap();

        let summary = store
            .submit_revision(&plan, &tree, &attempt, b"replacement".to_vec(), fallback)
            .unwrap();
        assert!(summary.contains("revision 2  pending"));
        assert!(summary.contains("codex unavailable -> claude-code  plan saved"));
        let replacement = store.latest(plan.id).unwrap();
        let registered: (i64, String, String, String) = store
            .db
            .query_row(
                "SELECT revision, digest, path, git_dir FROM worktrees",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            registered,
            (
                2,
                replacement.digest().into(),
                "planning".into(),
                tree.git_dir.clone()
            )
        );
        assert!(
            store
                .submit_revision(&plan, &tree, &attempt, b"replayed".to_vec(), fallback)
                .is_err()
        );
    }

    #[test]
    fn a_change_request_binds_its_decision_and_reviewed_evidence() {
        let (mut store, plan, tree) = workflow(Decision::Approve);
        let dispatch = Dispatch::simulate(Profile::Enterprise, &[]).unwrap();
        let check = Simulation {
            patch: "synthetic diff".into(),
            exit_code: 0,
        };
        store
            .save_simulation(&plan, &tree, &dispatch, Some(&check))
            .unwrap();
        let report = store.open_change(&plan, &tree, &[]).unwrap();
        store
            .decide_change(
                &plan,
                &tree,
                &report,
                Decision::Revise("Change evidence".into()),
            )
            .unwrap();
        let attempt = store.begin_revision(&plan, &tree, None).unwrap();
        assert!(
            attempt
                .input
                .contains("--- Synthetic patch ---\nsynthetic diff")
        );
        assert!(attempt.input.contains("Change evidence"));
        store
            .db
            .execute(
                "UPDATE change_reviews SET decided_at='2000-01-02 03:04:05'",
                [],
            )
            .unwrap();
        assert!(store.check_revision(&plan, &tree, &attempt, None).is_err());
        assert!(
            store
                .submit_revision(&plan, &tree, &attempt, b"replacement".to_vec(), None)
                .is_err()
        );
        assert_eq!(store.latest(plan.id).unwrap().state, "approved");
    }
}
