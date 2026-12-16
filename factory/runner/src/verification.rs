use std::io::{self, IsTerminal, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::checks::{self, Check};
use crate::settings::Settings;
use crate::store::{self, Plan, Store, live::Stage};
use crate::{checkout, live, prompt, worktree};

fn required(path: &Path, custom: Option<&Path>) -> Result<Vec<Check>> {
    let checks: Vec<Check> = match custom {
        Some(path) => {
            let data = store::display_text(&store::read_document(path)?)?;
            serde_yaml_ng::from_str(&data)
                .context("Supply a private YAML list of checks with kind and argv.")?
        }
        None => checks::discover(path)?,
    };
    ensure!(
        !checks.is_empty(),
        "No checks discovered. Supply the agreed commands using --checks."
    );
    for check in &checks {
        ensure!(
            !check.kind.trim().is_empty()
                && check.argv.first().is_some_and(|s| !s.trim().is_empty())
                && check.argv.iter().all(|arg| !arg.contains('\0')),
            "Each check needs a name and a command."
        );
    }
    Ok(checks)
}

pub fn run(
    settings: &Settings,
    store: &mut Store,
    plan: &Plan,
    custom: Option<&Path>,
) -> Result<String> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Verification requires a private terminal."
    );
    let (tree, before) = worktree::live_checkout(settings, store, plan)?;
    let mut change = before.current.clone().context("Run implement first.")?;
    ensure!(
        change.stage == Stage::Implemented,
        "Verification requires a staged result with no previous check attempt."
    );
    let commands = required(&tree.path, custom)?;
    {
        let mut out = io::stdout().lock();
        writeln!(
            out,
            "Repository {:?} at {}\nApproved plan\n{}\nStaged change\n{}\nRequired checks",
            plan.target.repository,
            plan.target.base,
            plan.text()?,
            change.patch
        )?;
        for check in &commands {
            writeln!(out, "{:?}  {:?}", check.kind, check.argv)?;
        }
        let reply = prompt(
            &mut io::stdin().lock(),
            &mut out,
            "Each check can run repository code with this account's permissions and network access.\nConfirm the complete agreed checks. Type run or press Enter to cancel > ",
        )?;
        ensure!(reply == "run", "No checks authorised.");
    }
    live::unchanged(settings, store, plan, &tree, &before)?;
    let state = settings.state.join(settings.profile.name());
    let snapshot = checkout::patch::ApprovedTree::capture(
        &tree.path,
        &state,
        &plan.target.base,
        &change.patch,
    )?;
    change.stage = Stage::Verifying(commands.clone());
    let active = store.advance(plan, &tree, &before, &change)?;
    for check in &commands {
        let dir = tempfile::tempdir_in(&state).context("Cannot prepare a check directory.")?;
        snapshot.export(&tree.path, dir.path())?;
        live::unchanged(settings, store, plan, &tree, &active)?;
        change.evidence.push(checks::run(dir.path(), check)?);
    }
    live::unchanged(settings, store, plan, &tree, &active)?;
    change.stage = Stage::Verified;
    store.advance(plan, &tree, &active, &change)?;
    let summary = format!(
        "{}  revision {}  {}",
        plan.id,
        plan.revision,
        change.summary()
    );
    ensure!(change.passed(), "{summary}");
    Ok(summary)
}
