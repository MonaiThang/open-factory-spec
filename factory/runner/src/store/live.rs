//! Real changes are separate from rehearsals. Every update compares the
//! complete saved workflow with the snapshot taken before work started.
use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Plan, Store, digest, has_table, revision};
use crate::failover::Outcome;
use crate::settings::Profile;
use crate::worktree::Prepared;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tool {
    Codex,
    ClaudeCode,
    GrokBuild,
    OpenCode,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::GrokBuild => "grok-build",
            Self::OpenCode => "opencode",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    Implementing,
    Implemented,
    Verifying(Vec<crate::checks::Check>),
    Verified,
    Reviewing(Tool),
    Pending,
    Approved,
    Delivering(crate::delivery::Draft),
    Delivered(crate::delivery::Draft),
    RevisionRequested(String),
    Stopped,
    StoppedRevision(String),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub tool: Tool,
    pub findings: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub tool: Tool,
    pub fallback: Option<Outcome>,
    pub stage: Stage,
    pub patch: String,
    #[serde(default)]
    pub evidence: Vec<crate::checks::Evidence>,
    #[serde(default)]
    pub review: Option<Review>,
}

impl Change {
    pub fn passed(&self) -> bool {
        !self.evidence.is_empty() && self.evidence.iter().all(crate::checks::Evidence::passed)
    }

    pub fn summary(&self) -> String {
        let state = match self.stage {
            Stage::Implementing => {
                "started, no result saved. Inspect the worktree before continuing."
            }
            Stage::Implemented => "staged, awaiting verification",
            Stage::Verifying(_) => "verification started, no result saved",
            Stage::Verified if self.passed() => "verification passed",
            Stage::Verified => "verification failed",
            Stage::Reviewing(_) => "independent review started, no result saved",
            Stage::Pending => "live change pending",
            Stage::Approved => "live change approved",
            Stage::Delivering(_) => "local delivery pending, inspect handoff",
            Stage::Delivered(_) => "local commit and draft PR ready",
            Stage::RevisionRequested(_) => "live change revision_requested",
            Stage::Stopped | Stage::StoppedRevision(_) => "live change stopped",
        };
        let fallback = self
            .fallback
            .map(|reason| format!("codex {} -> ", reason.name()))
            .unwrap_or_default();
        let mut summary = format!(
            "live implementation  {fallback}{}  {state}",
            self.tool.name()
        );
        for (index, result) in self.evidence.iter().enumerate() {
            let outcome = result
                .exit
                .map(|code| format!("exit {code}"))
                .unwrap_or_else(|| "no exit code".into());
            summary.push_str(&format!("  check {} {outcome}", index + 1));
        }
        summary
    }
}

#[derive(Default, PartialEq, Eq)]
pub struct History {
    pub current: Option<Change>,
    pub patch: String,
    pub contributors: BTreeSet<Tool>,
    tip: String,
}

impl History {
    pub fn independent(&self, profile: Profile, reviewer: Tool) -> bool {
        match profile {
            Profile::Enterprise => {
                matches!(reviewer, Tool::Codex | Tool::ClaudeCode)
                    && !self.contributors.contains(&reviewer)
            }
            Profile::Experiment => {
                reviewer == Tool::OpenCode
                    && self.contributors.iter().all(|tool| *tool == Tool::OpenCode)
            }
        }
    }
}

pub(super) fn exists(db: &Connection, id: Uuid) -> Result<bool> {
    if !has_table(db, "live_changes")? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_changes WHERE run_id=?)",
        [id.to_string()],
        |row| row.get(0),
    )
    .context("Cannot check implementation history.")
}

fn fingerprint(
    previous: &str,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
    number: i64,
    approval: (&str, &str),
    body: &str,
) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        previous,
        profile.name(),
        plan.id.to_string(),
        number,
        approval,
        &plan.target.path,
        &plan.target.repository,
        &plan.target.base,
        &tree.path,
        &tree.git_dir,
        body,
    ))?;
    Ok(digest(&bytes))
}

