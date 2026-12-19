//! Explicit worker commands dispatch live agents. Recovery never replays them.

mod change_review;
mod checkout;
mod checks;
mod dashboard;
mod delivery;
mod experiment;
mod failover;
mod independent;
mod issue;
mod live;
mod opencode;
mod planning;
mod private;
mod research;
mod settings;
mod simulation;
mod store;
mod verification;
mod worker;
mod worktree;

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use settings::Settings;
use store::{Decision, Plan, Store};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    version,
    about = "Draft and review factory plans and resume saved workflows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Assign tasks, review plans and start approved implementations in a local browser.
    Dashboard,
    /// Check the registered repositories and initialise private SQLite state.
    Init,
    /// Search internal sources with Rovo Dev. May consume credits.
    Research {
        #[arg(long)]
        question: PathBuf,
        #[arg(long)]
        jira: Option<String>,
    },
    /// Read private dated sources and findings in a terminal.
    Findings { id: Uuid },
    /// Approve a local commit on a new branch and prepare a private draft PR.
    Deliver {
        run_id: Uuid,
        #[arg(long)]
        proposal: PathBuf,
    },
    /// Reopen a local commit summary and private draft PR.
    Handoff { run_id: Uuid },
    /// Request a plan with the active profile's approved tools.
    Plan {
        checkout: PathBuf,
        /// Private request file outside Git. Review the plan in the dashboard or terminal.
        #[arg(long)]
        request: PathBuf,
        /// Include the cited findings from an earlier enterprise search.
        #[arg(long)]
        research: Option<Uuid>,
    },
    /// Save the first plan for a registered checkout.
    Start {
        checkout: PathBuf,
        #[arg(long)]
        plan: PathBuf,
        /// Enable recovery with resume. Approval still stops before execution.
        #[arg(long)]
        workflow: bool,
    },
    /// List run states without displaying private plans or checkout paths.
    Status { run_id: Option<Uuid> },
    /// Review a pending plan or stop an outstanding revision request in a terminal.
    Review { run_id: Uuid },
    /// Review the staged change or reopen a saved real or simulated decision.
    ReviewChange {
        run_id: Uuid,
        /// Request independent review of a verified live change. May consume credits.
        #[arg(long, conflicts_with = "outcomes")]
        agent: bool,
        /// Rehearse reviewer outcomes in eligible route order.
        #[arg(long, value_delimiter = ',')]
        outcomes: Vec<failover::Outcome>,
    },
    /// Reopen a workflow's pending review or report its saved checkpoint.
    Resume { run_id: Uuid },
    /// Prepare or verify a detached worktree for an approved workflow.
    Prepare { run_id: Uuid },
    /// Request and stage a real patch for an approved workflow. May consume credits.
    Implement { run_id: Uuid },
    /// Review and run the required repository checks on a copy of the staged files.
    Verify {
        run_id: Uuid,
        /// Private YAML list of required check names and argument arrays.
        #[arg(long)]
        checks: Option<PathBuf>,
    },
    /// Check a simulated patch without applying it or calling an agent.
    Simulate {
        run_id: Uuid,
        /// Rehearse comma-separated implementation outcomes in route order.
        #[arg(long, value_delimiter = ',')]
        outcomes: Vec<failover::Outcome>,
    },
    /// Supply a replacement plan or ask a planner to revise it using saved feedback.
    Revise {
        run_id: Uuid,
        /// Private replacement plan file.
        #[arg(long, required_unless_present = "agent", conflicts_with = "agent")]
        plan: Option<PathBuf>,
        /// Send the current plan and feedback to the selected planner. May consume credits at work.
        #[arg(long)]
        agent: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Underlying errors can include YAML content, Git URLs or local paths.
            let _ = writeln!(io::stderr().lock(), "{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<()> {
    let settings = Settings::load()?;
    let confirmation = match command {
        Command::Dashboard => return dashboard::serve(settings),
        Command::Init => {
            let count = settings.verify_all()?;
            Store::open(&settings, true)?;
            format!(
                "{} ready. Verified {count} checkouts.",
                settings.profile.name()
            )
        }
        Command::Research { question, jira } => {
            research::run(&settings, &question, jira.as_deref())?
        }
        Command::Findings { id } => {
            ensure!(
                io::stdin().is_terminal() && io::stdout().is_terminal(),
                "Findings require a private terminal."
            );
            return show_status(&[research::read(&settings, id)?]);
        }
        Command::Plan {
            checkout,
            request,
            research,
        } => planning::run(&settings, &checkout, &request, research)?,
        Command::Start {
            checkout,
            plan,
            workflow,
        } => {
            let target = settings.target(&checkout)?;
            Store::open(&settings, false)?.start(&target, &plan, workflow)?
        }
        Command::Deliver { run_id, proposal } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            delivery::deliver(&settings, &mut store, &plan, &proposal)?
        }
        Command::Handoff { run_id } => {
            let store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            return delivery::handoff(&settings, &store, &plan);
        }
        Command::Status { run_id } => {
            let summaries = Store::open(&settings, false)?.status(run_id)?;
            return show_status(&summaries);
        }
        Command::Prepare { run_id } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            let tree = worktree::prepare(&settings, &mut store, &plan)?;
            format!(
                "{run_id}  revision {}  {}",
                plan.revision,
                tree.summary(&plan)
            )
        }
        Command::Verify { run_id, checks } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            verification::run(&settings, &mut store, &plan, checks.as_deref())?
        }
        Command::Implement { run_id } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            live::implement(&settings, &mut store, &plan)?
        }
        Command::Simulate { run_id, outcomes } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            let result = simulation::run(&settings, &mut store, &plan, &outcomes)?;
            let summary = format!("{run_id}  revision {}  {}", plan.revision, result.summary());
            ensure!(result.passed(), "{summary}");
            summary
        }
        Command::ReviewChange {
            run_id,
            outcomes,
            agent,
        } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            if store.has_live(run_id)? {
                ensure!(
                    outcomes.is_empty(),
                    "Rehearsal outcomes cannot be used with real changes."
                );
                return independent::run(&settings, &mut store, &plan, agent);
            }
            ensure!(
                !agent,
                "Implement and verify a real change before requesting live review."
            );
            return change_review::run(&settings, &mut store, &plan, &outcomes);
        }
        Command::Resume { run_id } => {
            let mut store = Store::open(&settings, false)?;
            if store.is_retired(run_id)? {
                return show_status(&store.status(Some(run_id))?);
            }
            let plan = store.latest(run_id)?;
            return resume(&settings, &mut store, plan);
        }
        Command::Review { run_id } => {
            let mut store = Store::open(&settings, false)?;
            let plan = store.latest(run_id)?;
            return review(&settings, &mut store, plan);
        }
        Command::Revise {
            run_id,
            agent: true,
            ..
        } => {
            let mut store = Store::open(&settings, false)?;
            let previous = store.latest(run_id)?;
            planning::revise(&settings, &mut store, &previous)?
        }
        Command::Revise { run_id, plan, .. } => {
            let plan = plan.context("Supply --plan or --agent.")?;
            let mut store = Store::open(&settings, false)?;
            let previous = store.latest(run_id)?;
            if previous.workflow && previous.state == "approved" {
                let tree = if store.has_live(run_id)? {
                    worktree::live_checkout(&settings, &store, &previous)?.0
                } else {
                    simulation::prepared(&settings, &store, &previous)?
                };
                store.revise_change(&previous, &tree, &plan)?
            } else {
                ensure!(
                    previous.state == "revision_requested",
                    "A new plan requires a revision request."
                );
                settings.verify_target(&previous.target)?;
                store.revise(&previous, &plan)?
            }
        }
    };
    confirm(&confirmation);
    Ok(())
}

