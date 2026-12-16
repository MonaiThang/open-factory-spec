//! Build one local branch from the exact reviewed index. No network or checkout switch.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::checkout::{self, git};
use crate::settings::Settings;
use crate::store::{
    self, Plan, Store,
    live::{Change, History, Stage},
};
use crate::{live, prompt, worktree};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    ticket: String,
    branch: String,
    base: String,
    title: String,
    body: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    proposal: Proposal,
    commit: String,
}

fn private_terminal() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Delivery requires a private terminal."
    );
    Ok(())
}

fn verified(history: &History, profile: crate::settings::Profile) -> Result<&Change> {
    let change = history.current.as_ref().context("No reviewed change.")?;
    let review = change
        .review
        .as_ref()
        .context("Independent review is required.")?;
    ensure!(
        change.passed() && history.independent(profile, review.tool),
        "Check approval and review evidence."
    );
    Ok(change)
}

impl Proposal {
    fn validate(&self, path: &Path, plan: &Plan) -> Result<()> {
        let valid_ticket = self.ticket.split_once('-').is_some_and(|(key, num)| {
            key.starts_with(|c: char| c.is_ascii_uppercase())
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && !num.is_empty()
                && num.bytes().all(|b| b.is_ascii_digit())
        });
        ensure!(
            valid_ticket
                && self
                    .title
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .any(|word| word == self.ticket)
                && !self.title.contains(['\r', '\n'])
                && self.title.trim() == self.title
                && !self.body.trim().is_empty(),
            "Use a one-line title containing the ticket ID and a complete draft body."
        );
        store::display_text(self.title.as_bytes())?;
        store::display_text(self.body.as_bytes())?;
        ensure!(
            self.branch.starts_with("issue/") && self.branch != self.base,
            "Use a new issue/ branch distinct from the target."
        );
        for name in [&self.branch, &self.base] {
            ensure!(
                !name.starts_with('-')
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
                    && git(path, &["check-ref-format", "--branch", name])? == *name,
                "Invalid branch name."
            );
        }
        ensure!(
            git(
                path,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{}^{{commit}}", self.base)
                ]
            )? == plan.target.base,
            "The local target branch must point to the approved base."
        );
        ensure!(
            checkout::branch_available(path, &self.branch)?,
            "The delivery branch already exists."
        );
        Ok(())
    }

    fn text(&self) -> String {
        format!(
            "Draft pull request\n{} -> {}\n{}\n\n{}",
            self.branch, self.base, self.title, self.body
        )
    }
}

fn identity(path: &Path) -> Result<(String, String)> {
    let read = |key| -> Result<String> {
        let raw =
            git(path, &["var", key]).context("Check your Git author and committer identity.")?;
        Ok(raw
            .rsplitn(3, ' ')
            .nth(2)
            .context("Invalid Git identity.")?
            .to_owned())
    };
    Ok((read("GIT_AUTHOR_IDENT")?, read("GIT_COMMITTER_IDENT")?))
}

fn commit_identity(path: &Path, commit: &str) -> Result<(String, String)> {
    let names = git(
        path,
        &[
            "-c",
            "i18n.logOutputEncoding=UTF-8",
            "show",
            "-s",
            "--no-show-signature",
            "--no-notes",
            "--format=%an <%ae>%x00%cn <%ce>",
            commit,
        ],
    )?;
    let (author, committer) = names.split_once('\0').context("Missing commit identity.")?;
    Ok((author.to_owned(), committer.to_owned()))
}

