# Monai's personal software factory

[Set up a machine](SETUP.md) to register checkouts and verify the coding
tools. The [Rust runner](runner/src/main.rs) records plans and human
decisions in SQLite. You can [assign a task in the local dashboard](#assign-a-task-in-the-local-dashboard),
supply a plan yourself,
[request an enterprise plan](#draft-an-enterprise-plan) or
[run a personal experiment](#run-a-personal-experiment).
`research`, `plan`, `revise RUN-ID --agent`, `implement` and
`review-change RUN-ID --agent` call live agents. Enterprise calls may
consume credits. Experiments require verified free models. Live changes
remain local and separate from simulations.

Examples use `factory` for the [standalone executable](#build-a-standalone-executable).
Without a PATH installation, substitute its absolute path on Unix or
[`& $factory` in PowerShell](SETUP.md#run-the-command-on-windows).
From this repository root you can also substitute
`cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml --`.

## Assign a task in the local dashboard

After [setup](SETUP.md#6-verify-the-setup) and `factory init`, run
`factory dashboard` from a private terminal. To try the current checkout
without replacing your installed command, run this from the repository root.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- dashboard
```

Open the complete link printed in the terminal. Keep it private. Anyone
on this machine with the link can fetch tickets using your signed-in
tools, read plans, request live drafts,
record plan decisions and start live implementations while the server runs.
The server listens on `127.0.0.1` and generates a fresh link each time.
Keep the terminal open.
Restart the dashboard after changing settings or registered checkouts.
If the dashboard detects a settings change, it stops accepting actions
and shows all unsaved feedback in that tab. Copy any notes you need
before closing or reloading the tab.

1. Select a registered repository and paste a [Jira or GitHub issue URL](#use-a-ticket-as-the-task).
   Select **Fetch ticket**. Check the title, description and acceptance
   criteria. To change them, edit the ticket and select **Refresh ticket**.
2. Select **Draft plan** and check the repository and tools before confirming.
   This uses the same [enterprise](#draft-an-enterprise-plan) or
   [experiment](#run-a-personal-experiment) planner as the CLI. The agent
   can read the checkout. Enterprise planning may use credits.
3. Read the saved plan, checkout and base commit. **Approve plan** records
   your decision for this revision and pauses. Select **Request changes**
   to write feedback. You can switch plans without losing your draft for
   that revision. **Cancel** discards it. If another tab changes the plan,
   your unsaved notes appear separately. If history is unavailable when you
   switch plans, you can still copy your drafts. Use **Copy notes** to recover
   them or **Discard** to remove them. Save or copy drafts before reloading
   or closing the tab.

   If a save response is lost, the dashboard checks the saved feedback
   without resubmitting it. If that check fails, select **Check save status**
   once you reconnect. If the revision still needs review, select
   **Save feedback** to retry. **Draft revision** starts another agent call.
   **Stop run** closes the run.
4. For an approved workflow, select **Implement plan**. Check the repository,
   revision and base commit before confirming. The runner [prepares or
   reuses the isolated checkout](#prepare-an-approved-workflow), then runs
   the [coding agent](#implement-an-approved-change). Enterprise runs may
   use credits. Cancelling leaves the approved plan paused.
5. Reopen the run from **Plan history**. **Changes staged** means the
   patch is ready for [verification in your terminal](#verify-the-staged-change).
   Inspect the diff and proposed commands there. Verification, change
   approval and delivery remain separate terminal steps.

If an implementation started without a saved result, use `factory resume RUN-ID`
and inspect the isolated checkout. An attempt that has started cannot be
replayed. Simulations and plans created for review only cannot start a live
implementation.

### Use a ticket as the task

Paste a direct link such as `https://<site>.atlassian.net/browse/DEMO-123`
or `https://github.com/acme/demo/issues/123`. Every new dashboard task needs
a ticket. Sign in to the relevant [tracker CLI](SETUP.md#4-check-the-requested-tools)
on this machine. For a custom Jira site, add its exact hostname to
[`jiraHosts` in your private settings](SETUP.md#record-the-selected-profile)
and restart the enterprise dashboard.

In the experiment profile, the issue must belong to a GitHub repository
registered under that profile. Its local checkout must still have a Git
origin matching the registered owner and repository name, ignoring case.
The runner checks this before and after fetching and before each agent
attempt, including for older reference-only links.
If a repository is missing before an attempt starts, restore its registration
and retry. An attempt that has already started cannot be replayed.

The title and description define the work. Put acceptance criteria in the
description. Comments, attachments and separate custom fields are outside
the request. Omit credentials and keep the combined text within 64 KiB.
The planner receives the canonical URL and fetched text after confirmation.
Ticket text cannot grant approvals.

The runner checks the requirements again before drafting, approving,
implementing and staging. If they change, refresh the preview before drafting
or request a revision on a pending plan. **Draft revision** fetches the
latest requirements. For a plan already approved, start a new run.
If the tracker is unavailable, retry after restoring access.

The dashboard reads tickets without posting comments or changing status.
It saves the link and a digest of the requirements for each revision.
Plans, decisions and execution records remain private to this machine.
Earlier link-only runs use the URL as a reference without fetching the ticket.
Terminal file intake keeps its existing behaviour.
The terminal delivery proposal still requires a Jira-style ticket ID.

### Reopen the dashboard

Closing a tab leaves the current job running. Reopen the private link to check
progress. Wait for the job to finish before pressing Ctrl+C to stop the
server. After an interruption, check `factory status` before resubmitting.
An attempt with no saved plan may still be running. A failed revision may
need a [manual replacement](#request-a-revised-plan).

## Review a plan locally

From the factory repository root, initialise the selected profile. Repeat
`init` after changing the private registry. It checks the registered Git
roots, origins and base commits without contacting a remote. Existing runs
are preserved.

Use stable Rust 1.89 or later and a C compiler to build the bundled SQLite
library. Run Cargo with `--quiet` to keep private command arguments out of
its build messages.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- init
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- status
```

Write one proposed change and its acceptance checks in a private UTF-8
file outside all Git checkouts. Use non-empty text with ordinary spaces,
tabs and line breaks. Remove other control and invisible characters.
Omit credentials and keep work plans separate from personal experiments.

The runner accepts one optional leading UTF-8 byte order mark (BOM).
It hides the BOM and normalises Windows line endings for display. The
64 KiB limit and SHA-256 digest cover the original file, including the
BOM and line endings.

Both `start` and `revise --plan` require a regular plan file with no extra hard
links. The runner rejects the plan if the file or any directory in its
path is a symbolic link. On Windows, this check also covers junctions
and other reparse points.

On Unix, only the owner may have access to the file (for example, mode
`600`). On Windows, check the file's ACL with `Get-Acl` as described in
[setup](SETUP.md#native-windows).

From this checkout, replace `CHECKOUT` with the registered checkout root
and `PLAN` with the plan's direct absolute path.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- start "CHECKOUT" --plan "PLAN"
```

Use the first value printed by `start` as `RUN-ID`. To review later, use
`status` to find the ID. Review in a private terminal. The runner displays
the saved plan, checkout, base commit and SHA-256 digest. Editing the
source file leaves the saved revision unchanged.

For interactive commands, keep both input and output connected to the
terminal. If a command wrapper captures output, run the executable
directly in your terminal. Use the existing run ID to reopen a pending
review without calling the planner again.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- review RUN-ID
```

| Type at the prompt | Result |
| --- | --- |
| `approve` | Records approval for this revision and stops. No work starts. |
| `revise` | Saves your feedback. Submit the next plan with `cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- revise RUN-ID --plan "PLAN"` and review it again. |
| `stop` | Closes this run. Start a new run to reconsider the change. |

If you leave the prompt without a decision, run `review` again. While
waiting for a replacement plan, `review` shows your feedback. Press Enter
to keep the request open or type `stop` to close the run. You can still
stop if the checkout, origin or base has changed. Start a new run to work
from the changed checkout.

After approval or a stop, `review` shows the saved result. Stopping a
revision request preserves the feedback and records both the request and
stop times. Each profile uses its own `runs.sqlite3`
under the [private state directory](SETUP.md#3-prepare-private-settings).
It contains plaintext plan revisions, paths, decisions and feedback.
Keep the database and any SQLite side files on this machine.

If `review` cannot display the plan or a prompt, it stops without recording
a decision. Once the runner saves a change, it returns success even if
the confirmation cannot reach standard output. It tries to send a warning
and the summary to standard error. Check `status` before retrying, especially
after `start`, which creates a new run each time.

## Research an internal question

With the enterprise profile, [check Rovo's billing site and CLI options](SETUP.md#verify-rovo-dev-for-internal-research).
Write only the approved search question and scope to a private file.
Include any limits on sites or projects. Run the following commands in a private environment.
Omit `--jira DEMO-123` if the question has no associated issue. The key
appears in the factory command line. You can include it in the file instead.

```sh
factory research --question "QUESTION-FILE" --jira DEMO-123
factory findings RESEARCH-ID
```

This uses Rovo Dev and may consume credits. No checkout is needed.
The runner creates a private temporary workspace for the question and a
deny-by-default configuration for reading the question and searching
Jira and Confluence. It reads the structured result from a separate
private file and requires a dated HTTPS source per claim.
If Rovo cannot access a dated source, it can report just the search
limitations and what remains uncertain. An empty answer is rejected.
Check each citation yourself. The runner validates format and integrity,
and cannot establish the truth or freshness of a claim.

Research can end here. To share these findings with the enterprise
planner, explicitly add `--research RESEARCH-ID` to `factory plan`.
Other runs receive no research by default.

## Draft an enterprise plan

Run `init` for the enterprise profile first. Use `plan` only when you
authorise **both Codex and Claude Code** to plan the change.
The selected tool receives the request and can read repository content.
Use approved accounts and a trusted checkout. Review configured hooks,
MCP servers and file access first. A read-only shell sandbox cannot
isolate all readable files or control every integration.

Write the request to a private file using the same permissions, UTF-8
format and 64 KiB limit as a [manual plan](#review-a-plan-locally).
Replace `CHECKOUT` with the registered root and `REQUEST` with the file's
absolute path. Each invocation starts a **new** planning attempt.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- plan "CHECKOUT" --request "REQUEST"
```

The runner pins the source commit and creates a clean detached worktree.
It passes the request, base and [planner instructions](workers/planner/worker.md)
over standard input. Both tools keep their native model settings.

1. Codex goes first, in a read-only, ephemeral session with apps, plugins,
   web search and subagents disabled.
2. The runner can switch once to Claude Code if Codex is absent from
   `PATH` with no override, or the operating system reports a missing
   interpreter or a temporary resource shortage before Codex starts.
   It records the reason in SQLite and uses the same worktree, commit and
   request. Claude runs in safe mode with only Read, Glob and Grep,
   without MCP servers or session persistence.

An invalid override, a change to the selected executable path or a
permission denial stops planning. Once Codex starts, a timeout, non-zero
exit or invalid reply ends the attempt.
Even a rate-limit message cannot establish that the tool had no side
effects. The runner never retries Claude or switches to another profile.
It checks the worktree, source revision and profile again before saving
the final message as a pending workflow plan.

Use the returned ID with `review RUN-ID` or `resume RUN-ID`. Inspect the
plan before deciding. The runner verifies the worktree again on approval.
If it has changed, inspect it privately. You can still stop the run.
Approval starts no implementation.

If interrupted, check `status` first. It shows any switch to `claude-code`
and why. SQLite records the attempt and a request digest before preparing
the checkout. `no plan saved` means the attempt is still running or ended
without a reviewable plan. The runner waits up to ten minutes for the
planner. Check that it has stopped and inspect any retained worktree under
`.worktrees/<run-id>/` before starting another attempt. Neither `resume`
nor `status` calls an agent.

## Run a personal experiment

Use a personal Mac with only non-work data. Follow the
[OpenCode setup checks](SETUP.md#verify-free-opencode-models-for-experiments)
and register a personal checkout under `experiment`. Free providers may
retain requests and source files or use them for training. Linux and
Windows support manual plan review and simulations for this profile.

After `factory init`, use the private file rules for a
[manual plan](#review-a-plan-locally). Run each command separately.
Use the ID returned by `plan` and inspect each prompt before proceeding.

```sh
factory plan "CHECKOUT" --request "REQUEST"
factory review RUN-ID
factory implement RUN-ID
factory verify RUN-ID
factory review-change RUN-ID --agent
```

Only OpenCode receives experiment tasks. The runner selects from your
private `freeModels` list. Before each inference, it checks current pricing,
then rechecks the profile, model list, executable path, checkout and
workflow. A change to any of these stops the request.
Each role starts a fresh signed-out session. The reviewer can use the same
free model in a new session. The experiment database records each model
before checking availability and stores its outcome. An incomplete entry
blocks replay. Enterprise tools and research are unavailable.

An unavailable model at preflight or an HTTP 429 on the first inference
request can advance to the next verified free model. A missing CLI,
uncertain outcome, unexpected response or unverified charge stops the
attempt. Check `factory status RUN-ID` before starting another run.
Use the same [revision](#request-a-revised-plan) and
[local handoff](#prepare-a-local-commit-and-draft-pull-request) steps
as for enterprise changes.

## Request a revised plan

Choose `revise` and enter one line of feedback during plan or change
review. The plan's text and size limits also apply to feedback. Supply
your own replacement with `revise RUN-ID --plan "PLAN"`. For a
workflow, you can instead authorise the same planner route and fallback
rules to draft a replacement.

```sh
factory revise RUN-ID --agent
factory review RUN-ID
```

The planner receives the saved plan, feedback and any reviewed patch.
The staged diff stays available even if you request another revision of
the replacement plan.
It reads the same detached checkout at the original base. A manual
`start --workflow` creates its checkout on first use. The replacement
always needs a fresh decision in the dashboard or terminal.

Each feedback request allows one agent attempt, including any fallback.
If it fails or is interrupted, check `status RUN-ID`, wait for the tool to
stop and inspect the checkout. Supply a manual replacement or close the
request. Repeating `--agent` cannot replay that attempt. Stopping during
planning prevents a late result from replacing the plan. If checkout
preparation failed before a planner was assigned, you may retry
`revise RUN-ID --agent` after resolving the Git issue.

## Resume a workflow after an interruption

For a manual plan, add `--workflow` to `start` to enable recovery.
SQLite saves that choice and the plan in one transaction. Manual runs
started without the flag stay review-only, even after running `init` again.
Agent-drafted plans always support recovery once saved.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- start "CHECKOUT" --plan "PLAN" --workflow
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- status
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- resume RUN-ID
```

After an interruption, use `status` in the same profile to find the run
marked `workflow`. Skip `start` and run `resume` with that ID. Recovery uses
the latest saved plan and decision, even if the original file has changed.
If `status` or `resume` reports a run as retired, its records remain in
private storage but the run cannot be reviewed or continued. Start a new
run and review a fresh plan.

| Saved state | What `resume` does |
| --- | --- |
| `no plan saved` | Exits with an error and shows the `status` command for this attempt. Check that the planner has stopped before starting another attempt. |
| `pending` | Reopens the saved plan for an interactive decision. |
| `revision_requested` | Shows the feedback in a private terminal. Press Enter to keep the request open or type `stop`. Submit a replacement with `revise` as above. |
| `approved` | Checks the decision timestamp, plan digest, registered checkout, origin and base commit. Reports worktree readiness, simulation evidence and any saved change review state. |
| `stopped` | Reports the closed workflow. |

`resume` is read-only for an approved workflow. It confirms a ready worktree
or suggests `prepare` when preparation has not finished. Approval still
ends the command. No agent runs.

## Prepare an approved workflow

The dashboard prepares the checkout when you confirm **Implement plan**.
To do this separately in the terminal, approve the workflow plan, then
run `prepare` with its run ID from the factory repository root.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- prepare RUN-ID
```

For manual plans, Git creates a linked worktree with a detached HEAD at
the saved base commit. For agent-drafted plans, `prepare` verifies and reuses the
worktree created during planning.
Its usual path is `<checkout-parent>/.worktrees/<run-id>/<source-directory-name>`.
If the directory name resolves to the run's `.prepare.lock` file, the runner
keeps the lock and uses a `retry-<uuid>` directory beside it. The confirmation
shows the generated name. If an older runner stalled on this collision,
run `prepare` again with the same run ID.

The worktree shares Git metadata with the registered checkout and has its
own files and index. Staged, unstaged and untracked changes in the original
checkout stay there. The runner disables Git hooks and overrides configured
content filters for preparation and status checks. Git LFS files remain
pointers and submodules are not populated. Keep submodule directories in
the linked worktree empty. Verification blocks local files, hidden entries,
manually initialised submodules and redirected directories, even when
`git status` reports a clean worktree. The runner leaves their contents intact.

The runner requests a full linked checkout even when the source uses
sparse checkout. Allow disk space for all tracked files. It overrides
`core.ignoreStat` for its Git commands and leaves your Git settings intact.
The runner also checks tracked contents against a temporary index without
cached timestamps. This catches same-size edits that Git can miss and
can take longer on large repositories.
If the linked index already has `assume-unchanged` or `skip-worktree`
entries, the runner blocks readiness because Git can hide edits. Inspect
the flags privately with `git ls-files -v` in the linked worktree.
Lowercase tags indicate `assume-unchanged`. The tags `S` and `s` indicate
`skip-worktree`. The runner never clears these flags.

After an interruption, use `resume` to check progress. If preparation is
incomplete, wait for any active checkout to finish, then retry `prepare`
with the same run ID. The runner reuses a completed checkout after verifying
its registration, detached commit and index.

If Git left its `initializing` lock and no index in a matching registration,
`prepare` preserves that directory and its locks. It saves a new destination
in SQLite before retrying Git. The confirmation names the active
`retry-<uuid>` directory under the same run ID. Subsequent commands use
that directory automatically. Each interrupted copy can take up disk space.

An unrecognised lock or inconsistent registration requires inspection.
Once a worktree is ready, missing files or local changes, including ignored
files, block verification. The runner never cleans, resets or removes a
worktree.

## Implement an approved change

Use a trusted checkout in the selected profile and the verified tools from setup.
After approving a workflow, use **Implement plan** in the dashboard or
run `prepare` and authorise one live implementation in the terminal.

```sh
factory implement RUN-ID
factory resume RUN-ID
```

The implementer receives the approved plan, pinned base and staged diff in
a read-only session. Enterprise changes use Codex, with Claude
Code available under the same pre-launch rules as planning. Personal
experiments use OpenCode. The runner previews the returned incremental
Git patch in a disposable index before applying it to the linked checkout
and staging it there. The original checkout, branch and index stay intact.
Keep each change small. The runner accepts text patches up to 64 KiB,
including Git headers, with ordinary file additions, edits and deletions.
It rejects binary files, symlinks, submodules and file mode changes.

SQLite records the attempt before dispatch and binds the resulting staged
diff to this plan and checkout. A repeated command cannot replay an attempt.
You can stop the run with `review-change RUN-ID` while the runner previews
the patch. Once staging begins, the worktree stays locked until the runner
records the result. If a stop reports a lock, inspect `resume RUN-ID`
before reopening the decision. A revision that would undo the entire
staged change is rejected during preview and leaves the prior patch intact.

If a tool stops unexpectedly, inspect the retained checkout before starting
a new run. Use `status` for a summary and `resume` to compare the worktree
with saved evidence. Never mix live changes and rehearsals on one run.

## Verify the staged change

Run `factory verify RUN-ID` in a private terminal. Inspect the entire
diff and the proposed commands before typing `run`. Confirm that the list
covers the plan's acceptance criteria. Check the scripts, build files and
dependencies first. The commands can execute arbitrary project code under
your account with its normal file, credential and network access.

The runner discovers common root-level Cargo, Gradle, Maven, npm, Make,
Go and pytest checks. Native Windows discovery uses `npm.cmd` and prefers
the project's `gradlew.bat` and `mvnw.cmd` wrappers when available.
For other layouts, or if the list is incomplete,
press Enter to cancel. Supply the complete list in a private UTF-8 file
using the same permissions as a plan. Each argument is a separate value.
Keep secrets out of the arguments. For example, a Unix project might use

```yaml
- kind: build
  argv: ['./gradlew', 'assemble']
- kind: test
  argv: ['./gradlew', 'test']
- kind: lint
  argv: ['./gradlew', 'check']
```

Use `factory verify RUN-ID --checks "CHECKS-FILE"`. The runner resolves
relative program paths such as `scripts/check` from the exported checkout.
Bare names such as `cargo` use the system search path. On Windows, replace
Unix commands such as `./gradlew` with the project's approved Windows
commands, such as `'.\gradlew.bat'` in YAML. Use a full drive or UNC path for
absolute Windows commands. Paths with only a drive or only a root are
ambiguous and the runner rejects them before approval.

The runner captures a Git tree and checks its complete diff against
the saved patch. Each check runs in a fresh export of that same
tree without Git metadata or earlier build outputs. Use self-contained
commands. Checks needing a Git checkout, submodules or locally installed
project dependencies may fail. SQLite
stores the approved arguments, outcomes and exit codes privately. A
failure, missing executable or five-minute timeout blocks final approval.
After interruption, inspect `status`. The runner never replays commands.

When a check finishes or times out, the runner stops remaining processes
in its Unix process group or Windows job. Windows builds made with Rust
1.100 or later assign the command to the job before it starts running.
With older compilers a child started during assignment can outlive the
check. Inspect any background services started by the build.

## Decide on a live change

After verification, run `factory review-change RUN-ID --agent` in a
private terminal. The independent reviewer receives the approved plan,
full staged diff, contributor list and required commands with their results.
Keep private credentials out of command arguments. Enterprise review
uses Claude Code first, then Codex, excluding any tool that implemented
part of the change across all revisions. If neither is eligible, the run
pauses. An interrupted reviewer is never replayed.

Inspect the exact patch, evidence and findings. Only the owner can
approve, and only when all required checks passed. Failed checks still
go to review. Type `revise` and enter feedback or type `stop` to close the
run. To reopen a saved review, use `factory review-change RUN-ID` without
`--agent`. It can also stop an incomplete run. Stopping a revision request
preserves the feedback for later inspection.

If the source checkout moves to another commit, use `factory resume RUN-ID`
for a summary or `factory review-change RUN-ID` without `--agent` to
inspect a saved live change. The registration, origin, linked worktree
and staged patch must still match the saved evidence. You can leave an
unfinished run open or type `stop`. Start a new run to work from the new
commit.

For a revision, run [the revision command](#request-a-revised-plan),
review the new plan and repeat implementation, verification and review.
The next patch builds on the retained staged change. Any drift blocks
approval. Approving a change leaves the result local.

## Prepare a local commit and draft pull request

After final approval, prepare a private YAML proposal outside Git.
Use the target repository's pull request template for the body. Include
only information suitable for that repository's audience. Check the
ticket, title, target branch and author identity in a private terminal.
The draft title also serves as the one-line commit message.

```yaml
ticket: DEMO-123
branch: issue/demo-123
base: main
title: DEMO-123 Preserve the widget selection
body: |
  The widget now keeps its selection after refresh.
  Added a regression test for refreshing an existing selection.
```

```sh
factory deliver RUN-ID --proposal "PROPOSAL-FILE"
factory handoff RUN-ID
```

The target must be a local branch at the approved base. Type `commit`
to create a single local commit on a new `issue/` branch. The runner uses
the captured Git tree after matching its diff to the reviewed patch.
It bypasses hooks and leaves both checkouts in place. Use this only
when repository policy permits that workflow.
The draft PR and check summary stay in private SQLite storage. No remote
branch or pull request is created. Publication needs separate approval.
If interrupted, use `handoff` to inspect the saved commit and branch.
Resolve any branch lock and retry `deliver` with the same proposal.
The runner reuses the saved commit, including its original author and
committer, and never replaces another branch.
Handoff remains readable after the source advances or the linked checkout
is removed, provided the source registration and origin still match.

## Simulate a change

Both profiles support simulation. Keep the same profile and run ID you
used for `prepare`.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- simulate RUN-ID
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- resume RUN-ID
```

By default the first simulated implementer succeeds. The simulator proposes
adding `factory-simulation.txt` and runs `git apply --check --index` in the
prepared worktree. Git checks whether the patch would apply without
writing the file or changing the index.
If that file already exists at the approved commit, the check fails and
`simulate` exits with an error. The existing file stays untouched.

The runner saves the ordered attempts and any synthetic patch, check,
exit code and evidence digest together in the profile's private SQLite
database. Both `resume` and a repeat `simulate` revalidate the workflow,
worktree and evidence before reporting the saved result. If interrupted
before the save, run `simulate` again with the original options.
`resume` never starts a simulation.
Once you simulate a change, later revisions of that workflow also use
`simulate`. Start a separate workflow for a live implementation.

A pass means Git accepted the synthetic patch. The simulator never
implements the plan, executes commands from it or runs project checks.
The first `approved` in `status` refers to the plan. The terminal records
the simulated change decision separately.

### Rehearse automatic failover

Use `--outcomes` on the first simulation of a prepared plan revision.
The example below simulates a rate limit before any side effects and a
successful fallback. A live enterprise CLI that reports a rate limit has
already started, so the runner will stop in that case.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- simulate RUN-ID --outcomes rate-limited,success
```

The runner takes the implementer order and retry rules from the profile
and factory YAML bundled at build time. It tries each candidate at most
once. An omitted outcome defaults to `success`.

| Profile | First attempt | Fallback | Contributor in this example |
| --- | --- | --- | --- |
| Enterprise | `codex` | `claude-code` | `claude-code` |
| Experiment | `opencode/simulated-a` | `opencode/simulated-b` | `opencode` |

Both OpenCode names are fictional. The simulator makes no model calls,
spends no credits and performs no live pricing checks.

| Simulated outcome | What happens |
| --- | --- |
| `success` | Credit the tool and check the patch. A failed Git check never triggers failover. |
| `unavailable`, `rate-limited`, `transient-error` | Assume no side effects. Try the next candidate or pause if none remain. |
| `denied`, `failed` | Pause without crediting the tool. |
| `partial` | Credit the tool for a partial contribution and pause for inspection. |
| `uncertain` | Mark attribution unknown and pause for inspection. |
| `cli-unavailable` | In experiments, pause if OpenCode itself is unavailable. |

If implementation pauses before producing a patch, `simulate` skips the
Git check and exits with a non-zero code. Use `resume RUN-ID` to inspect
the saved attempts and contributors. The runner tracks contributors by
tool across revisions. Earlier simulations without attempt records show
unknown attribution.

To close a paused implementation, run `review-change RUN-ID` in a private
terminal without `--outcomes`. Inspect the attempts, then type `stop` to
close the workflow or press Enter to leave it paused. Neither choice
creates a patch or starts a reviewer.

Stopping preserves the plan approval and attempt history. `status` and
`resume` show the implementation as stopped. Repeating `simulate` reports
the saved result and still exits with a non-zero code. Start a new
workflow to try different outcomes.

## Review a simulated change

After `simulate` records a patch and Git check, use a private terminal
in the same profile. You can review a failed check too.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- review-change RUN-ID
```

The runner assigns a fresh simulated session to each reviewer attempt.
Enterprise tries Claude Code then Codex, excluding every tool that
contributed to any revision. Experiments use OpenCode in a fresh simulated
session. To rehearse a reviewer failure, add `--outcomes rate-limited`
on the first review. Only eligible candidates can take over.

The local review checks that the synthetic patch adds only the expected
file for this run, plan revision, plan digest and base. Inspect the saved
plan, patch, contributors, Git result, reviewer attempts and findings
before deciding.

| Decision | Result |
| --- | --- |
| `approve` | Available only after an independent simulated review and a passing check for this exact patch. Records approval of the simulation. |
| `revise` | Saves private feedback. Submit a replacement with `revise RUN-ID --plan "PLAN"`, approve the new plan with `review`, then repeat `prepare`, `simulate` and `review-change`. The same worktree and earlier contributors are retained. |
| `stop` | Closes the run and preserves the evidence locally. |

While a change revision request is open, run `review-change RUN-ID` again
to see the feedback. Press Enter to keep the request open or type `stop`
to close the run. Stopping preserves the plan approval, review, feedback
and both timestamps. Reopen `review-change` to read them. Once stopped,
the run cannot accept a replacement plan.

If attribution is unknown or no reviewer succeeds, press Enter to keep the
review paused or type `stop`. A failed Git check allows only `revise` or
`stop`. The runner rechecks the worktree and saved evidence before saving
a decision. A stale prompt cannot replace another terminal's decision.

Use `status` or `resume` to see the checkpoint without exposing the patch
or feedback. Reopen `review-change` to continue an interrupted prompt or
read a recorded decision. The same reviewer sessions and findings are
reused. No decision applies a patch, calls a live agent, publishes changes
or approves a real implementation.

### Read a decision after the source checkout moves to another commit

Run `review-change RUN-ID` without `--outcomes` in a private terminal to
read the latest revision's saved approval, revision request or stop. This
also covers an implementation stopped before it produced a patch. Use
`resume RUN-ID` for a summary without the plan, patch or feedback.

Both commands label the result as read-only. The registered checkout and
origin must still match. The linked worktree must be clean and detached at
the approved base, and the saved evidence must pass verification. A pending
review or a pause alone has no decision to reopen. Start a new run to work
from the new commit.

## Build a standalone executable

Run the release build from the repository root. The resulting executable
needs Git and your private settings. It runs without Cargo or a separate
SQLite installation.

```sh
cargo build --locked --release --manifest-path factory/runner/Cargo.toml
```

With Cargo's default target and output directory, run
`factory/runner/target/release/factory status` on Unix or
`& .\factory\runner\target\release\factory.exe status` in PowerShell.
If Cargo uses a custom target or output directory, use the explicit
[Windows build](SETUP.md#run-the-command-on-windows) or
[Unix build](SETUP.md#make-the-command-available-across-checkouts-on-macos-and-linux)
to locate the new executable.
Run the executable with `--help` for all commands. Before live use,
[verify the tools](SETUP.md#4-check-the-requested-tools) for your profile.

## Agent workflow

[The blueprint](factory.yaml) describes the workflow from intake to local
handoff. The runner pauses at each human decision. Run the next
command explicitly to authorise a worker or a set of checks.

Each run covers one reviewable change or one internal research question.
The [foreman](workers/foreman/worker.md) handles routing, verification
and handoff locally without model calls.

1. [Intake](stages/intake.md) checks the profile, repository and requested
   capabilities before disclosing task context.
2. For an internal question, the researcher cites dated sources for each
   claim and reports any gaps.
   Research-only requests finish here. A change can use the findings in
   its plan.
3. The planner proposes a single step with acceptance checks. Review the
   plan before requesting a patch. Your approval covers the current revision.
4. The implementer proposes a patch in a read-only session.
   The runner checks and stages the patch in the isolated checkout.
5. The foreman [runs the agreed checks](stages/verify.md). A reviewer in
   a fresh session examines the result, including any failed checks.
6. Review the diff or artefact and the evidence. Handoff reports the
   decision and preserves the work locally. A further change needs a new plan.

At either gate, `revise` sends feedback to planning and `stop` ends work
after a status report. Only the owner can `approve`. Final approval requires
passing checks for the exact reviewed result. No gate authorises publication.

## Select a profile

The `profile` in private `settings.yaml` selects one of the files under
`x-local.profiles`. Use only that profile's entries from `repositories.yaml`.
Keep the repository paths private. The public manifest declares no checkouts.
Do not carry history, approvals, credentials or skills across profiles.

| Responsibility | [Enterprise](profiles/enterprise.yaml) | [Experiment](profiles/experiment.yaml) |
| --- | --- | --- |
| Internal knowledge search | Rovo Dev only | Unavailable |
| Plan and implement | Codex, then Claude Code | OpenCode |
| Review | Claude Code, then Codex, excluding all contributors across revisions | OpenCode in a new session |

For live enterprise changes, the runner can switch tools only when it
confirms that the first tool [could not start](#draft-an-enterprise-plan).
It never switches after a tool starts. For [live experiments](#run-a-personal-experiment),
an unavailable model or a rate limit on the first inference request can
allow another verified free model. A denial or uncertain outcome ends retries.

The profile's `retryBy` setting determines what changes on a retry.
Enterprise tries the next eligible tool in route order. Experiments keep
OpenCode and try a different verified free model. Each candidate gets one
attempt per visit to a stage. Resuming a run preserves that limit. A
revision request starts a new visit to planning.

For enterprise review, the foreman excludes every tool that contributed
to the diff or artefact before selecting a reviewer and on every retry.
If Codex fails without side effects and Claude Code makes the change,
Codex can review it. If Claude Code revises a change that Codex started,
both tools contributed. The foreman pauses for the owner because neither
can review the result independently.

Enterprise tools use their native model settings. For experiments, select
an explicit `opencode/<model-id>` from the intersection of the
[free pricing rows](https://opencode.ai/docs/console/models/#pricing)
and the [available models](https://opencode.ai/docs/console/api/models/).
The runner repeats the [free-model checks](SETUP.md#verify-free-opencode-models-for-experiments)
before retrying. It disables automatic background tasks and permits no
paid fallback.

## Check compatibility with Warp

This directory is the factory root. [factory.yaml](factory.yaml) declares
[Open Factory Spec v0.2.0](../SPEC.md). The blueprint and workers are
defined locally and use no hooks.

The local runner must understand the `local-cli` harness and `x-local`
extension. The empty `model` delegates selection to that runner. An
unresolved profile must stop the run. Warp's schemas leave the extension
contents to the consumer.

From the repository root, run the runner and definition tests with Cargo.

```sh
cargo test --locked --manifest-path factory/runner/Cargo.toml
```

To run only the [definition tests](runner/tests/definition/), append
`--test definition`. They validate the factory and workers against the
[upstream schemas](../schemas/) in this checkout and check stage references,
approval paths and profile restrictions. The runner tests use temporary
homes and local Git repositories. Neither suite needs private configuration
or CLI sign-ins.

For dashboard form changes, run the JavaScript tests with Node.js 20 or
later. They use local sample responses and require no additional packages.

```sh
node --test factory/runner/tests/dashboard-forms.test.mjs
```

For formatting and lint checks, run `cargo fmt --check` and
`cargo clippy --locked --all-targets -- -D warnings` from `factory/runner/`.

To sync a clean personal branch with Warp, confirm the remotes in
[setup](SETUP.md#verify-the-warp-remote). Run the checks before and after
the rebase. Stop on conflicts and review any upstream schema changes.
If Warp requires a new schema version, update `schemaVersion` and this
guide together after checking compatibility.

```sh
git switch feature/monai-personal-factory
cargo test --locked --manifest-path factory/runner/Cargo.toml
git fetch --no-tags upstream main
git rebase upstream/main
cargo test --locked --manifest-path factory/runner/Cargo.toml
git diff --stat upstream/main...HEAD
```

Expect personal changes only under `factory/`. Keep upstream files intact.