pub(super) fn history(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
) -> Result<History> {
    let mut history = History::default();
    if !has_table(db, "live_changes")? {
        return Ok(history);
    }
    let mut query = db.prepare(
        "SELECT c.revision,c.body,c.sha256,p.profile,p.digest,p.decided_at,p.state,p.plan
        FROM live_changes c LEFT JOIN plans p USING(run_id,revision)
        WHERE c.run_id=? ORDER BY c.revision",
    )?;
    let mut rows = query.query([plan.id.to_string()])?;
    while let Some(row) = rows.next()? {
        let number: i64 = row.get(0)?;
        let body: String = row.get(1)?;
        let sha: String = row.get(2)?;
        let plan_digest: String = row.get(4)?;
        let approved: String = row.get(5)?;
        ensure!(
            number <= plan.revision
                && row.get::<_, String>(3)? == profile.name()
                && row.get::<_, String>(6)? == "approved"
                && digest(&row.get::<_, Vec<u8>>(7)?) == plan_digest
                && sha
                    == fingerprint(
                        &history.tip,
                        profile,
                        plan,
                        tree,
                        number,
                        (&plan_digest, &approved),
                        &body
                    )?,
            "Live change history no longer matches the approved workflow."
        );
        let change: Change =
            serde_json::from_str(&body).context("Invalid saved implementation.")?;
        history.tip = sha;
        // An interrupted attempt inherits the previous cumulative patch.
        // Only a tool that changed it contributed to the result.
        if change.patch != history.patch {
            history.contributors.insert(change.tool);
            history.patch.clone_from(&change.patch);
        }
        if number == plan.revision {
            history.current = Some(change);
        }
    }
    Ok(history)
}

pub(super) fn requested(
    db: &Connection,
    profile: Profile,
    plan: &Plan,
    tree: &Prepared,
) -> Result<(String, String, String)> {
    revision::confirm_plan(db, profile, plan)?;
    revision::confirm_tree(db, profile, plan, tree)?;
    let history = history(db, profile, plan, tree)?;
    let change = history.current.context("Missing reviewed change.")?;
    let Stage::RevisionRequested(feedback) = change.stage else {
        anyhow::bail!("A live revision request is required.")
    };
    let review = change.review.context("Missing independent review.")?;
    let details = format!(
        "Current staged diff:\n{}\nIndependent review by {}:\n{}\nChecks:\n{}",
        change.patch,
        review.tool.name(),
        review.findings,
        serde_json::to_string(&change.evidence)?
    );
    Ok((feedback, history.tip, details))
}

impl Store {
    pub fn saved_patch(&self, plan: &Plan, tree: &Prepared) -> Result<String> {
        let snapshot = self.db.unchecked_transaction()?;
        Ok(history(&snapshot, self.profile, plan, tree)?.patch)
    }
    pub fn has_live(&self, id: Uuid) -> Result<bool> {
        exists(&self.db, id)
    }

    pub fn live(&self, plan: &Plan, tree: &Prepared) -> Result<History> {
        let db = self.db.unchecked_transaction()?;
        revision::confirm_plan(&db, self.profile, plan)?;
        revision::confirm_tree(&db, self.profile, plan, tree)?;
        history(&db, self.profile, plan, tree)
    }

    pub fn advance(
        &mut self,
        plan: &Plan,
        tree: &Prepared,
        before: &History,
        next: &Change,
    ) -> Result<History> {
        plan.verify_saved_approval()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("../schema.sql"))?;
        revision::confirm_plan(&tx, self.profile, plan)?;
        revision::confirm_tree(&tx, self.profile, plan, tree)?;
        ensure!(
            !super::simulation::exists(&tx, plan.id)?,
            "Start a separate workflow for a live implementation."
        );
        ensure!(
            history(&tx, self.profile, plan, tree)? == *before,
            "The workflow advanced in another terminal. Check status."
        );
        let body = serde_json::to_string(next)?;
        let previous = tx.query_row("SELECT COALESCE((SELECT sha256 FROM live_changes WHERE run_id=? AND revision<? ORDER BY revision DESC LIMIT 1),'')", params![plan.id.to_string(),plan.revision], |r|r.get::<_,String>(0))?;
        let sha = fingerprint(
            &previous,
            self.profile,
            plan,
            tree,
            plan.revision,
            (
                plan.digest(),
                plan.decided_at.as_deref().context("Missing approval.")?,
            ),
            &body,
        )?;
        let count=tx.execute("INSERT INTO live_changes (run_id,revision,body,sha256) VALUES(?,?,?,?)
            ON CONFLICT(run_id,revision) DO UPDATE SET body=excluded.body,sha256=excluded.sha256,updated_at=CURRENT_TIMESTAMP",params![plan.id.to_string(),plan.revision,body,sha])?;
        ensure!(count == 1, "Could not save the live change.");
        let after = history(&tx, self.profile, plan, tree)?;
        ensure!(
            after.current.as_ref() == Some(next),
            "Could not confirm the saved change."
        );
        tx.commit()?;
        Ok(after)
    }
}

pub(super) fn append_status(
    db: &Connection,
    id: Uuid,
    revision: i64,
    line: &mut String,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    if let Some(body) = db
        .query_row(
            "SELECT body FROM live_changes WHERE run_id=? AND revision=?",
            params![id.to_string(), revision],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        let change: Change =
            serde_json::from_str(&body).context("Invalid saved implementation.")?;
        line.push_str("  ");
        line.push_str(&change.summary());
    }
    Ok(())
}
