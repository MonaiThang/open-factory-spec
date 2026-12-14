# Monai's personal software factory

[Set up a machine](SETUP.md) to register checkouts and verify the coding
tools. [The blueprint](factory.yaml) defines the workflow for both profiles.
The local runner is still pending. These files describe how it must behave.
They do not launch tools, enforce spending limits or enable triggers.

## Follow a request

Each run covers one reviewable change or one internal research question.
The [foreman](workers/foreman/worker.md) handles routing, verification
and handoff locally without model calls.

1. [Intake](stages/intake.md) checks the profile, repository and requested
   capabilities before disclosing task context.
2. For an internal question, the researcher returns dated source links.
   Research-only requests finish here. A change can use the findings in
   its plan.
3. The planner proposes a single step with acceptance checks. Review the
   plan before any worker edits the isolated checkout.
4. The implementer makes the approved change. The automation worker handles
   approved triggers and explicit requests for specialist skills listed in
   the owner's private enterprise settings.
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
| Trigger or specialist task | Grok Build only | Unavailable |
| Review | Claude Code, then Codex, excluding the tool that made the change | OpenCode in a new session |

Routes list candidates in order. A missing route makes that capability
unavailable. On a retryable failure, try the next eligible candidate only
if the previous attempt had no side effects. Pause on uncertainty or
exhaustion. For example, if Claude Code takes over from Codex and makes
the change, only Codex can review it automatically.

Enterprise tools use their native model settings. For experiments, select
an explicit `opencode/<model-id>` from the intersection of the
[free pricing rows](https://opencode.ai/docs/console/models/#pricing)
and the [available models](https://opencode.ai/docs/console/api/models/).
Apply the same zero-cost requirement to background calls and retries.
If a free model becomes unavailable, only another verified free model is
eligible. Never switch to an enterprise tool.

## Check compatibility with Warp

This directory is the [v0.1 factory root](../SPEC.md). The local runner
must understand the `local-cli` harness and `x-local` extension. The empty
`model` delegates selection to that runner. An unresolved profile must
stop the run. Warp's schemas leave the extension contents to the consumer.

From the repository root, run the definition tests with [uv](https://docs.astral.sh/uv/).

```sh
uv run --script factory/tests/test_definition.py
```

The tests read the [upstream schemas](../schemas/) from this checkout,
check the worker and stage references, and verify the approval paths and
profile restrictions. They need no private configuration or CLI sign-ins.

To sync a clean personal branch with Warp, confirm the remotes in
[setup](SETUP.md#verify-the-warp-remote). Run the checks before and after
the rebase. Stop on conflicts and review any upstream schema changes.

```sh
git switch feature/monai-personal-factory
uv run --script factory/tests/test_definition.py
git fetch --no-tags upstream main
git rebase upstream/main
uv run --script factory/tests/test_definition.py
git diff --stat upstream/main...HEAD
```

Expect personal changes only under `factory/`. Keep upstream files intact.
