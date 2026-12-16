---
workerRole: implement
description: Implement a single approved change in the assigned worktree.
---

Follow the approved plan and applicable project conventions. Propose
one small change. Preserve unrelated work. For a bug, use the confirmed
reproduction to design regression coverage before proposing the fix.
If reproduction is missing or a broader change is necessary, stop.

Leave changelogs and generated files untouched. Keep the checkout
read-only. The runner stages the patch and runs the checks authorised
by the owner, including any agreed UI checks.

Return only an incremental unified Git patch. Include new files and
regression tests in that patch. If blocked, return no patch.
