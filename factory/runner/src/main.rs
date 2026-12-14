//! Local plan review only. No operation dispatches a worker.

mod checkout;
mod private;
mod settings;
mod store;

use std::io::{self, IsTerminal, Write};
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
    about = "Save local factory plans and record terminal decisions"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check the registered repositories and initialise private SQLite state.
    Init,
    /// Save the first plan for a registered checkout.
    Start {
        checkout: PathBuf,
        #[arg(long)]
        plan: PathBuf,
    },
    /// List run states without displaying private plans or checkout paths.
    Status { run_id: Option<Uuid> },
    /// Read the saved plan in a terminal and decide if pending.
    Review { run_id: Uuid },
    /// Submit a replacement after the owner requested a revision.
    Revise {
        run_id: Uuid,
        #[arg(long)]
        plan: PathBuf,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Underlying errors can include YAML content, Git URLs or local paths.
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<()> {
    let settings = Settings::load()?;
    match command {
        Command::Init => {
            let count = settings.verify_all()?;
            Store::open(&settings, true)?;
            println!(
                "{} ready. Verified {count} checkouts.",
                settings.profile.name()
            );
            Ok(())
        }
        Command::Start { checkout, plan } => {
            let target = settings.target(&checkout)?;
            Store::open(&settings, false)?.submit(Uuid::new_v4(), 1, &target, &plan)
        }
        Command::Status { run_id } => Store::open(&settings, false)?.status(run_id),
        Command::Review { run_id } => {
            let store = Store::open(&settings, false)?;
            review(&settings, &store, store.latest(run_id)?)
        }
        Command::Revise { run_id, plan } => {
            let store = Store::open(&settings, false)?;
            let previous = store.latest(run_id)?;
            ensure!(
                previous.state == "revision_requested",
                "A new plan requires a revision request."
            );
            settings.verify_target(&previous.target)?;
            store.submit(run_id, previous.revision + 1, &previous.target, &plan)
        }
    }
}

fn prompt(message: &str) -> Result<String> {
    print!("{message}");
    io::stdout()
        .flush()
        .context("Cannot display the review prompt.")?;
    let mut response = String::new();
    let count = io::stdin()
        .read_line(&mut response)
        .context("Cannot read the decision.")?;
    ensure!(
        count != 0 && response.ends_with('\n'),
        "No decision recorded."
    );
    Ok(response.trim_end_matches(['\r', '\n']).to_owned())
}

fn review(settings: &Settings, store: &Store, plan: Plan) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "Review requires an interactive terminal for input and output."
    );
    let text = plan.text()?;
    store.summary(plan.id, plan.revision, &plan.state);
    println!(
        "Repository {:?} at {:?}",
        plan.target.repository, plan.target.path
    );
    println!("Base {}\nPlan SHA-256 {}", plan.target.base, plan.digest());
    println!("\n--- Saved plan ---\n{text}\n--- End of plan ---\n");
    if plan.state != "pending" {
        let time = plan.decided_at.context("Missing decision timestamp.")?;
        println!("Decision recorded at {time} UTC.");
        if let Some(feedback) = plan.feedback {
            println!("Feedback {feedback:?}");
        }
        return Ok(());
    }
    let decision = match prompt("Type approve, revise or stop > ")?.as_str() {
        "approve" => Decision::Approve,
        "stop" => Decision::Stop,
        "revise" => {
            let feedback = prompt("What needs to change? ")?;
            ensure!(
                !feedback.trim().is_empty(),
                "Revision feedback is required. No decision recorded."
            );
            Decision::Revise(feedback.trim().to_owned())
        }
        _ => anyhow::bail!("No decision recorded."),
    };
    if !matches!(decision, Decision::Stop) {
        let current = Settings::load()?;
        ensure!(
            current.profile == settings.profile && current.state == settings.state,
            "The selected profile changed. No decision recorded."
        );
        current.verify_target(&plan.target)?;
    }
    store.decide(&plan, decision)
}
