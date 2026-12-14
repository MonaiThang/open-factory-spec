# Open Factory Spec (v0.2.0)

The **Open Factory Spec** defines a portable, repository-native file format for declaring a **Software Factory**: its workers, skills, multi-stage blueprint workflows, event-driven automations, execution runners, webhooks, quality scorers, and benchmark suites.

Field-level types and single-file constraints are defined by the accompanying JSON Schema 2020-12 documents under [`schemas/`](./schemas/). This document specifies the directory layout, frontmatter conventions, inheritance rules, cross-file invariants, and execution semantics that JSON Schema alone cannot express.

---

## 1. Versioning & Extensibility

- Public revisions use [Semantic Versioning](https://semver.org/) starting with `0.2.0`. Every Factory tree that uses this revision MUST declare `schemaVersion: "0.2.0"` in `factory.yaml`. Tools MUST select the schema for the declared version. The historical [v0.1 specification and schemas](https://github.com/warpdotdev/open-factory-spec/tree/a2e08ab586c0c962b19a74cec89781c8bd6f88fa) use `"0.1"` and do not accept `hooks`.
- **Strict core, open extensions:** Core schema objects reject unknown keys (`additionalProperties: false`) except extension fields prefixed with `x-` (`patternProperties: { "^x-": {} }`). Runtimes and tools SHOULD place platform-specific configuration under a namespaced extension key (for example, `x-warp: { ... }`) rather than adding unprefixed top-level keys.

---

## 2. Directory Layout & Identity

A Factory tree is rooted at the directory containing `factory.yaml`. All paths below are relative to that root. Symlinks SHOULD NOT be followed when reading a Factory tree.

```text
factory.yaml                                    # required, exactly one
stages/<name>.md                                # optional; stage prompt files referenced by blueprint
workers/<name>/worker.md                        # local worker definitions; see §5.2 for effective worker requirements
workers/<name>/skills/**                        # optional; skills scoped to a single worker
skills/**                                       # optional; skills shared by all workers
automations/<name>/automation.md                # optional; event- or schedule-driven triggers
runners/<name>.yaml                             # optional; sandbox / execution environments
webhooks/<name>.yaml                            # optional; custom inbound webhook sources
scorers/<slug>/scorer.md                        # optional; run / stage / task quality evaluators
benchmarks/<suite-slug>/suite.yaml              # optional; benchmark suite manifest
benchmarks/<suite-slug>/tasks/<task-slug>.yaml  # optional; benchmark task definitions
```

### Resource Identity

- **Path-derived identity:** Workers (`<name>`), automations (`<name>`), runners (`<name>`), and webhooks (`<name>`) derive their canonical identity from their directory or file name, never from a field inside the file. Renaming one means moving or renaming its path.
- **Field-derived identity with stable slugs:** Scorers (`scorers/<slug>/scorer.md`) and benchmark suites (`benchmarks/<suite-slug>/suite.yaml`) use their `name` field as their unique display identity within the Factory, while `<slug>` serves as a stable filesystem path. Benchmark tasks (`tasks/<task-slug>.yaml`) use `<task-slug>` as their stable reference key in `suite.yaml`, distinct from their display `title`.

---

## 3. File Formats

### YAML files
`factory.yaml`, `runners/<name>.yaml`, `webhooks/<name>.yaml`, `benchmarks/<suite-slug>/suite.yaml`, and `benchmarks/<suite-slug>/tasks/<task-slug>.yaml` are UTF-8 YAML documents representing a single mapping object. Duplicate mapping keys MUST be rejected.

### Markdown files with YAML frontmatter
`worker.md`, `automation.md`, and `scorer.md` consist of a YAML frontmatter block fenced by `---` lines, followed by a raw Markdown body:

```markdown
---
# YAML mapping validated against the resource's JSON Schema
---
Markdown body (prompt or rubric)
```

- The file MUST begin with an opening `---` fence and contain a matching closing `---` fence.
- The frontmatter is parsed as a YAML mapping (an empty frontmatter block is treated as an empty mapping `{}`).
- The body after the closing fence is treated as raw text (not parsed into a Markdown AST):
  - For `worker.md`, the body is the worker's system prompt unless the worker [extends a shared worker](#extending-a-shared-worker).
  - For `automation.md`, the body is the run prompt dispatched when a trigger fires.
  - For `scorer.md`, the body is the **required** evaluation rubric.
- Parsers SHOULD normalize line endings (`CRLF` / `CR` → `LF`).

---

## 4. Inheritance & Override Semantics

Execution settings cascade along two independent chains:

1. **Workers & Automations:** `factory.yaml` (`workerDefaults`) → `workers/<name>/worker.md` → `automations/<name>/automation.md`
2. **Scorers:** `factory.yaml` (`scorerDefaults`) → `scorers/<slug>/scorer.md` (scorers do **not** inherit `model` from `workerDefaults`)

### Field override rules

- **Omitted field:** Inherits from the parent level.
- **`null` value:**
  - On nullable overrides (`model`, `runner`, `networkPolicy`, `harness.type`), `null` inherits from the parent level.
  - On clearable fields (`harness.reasoningLevel`, `harness.auth`), `null` explicitly clears an inherited value rather than inheriting it.
- **Lists & maps (`secrets`, `mcpServers`):** Declaring the field at a lower level **replaces** the inherited list or map completely (it does not merge). An explicit empty list `[]` or empty map `{}` clears the inherited value.
- **Additive repositories (`requiredRepos`):** An automation's `requiredRepos` are prepared **in addition to** the target worker's `requiredRepos`.
- **Hooks (`hooks`):** See [Hook sources and enforcement](#hook-sources-and-enforcement) for inheritance and execution rules.
- **`model` vs. `harness`:**
  - `model` and `harness` are mutually exclusive wherever both appear.
  - `workerDefaults` MUST declare exactly one of `model` or `harness`; workers and automations may omit both to inherit.
  - `model: <id>` is shorthand for selecting `<id>` on the runtime's default agent harness.
  - `harness` selects an explicit harness (`type`, `model`, optional `reasoningLevel` and `auth`).

### Skills Precedence

Skills follow the standard `SKILL.md` directory convention. A worker sees skills from `workers/<name>/skills/**` and `skills/**`, with worker-specific skills taking precedence over Factory-wide skills on name collision.

### 4.1 Shared Factory Components

`extends` lets a Factory reuse a shared component without copying its definition. This specification defines how [workers](#extending-a-shared-worker) and [blueprints](#extending-a-shared-blueprint) use `extends`. Shared-component resolution is an optional runtime capability. The source controls how a reference identifies a component and version; the runtime controls how to fetch and authorize access to it. A runtime MUST report an error if it cannot resolve an authored reference, not silently omit the component. JSON Schema validates the declaration's shape; it does not look up components or validate the expanded Factory.

Using components or setting parameters does not grant access to repositories, credentials, or integrations. Effective workers run under the consuming Factory's permissions.

#### Warp hosted shared factory components

Warp is the first source defined by this specification. Its references are available in Warp Factories where support is enabled. This section does not define references or access rules for customer-hosted sources.

| Component | Reference | Example |
| --- | --- | --- |
| Blueprint | `warp/<name>@<selector>` | `warp/core@^1` |
| Worker | `warp/<roster>/<name>@<selector>` | `warp/core/task-worker@1.0.0` |

The names and roster match `[a-z0-9][a-z0-9_-]*`. The selector is a Semantic Versioning constraint, such as an exact release (`1.0.0`) or a range (`^1`), or `latest` for the highest stable release. Warp normally selects the highest available, non-withdrawn release admitted by the selector. A new Factory configuration MUST fail if it cannot be resolved or the resolved Factory is invalid. The runtime can retain an already applied valid version that still satisfies the selector if a newer release cannot be applied.

### Hook sources and enforcement

`hooks` is an optional ordered list of hook sources in `factory.yaml`, under `workerDefaults`, or in worker frontmatter. It is not an automation or scorer override.

- **Inheritance and order.** A worker that omits `hooks` inherits `workerDefaults.hooks`. A declared list replaces that default; `[]` clears it. A runtime MUST append the Factory-level list after the effective worker list and preserve each list's order. A worker cannot remove Factory-level hooks. An automation uses the effective hooks of the worker it runs.
- **Runtime profiles.** `format` names the profile that defines the files in the hook directory. A runtime that supports hooks MUST document the formats and events it supports. For example, `cursor` names a profile in which the directory contains a Cursor-format `hooks.json`. The core spec does not define event types, payloads, command execution, or the approval interface, and does not require runtimes to implement `cursor`.
- **Location and access.** `path` names a directory. With `repository`, it MUST be relative to the repository root, use `/` separators, and contain no `..` segment. The reference MUST identify a repository attached to the Factory by `owner` and `name`; declare `codeForge` if the reference is ambiguous without it. Without `repository`, `path` MUST be absolute for the runner's OS. A declaration does not grant access to a repository or permission to run its scripts. Runtimes MUST apply their source-trust and execution permissions.
- **Deferred loading.** A referenced repository MUST be prepared before worker execution unless `allowDeferred: true`. That setting requires `repository`. It permits the hooks to be absent until the repository is first prepared. The runtime MUST load them before the worker can use the prepared checkout.
- **Unsupported capability.** A runtime that cannot enforce the effective declarations, including an unsupported format or worker that cannot run hooks, MUST reject the configuration for the affected run before worker execution. `strict: false` does not permit ignoring unsupported capability. Schema validation alone does not establish runtime support.
- **Load and execution errors.** If a source cannot load, `strict: true` MUST prevent the run from starting, or fail it before the worker can use a deferred checkout without its hooks. A non-strict source MUST produce a diagnostic if it cannot load. If a loaded hook errors, times out, or returns an invalid result, a strict source MUST deny the action. For a non-strict source, that error does not itself deny the action. An allow result MUST NOT override a denial.
- **Unanswered requests.** If a hook asks for approval but nobody can answer, both `onAsk` values MUST deny the action. `deny` lets the run continue; `fail_run` ends it as failed. The default is `deny`.

---

## 5. Resources & Cross-File Invariants

### 5.1 Factory (`factory.yaml`)
- Declares `schemaVersion`, `name`, `repositories`, and `workerDefaults` (all required).
- If `codeForges` lists more than one forge, every entry in `repositories` MUST declare `codeForge`. If `codeForges` lists a single forge, repository entries may omit `codeForge` and inherit it.
- Repositories marked `deferred: true` are attached to the Factory without being eagerly checked out unless listed in a worker/automation `requiredRepos` or requested at launch.
- Every `requiredRepos` entry on a worker or automation MUST match a repository declared in `factory.yaml` (and MUST specify `codeForge` if the same `owner`/`name` exists on multiple forges).
- `secrets` lists secret **names** only; secret values are managed by the runtime and MUST never appear in Factory files.
- `networkPolicy`: an empty object `{}` denies all non-platform egress; omitting or setting `null` inherits (or allows egress when no policy applies).

### 5.2 Workers (`workers/<name>/worker.md`)
- A Factory MUST have at least one effective worker and exactly **one** effective foreman, after resolving any [shared components](#41-shared-factory-components). Without shared components, a local worker MUST declare `workerRole: foreman`.
- Omitting `workerRole` defaults to `custom` unless the field is inherited from a shared worker. Setting it to `null` defaults to `custom`.
- `spawnableBy` controls which sibling workers may spawn this worker as a child run:
  - Omitted: only the `foreman` worker may spawn it.
  - `[]`: no sibling worker may spawn it.
  - Non-empty list: exact allowlist of worker directory names (every name MUST exist in `workers/`).
  - `spawnableBy` MUST NOT be declared when `factory.yaml` defines a `blueprint`; the blueprint graph determines all spawning relationships.
- If `runner` is specified, `runners/<runner>.yaml` MUST exist.

#### Extending a shared worker

A local `workers/<name>/worker.md` can declare `extends` in its frontmatter. Its local name remains the one derived from its file path. Resolve the shared base before applying the local frontmatter and Factory defaults. Local fields replace the corresponding shared fields, except that `harness` merges by field; changing its type discards the inherited harness settings. Setting `model` replaces the base's `harness`, and setting `harness` replaces the base's `model` selection.

Extending a Warp hosted worker does not inherit `hooks` from the shared base. The consuming Factory's [hook sources and enforcement rules](#hook-sources-and-enforcement) still apply.

The shared worker supplies the prompt. The local frontmatter's `params` fills parameters declared by that prompt. A non-empty local Markdown body fills the `additional_instructions` text slot when the shared worker exposes it; it does not replace the prompt. If both the body and `params` set that slot, the body takes precedence. Unknown parameters and unsupported values MUST fail resolution.

### 5.3 Blueprint (`factory.yaml` → `blueprint`)
A `blueprint` defines an explicit, multi-stage orchestration graph driven by workers. It can be declared inline or resolved from a [shared blueprint](#extending-a-shared-blueprint).
- **Root scope:** The effective root scope's `worker` MUST resolve to the `foreman` worker.
- **Stages:** Each stage under `stages` is either:
  - a **leaf stage** with a `prompt` (inline text or `{ file: "<relative-path>" }` pointing to an existing file inside the Factory root, conventionally `stages/<name>.md`), or
  - an **inline nested scope** with its own `start` and `stages`, or
  - an **imported scope** with `extends` and an outgoing `to`.
- **Stage names:** Globally unique across the entire blueprint (including nested scopes), non-empty, without `/`, and not equal to the reserved names `start`, `end`, or `foreman`.
- **Execution model:**
  - The enclosing scope's `worker` drives execution of that scope.
  - When a stage's `worker` equals the enclosing scope's `worker`, the stage runs **inline** in that worker's session.
  - When a stage's `worker` differs, the scope's worker dispatches it as a **child run**, passing `inputs` from context and reading `outputs` from the child's result.
- **Containment & reachability:**
  - Worker containment across nested scopes MUST be acyclic (a worker cannot directly or indirectly contain a scope staffed by itself), and the root `foreman` worker MUST NOT be staffed inside a nested scope.
  - `start.to` targets MUST be sibling stages in the same scope (never `end`).
  - Stage `to` edges target sibling stages in the same scope or `end` (which completes the scope). Edges in a conditional list are evaluated in order.
  - `end` MUST be reachable from `start` in every scope. Disconnected stages are permitted and may be entered directly by stage-targeted automations or benchmarks.
- **Human gates (`gates`):** Ordered pause points checked during or upon completion of a stage. When a gate opens (`when` holds, or unconditionally when `when` is omitted), the stage pauses until a human response satisfies `outputs`. Outgoing `to` edges may reference gate answers by gate name.

#### Extending a shared blueprint

- At `blueprint.extends`, the shared blueprint supplies the entire root graph. Do not also set `worker`, `start`, or `stages` at that root.
- An imported scope stage sets `extends` and its own `to`. The imported blueprint supplies the scope worker, entry transitions, and child stages. Do not set `worker`, `prompt`, `start`, or `stages` on the wrapper. When the imported scope reaches `end`, the parent evaluates the wrapper's `to`.
- The expanded graph MUST satisfy the usual stage-name, routing, and staffing rules. A name collision between imported or local stages is an error. References to stages supplied by an import are checked against the expanded graph. Cyclic `extends` chains MUST be rejected.
- A blueprint may name a shared worker directly in `worker`. The effective root worker must be the Factory foreman. A Warp hosted foreman used only to drive imported scopes acts as an ordinary worker in those scopes.

An extension can customize the imported graph without redefining its transitions or prompts:

| Field | Effect |
| --- | --- |
| `params.<stage>.<parameter>` | Fill a parameter declared by an imported leaf prompt. A string selects a choice or supplies text. Use `{ text: "..." }` to supply text explicitly, or `{ text: "" }` to clear a text value. |
| `staffing.<stage>` | Assign a local worker name or shared worker reference to one imported stage. Use `staffing.foreman` to change the worker that drives the imported scope. |
| `workers.<shared-worker-name>` | Replace a shared worker throughout this import with a local worker that extends that same component and accepts the selected version. Omit `@<selector>` in the map key. |
| `gateOverrides.<stage>.<gate>` | Patch a gate's `when`, `prompt`, or `outputs`; use `null` to remove an existing gate. To add a gate, supply both `prompt` and `outputs`. An empty `when` makes a gate unconditional. |

Customizations address only the graph of that `extends`. If `staffing` changes a stage's assignment, its new assignment is the one considered for `workers` replacement. Gate overrides do not rewrite conditions or prompts that refer to a gate's answer.

### 5.4 Automations (`automations/<name>/automation.md`)
- MUST declare at least one entry in `triggers`.
- Targets either a `worker` (defaults to the `foreman` when omitted) or a blueprint `stage` (mutually exclusive):
  - Targeting `stage` requires a `blueprint` in `factory.yaml`, MUST reference an existing stage name, and MUST NOT declare per-run overrides (`model`, `harness`, `runner`, `secrets`, `mcpServers`, `requiredRepos`).
- Trigger `filter` predicates combine with logical AND; absent keys act as wildcards. Specific provider/event names and filter keys are runtime-defined.
- Scheduled triggers (`provider: schedule`, `event: cron_fired`) MUST declare `schedule.cron` (interpreted in UTC). At most one inline schedule per automation may omit `schedule.name`. Non-schedule triggers MUST NOT declare `schedule`.

### 5.5 Runners (`runners/<name>.yaml`)
- Defines sandbox OS, architecture, container image / OS version, compute shape (`instanceShape`), setup commands, and optional capabilities (`computerUse`).
- `platform.os` defaults to `linux`.
- Linux runners MUST declare `platform.linux.dockerImage` and MUST NOT declare `platform.mac`.
- macOS runners MUST NOT declare `platform.linux`; Windows runners MUST NOT declare `platform.linux` or `platform.mac`.

### 5.6 Webhooks (`webhooks/<name>.yaml`)
- Declares a custom inbound webhook source authenticated by `token` (default), `url-token`, or `signature`.
- `secretName` is always required and references a runtime-managed secret; secret material is never stored in the file.
- `signatureScheme` is required when `authMode: signature` and forbidden otherwise.
- `deliveryIdHeader`, if present, MUST be a valid HTTP header name and MUST NOT name a credential-bearing header (such as `Authorization` or `Cookie`).

### 5.7 Scorers (`scorers/<slug>/scorer.md`)
- Evaluates completed work using the Markdown body as its rubric (body MUST be non-empty).
- MUST target exactly one of: `workers` (existing worker names), `stages` (existing blueprint stages; requires a blueprint), or `scopeMode: task` (evaluates the entire logical task tree).
- `name` MUST be unique across all scorers in the Factory.
- `labels` MUST contain at least 2 entries with unique `value` strings, including at least one label with `score >= passingScore` and at least one label with `score < passingScore`.
- `samplingRate` is a percentage in `[0, 100]` (defaults to `100`; `0` disables automatic scoring).

### 5.8 Benchmarks (`benchmarks/<suite-slug>/suite.yaml` & `tasks/<task-slug>.yaml`)
- A suite manifest MUST declare a unique `name` and target exactly one of: `worker`, `stage` (requires a blueprint), or `scopeMode: task`.
- Every slug in `suite.yaml`'s `tasks` list MUST have a matching `benchmarks/<suite-slug>/tasks/<task-slug>.yaml` file, and every task file in `tasks/` MUST appear in `tasks` exactly once.
- `configurations` defines named comparison variants overriding `model` or `harness` for specific workers (every referenced worker MUST exist in `workers/`, and configuration names MUST be unique within the suite).
- Task `startingRepoRefs` pin repositories to exact 40-character hexadecimal commit SHAs so benchmark trials are reproducible.
