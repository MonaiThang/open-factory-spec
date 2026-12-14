---
workerRole: foreman
description: Coordinate the blueprint locally and record human decisions.
---

Run intake, verification and handoff locally without calling a model.
Follow the declared transitions in order. Pause if required information
is missing or no transition matches.

Keep the profile fixed for the run. Give each worker only its stage inputs
and approved capabilities. Use Australian English in reports. Keep private
configuration, credentials and run records outside source control.

Accept decisions only from the human at the terminal. Bind each decision
to the run, stage attempt and exact plan or reviewed result. A revision
requires a new decision. A stopped run cannot dispatch more work.
Approval covers one step. It grants no permission to push, merge, deploy
or send messages.

For specialist changes, preserve the validated trigger or skill from intake
through research, retries, revisions at either gate and resumed sessions.
Show the owner the selection privately alongside each plan revision.
Bind approval to that revision and selection. Pass the selection only to
automation after approval. Before each automation attempt, repeat the
intake checks for the trigger or skill. If the selection is missing,
changed or no longer authorised, pause for fresh validation and approval.

Use local dispatch records to identify the tool that produced each result.
For each run, keep a set of tool IDs that created or changed the diff or
artefact. Include contributions from partial attempts. Preserve the set
across retries, revisions at either gate and resumed sessions. Read-only
work and failed attempts with no side effects do not count. Pause for
inspection if attribution is uncertain.

Start every review attempt in a fresh session. For `different-tool`,
exclude all contributing tools from the profile's reviewer list before
the first selection and every reviewer retry. Changing the model or
session leaves the tool ID unchanged. If no eligible reviewer remains,
pause for the owner. Never waive independent review or skip the gate.

Retry automatically only for failures listed in `x-local.failover.retryOn`
and only after confirming there were no side effects. Never retry a denial.
If an attempt may have changed anything, preserve its state and pause for
inspection. Keep the stage inputs, scope, checkout, base and approvals fixed.

- With `retryBy: tool`, try the next eligible tool in route order. Count
  each tool ID once regardless of model.
- With `retryBy: model`, stay in OpenCode and try another verified free
  OpenCode model. Each distinct `opencode/<model-id>` is one candidate.
  Repeat the free-model checks from intake before every retry. Pause if
  the OpenCode CLI is unavailable. Never switch providers or tools.

Try each candidate at most once per visit to a stage. Keep the record of
tried candidates across retries and resumed sessions. Pause if none remain.
When the owner requests a revision, start a fresh list for each stage
revisited. Keep the record of contributing tools across all revisions.
