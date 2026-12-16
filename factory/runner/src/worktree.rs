//! One detached checkout per workflow, created at live intake or after manual approval.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::checkout::{self, Target, git};
use crate::private;
use crate::settings::{BASE_CHANGED, Settings};
use crate::store::{Plan, Store, WorktreeState};

pub fn destination(id: Uuid, target: &Target) -> Result<PathBuf> {
    let source = Path::new(&target.path);
    Ok(source
        .parent()
        .context("Checkout has no parent directory.")?
        .join(".worktrees")
        .join(id.to_string())
        .join(
            source
                .file_name()
                .context("Checkout has no directory name.")?,
        ))
}

fn retry_destination(initial: &Path, id: Uuid) -> PathBuf {
    initial.with_file_name(format!("retry-{id}"))
}

fn retry_id(path: &Path) -> Option<Uuid> {
    Uuid::parse_str(path.file_name()?.to_str()?.strip_prefix("retry-")?).ok()
}

// Reconstruct both permitted forms. Never use an arbitrary stored path as
// the destination of a Git command, even if it resolves inside this run.
pub fn saved_destination(initial: &Path, saved: &str) -> Result<PathBuf> {
    if initial.to_str() == Some(saved) {
        return Ok(initial.to_owned());
    }
    let retry = retry_id(Path::new(saved))
        .map(|id| retry_destination(initial, id))
        .filter(|path| path.to_str() == Some(saved));
    retry.context("The worktree path differs from the approved run.")
}

fn git_directory(root: &Path, option: &str) -> Result<PathBuf> {
    let path = git(root, &["rev-parse", option])?;
    dunce::canonicalize(root.join(path)).context("Cannot resolve the Git directory.")
}

fn checked_marker(path: &Path) -> Result<PathBuf> {
    private::check_worktree_parent(path.parent().unwrap())?;
    let marker = path.join(".git");
    ensure!(
        dunce::canonicalize(path).ok().as_deref() == Some(path)
            && marker.symlink_metadata().is_ok_and(|m| m.is_file()),
        "The linked worktree is missing or redirected. Inspect it before continuing."
    );
    Ok(marker)
}

fn check_registration(common: &Path, admin: &Path, marker: &Path) -> Result<()> {
    ensure!(
        admin.parent() == Some(common.join("worktrees").as_path()),
        "The worktree belongs to another Git repository."
    );
    let backlink =
        fs::read_to_string(admin.join("gitdir")).context("Missing worktree registration.")?;
    ensure!(
        dunce::canonicalize(admin.join(backlink.trim_end_matches(['\r', '\n'])))
            .ok()
            .as_deref()
            == Some(marker),
        "The Git registration points to another worktree."
    );
    Ok(())
}

// Git writes the registration and its initialisation lock before HEAD or
// the index necessarily exist. In that window rev-parse may not work yet.
fn interrupted_checkout(plan: &Plan, path: &Path) -> Result<bool> {
    let marker = checked_marker(path)?;
    let pointer = fs::read_to_string(&marker).context("Cannot read the worktree registration.")?;
    let git_dir = pointer
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("gitdir: ")
        .context("Invalid worktree registration.")?;
    let admin =
        dunce::canonicalize(path.join(git_dir)).context("Cannot resolve the Git directory.")?;
    let common = git_directory(Path::new(&plan.target.path), "--git-common-dir")?;
    check_registration(&common, &admin, &marker)?;
    let lock = admin.join("locked");
    if !lock.symlink_metadata().is_ok_and(|m| m.is_file())
        || !matches!(admin.join("index").symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
        || fs::read(&lock).context("Cannot inspect the worktree lock.")? != b"initializing\n"
    {
        return Ok(false);
    }
    let link =
        fs::read_to_string(admin.join("commondir")).context("Missing Git common directory.")?;
    ensure!(
        dunce::canonicalize(admin.join(link.trim_end_matches(['\r', '\n']))).ok() == Some(common),
        "The interrupted worktree belongs to another Git repository."
    );
    let head = admin.join("HEAD");
    match head.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(true),
        Ok(info) if info.is_file() => Ok(fs::read_to_string(head)
            .context("Cannot check the interrupted worktree commit.")?
            .trim_end_matches(['\r', '\n'])
            == plan.target.base),
        _ => Ok(false),
    }
}

