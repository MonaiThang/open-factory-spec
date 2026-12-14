//! One detached checkout per approved workflow. Only prepare may create it.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::checkout::{self, git};
use crate::private;
use crate::settings::Settings;
use crate::store::{Plan, Store, WorktreeState};

fn destination(plan: &Plan) -> Result<PathBuf> {
    let source = Path::new(&plan.target.path);
    Ok(source
        .parent()
        .context("Checkout has no parent directory.")?
        .join(".worktrees")
        .join(plan.id.to_string())
        .join(
            source
                .file_name()
                .context("Checkout has no directory name.")?,
        ))
}

fn git_directory(root: &Path, option: &str) -> Result<PathBuf> {
    let path = git(root, &["rev-parse", option])?;
    dunce::canonicalize(root.join(path)).context("Cannot resolve the Git directory.")
}

fn verify(plan: &Plan, path: &Path) -> Result<String> {
    private::check_worktree_parent(path.parent().unwrap())?;
    let marker = path.join(".git");
    ensure!(
        dunce::canonicalize(path).ok().as_deref() == Some(path)
            && marker.symlink_metadata().is_ok_and(|m| m.is_file()),
        "The linked worktree is missing or redirected. Inspect it before continuing."
    );
    // A clone can share the origin and commit. Require the same Git common
    // directory and a registration pointing back to this exact checkout.
    let source = Path::new(&plan.target.path);
    let common = git_directory(source, "--git-common-dir")?;
    let admin = git_directory(path, "--absolute-git-dir")?;
    ensure!(
        git_directory(path, "--git-common-dir")? == common
            && admin.parent() == Some(common.join("worktrees").as_path()),
        "The worktree belongs to another Git repository."
    );
    let backlink =
        fs::read_to_string(admin.join("gitdir")).context("Missing worktree registration.")?;
    ensure!(
        dunce::canonicalize(admin.join(backlink.trim_end_matches(['\r', '\n']))).ok()
            == Some(marker),
        "The Git registration points to another worktree."
    );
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
    let target = checkout::inspect(path, &plan.target.repository)?;
    ensure!(
        target.base == plan.target.base
            && git(path, &["rev-parse", "--symbolic-full-name", "HEAD"])? == "HEAD",
        "The worktree must be detached at the approved base commit."
    );
    checkout::check_clean(path)?;
    admin
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Git directory must be UTF-8."))
}

fn verify_ready(plan: &Plan, path: &Path, saved: &str) -> Result<()> {
    ensure!(
        verify(plan, path)? == saved,
        "The worktree registration changed."
    );
    Ok(())
}

pub fn prepare(settings: &Settings, store: &mut Store, plan: &Plan) -> Result<()> {
    plan.verify_approval(settings)?;
    let path = destination(plan)?;
    let parent = path.parent().unwrap();
    let name = path.to_str().context("Worktree path must be UTF-8.")?;
    match store.worktree(plan, name)? {
        WorktreeState::Unprepared => {
            private::check_worktree_slot(parent)?;
            store.reserve_worktree(plan, name)?;
        }
        WorktreeState::Preparing => {}
        WorktreeState::Ready(saved) => return verify_ready(plan, &path, &saved),
    }

    // Do not hold a database write transaction while Git populates the tree.
    // A concurrent prepare may have finished before we acquired this lock.
    let lock = private::lock_worktree_parent(parent)?;
    match store.worktree(plan, name)? {
        WorktreeState::Ready(saved) => return verify_ready(plan, &path, &saved),
        WorktreeState::Unprepared => anyhow::bail!("Missing worktree reservation."),
        WorktreeState::Preparing => {}
    }
    match path.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            checkout::add_worktree(&plan.target, &path, &lock)?;
        }
        Err(_) => anyhow::bail!("Cannot inspect the worktree destination."),
        // After an interruption, validate the existing checkout without writing to it.
        Ok(_) => {}
    }
    let admin = verify(plan, &path)?;
    settings.verify_target(&plan.target)?;
    store.finish_worktree(plan, name, &admin)
}

#[derive(PartialEq, Eq)]
pub struct Prepared {
    pub path: PathBuf,
    pub git_dir: String,
}

pub enum Checkpoint {
    Paused(&'static str),
    Ready(Prepared),
}

pub fn checkpoint(settings: &Settings, store: &Store, plan: &Plan) -> Result<Checkpoint> {
    plan.verify_approval(settings)?;
    let path = destination(plan)?;
    match store.worktree(plan, path.to_str().context("Worktree path must be UTF-8.")?)? {
        WorktreeState::Unprepared => Ok(Checkpoint::Paused(
            "Paused before worktree preparation. Run prepare with this run ID.",
        )),
        WorktreeState::Preparing => Ok(Checkpoint::Paused(
            "Worktree preparation is incomplete. Run prepare to check the existing checkout.",
        )),
        WorktreeState::Ready(git_dir) => {
            verify_ready(plan, &path, &git_dir)?;
            Ok(Checkpoint::Ready(Prepared { path, git_dir }))
        }
    }
}