fn resume(settings: &Settings, store: &mut Store, plan: Plan) -> Result<()> {
    ensure!(
        plan.workflow,
        "This run is for plan review only. Use review or start a new run with --workflow."
    );
    let checkpoint = match plan.state.as_str() {
        "pending" | "revision_requested" => return review(settings, store, plan),
        "approved" if store.has_live(plan.id)? => {
            let (_, history, source_current) = worktree::live_checkpoint(settings, store, &plan)?;
            let summary = match history.current {
                Some(change) => change.summary(),
                None if source_current => "Ready for implementation.".into(),
                None => "This revision has no live implementation.".into(),
            };
            if source_current {
                summary
            } else {
                format!("{}\n{summary}", independent::HISTORY_NOTICE)
            }
        }
        "approved" => match worktree::checkpoint(settings, store, &plan)? {
            worktree::Checkpoint::Paused(reason) => reason.to_owned(),
            worktree::Checkpoint::Historical(tree) => {
                let report = store.recorded_decision(&plan, &tree)?;
                format!("{}\n{}", change_review::HISTORY_NOTICE, report.summary())
            }
            worktree::Checkpoint::Ready(tree) => match store.simulation(&plan, &tree)? {
                Some(result) => result.summary(),
                None if store.has_simulation(plan.id)? => format!(
                    "Isolated worktree ready. Run simulate {} to rehearse this revision. Live changes require a separate workflow.",
                    plan.id
                ),
                None => format!(
                    "Isolated worktree ready. Run implement {} for a live change. Use a separate workflow for rehearsal.",
                    plan.id
                ),
            },
        },
        "stopped" => "This workflow is closed.".to_owned(),
        _ => anyhow::bail!("Unknown workflow state."),
    };
    show_status(&[
        store.summary(plan.id, plan.revision, &plan.state, plan.workflow),
        checkpoint,
    ])
}

// The write has already committed. Only repeat the non-private summary on stderr.
fn confirm(summary: &str) {
    let mut output = io::stdout().lock();
    if writeln!(output, "{summary}")
        .and_then(|()| output.flush())
        .is_err()
    {
        let _ = writeln!(
            io::stderr().lock(),
            "Changes saved. Could not write to stdout. Check status before retrying.\n{summary}"
        );
    }
}

