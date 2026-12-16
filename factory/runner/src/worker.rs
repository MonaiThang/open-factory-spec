//! Read-only worker sessions. Private content travels via files and stdin.

use std::io::{ErrorKind, Read, Seek, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use wait_timeout::ChildExt;

use crate::failover::Outcome;
use crate::store;

const TIMEOUT: Duration = Duration::from_secs(600);

pub fn command(program: &Path, state: &Path, checkout: &Path, prompt: &str) -> Result<Command> {
    // An anonymous file keeps the request out of process arguments and avoids
    // a blocked pipe write when a CLI exits or stalls before reading stdin.
    let mut input =
        tempfile::tempfile_in(state).context("Cannot prepare private planner input.")?;
    input
        .write_all(prompt.as_bytes())
        .and_then(|()| input.rewind())
        .context("Cannot write private planner input.")?;

    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .current_dir(checkout)
        .env("PWD", checkout)
        .env_remove("OLDPWD")
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub enum Primary {
    Plan(Vec<u8>),
    NotStarted(Outcome),
}

// Only OS errors that establish the child did not run can authorise a retry.
fn start(command: &mut Command, tool: &str) -> Result<Result<Child, Outcome>> {
    match command.spawn() {
        Ok(child) => Ok(Ok(child)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Err(Outcome::Unavailable)),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(Err(Outcome::TransientError)),
        Err(_) => bail!("Cannot start {tool}."),
    }
}

pub fn codex_draft(mut command: Command, state: &Path) -> Result<Primary> {
    let output = tempfile::NamedTempFile::new_in(state)
        .context("Cannot prepare the private plan file.")?
        .into_temp_path();
    command.args([
        "--ask-for-approval",
        "never",
        "exec",
        "--sandbox",
        "read-only",
        "--ephemeral",
        "--color",
        "never",
    ]);
    for feature in ["apps", "plugins", "multi_agent", "multi_agent_v2"] {
        command.args(["--disable", feature]);
    }
    command
        .args(["-c", "web_search=\"disabled\"", "--output-last-message"])
        .arg(&output)
        .arg("-");
    // Once started, even a clean checkout cannot rule out external effects.
    // Codex's turn.failed message is free text, not a retry authorisation.
    let child = match start(&mut command, "the Codex CLI")? {
        Ok(child) => child,
        Err(reason) => return Ok(Primary::NotStarted(reason)),
    };
    finish(child, "Codex", TIMEOUT)?;
    Ok(Primary::Plan(store::read_document(&output)?))
}

#[derive(Deserialize)]
struct ClaudeResult {
    #[serde(rename = "type")]
    kind: String,
    subtype: String,
    is_error: bool,
    stop_reason: String,
    terminal_reason: Option<String>,
    permission_denials: Vec<serde::de::IgnoredAny>,
    result: String,
}

pub fn claude_draft(command: Command, state: &Path) -> Result<Vec<u8>> {
    match claude_attempt(command, state)? {
        Primary::Plan(bytes) => Ok(bytes),
        Primary::NotStarted(_) => bail!("Cannot start Claude Code."),
    }
}

pub fn claude_attempt(mut command: Command, state: &Path) -> Result<Primary> {
    let mut output =
        tempfile::tempfile_in(state).context("Cannot prepare private Claude output.")?;
    command
        .args([
            "--print",
            "--safe-mode",
            "--strict-mcp-config",
            "--no-session-persistence",
        ])
        .args(["--permission-mode", "plan", "--permission-prompts", "none"])
        .args(["--tools", "Read,Glob,Grep", "--output-format", "json"])
        .stdout(
            output
                .try_clone()
                .context("Cannot capture Claude output.")?,
        );
    let child = match start(&mut command, "Claude Code")? {
        Ok(child) => child,
        Err(reason) => return Ok(Primary::NotStarted(reason)),
    };
    finish(child, "Claude Code", TIMEOUT)?;
    // Bound the JSON envelope separately from the 64 KiB saved plan limit.
    const MAX_RESPONSE: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    output
        .rewind()
        .and_then(|()| output.take(MAX_RESPONSE + 1).read_to_end(&mut bytes))
        .context("Cannot read Claude Code output.")?;
    ensure!(
        bytes.len() <= MAX_RESPONSE as usize,
        "Claude Code response is too large."
    );
    let reply: ClaudeResult =
        serde_json::from_slice(&bytes).context("Invalid Claude Code response.")?;
    ensure!(
        reply.kind == "result"
            && reply.subtype == "success"
            && !reply.is_error
            && reply.stop_reason == "end_turn"
            && reply
                .terminal_reason
                .as_deref()
                .is_none_or(|reason| reason == "completed")
            && reply.permission_denials.is_empty(),
        "Claude Code did not return a complete plan without denials."
    );
    Ok(Primary::Plan(reply.result.into_bytes()))
}

fn finish(mut child: Child, tool: &str, timeout: Duration) -> Result<()> {
    match child.wait_timeout(timeout) {
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(_)) => bail!("{tool} failed. Check the CLI and sign-in before retrying."),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{tool} did not finish. Inspect the attempt before retrying.")
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn stalled_planner_is_stopped_without_waiting_for_its_normal_exit() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let error =
            finish(command.spawn().unwrap(), "Codex", Duration::from_millis(20)).unwrap_err();
        assert!(error.to_string().contains("did not finish"));
    }
}
