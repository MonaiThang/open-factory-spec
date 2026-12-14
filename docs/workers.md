# Workers (`workers/<name>/worker.md`)

**Workers** define the agents that perform work in a Software Factory. Every factory starts with one **Foreman** worker that routes and coordinates tasks, alongside optional specialist workers for triage, planning, implementation, code review, verification, and custom roles.

- **Path:** `workers/<name>/worker.md`
- **Schema:** [`schemas/worker.schema.json`](../schemas/worker.schema.json)
- **Specification:** [`SPEC.md` §3, §4, & §5.2](../SPEC.md#52-workers-workersnameworkermd)

---

## Example

```markdown
---
description: Writes, tests, and opens pull requests for scoped changes.
workerRole: implement
harness:
  type: claude-code
  model: claude-opus-4-6
  reasoningLevel: high
  auth:
    source: environment
runner: linux-standard
---
You are the Implementation worker for `acme-engineering`.

Write minimal, well-tested diffs that follow repository conventions. Run tests,
typechecks, and linters locally and include verification output in the PR body.
```

---

## Overview

- **Frontmatter + instructions:** YAML frontmatter configures the worker's execution settings; the Markdown body below `---` is its prompt.
- **Foreman & specialists:** Exactly one worker in the factory serves as the Foreman (`workerRole: foreman`), acting as the primary entry point and root orchestrator.
- **Scoped overrides:** Workers inherit defaults from [`factory.yaml`](./factory.md) and can override their model, agent harness, [`runner`](./runners.md), credentials, MCP servers, or network access so permissions stay scoped to the role that needs them.

## Extend a Warp hosted worker

With [Warp hosted shared factory components](../SPEC.md#warp-hosted-shared-factory-components), create a local worker that inherits a shared worker's prompt and settings. For example, in `workers/task-worker/worker.md`:

```markdown
---
extends: warp/core/task-worker@^1
params:
  additional_instructions:
    text: Follow the repository's contribution guide.
---
```

The local worker remains named `task-worker`. To use it in a shared Blueprint, [explicitly select it in that import](./blueprints.md#use-warp-hosted-shared-factory-components). Declaring the worker does not by itself change which worker the Blueprint uses.

## Further reading

For more detail on how workers and agent harnesses are implemented and configured within Warp Factories, see [Factory Workers](https://docs.warp.dev/factories/factory-agents/) and [Configuring factory workers](https://docs.warp.dev/factories/factory-agents/configuration/) in the Warp documentation.
