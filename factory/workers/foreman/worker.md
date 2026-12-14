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

Record the tool that actually produced each result. Always start review
in a fresh session. For `different-tool`, exclude the producing tool from
review and all reviewer retries. If no eligible reviewer remains, pause
for the owner. Never silently waive independent review.

Try the next eligible tool only after a declared retryable failure with
no side effects. Try each candidate once per stage attempt. If an attempt
may have changed anything, preserve its state and pause for inspection.
Never turn a denial into a retry.
