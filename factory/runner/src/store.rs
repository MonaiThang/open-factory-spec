use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use sha2::{Digest, Sha256};
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use crate::checkout::Target;
use crate::failover::Outcome;
use crate::issue::{Issue, Requirements};
use crate::private;
use crate::settings::{Profile, Settings};
use crate::worktree::{self, Prepared};

mod change;
pub mod live;
mod revision;
mod simulation;

pub use revision::Revision;

const MAX_BYTES: u64 = 64 * 1024;

pub enum Decision {
    Approve,
    Revise(String),
    Stop,
}

const RETIRED: &str = "This workflow is retired. Start a new run and review a fresh plan.";

// Earlier releases bound a separate implementation route to the entire run.
// Either trace is enough to prevent reuse of its approvals, even in an
// incomplete database. Never read or forward the private selection.
fn retired(db: &Connection, id: Uuid) -> Result<bool> {
    let id = id.to_string();
    if has_table(db, "planning_attempts")? {
        let marked: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM planning_attempts
                 WHERE run_id=? AND tool='codex-specialist')",
                [&id],
                |row| row.get(0),
            )
            .context("Cannot check the original planning route.")?;
        if marked {
            return Ok(true);
        }
    }
    if !has_table(db, "specialist_runs")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM specialist_runs WHERE run_id=?)",
        [&id],
        |row| row.get(0),
    )
    .context("Cannot check the original workflow route.")
}

fn require_active(db: &Connection, id: Uuid) -> Result<()> {
    ensure!(!retired(db, id)?, RETIRED);
    Ok(())
}

pub enum WorktreeState {
    Unprepared,
    Preparing(PathBuf),
    Ready(Prepared),
}