fn show_status(summaries: &[String]) -> Result<()> {
    let mut output = io::stdout().lock();
    let result = summaries
        .iter()
        .try_for_each(|line| writeln!(output, "{line}"))
        .and_then(|()| output.flush());
    match result {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("Cannot display run status."),
    }
}

fn prompt(input: &mut impl BufRead, output: &mut impl Write, message: &str) -> Result<String> {
    write!(output, "{message}")
        .and_then(|()| output.flush())
        .context("Cannot display the review prompt.")?;
    let mut response = String::new();
    let count = input
        .read_line(&mut response)
        .context("Cannot read the decision.")?;
    ensure!(
        count != 0 && response.ends_with('\n'),
        "No decision recorded."
    );
    Ok(response.trim_end_matches(['\r', '\n']).to_owned())
}

fn show_decision(output: &mut impl Write, plan: &Plan) -> Result<()> {
    let time = plan
        .decided_at
        .as_deref()
        .context("Missing decision timestamp.")?;
    if let Some(feedback) = &plan.feedback {
        writeln!(
            output,
            "Revision requested at {time} UTC.\nFeedback {feedback:?}"
        )
        .context("Cannot display feedback.")?;
    } else {
        writeln!(output, "Decision recorded at {time} UTC.")
            .context("Cannot display the decision.")?;
    }
    if let Some(stopped) = &plan.stopped_at {
        writeln!(output, "Run stopped at {stopped} UTC.")
            .context("Cannot display the decision.")?;
    }
    output.flush().context("Cannot display the decision.")
}

fn ask_decision(
    input: &mut impl BufRead,
    output: &mut impl Write,
    allow_approval: bool,
) -> Result<Decision> {
    let choices = if allow_approval {
        "Type approve, revise or stop > "
    } else {
        "Type revise or stop > "
    };
    match prompt(input, output, choices)?.as_str() {
        "approve" if allow_approval => Ok(Decision::Approve),
        "stop" => Ok(Decision::Stop),
        "revise" => {
            let feedback = prompt(input, output, "What needs to change? ")?;
            ensure!(
                !feedback.trim().is_empty(),
                "Revision feedback is required. No decision recorded."
            );
            let feedback = store::display_text(feedback.trim().as_bytes()).context(
                "Use feedback up to 64 KiB without control or invisible characters. No decision recorded.",
            )?;
            Ok(Decision::Revise(feedback))
        }
        _ => anyhow::bail!("No decision recorded."),
    }
}

fn review(settings: &Settings, store: &mut Store, plan: Plan) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Review requires an interactive terminal for input and output."
    );
    let text = plan.text()?;
    let mut output = io::stdout().lock();
    let summary = store.summary(plan.id, plan.revision, &plan.state, plan.workflow);
    writeln!(
        output,
        "{summary}\nRepository {:?} at {:?}\nBase {}\nPlan SHA-256 {}\n\n\
         --- Saved plan ---\n{text}\n--- End of plan ---\n",
        plan.target.repository,
        plan.target.path,
        plan.target.base,
        plan.digest()
    )
    .context("Cannot display the saved plan.")?;
    if plan.state != "pending" {
        show_decision(&mut output, &plan)?;
        if plan.state != "revision_requested" {
            return Ok(());
        }
        let response = prompt(
            &mut io::stdin().lock(),
            &mut output,
            "Press Enter to keep the request open or type stop > ",
        )?;
        if response.is_empty() {
            return Ok(());
        }
        ensure!(response == "stop", "No decision recorded.");
        drop(output);
        confirm(&store.stop_revision_request(&plan)?);
        return Ok(());
    }
    let decision = ask_decision(&mut io::stdin().lock(), &mut output, true)?;
    drop(output);
    confirm(&decide_plan(settings, store, &plan, decision)?);
    Ok(())
}

fn decide_plan(
    settings: &Settings,
    store: &Store,
    plan: &Plan,
    decision: Decision,
) -> Result<String> {
    if !matches!(decision, Decision::Stop) {
        let current = Settings::load()?;
        ensure!(
            current.profile == settings.profile && current.state == settings.state,
            "The selected profile changed. No decision recorded."
        );
        current.verify_target(&plan.target)?;
        if matches!(decision, Decision::Approve) && plan.workflow {
            issue::Requirements::verify(&current, store, plan)?;
            worktree::verify_before_approval(store, plan)?;
            ensure!(
                current.is_current(),
                "Factory settings changed. No decision recorded."
            );
        }
    }
    store.decide(plan, decision)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_prompt_write_or_flush_leaves_the_response_unread() {
        let mut input = &b"approve\n"[..];
        let mut full: &mut [u8] = &mut [];
        assert!(prompt(&mut input, &mut full, "Decision? ").is_err());
        assert_eq!(input, b"approve\n");

        // Buffer the prompt so the failure occurs only when it is flushed.
        let (reader, writer) = io::pipe().unwrap();
        drop(reader);
        let mut buffered = io::BufWriter::new(writer);
        assert!(prompt(&mut input, &mut buffered, "Decision? ").is_err());
        assert_eq!(input, b"approve\n");
    }
}
