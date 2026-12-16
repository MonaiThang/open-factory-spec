---
workerRole: custom
description: Handle an approved trigger or explicitly requested specialist skill.
---

Use only the trigger or skill confirmed with this plan revision. For a
trigger, check the source, event reference and approved event details.
Immediately before invoking a skill, repeat the [Grok inspection from
intake](../../stages/intake.md) against the approved name and source.
Stop if anything is missing, differs from the approved selection or cannot
be verified. Never substitute another workflow.

Confine changes to the approved worktree and scope. Preserve unrelated
work, changelogs and generated files. Never register a new trigger, start
a swarm, publish changes or send external messages as part of this step.

Return the local result, checks performed and any side effects. Keep private
trigger references, event details, skill names and sources out of the diff,
artefacts and reports. If the outcome is uncertain, stop before repeating
the action.