fn verify(target: &Target, path: &Path) -> Result<String> {
    let marker = checked_marker(path)?;
    // A clone can share the origin and commit. Require the same Git common
    // directory and a registration pointing back to this exact checkout.
    let source = Path::new(&target.path);
    let common = git_directory(source, "--git-common-dir")?;
    let admin = git_directory(path, "--absolute-git-dir")?;
    ensure!(
        git_directory(path, "--git-common-dir")? == common,
        "The worktree belongs to another Git repository."
    );
    check_registration(&common, &admin, &marker)?;
    for lock in ["locked", "index.lock"] {
        ensure!(
            !admin
                .join(lock)
                .try_exists()
                .context("Cannot inspect worktree locks.")?,
            "The worktree is locked or still being prepared."
        );
    }
    // Git can report a clean empty commit even if checkout lost its index.
    ensure!(
        admin
            .join("index")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file()),
        "The worktree index is missing or redirected. Inspect it before continuing."
    );
    let linked = checkout::inspect(path, &target.repository)?;
    ensure!(
        linked.base == target.base
            && git(path, &["rev-parse", "--symbolic-full-name", "HEAD"])? == "HEAD",
        "The worktree must be detached at the approved base commit."
    );
    admin
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Git directory must be UTF-8."))
}

pub fn verify_ready(target: &Target, saved: Prepared) -> Result<Prepared> {
    verify_registration(target, &saved)?;
    checkout::check_clean(&saved.path)?;
    Ok(saved)
}

fn verify_registration(target: &Target, saved: &Prepared) -> Result<()> {
    ensure!(
        verify(target, &saved.path)? == saved.git_dir,
        "The worktree registration changed."
    );
    Ok(())
}

pub fn verify_patch(target: &Target, tree: &Prepared, expected: &str) -> Result<()> {
    verify_registration(target, tree)?;
    if expected.is_empty() {
        return checkout::check_clean(&tree.path);
    }
    ensure!(
        checkout::patch::snapshot(&tree.path)? == expected,
        "The worktree differs from the recorded change. Inspect it privately."
    );
    Ok(())
}

pub fn live_checkout(
    settings: &Settings,
    store: &Store,
    plan: &Plan,
) -> Result<(Prepared, crate::store::live::History)> {
    plan.verify_saved_approval()?;
    settings.verify_target(&plan.target)?;
    saved_live_checkout(store, plan)
}

pub fn live_checkpoint(
    settings: &Settings,
    store: &Store,
    plan: &Plan,
) -> Result<(Prepared, crate::store::live::History, bool)> {
    plan.verify_saved_approval()?;
    let source_current = settings.source_base_matches(&plan.target)?;
    let (tree, history) = saved_live_checkout(store, plan)?;
    Ok((tree, history, source_current))
}

fn saved_live_checkout(
    store: &Store,
    plan: &Plan,
) -> Result<(Prepared, crate::store::live::History)> {
    let WorktreeState::Ready(tree) = store.worktree(plan, &destination(plan.id, &plan.target)?)?
    else {
        anyhow::bail!("Run prepare before implementation.");
    };
    let history = store.live(plan, &tree)?;
    verify_patch(&plan.target, &tree, &history.patch)?;
    Ok((tree, history))
}

// A fresh planning attempt has no approved plan. Never adopt or replace
// another attempt's checkout, even if its source and commit are identical.
pub fn for_planning(id: Uuid, target: &Target) -> Result<Prepared> {
    let mut path = destination(id, target)?;
    let parent = path.parent().unwrap();
    private::check_worktree_slot(parent)?;
    let lock = private::lock_worktree_parent(parent)?;
    if path.is_file() && private::is_worktree_lock(&path, &lock)? {
        path = retry_destination(&path, Uuid::new_v4());
    }
    private::check_worktree_slot(&path)?;
    checkout::add_worktree(target, &path, &lock)?;
    let git_dir = verify(target, &path)?;
    checkout::check_clean(&path)?;
    Ok(Prepared { path, git_dir })
}

pub fn verify_saved(store: &Store, plan: &Plan, tree: Prepared) -> Result<Prepared> {
    verify_patch(&plan.target, &tree, &store.saved_patch(plan, &tree)?)?;
    Ok(tree)
}

pub fn verify_before_approval(store: &Store, plan: &Plan) -> Result<()> {
    // A manual replacement may inherit an unfinished reservation. No worker
    // has seen that checkout yet. Only prepare may complete it after approval.
    if let WorktreeState::Ready(tree) =
        store.worktree(plan, &destination(plan.id, &plan.target)?)?
    {
        verify_saved(store, plan, tree)?;
    }
    Ok(())
}

pub fn for_revision(settings: &Settings, store: &mut Store, plan: &Plan) -> Result<Prepared> {
    if plan.state == "approved" {
        let WorktreeState::Ready(saved) =
            store.worktree(plan, &destination(plan.id, &plan.target)?)?
        else {
            anyhow::bail!("A reviewed change requires its original checkout.");
        };
        return verify_saved(store, plan, saved);
    }
    ensure!(
        plan.workflow && plan.state == "revision_requested",
        "An open revision request is required."
    );
    prepare_checkout(settings, store, plan)
}

