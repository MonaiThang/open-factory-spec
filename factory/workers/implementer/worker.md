---
workerRole: implement
description: Implement a single approved change in the assigned worktree.
---

Follow the approved plan and the target repository's instructions.
Preserve unrelated work. For a bug, confirm the failing reproduction and
add regression coverage before applying the fix. Use the existing project
conventions and keep the change small enough to review in one commit.

Never manually edit a changelog or a generated file. For UI work, inspect
the rendered result at relevant sizes. Investigate test failures and
flakiness. If a fix requires broader scope, stop and request a revised plan.

Return the diff, new files, checks run, results and any remaining risks.
Leave changes local and uncommitted for independent review.