enum Submission<'a> {
    Manual,
    Planned(&'a Prepared, Option<Outcome>),
    ChangeRevision(&'a Plan, &'a Prepared),
    AgentRevision(&'a Plan, &'a Prepared, &'a Revision, Option<Outcome>),
}

pub struct Plan {
    pub id: Uuid,
    pub revision: i64,
    pub workflow: bool,
    pub target: Target,
    pub state: String,
    pub decided_at: Option<String>,
    pub feedback: Option<String>,
    pub stopped_at: Option<String>,
    bytes: Vec<u8>,
    digest: String,
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn read_document(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    private::open_plan(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("Cannot read the private file.")?;
    Ok(bytes)
}

// Keep the BOM and line endings in the saved bytes and their digest.
pub fn display_text(bytes: &[u8]) -> Result<String> {
    use GeneralCategory::*;
    ensure!(
        bytes.len() <= MAX_BYTES as usize,
        "Plans must be at most 64 KiB."
    );
    let text = std::str::from_utf8(bytes).context("Plans must be UTF-8.")?;
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    ensure!(!text.trim().is_empty(), "Provide a non-empty plan.");
    ensure!(
        text.chars().all(|c| matches!(c, ' ' | '\t' | '\n')
            || !matches!(
                get_general_category(c),
                Control
                    | Format
                    | Surrogate
                    | PrivateUse
                    | Unassigned
                    | LineSeparator
                    | ParagraphSeparator
                    | SpaceSeparator
            )),
        "Remove control or invisible characters from the plan."
    );
    Ok(text)
}

impl Plan {
    pub fn verify_saved_approval(&self) -> Result<()> {
        ensure!(
            self.workflow && self.state == "approved",
            "An approved workflow plan is required."
        );
        self.text()?;
        ensure!(self.decided_at.is_some(), "Missing decision timestamp.");
        Ok(())
    }

    pub fn text(&self) -> Result<String> {
        ensure!(
            digest(&self.bytes) == self.digest,
            "The stored plan failed its integrity check."
        );
        display_text(&self.bytes)
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }
}

#[derive(serde::Serialize)]
pub struct PlanRun {
    pub id: String,
    pub repository: String,
    pub issue: Option<Issue>,
    pub revision: i64,
    pub state: String,
    pub implementation: Option<Implementation>,
    pub created: String,
}

// The dashboard only needs the stage, never the private patch or tool output.
#[derive(serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Implementation {
    Simulated,
    Started,
    Staged,
    Continued,
    Stopped,
}

fn implementation(db: &Connection, id: Uuid, revision: i64) -> Result<Option<Implementation>> {
    // A rehearsal applies to the whole run. A live attempt belongs to one
    // revision, so an approved replacement can build on an earlier patch.
    if simulation::exists(db, id)? {
        return Ok(Some(Implementation::Simulated));
    }
    if !has_table(db, "live_changes")? {
        return Ok(None);
    }
    Ok(
        live::current_change(db, id, revision)?.map(|change| match change.stage {
            live::Stage::Implementing => Implementation::Started,
            live::Stage::Implemented => Implementation::Staged,
            live::Stage::Stopped | live::Stage::StoppedRevision(_) => Implementation::Stopped,
            _ => Implementation::Continued,
        }),
    )
}

pub struct Store {
    pub(crate) db: Connection,
    profile: Profile,
}

// Statement::insert requires exactly one row, even if a trigger silently
// skips the write. Propagate the error before committing any related rows.
fn insert_one(
    tx: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<()> {
    tx.prepare(sql)?.insert(params)?;
    Ok(())
}

fn has_table(db: &Connection, table: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [table],
        |row| row.get(0),
    )
    .context("Cannot check the private database schema.")
}

fn linked_issue(db: &Connection, profile: Profile, id: Uuid) -> Result<Option<Issue>> {
    if !has_table(db, "run_issues")? {
        return Ok(None);
    }
    let link: Option<String> = db
        .query_row(
            "SELECT url FROM run_issues JOIN planning_attempts USING (run_id)
         WHERE run_id=? AND profile=?",
            params![id.to_string(), profile.name()],
            |row| row.get(0),
        )
        .optional()
        .context("Cannot read the linked issue.")?;
    link.map(|url| Issue::from_stored_url(&url).context("Invalid stored issue link."))
        .transpose()
}

fn ticket_version(db: &Connection, id: Uuid, revision: i64) -> Result<Option<String>> {
    if !has_table(db, "ticket_versions")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT digest FROM ticket_versions WHERE run_id=? AND revision=?",
        params![id.to_string(), revision],
        |row| row.get(0),
    )
    .optional()
    .context("Cannot read the ticket version.")
}

fn save_ticket_version(tx: &Transaction<'_>, id: Uuid, revision: i64, digest: &str) -> Result<()> {
    insert_one(
        tx,
        "INSERT INTO ticket_versions (run_id, revision, digest) VALUES (?, ?, ?)",
        params![id.to_string(), revision, digest],
    )
    .context("Cannot save the ticket version.")
}

fn planning_profile(db: &Connection, id: Uuid) -> Result<Option<String>> {
    if !has_table(db, "planning_attempts")? {
        return Ok(None);
    }
    db.query_row(
        "SELECT profile FROM planning_attempts WHERE run_id=?",
        [id.to_string()],
        |row| row.get(0),
    )
    .optional()
    .context("Cannot check the planning attempt.")
}

// Never include arbitrary database content in public status output.
fn fallback_summary(stage: &str, reason: &str) -> Result<String> {
    ensure!(
        matches!(reason, "unavailable" | "transient-error"),
        "Unknown planning fallback reason."
    );
    Ok(format!("  {stage}  codex {reason} -> claude-code"))
}

impl Store {
    pub fn open(settings: &Settings, initialise: bool) -> Result<Self> {
        let profile = settings.profile;
        let file = private::prepare_database(&settings.state, profile.name(), initialise)?;
        let db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .context("Cannot open the private database.")?;
        if initialise {
            db.execute_batch(include_str!("schema.sql"))
                .context("Cannot initialise plan storage.")?;
        }
        Ok(Self { db, profile })
    }

    pub fn issue(&self, id: Uuid) -> Result<Option<Issue>> {
        linked_issue(&self.db, self.profile, id)
    }

    pub fn ticket_version(&self, plan: &Plan) -> Result<Option<String>> {
        ticket_version(&self.db, plan.id, plan.revision)
    }

    pub fn implementation(&self, plan: &Plan) -> Result<Option<Implementation>> {
        implementation(&self.db, plan.id, plan.revision)
    }

    pub fn plan_runs(&self) -> Result<Vec<PlanRun>> {
        let (snapshot, _) = self.plan_snapshot()?;
        let attempts = if has_table(&snapshot, "planning_attempts")? {
            "UNION ALL SELECT a.run_id, a.repository, 0, 'no_plan', a.started_at
             FROM planning_attempts a WHERE a.profile=?1
             AND NOT EXISTS (SELECT 1 FROM plans p WHERE p.run_id=a.run_id AND p.profile=a.profile)"
        } else {
            ""
        };
        let sql = format!(
            "SELECT p.run_id, p.repository, p.revision, p.state,
                    (SELECT MIN(created_at) FROM plans first
                     WHERE first.run_id=p.run_id AND first.profile=p.profile) AS created
             FROM plans p WHERE p.profile=?1 AND p.revision=(
                 SELECT MAX(revision) FROM plans latest
                 WHERE latest.run_id=p.run_id AND latest.profile=p.profile)
             {attempts} ORDER BY created DESC, run_id DESC"
        );
        let mut statement = snapshot.prepare(&sql).context("Cannot query plan runs.")?;
        let rows = statement.query_map([self.profile.name()], |row| {
            Ok(PlanRun {
                id: row.get(0)?,
                repository: row.get(1)?,
                issue: None,
                revision: row.get(2)?,
                state: row.get(3)?,
                implementation: None,
                created: row.get(4)?,
            })
        })?;
        let mut runs = Vec::new();
        for row in rows {
            let mut run = row.context("Invalid stored run.")?;
            let id = Uuid::parse_str(&run.id).context("Invalid stored run ID.")?;
            if retired(&snapshot, id)? {
                run.state = "retired".into();
            } else {
                run.issue = linked_issue(&snapshot, self.profile, id)?;
                if run.state == "approved" {
                    run.implementation = implementation(&snapshot, id, run.revision)?;
                }
            }
            runs.push(run);
        }
        Ok(runs)
    }

    pub fn start(&mut self, target: &Target, path: &Path, workflow: bool) -> Result<String> {
        self.submit(
            Uuid::new_v4(),
            1,
            target,
            read_document(path)?,
            workflow,
            Submission::Manual,
        )
    }

    pub fn begin_planning(
        &mut self,
        target: &Target,
        request: &[u8],
        ticket: Option<&Requirements>,
    ) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open planning storage.")?;
        tx.execute_batch(include_str!("schema.sql"))
            .context("Cannot initialise planning storage.")?;
        insert_one(
            &tx,
            "INSERT INTO planning_attempts
             (run_id, profile, tool, checkout, repository, base, request_sha256)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![
                id.to_string(),
                self.profile.name(),
                if self.profile == Profile::Experiment {
                    "opencode"
                } else {
                    "codex"
                },
                target.path,
                target.repository,
                target.base,
                digest(request)
            ],
        )
        .context("Cannot record the planning attempt.")?;
        if let Some(ticket) = ticket {
            insert_one(
                &tx,
                "INSERT INTO run_issues (run_id, url) VALUES (?, ?)",
                params![id.to_string(), ticket.issue.url],
            )
            .context("Cannot save the linked issue.")?;
            save_ticket_version(&tx, id, 1, &ticket.version)?;
        }
        tx.commit().context("Cannot save the planning attempt.")?;
        Ok(id)
    }

    pub fn begin_fallback(
        &mut self,
        id: Uuid,
        target: &Target,
        request: &[u8],
        reason: Outcome,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open planning storage.")?;
        require_active(&tx, id)?;
        insert_one(
            &tx,
            "INSERT INTO planning_fallbacks (run_id, tool, reason)
             SELECT run_id, 'claude-code', ?1 FROM planning_attempts
             WHERE run_id=?2 AND profile=?3 AND tool='codex' AND checkout=?4
               AND repository=?5 AND base=?6 AND request_sha256=?7
               AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=?2)",
            params![
                reason.name(),
                id.to_string(),
                self.profile.name(),
                target.path,
                target.repository,
                target.base,
                digest(request)
            ],
        )
        .context("Cannot record the planning fallback. Claude Code was not started.")?;
        tx.commit().context("Cannot save the planning fallback.")
    }

    pub fn submit_planned(
        &mut self,
        id: Uuid,
        target: &Target,
        bytes: Vec<u8>,
        tree: &Prepared,
        fallback: Option<Outcome>,
    ) -> Result<String> {
        self.submit(
            id,
            1,
            target,
            bytes,
            true,
            Submission::Planned(tree, fallback),
        )
    }

    pub fn revise(&mut self, previous: &Plan, path: &Path) -> Result<String> {
        self.submit(
            previous.id,
            previous.revision + 1,
            &previous.target,
            read_document(path)?,
            previous.workflow,
            Submission::Manual,
        )
    }

    pub fn revise_change(
        &mut self,
        previous: &Plan,
        tree: &Prepared,
        path: &Path,
    ) -> Result<String> {
        self.submit(
            previous.id,
            previous.revision + 1,
            &previous.target,
            read_document(path)?,
            true,
            Submission::ChangeRevision(previous, tree),
        )
    }

    fn submit(
        &mut self,
        id: Uuid,
        revision: i64,
        target: &Target,
        bytes: Vec<u8>,
        workflow: bool,
        submission: Submission<'_>,
    ) -> Result<String> {
        display_text(&bytes)?;
        let mut summary = self.summary(id, revision, "pending", workflow);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open plan storage for update.")?;
        require_active(&tx, id)?;
        let predecessor = match submission {
            Submission::ChangeRevision(previous, tree) if live::exists(&tx, previous.id)? => {
                live::requested(&tx, self.profile, previous, tree)?;
                "approved"
            }
            Submission::ChangeRevision(previous, tree) => {
                let report = change::current(&tx, self.profile, previous, tree)?;
                ensure!(
                    report
                        .change
                        .is_some_and(|review| review.state == "revision_requested"),
                    "A new plan requires a revision request."
                );
                "approved"
            }
            Submission::AgentRevision(previous, tree, attempt, fallback) => {
                revision::check(&tx, self.profile, previous, tree, attempt, fallback)?;
                previous.state.as_str()
            }
            _ => "revision_requested",
        };
        // A stop can win while the replacement is being read. Check the
        // predecessor in the same write that claims the next revision.
        let inserted = tx
            .execute(
                "INSERT INTO plans
                 (run_id, revision, profile, checkout, repository, base, plan, digest)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8
                 WHERE ?2=1 OR EXISTS (
                     SELECT 1 FROM plans WHERE run_id=?1 AND revision=?2-1 AND profile=?3
                     AND state=?9 AND checkout=?4 AND repository=?5 AND base=?6
                 )",
                params![
                    id.to_string(),
                    revision,
                    self.profile.name(),
                    target.path,
                    target.repository,
                    target.base,
                    bytes,
                    digest(&bytes),
                    predecessor
                ],
            )
            .context("Cannot save this revision. Check the current run status.")?;
        ensure!(
            inserted == 1,
            "This revision request is stale. Check status."
        );
        if revision > 1
            && let Some(previous) = ticket_version(&tx, id, revision - 1)?
        {
            // A manual replacement remains bound to the same requirements.
            let version = match submission {
                Submission::AgentRevision(_, _, attempt, _) => {
                    &attempt
                        .ticket
                        .as_ref()
                        .context("Missing revision ticket.")?
                        .version
                }
                _ => &previous,
            };
            save_ticket_version(&tx, id, revision, version)?;
        }
        if revision > 1 && workflow && has_table(&tx, "worktrees")? {
            // Advance only the active plan pointer. The original Git registration,
            // approvals, dispatches, checks and review records stay intact.
            let updated = tx
                .execute(
                    "UPDATE worktrees SET revision=?1, digest=?2
                 WHERE run_id=?3 AND revision=?1-1 AND profile=?4 AND repository=?5 AND base=?6
                   AND digest=(SELECT digest FROM plans WHERE run_id=?3 AND revision=?1-1)",
                    params![
                        revision,
                        digest(&bytes),
                        id.to_string(),
                        self.profile.name(),
                        target.repository,
                        target.base
                    ],
                )
                .context("Cannot retain the worktree for the new revision.")?;
            ensure!(
                !matches!(
                    submission,
                    Submission::ChangeRevision(..) | Submission::AgentRevision(..)
                ) || updated == 1,
                "The registered worktree changed."
            );
        }
        if revision == 1 && workflow {
            // Older databases gain the empty table on first use. Never enrol
            // existing runs, even when a manual plan is revised or approved.
            tx.execute_batch(include_str!("schema.sql"))
                .context("Cannot initialise workflow storage.")?;
            insert_one(
                &tx,
                "INSERT INTO workflow_runs (run_id, profile) VALUES (?, ?)",
                params![id.to_string(), self.profile.name()],
            )
            .context("Cannot save workflow. No plan was submitted.")?;
        }
        if let Submission::Planned(tree, fallback) = submission {
            insert_one(
                &tx,
                "INSERT INTO worktrees (run_id, profile, revision, digest, repository, base, path, git_dir)
                 SELECT p.run_id, p.profile, p.revision, p.digest, p.repository, p.base, ?, ?
                 FROM plans p JOIN planning_attempts a USING (run_id, profile, checkout, repository, base)
                 LEFT JOIN planning_fallbacks f ON f.run_id=p.run_id
                 WHERE p.run_id=? AND p.revision=1 AND ((p.profile='enterprise' AND a.tool='codex')
                     OR (p.profile='experiment' AND a.tool='opencode' AND f.reason IS NULL)) AND f.reason IS ?",
                params![tree.path.to_str(), tree.git_dir, id.to_string(), fallback.map(Outcome::name)],
            ).context("Cannot bind the planning checkout. No plan was submitted.")?;
            if let Some(reason) = fallback {
                summary.push_str(&fallback_summary("initial planning", &reason.name())?);
            }
        }
        if let Submission::AgentRevision(previous, _, attempt, fallback) = submission {
            revision::save(&tx, previous, attempt, &digest(&bytes), fallback)?;
            summary.push_str(&revision::summary(
                self.profile,
                previous.revision,
                fallback.map(Outcome::name).as_deref(),
                true,
            )?);
        }
        tx.commit().context("Cannot save the plan. Check status.")?;
        Ok(summary)
    }

    // The first workflow may add the table concurrently. Read the schema and
    // plans in one snapshot so a new workflow cannot appear as a manual run.
    fn plan_snapshot(&self) -> Result<(Transaction<'_>, &'static str)> {
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot open plan snapshot.")?;
        let column = if has_table(&snapshot, "workflow_runs")? {
            "EXISTS(SELECT 1 FROM workflow_runs w WHERE w.run_id=p.run_id AND w.profile=p.profile)"
        } else {
            "0"
        };
        Ok((snapshot, column))
    }

    pub fn is_retired(&self, id: Uuid) -> Result<bool> {
        retired(&self.db, id)
    }

    pub fn latest(&self, id: Uuid) -> Result<Plan> {
        let (snapshot, workflow) = self.plan_snapshot()?;
        require_active(&snapshot, id)?;
        let plan = snapshot
            .query_row(
                &format!(
                    "SELECT p.*, {workflow} AS workflow FROM plans p
                     WHERE profile=? AND run_id=? ORDER BY revision DESC LIMIT 1"
                ),
                params![self.profile.name(), id.to_string()],
                |row| {
                    Ok(Plan {
                        id,
                        revision: row.get("revision")?,
                        workflow: row.get("workflow")?,
                        target: Target {
                            path: row.get("checkout")?,
                            repository: row.get("repository")?,
                            base: row.get("base")?,
                        },
                        bytes: row.get("plan")?,
                        digest: row.get("digest")?,
                        state: row.get("state")?,
                        decided_at: row.get("decided_at")?,
                        feedback: row.get("feedback")?,
                        // Older databases remain readable without an upgrade on read.
                        stopped_at: match row.get("stopped_at") {
                            Err(rusqlite::Error::InvalidColumnName(_)) => None,
                            result => result?,
                        },
                    })
                },
            )
            .optional()
            .context("Cannot read the private database.")?;
        match plan {
            Some(plan) => Ok(plan),
            None if planning_profile(&snapshot, id)?.as_deref() == Some(self.profile.name()) => {
                bail!(
                    "No plan saved for this attempt. Run `factory status {id}` and confirm the planner has stopped before starting another attempt."
                )
            }
            None => bail!("Unknown run in this profile."),
        }
    }

    pub fn stop_revision_request(&mut self, plan: &Plan) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open the revision request for update.")?;
        require_active(&tx, plan.id)?;
        // Upgrade an existing database only when it needs the second timestamp.
        let has_stop_time: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plans') WHERE name='stopped_at')",
                [],
                |row| row.get(0),
            )
            .context("Cannot check plan storage.")?;
        if !has_stop_time {
            tx.execute("ALTER TABLE plans ADD COLUMN stopped_at TEXT", [])
                .context("Cannot update plan storage.")?;
        }
        let changed = tx
            .execute(
                "UPDATE plans SET state='stopped', stopped_at=CURRENT_TIMESTAMP
                 WHERE run_id=?1 AND revision=?2 AND profile=?3 AND state='revision_requested'
                   AND plan=?4 AND digest=?5 AND checkout=?6 AND repository=?7 AND base=?8
                   AND decided_at=?9 AND feedback IS ?10
                   AND NOT EXISTS (
                       SELECT 1 FROM plans WHERE run_id=?1 AND profile=?3 AND revision>?2
                   )",
                params![
                    plan.id.to_string(),
                    plan.revision,
                    self.profile.name(),
                    plan.bytes,
                    plan.digest,
                    plan.target.path,
                    plan.target.repository,
                    plan.target.base,
                    plan.decided_at,
                    plan.feedback
                ],
            )
            .context("Cannot stop the revision request. Check status.")?;
        ensure!(changed == 1, "This review is stale. Check status.");
        tx.commit()
            .context("Cannot save the stop decision. Check status.")?;
        Ok(self.summary(plan.id, plan.revision, "stopped", plan.workflow))
    }

    pub fn worktree(&self, plan: &Plan, initial: &Path) -> Result<WorktreeState> {
        // Read pre-worktree databases without upgrading them on resume.
        let snapshot = self
            .db
            .unchecked_transaction()
            .context("Cannot read worktree state.")?;
        let planned = planning_profile(&snapshot, plan.id)?.is_some()
            || revision::has_attempt(&snapshot, plan.id)?;
        // Live planning and its verified checkout are saved together. Never
        // interpret a lost registration as permission to create a fresh one.
        let missing = "The planning checkout registration is missing. Check the saved run.";
        if !has_table(&snapshot, "worktrees")? {
            ensure!(!planned, missing);
            return Ok(WorktreeState::Unprepared);
        }
        let record = snapshot
            .query_row(
                "SELECT profile=? AND revision=? AND digest=? AND repository=?
                     AND base=?, path, git_dir
                 FROM worktrees WHERE run_id=?",
                params![
                    self.profile.name(),
                    plan.revision,
                    plan.digest,
                    plan.target.repository,
                    plan.target.base,
                    plan.id.to_string()
                ],
                |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()
            .context("Cannot read worktree state.")?;
        let Some((matches, saved, git_dir)) = record else {
            ensure!(!planned, missing);
            return Ok(WorktreeState::Unprepared);
        };
        ensure!(!planned || git_dir.is_some(), missing);
        ensure!(
            matches,
            "The worktree reservation differs from the approved plan."
        );
        let path = worktree::saved_destination(initial, &saved)?;
        match git_dir {
            None => Ok(WorktreeState::Preparing(path)),
            Some(git_dir) => Ok(WorktreeState::Ready(Prepared { path, git_dir })),
        }
    }

    pub fn reserve_worktree(&mut self, plan: &Plan, path: &Path) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context("Cannot open worktree storage.")?;
        require_active(&tx, plan.id)?;
        tx.execute_batch(include_str!("schema.sql"))
            .context("Cannot initialise worktree storage.")?;
        let inserted = tx
            .execute(
                "INSERT INTO worktrees (run_id, profile, revision, digest, repository, base, path)
                 SELECT run_id, profile, revision, digest, repository, base, ?1
                 FROM plans JOIN workflow_runs USING (run_id, profile)
                 WHERE run_id=?2 AND profile=?3 AND revision=?4 AND state=?10
                   AND state IN ('approved', 'revision_requested') AND digest=?5 AND checkout=?6 AND repository=?7 AND base=?8 AND decided_at=?9
                   AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=?2 AND revision>?4)",
                params![
                    path.to_str().context("Worktree path must be UTF-8.")?,
                    plan.id.to_string(),
                    self.profile.name(),
                    plan.revision,
                    plan.digest,
                    plan.target.path,
                    plan.target.repository,
                    plan.target.base,
                    plan.decided_at, plan.state
                ],
            )
            .context("Cannot reserve the worktree. Check resume before retrying.")?;
        ensure!(inserted == 1, "This approval is stale. Check status.");
        tx.commit().context("Cannot save the worktree reservation.")
    }

    // Save the new destination before Git starts. An interrupted retry must
    // resume at that same path, and can never replace a ready worktree.
    pub fn retry_worktree(&self, plan: &Plan, previous: &Path, next: &Path) -> Result<()> {
        let updated = self
            .db
            .execute(
                "UPDATE worktrees SET path=?1
                 WHERE run_id=?2 AND path=?3 AND git_dir IS NULL AND profile=?4
                   AND revision=?5 AND digest=?6 AND repository=?7 AND base=?8
                   AND EXISTS (
                       SELECT 1 FROM plans JOIN workflow_runs USING (run_id, profile)
                       WHERE run_id=?2 AND profile=?4 AND revision=?5 AND digest=?6
                         AND repository=?7 AND base=?8 AND checkout=?9
                         AND state=?12 AND state IN ('approved', 'revision_requested') AND decided_at=?10 AND plan=?11
                   )
                   AND NOT EXISTS (SELECT 1 FROM plans WHERE run_id=?2 AND revision>?5)",
                params![
                    next.to_str(),
                    plan.id.to_string(),
                    previous.to_str(),
                    self.profile.name(),
                    plan.revision,
                    plan.digest,
                    plan.target.repository,
                    plan.target.base,
                    plan.target.path,
                    plan.decided_at,
                    plan.bytes, plan.state
                ],
            )
            .context("Cannot reserve a replacement worktree.")?;
        ensure!(
            updated == 1,
            "The worktree reservation changed. Check resume."
        );
        Ok(())
    }

    pub fn finish_worktree(&self, plan: &Plan, path: &Path, git_dir: &str) -> Result<()> {
        let updated = self
            .db
            .execute(
                "UPDATE worktrees SET git_dir=?1
                 WHERE run_id=?2 AND profile=?3 AND revision=?4 AND path=?5 AND digest=?6
                   AND (git_dir IS NULL OR git_dir=?1)",
                params![
                    git_dir,
                    plan.id.to_string(),
                    self.profile.name(),
                    plan.revision,
                    path.to_str().context("Worktree path must be UTF-8.")?,
                    plan.digest
                ],
            )
            .context(
                "Cannot save worktree readiness. Retry prepare to verify the existing checkout.",
            )?;
        ensure!(
            updated == 1,
            "The worktree reservation has changed. Check resume."
        );
        Ok(())
    }

    pub fn decide(&self, plan: &Plan, decision: Decision) -> Result<String> {
        let (state, feedback) = match decision {
            Decision::Approve => ("approved", None),
            Decision::Revise(message) => ("revision_requested", Some(message)),
            Decision::Stop => ("stopped", None),
        };
        // Recheck the route inside the decision transaction after the terminal prompt.
        let tx = self.db.unchecked_transaction()?;
        require_active(&tx, plan.id)?;
        let changed = tx
            .execute(
                "UPDATE plans SET state=?, feedback=?, decided_at=CURRENT_TIMESTAMP
             WHERE run_id=? AND revision=? AND profile=? AND state='pending'
               AND plan=? AND digest=? AND checkout=? AND repository=? AND base=?
               AND NOT EXISTS (SELECT 1 FROM plans newer
                   WHERE newer.run_id=plans.run_id AND newer.revision>plans.revision)",
                params![
                    state,
                    feedback,
                    plan.id.to_string(),
                    plan.revision,
                    self.profile.name(),
                    plan.bytes,
                    plan.digest,
                    plan.target.path,
                    plan.target.repository,
                    plan.target.base
                ],
            )
            .context("Cannot record the decision. Check status.")?;
        ensure!(changed == 1, "This review is stale. Check status.");
        tx.commit().context("Cannot save the plan decision.")?;
        Ok(self.summary(plan.id, plan.revision, state, plan.workflow))
    }

    pub fn summary(&self, id: Uuid, revision: i64, state: &str, workflow: bool) -> String {
        let suffix = if workflow { "  workflow" } else { "" };
        format!(
            "{id}  {}  revision {revision}  {state}{suffix}",
            self.profile.name()
        )
    }

    pub fn status(&self, id: Option<Uuid>) -> Result<Vec<String>> {
        // Finish the read transaction before a slow terminal or pipe can block a writer.
        let (snapshot, workflow) = self.plan_snapshot()?;
        let agent_revisions = has_table(&snapshot, "revision_attempts")?;
        let live = has_table(&snapshot, "live_changes")?;
        let fallback = if has_table(&snapshot, "planning_fallbacks")? {
            "(SELECT reason FROM planning_fallbacks f WHERE f.run_id=p.run_id)"
        } else {
            "NULL"
        };
        let change = if has_table(&snapshot, "change_reviews")? {
            "(SELECT state FROM change_reviews WHERE run_id=p.run_id AND revision=p.revision)"
        } else {
            "NULL"
        };
        let unpatched = if has_table(&snapshot, "simulation_dispatches")?
            && has_table(&snapshot, "simulations")?
        {
            "(SELECT attempts_sha256 FROM simulation_dispatches
              WHERE run_id=p.run_id AND revision=p.revision
                AND NOT EXISTS (SELECT 1 FROM simulations
                                WHERE run_id=p.run_id AND revision=p.revision))"
        } else {
            "NULL"
        };
        let stop = if has_table(&snapshot, "implementation_stops")? {
            "(SELECT attempts_sha256 FROM implementation_stops
              WHERE run_id=p.run_id AND revision=p.revision)"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT run_id, revision, state, {workflow}, {change}, {unpatched}, {stop}, {fallback} FROM plans p
             WHERE profile=?1 AND (?2 IS NULL OR run_id=?2)
               AND revision=(SELECT MAX(revision) FROM plans WHERE run_id=p.run_id AND profile=?1)
             ORDER BY rowid DESC"
        );
        let mut summaries = snapshot
            .prepare(&sql)
            .context("Cannot query run status.")?
            .query_map(
                params![self.profile.name(), id.map(|v| v.to_string())],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, bool>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                    ))
                },
            )
            .context("Cannot read run status.")?
            .map(|row| {
                let (raw, revision, state, workflow, change, unpatched, stop, reason) =
                    row.context("Invalid stored run.")?;
                let id = Uuid::parse_str(&raw).context("Invalid stored run ID.")?;
                let mut summary = self.summary(id, revision, &state, workflow);
                if retired(&snapshot, id)? {
                    return Ok(format!("{summary}  {RETIRED}"));
                }
                if let Some(reason) = reason {
                    summary.push_str(&fallback_summary("initial planning", &reason)?);
                }
                if let Some(pause) = simulation::implementation_pause(unpatched, stop)? {
                    let state = if pause.stopped { "stopped" } else { "paused" };
                    summary.push_str(&format!("  simulated implementation {state}"));
                } else if let Some(change) = change {
                    ensure!(
                        matches!(
                            change.as_str(),
                            "approved" | "stopped" | "revision_requested" | "pending" | "paused"
                        ),
                        "Unknown change state."
                    );
                    summary.push_str(&format!("  simulated change {change}"));
                }
                if agent_revisions {
                    revision::append_status(&snapshot, self.profile, id, &mut summary)?;
                }
                if live && let Some(change) = live::current_change(&snapshot, id, revision)? {
                    summary.push_str("  ");
                    summary.push_str(&change.summary());
                }
                Ok(summary)
            })
            .collect::<Result<Vec<_>>>()?;

        if has_table(&snapshot, "planning_attempts")? {
            let mut attempts = snapshot.prepare(&format!(
                "SELECT run_id, {fallback} FROM planning_attempts p WHERE profile=?1 AND (?2 IS NULL OR run_id=?2)
                 AND NOT EXISTS (SELECT 1 FROM plans s WHERE s.run_id=p.run_id AND s.profile=p.profile)
                 ORDER BY rowid DESC"
            )).context("Cannot query planning attempts.")?;
            let ids = attempts
                .query_map(
                    params![self.profile.name(), id.map(|v| v.to_string())],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .context("Cannot read planning attempts.")?;
            for raw in ids {
                let (raw, reason) = raw.context("Invalid planning attempt.")?;
                let id = Uuid::parse_str(&raw).context("Invalid planning ID.")?;
                let attempt = match reason {
                    _ if retired(&snapshot, id)? => format!("  {RETIRED}"),
                    Some(reason) => fallback_summary("initial planning", &reason)?,
                    None if self.profile == Profile::Experiment => "  OpenCode planning".to_owned(),
                    None => "  Codex planning".to_owned(),
                };
                summaries.push(format!(
                    "{id}  {}{attempt}  no plan saved",
                    self.profile.name()
                ));
            }
        }

        if summaries.is_empty() {
            ensure!(id.is_none(), "Unknown run in this profile.");
            return Ok(vec![format!("No runs in {}.", self.profile.name())]);
        }
        Ok(summaries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private_directory() -> tempfile::TempDir {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap()
        }
        #[cfg(not(unix))]
        tempfile::tempdir().unwrap()
    }

    fn connect(database: &Path) -> Store {
        Store {
            db: Connection::open(database).unwrap(),
            profile: Profile::Enterprise,
        }
    }

    #[test]
    fn status_cannot_mislabel_the_first_workflow_during_a_legacy_upgrade() {
        let tmp = private_directory();
        let database = tmp.path().join("runs.sqlite3");
        let mut writer = connect(&database);
        writer
            .db
            .pragma_update(None, "journal_mode", "WAL")
            .unwrap();
        writer.db.execute_batch(include_str!("schema.sql")).unwrap();
        writer.db.execute("DROP TABLE workflow_runs", []).unwrap();
        let reader = connect(&database);
        let (snapshot, column) = reader.plan_snapshot().unwrap();

        // The first workflow commits between schema discovery and reading plans.
        let target = Target {
            path: "checkout".into(),
            repository: "github/acme/demo".into(),
            base: "a".repeat(40),
        };
        let plan = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
        std::fs::write(plan.path(), "proposal").unwrap();
        let path = dunce::canonicalize(plan.path()).unwrap();
        let summary = writer.start(&target, &path, true).unwrap();

        let visible = snapshot
            .query_row(&format!("SELECT {column} FROM plans p"), [], |row| {
                row.get::<_, bool>(0)
            })
            .optional()
            .unwrap();
        assert_eq!(visible, None);
        drop(snapshot);
        assert!(summary.ends_with("workflow"));
        assert_eq!(reader.status(None).unwrap(), [summary]);
    }

    #[test]
    fn stopping_a_legacy_request_prevents_a_concurrent_replacement() {
        let tmp = private_directory();
        let database = tmp.path().join("runs.sqlite3");
        let mut submitter = connect(&database);
        submitter
            .db
            .execute_batch(include_str!("schema.sql"))
            .unwrap();
        // Simulate the schema used by the Python and earlier Rust runners.
        submitter
            .db
            .execute("ALTER TABLE plans DROP COLUMN stopped_at", [])
            .unwrap();
        let id = Uuid::new_v4();
        submitter
            .db
            .execute(
                "INSERT INTO plans
                 (run_id, revision, profile, checkout, repository, base, plan, digest,
                  state, decided_at, feedback)
                 VALUES (?, 1, 'enterprise', 'checkout', 'github/acme/demo', ?, ?, ?,
                         'revision_requested', '2025-01-02 03:04:05', 'Add tests')",
                params![
                    id.to_string(),
                    "a".repeat(40),
                    b"proposal",
                    digest(b"proposal")
                ],
            )
            .unwrap();

        let file = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
        std::fs::write(file.path(), "replacement").unwrap();
        let path = dunce::canonicalize(file.path()).unwrap();
        let previous = submitter.latest(id).unwrap();
        let mut reviewer = connect(&database);
        let snapshot = reviewer.latest(id).unwrap();
        reviewer.stop_revision_request(&snapshot).unwrap();
        assert!(reviewer.stop_revision_request(&snapshot).is_err());
        let error = submitter.revise(&previous, &path).unwrap_err();
        assert!(error.to_string().contains("stale"));
        let stopped = submitter.latest(id).unwrap();
        assert_eq!(stopped.state, "stopped");
        assert_eq!(stopped.revision, 1);
        assert_eq!(stopped.feedback.as_deref(), Some("Add tests"));
        assert_eq!(stopped.decided_at.as_deref(), Some("2025-01-02 03:04:05"));
        assert!(stopped.stopped_at.is_some());
    }

    #[test]
    fn display_accepts_a_single_leading_utf8_bom() {
        assert_eq!(
            display_text("\u{feff}Review café\r\n\tdone".as_bytes()).unwrap(),
            "Review café\n\tdone"
        );
        for invalid in [
            "\u{feff}",
            "\u{feff} \r\n",
            "\u{feff}\u{feff}plan",
            "plan\u{feff}text",
            "plan\n\u{feff}text",
        ] {
            assert!(display_text(invalid.as_bytes()).is_err(), "{invalid:?}");
        }

        let mut bytes = "\u{feff}".as_bytes().to_vec();
        bytes.resize(MAX_BYTES as usize, b'a');
        assert!(display_text(&bytes).is_ok());
        bytes.push(b'a');
        assert!(display_text(&bytes).is_err());
    }

    #[test]
    fn validation_preserves_utf8_and_limits_untrusted_terminal_text() {
        assert_eq!(
            display_text("Review café\r\n\tdone".as_bytes()).unwrap(),
            "Review café\n\tdone"
        );
        assert!(display_text(&vec![b'a'; 65536]).is_ok());
        for value in ["\t\n", "a\rb", "a\u{202e}b", "a\x1b[2J", "a\u{200b}"] {
            assert!(display_text(value.as_bytes()).is_err());
        }
    }
}