pub fn prepare(settings: &Settings, store: &mut Store, plan: &Plan) -> Result<Prepared> {
    plan.verify_saved_approval()?;
    prepare_checkout(settings, store, plan)
}

fn prepare_checkout(settings: &Settings, store: &mut Store, plan: &Plan) -> Result<Prepared> {
    settings.verify_target(&plan.target)?;
    let initial = destination(plan.id, &plan.target)?;
    let parent = initial.parent().unwrap();
    match store.worktree(plan, &initial)? {
        WorktreeState::Unprepared => {
            private::check_worktree_slot(parent)?;
            store.reserve_worktree(plan, &initial)?;
        }
        WorktreeState::Preparing(_) => {}
        WorktreeState::Ready(saved) => return verify_saved(store, plan, saved),
    }

    // Do not hold a database write transaction while Git populates the tree.
    // A concurrent prepare may have finished before we acquired this lock.
    let lock = private::lock_worktree_parent(parent)?;
    let mut path = match store.worktree(plan, &initial)? {
        WorktreeState::Ready(saved) => return verify_saved(store, plan, saved),
        WorktreeState::Unprepared => anyhow::bail!("Missing worktree reservation."),
        WorktreeState::Preparing(path) => path,
    };
    let needs_checkout = match path.symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => true,
        Err(_) => anyhow::bail!("Cannot inspect the worktree destination."),
        // Older runs may already have reserved the path occupied by our lock.
        // Keep holding that lock while moving just the unfinished reservation.
        Ok(info)
            if (info.is_file() && private::is_worktree_lock(&path, &lock)?)
                || interrupted_checkout(plan, &path)? =>
        {
            let next = retry_destination(&initial, Uuid::new_v4());
            private::check_worktree_slot(&next)?;
            store.retry_worktree(plan, &path, &next)?;
            path = next;
            true
        }
        // Git may have finished just before the readiness write was interrupted.
        Ok(_) => false,
    };
    if needs_checkout {
        checkout::add_worktree(&plan.target, &path, &lock)?;
    }
    let git_dir = verify(&plan.target, &path)?;
    checkout::check_clean(&path)?;
    settings.verify_target(&plan.target)?;
    store.finish_worktree(plan, &path, &git_dir)?;
    Ok(Prepared { path, git_dir })
}

#[derive(PartialEq, Eq)]
pub struct Prepared {
    pub path: PathBuf,
    pub git_dir: String,
}

impl Prepared {
    pub fn lock(&self) -> Result<fs::File> {
        let parent = self.path.parent().context("Missing worktree parent.")?;
        private::lock_worktree_parent(parent)
    }

    pub fn summary(&self, plan: &Plan) -> String {
        // Only the generated retry name is public. The source basename is private.
        if self.path.file_name() != Path::new(&plan.target.path).file_name()
            && let Some(id) = retry_id(&self.path)
        {
            return format!("isolated worktree ready in retry-{id}.");
        }
        "isolated worktree ready".to_owned()
    }
}

pub enum Checkpoint {
    Paused(&'static str),
    Ready(Prepared),
    Historical(Prepared),
}

impl Checkpoint {
    pub fn require_ready(self) -> Result<Prepared> {
        match self {
            Self::Ready(tree) => Ok(tree),
            Self::Paused(reason) => anyhow::bail!("{reason}"),
            Self::Historical(_) => anyhow::bail!(BASE_CHANGED),
        }
    }
}

pub fn checkpoint(settings: &Settings, store: &Store, plan: &Plan) -> Result<Checkpoint> {
    plan.verify_saved_approval()?;
    let current = settings.source_base_matches(&plan.target)?;
    let saved = store.worktree(plan, &destination(plan.id, &plan.target)?)?;
    if !current {
        let WorktreeState::Ready(tree) = saved else {
            anyhow::bail!(BASE_CHANGED);
        };
        return Ok(Checkpoint::Historical(verify_ready(&plan.target, tree)?));
    }
    match saved {
        WorktreeState::Unprepared => Ok(Checkpoint::Paused(
            "Paused before worktree preparation. Run prepare with this run ID.",
        )),
        WorktreeState::Preparing(_) => Ok(Checkpoint::Paused(
            "Worktree preparation is incomplete. Run prepare with this run ID to retry.",
        )),
        WorktreeState::Ready(tree) => Ok(Checkpoint::Ready(verify_ready(&plan.target, tree)?)),
    }
}