pub fn deliver(settings: &Settings, store: &mut Store, plan: &Plan, file: &Path) -> Result<String> {
    private_terminal()?;
    let (tree, before) = worktree::live_checkout(settings, store, plan)?;
    let mut change = verified(&before, settings.profile)?.clone();
    let pending = match &change.stage {
        Stage::Approved => None,
        Stage::Delivering(draft) => Some(draft.clone()),
        _ => anyhow::bail!("A fresh final approval is required before delivery."),
    };
    let text = store::display_text(&store::read_document(file)?)?;
    let proposal: Proposal =
        serde_yaml_ng::from_str(&text).context("Check the private delivery proposal.")?;
    let path = &tree.path;
    if let Some(draft) = &pending {
        ensure!(
            draft.proposal == proposal,
            "Use the exact approved proposal to resume delivery."
        );
        let branch = format!("refs/heads/{}", proposal.branch);
        if git(path, &["rev-parse", "--verify", &branch])
            .as_ref()
            .is_ok_and(|oid| oid == &draft.commit)
        {
            change.stage = Stage::Delivered(draft.clone());
            store.advance(plan, &tree, &before, &change)?;
            return Ok("Confirmed the existing local delivery. Use handoff.".into());
        }
    }
    proposal.validate(path, plan)?;
    // Retrying a locked branch uses the existing commit, even if the owner
    // has since selected a different identity for new commits.
    let identities = match &pending {
        Some(draft) => commit_identity(path, &draft.commit)?,
        None => identity(path)?,
    };
    let snapshot = checkout::patch::ApprovedTree::capture(
        path,
        &settings.state.join(settings.profile.name()),
        &plan.target.base,
        &change.patch,
    )?;
    let index = snapshot.id();
    {
        let mut output = io::stdout().lock();
        writeln!(
            output,
            "Repository {:?} at {}\nAuthor {:?}\nCommitter {:?}\n{}\n{}\n{}\nLocal commit only. No push or remote PR.",
            plan.target.repository,
            plan.target.base,
            identities.0,
            identities.1,
            change.patch,
            change.summary(),
            proposal.text()
        )?;
        let response = prompt(
            &mut io::stdin().lock(),
            &mut output,
            "Press Enter to cancel or type commit > ",
        )?;
        ensure!(response == "commit", "Delivery cancelled.");
    }
    live::unchanged(settings, store, plan, &tree, &before)?;
    proposal.validate(path, plan)?;
    ensure!(
        (pending.is_some() || identity(path)? == identities)
            && git(path, &["write-tree"])? == index,
        "Git identity or staged files changed."
    );
    let commit = match pending {
        Some(draft) => draft.commit,
        None => checkout::create_commit(path, index, &plan.target.base, &proposal.title)?,
    };
    ensure!(
        commit_identity(path, &commit)? == identities,
        "The commit author or committer differs from the approved identity."
    );
    ensure!(
        git(path, &["show", "-s", "--format=%T %P", &commit])?
            == format!("{} {}", index, plan.target.base),
        "The created commit differs from the approved tree."
    );
    let draft = Draft { proposal, commit };
    change.stage = Stage::Delivering(draft.clone());
    let active = store.advance(plan, &tree, &before, &change)?;
    live::unchanged(settings, store, plan, &tree, &active)?;
    checkout::create_branch(path, &draft.proposal.branch, &draft.commit)?;
    change.stage = Stage::Delivered(draft);
    store.advance(plan, &tree, &active, &change)?;
    Ok(format!(
        "{}  Local commit and draft PR prepared. Use handoff in a private terminal.",
        plan.id
    ))
}

pub fn handoff(settings: &Settings, store: &Store, plan: &Plan) -> Result<()> {
    private_terminal()?;
    plan.verify_saved_approval()?;
    let current = settings.source_base_matches(&plan.target)?;
    let initial = worktree::destination(plan.id, &plan.target)?;
    let store::WorktreeState::Ready(tree) = store.worktree(plan, &initial)? else {
        anyhow::bail!("Missing delivery registration.")
    };
    let history = store.live(plan, &tree)?;
    let change = verified(&history, settings.profile)?;
    let draft = match &change.stage {
        Stage::Delivered(value) | Stage::Delivering(value) => value,
        _ => anyhow::bail!("No delivery is saved."),
    };
    let branch = format!("refs/heads/{}", draft.proposal.branch);
    let state = if git(
        Path::new(&plan.target.path),
        &["rev-parse", "--verify", &branch],
    )
    .ok()
    .as_deref()
        == Some(&draft.commit)
    {
        "Local branch matches the saved commit."
    } else {
        "Local branch missing or changed. Inspect before publishing."
    };
    if !current {
        crate::show_status(&["Historical handoff. The source revision changed.".into()])?;
    }
    crate::show_status(&[format!(
        "Repository {:?}\nBase {}\nCommit {}\n{}\n{}\n{}\nNothing was pushed.",
        plan.target.repository,
        plan.target.base,
        draft.commit,
        state,
        change.summary(),
        draft.proposal.text()
    )])
}
