# Set up the personal factory on macOS, Linux or Windows

Give the setup agent this prompt. Replace the profile choice before you send it.

> Set up `MonaiThang/open-factory-spec` on this computer for [enterprise,
> experiment, or both]. Identify the operating system and shell. Follow
> `factory/SETUP.md` on `feature/monai-personal-factory`.
> Use the supplied Git bundle if the required commits are unpublished.
> Ask me for missing checkout paths and tool approvals. Preserve existing
> settings. Run all Cargo tests, initialise and verify each requested
> profile, and leave my chosen default selected.
> Report what you verified and what still needs attention. Keep private
> details out of Git and the report.

This guide prepares the checkout, private settings and a local SQLite
database for each requested [factory](README.md) profile. Stop after setup.
Do not submit a plan, record a decision, run a worker, execute repository
checks or create a [delivery](README.md#prepare-a-local-commit-and-draft-pull-request).

## 1. Choose a shell and check Git

Run `git --version`. Use a current Git release that supports `git switch`
and the absolute path check in step 2. If Git is missing or needs an
update, use the installation method for your system with the owner's approval.

| System | Shell | Install Git |
| --- | --- | --- |
| macOS | Terminal with Zsh or Bash | Run `xcode-select --install` and complete the installer. |
| Linux | Bash or a POSIX shell | On Debian or Ubuntu, run `sudo apt update` then `sudo apt install git`. On Fedora, run `sudo dnf install git`. For other distributions, use the [Git installation guide](https://git-scm.com/downloads/linux). |
| Windows | Windows PowerShell 5.1 or PowerShell 7 | Run `winget install --id Git.Git --exact --source winget` or use [Git for Windows](https://git-scm.com/downloads/win). Reopen PowerShell. |

On Windows, choose native PowerShell or an existing [WSL distribution](https://learn.microsoft.com/windows/wsl/install).
For WSL, follow the Linux steps throughout. Keep the checkout under your
Linux home directory and use Linux installations of Git and the selected
tools. Keep configuration and state separate from native Windows.

After installation, check `git --version` again. Run the remaining steps
as the signed-in user. If a command fails, follow the recovery steps
below or stop and report the problem.

## 2. Check out the personal branch

Choose one method below. The Git commands work in Unix shells and PowerShell.
If the fork lacks the required commits, use the bundle or an existing
local checkout. Warp's `main` contains only the specification.

### Clone the published branch

Run this command from the parent directory for the new checkout.

```sh
git clone --branch feature/monai-personal-factory https://github.com/MonaiThang/open-factory-spec.git
```

### Transfer unpublished commits

On the source computer, check that the branch contains the reviewed
runner and setup guide before creating the bundle. Run
`git status --short --branch`. A bundle omits uncommitted changes,
including new files. If the required changes are missing from the branch,
stop and ask the owner for a reviewed commit to transfer.
Bundles include commit messages, author and committer details, and earlier
file versions. [Check the full branch history](#check-what-will-become-public)
for private information before transfer. Keep the private configuration separate.
If the bundle already exists, choose a fresh filename on both computers.

```sh
git cat-file -e feature/monai-personal-factory:factory/SETUP.md
git cat-file -e feature/monai-personal-factory:factory/runner/Cargo.toml
git cat-file -e feature/monai-personal-factory:factory/runner/Cargo.lock
git cat-file -e feature/monai-personal-factory:factory/runner/src/main.rs
git bundle create "$HOME/monai-factory.bundle" feature/monai-personal-factory
```

Have the owner transfer the bundle to `$HOME` in the destination shell.
On the new computer, clone the bundle and point `origin` at the fork.

```sh
git clone --branch feature/monai-personal-factory "$HOME/monai-factory.bundle" open-factory-spec
git -C open-factory-spec remote set-url origin https://github.com/MonaiThang/open-factory-spec.git
```

### Reuse an existing checkout

Confirm that `origin` points to the personal fork. Run `git status --short --branch`.
If you find local changes, leave that checkout untouched. Use a fresh clone
in another directory. Do not stash or reset the owner's work.

In a clean checkout, run `git fetch origin` and `git branch --list`.
To check publication, run `git ls-remote --heads origin refs/heads/feature/monai-personal-factory`.
A clone from a bundle can still list a remote branch that GitHub lacks.
If the branch exists only on another computer, use the bundle method.
Otherwise, run `git switch feature/monai-personal-factory`.
Only if `git ls-remote` returned the branch, run
`git merge --ff-only origin/feature/monai-personal-factory`.
Stop if the branches have diverged.

### Verify the Warp remote

From the parent directory of a fresh clone, run `cd open-factory-spec`
in a Unix shell or `Set-Location -LiteralPath open-factory-spec` in PowerShell.
In the checkout, run `git rev-parse --path-format=absolute --git-path index`.
Expect exactly one absolute path. Older Git versions can echo an unsupported
option and still return success. If the result is different, update Git
using step 1 and repeat this check before continuing.

Run `git remote`. If `upstream` is missing, add it once.

```sh
git remote add upstream https://github.com/warpdotdev/open-factory-spec.git
```

Confirm that `upstream` points to `warpdotdev/open-factory-spec` before
fetching. Leave any unexpected remote unchanged and ask the owner to check it.

```sh
git fetch --no-tags upstream main
git branch --show-current
git rev-list --left-right --count upstream/main...HEAD
```

Expect `feature/monai-personal-factory`. The first count shows new Warp
commits. The second shows commits unique to the personal branch. Report
the counts. Keep rebases and pushes separate from machine setup.

### Protect your commit identity

Cloning does not copy the source checkout's Git identity. Confirm the
public username and [GitHub no-reply address](https://github.com/settings/emails)
with the owner. Check both local values privately. Exit code 1 with no
output means the key is unset.

```sh
git config --local --get-all user.name
git config --local --get-all user.email
```

Keep matching values. If a key has multiple values, stop for the owner to
resolve them. Ask before replacing a different value. For each unset key
or approved replacement, substitute the confirmed value and run only the
matching line. Leave global settings unchanged.

```sh
git config --local user.name "YOUR-GITHUB-USERNAME"
git config --local user.email "YOUR-GITHUB-NOREPLY-ADDRESS"
```

Check `git var GIT_AUTHOR_IDENT` and `git var GIT_COMMITTER_IDENT` privately.
Stop if either identity differs from the approved one. Report only whether
they match. New settings apply to future commits. Review existing history
separately before sharing it.

### Check what will become public

Keep private settings, checkout lists, work requests, research results and
run databases outside this checkout. The [factory ignore rules](.gitignore)
cover common private files under `factory/`. They cannot protect files
already tracked, files added with `git add -f` or sensitive text pasted
into source files. Keep compiled binaries and whole checkout archives
private too. They can contain local paths.

Before committing, inspect `git status --short` and `git diff --cached`
privately. Check the diff for real ticket keys, internal links, customer
data and repository names. Replace real values with fictional examples.
Check the author and committer identities above as well.

Run these checks locally from the repository root with
[Gitleaks](https://github.com/gitleaks/gitleaks) v8.25 or later. Ask
before installing a missing tool. The [configuration](gitleaks.toml)
extends the default rules with checks for work accounts, tenant URLs,
Bitbucket links, ticket keys, home paths and private files. Use
`DEMO-123` and the example paths in this guide for fictional examples.

```sh
gitleaks git --pre-commit --staged --config factory/gitleaks.toml --redact --ignore-gitleaks-allow .
git log --format="%an <%ae>%n%cn <%ce>%n%B" HEAD | gitleaks stdin --config factory/gitleaks.toml --redact
gitleaks git --log-opts="--full-history --diff-merges=separate HEAD" --config factory/gitleaks.toml --redact --ignore-gitleaks-allow .
```

The first command checks staged changes. Run the other two on the branch
you intend to share before a push or bundle. They check commit metadata
and file history, including content deleted in later commits. Keep scan
results private. Stop on any finding or failed scan. If a credential was
already published, revoke or rotate it promptly and review the affected
history with the owner before publishing again.

### Enable local commit and push checks

Git does not copy hooks when cloning. With the owner's approval, install
the [privacy hook](privacy-hook) and a reviewed copy of the rules in this
clone. Use Bash on macOS, Linux or WSL, or Git Bash on native Windows.
Use a trusted native Gitleaks binary for the host. Verify its release
checksum first. Run the following from the checkout root.

```bash
(
    set -eu
    umask 077
    if git config --get core.hooksPath >/dev/null; then
        echo "Review the configured hooks path with the owner first."
        exit 1
    fi
    hooks="$(git rev-parse --path-format=absolute --git-common-dir)/hooks"
    scanner=$(type -P gitleaks)
    for name in public-safety pre-commit commit-msg pre-push; do
        if [ -e "$hooks/$name" ] || [ -L "$hooks/$name" ]; then
            echo "Existing hook or scanner found. Review it before updating."
            exit 1
        fi
    done
    mkdir -p "$hooks/public-safety"
    install -m 700 "$scanner" "$hooks/public-safety/gitleaks"
    install -m 600 factory/gitleaks.toml "$hooks/public-safety/gitleaks.toml"
    for name in pre-commit commit-msg pre-push; do
        install -m 700 factory/privacy-hook "$hooks/$name"
    done
    "$hooks/pre-commit"
)
```

The checks run offline in this clone and its linked worktrees. They
inspect the staged changes, Git identity, commit message, outgoing ref
names and history. A new branch can require a full history scan. If a
check fails, use the manual commands above to investigate privately.
Review changes to the installed copies when updating the factory.
The hook does not install itself from a branch.

To ignore the same private filenames across the whole checkout, append
the contents of `factory/.gitignore` once to the local file reported by
`git rev-parse --git-path info/exclude`. Preserve existing entries.
Local hooks can be skipped and cannot recognise every confidential value.
Review the final diff privately even after a clean scan.

## 3. Prepare private settings

Run only the steps for your shell. Before writing files, check the target
and its existing parent directories for unexpected write access, symlinks,
Windows junctions and Git checkouts. Resolve any concerns with the owner.
Verify permissions before restoring private data. Both procedures preserve
an existing repository list.

Save `settings.yaml` and `repositories.yaml` as UTF-8. The runner accepts
UTF-8 with or without a byte order mark (BOM).

### macOS, Linux and WSL

```sh
config="$HOME/.config/open-factory"
state="$HOME/.local/state/open-factory"
(
	umask 077
	mkdir -p "$config" "$state/enterprise" "$state/experiment" || exit 1
	set -C
	if [ ! -e "$config/repositories.yaml" ]; then
		printf 'enterprise: []\nexperiment: []\n' > "$config/repositories.yaml"
	fi
)
```

Check the new directories and repository list.

```sh
ls -ld "$config" "$state" "$state/enterprise" "$state/experiment"
ls -l "$config/repositories.yaml"
```

Expect owner-only access on new directories (`700`) and the repository
list (`600`). Flag wider permissions on existing files for review.
On macOS, use `ls -lde` on the private directories and files as well.
An access control list can grant access even with these modes. Review
any entries granting other accounts access, including inherited entries,
with the owner before proceeding. Preserve existing access rules.

### Native Windows

Use the current user's local application data directory. Check inherited
permissions on existing folders with `Get-Acl`. Confirm that only the
owner and trusted system administrators have access.

```powershell
$root = Join-Path $env:LOCALAPPDATA 'open-factory'
$config = Join-Path $root 'config'
$state = Join-Path $root 'state'
$registry = Join-Path $config 'repositories.yaml'
$directories = @(
	$config
	(Join-Path $state 'enterprise')
	(Join-Path $state 'experiment')
)
foreach ($directory in $directories) {
	[System.IO.Directory]::CreateDirectory($directory) | Out-Null
}
if (-not (Test-Path -LiteralPath $registry -ErrorAction Stop)) {
	New-Item -Path $registry -ItemType File -Value "enterprise: []`nexperiment: []`n" -ErrorAction Stop | Out-Null
}
```

Check the file and Windows access rules in the same PowerShell session.

```powershell
Get-Item -LiteralPath $registry -ErrorAction Stop | Format-List FullName, Length, Attributes
$paths = @($root, $state, $registry) + $directories
Get-Acl -LiteralPath $paths -ErrorAction Stop | Format-List Path, Owner, AccessToString
```

Confirm the repository list is a regular file. Review inherited access as
well as explicit grants. Flag unexpected access for the owner before adding
private data. Preserve existing permissions.

### Restore selected private settings

To migrate from another computer, ask the owner to transfer
`repositories.yaml` and, if needed, `settings.yaml` from the old
`$config`. Use an approved encrypted transfer to a private folder outside
Git. Exclude credentials, run history, databases and run approvals.

Review the transferred files locally. Keep a private backup of each
existing file before editing it. If either YAML file uses UTF-16 or a
legacy encoding, open it with its original encoding in a local editor,
save it as UTF-8 and check that non-ASCII paths are intact.

Give `settings.yaml` the same private permissions as `repositories.yaml`.
On Unix, if the file is missing, run
`(umask 077 && touch "$config/settings.yaml")` before adding settings.

Merge only the owner's selected settings into `$config/settings.yaml`.
Recheck executable paths on this computer and leave out settings for
tools absent from the [current routes](README.md#select-a-profile).
On an existing installation, keep unrelated settings and ask the owner
before removing obsolete entries.
For PowerShell edits, use the [UTF-8 commands below](#edit-yaml-in-powershell).
Register checkouts in step 5.

### Edit YAML in PowerShell

Windows PowerShell 5.1 [writes UTF-16LE by default](https://learn.microsoft.com/powershell/module/microsoft.powershell.core/about/about_character_encoding)
with `Out-File`, `>` and `>>`. Use a UTF-8 editor or specify `-Encoding UTF8`
when reading and writing either file in PowerShell 5.1 or 7.

Use `$path = $registry` for the repository list or
`$path = Join-Path $config 'settings.yaml'` for settings. For an existing
UTF-8 file, read the complete text privately before editing it. For a new
file, skip the read and prepare its full contents in `$yaml`.

```powershell
$yaml = Get-Content -LiteralPath $path -Raw -Encoding UTF8 -ErrorAction Stop
```

The next command replaces the file contents. Run it only after checking
that `$yaml` includes all existing settings to keep and the approved edits.

```powershell
Set-Content -LiteralPath $path -Value $yaml -Encoding UTF8 -NoNewline -ErrorAction Stop
```

### Record the selected profile

Record the owner's default profile in `$config/settings.yaml`. Use
`enterprise` or `experiment`. If both are requested, confirm the default.
For experiments alone, use `profile: experiment` without enterprise settings.
Omit `executables` unless a tool needs a machine-specific path. This example
selects the Codex CLI bundled with ChatGPT on macOS.

```yaml
profile: enterprise
executables:
  codex: '/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex'
```

For enterprise, the optional executable keys are `codex`, `claude`, `acli`,
`twg` and `gh`. For experiments, use `opencode` and `gh`. Keep all overrides in one
`executables` mapping. A successful `init` checks the registered checkouts
and prepares the database. It does not launch an agent or verify sign-in.

Enterprise keeps its existing Jira host defaults. To allow another Jira
site, add its exact DNS hostname to the optional top-level `jiraHosts` list
in private `settings.yaml`. Use hostnames only, without a wildcard, URL,
path or port. Both `/browse/` and `/jira/browse/` URLs work on configured
custom sites. The dashboard keeps the path you paste.

```yaml
jiraHosts:
  - tickets.example.invalid
```

Omit `jiraHosts` or use `jiraHosts: []` for the default sites only. Restart
the dashboard after saving the file. The experiment profile accepts only
GitHub issues from repositories registered under `experiment`.

## 4. Check the requested tools

Check only the tools requested for each profile. Private `executables`
settings do not change the shell's search order. Verify each configured
absolute path before running it. Substitute that path for the command
name in every example, including sign-ins. If no path is set, use
`command -v codex` or `Get-Command codex -All`, replacing `codex` with the
relevant command. On native Windows, check the actual `.exe` path.
PowerShell aliases and script wrappers can resolve differently from the runner.

For missing tools, use the vendor's installation instructions with the
owner's approval. Check for command name conflicts before installing.
Let the owner handle any sign-in. Never ask for tokens in chat or copy
credentials from another machine. Run the checks without sending a prompt.

The runner calls live agents for research, planning, implementation and
[independent review](README.md#decide-on-a-live-change). Do not run
`research`, `plan`, `revise --agent`, `implement`, `review-change --agent` or the repository
[`verify` checks](README.md#verify-the-staged-change) during setup.

| Profile | Tool and command | Live runner support | Role |
| --- | --- | --- | --- |
| Enterprise | [Teamwork Graph CLI](https://developer.atlassian.com/cloud/twg-cli/) `twg` | Jira dashboard intake | Read the summary and description from the site in the ticket URL. |
| Both | [GitHub CLI](https://cli.github.com/) `gh` | GitHub dashboard intake | Read the issue title and body from GitHub.com. |
| Enterprise | [Codex](https://developers.openai.com/codex/cli/) `codex` | Plans, revises, implements and reviews | Primary implementer and backup reviewer. |
| Enterprise | [Claude Code](https://code.claude.com/docs/en/setup) `claude` | Plans, revises, implements and reviews | Primary reviewer and fallback when Codex could not start. |
| Enterprise | [Rovo Dev](https://support.atlassian.com/rovo/docs/install-and-run-rovo-dev-cli-on-your-device/) `acli` | [Internal research](README.md#research-an-internal-question) | Search Jira and Confluence with dated citations. |
| Experiment | [OpenCode](https://opencode.ai/docs/) `opencode` | [Personal experiments](README.md#run-a-personal-experiment) on macOS | Plan, revise, implement and review using verified free models. |

Dashboard intake needs only the CLI for your chosen tracker. Use its normal
sign-in flow and an account with read access to the ticket. Check that
`twg jira workitem get --help` or `gh api --help` works in the terminal
that launches the dashboard. Keep credentials out of factory settings.

Linux, WSL and native Windows support manual experiment plans and
simulations. Live OpenCode requires macOS process isolation. Skip
OpenCode installation on other systems.

### Verify Codex for enterprise use

Read `executables.codex` from `$config/settings.yaml` first. Use its verified
absolute path, including the filename. A broken override stops planning.
Without an override the runner looks for `codex` in absolute directories
on `PATH`. On native Windows it requires `codex.exe`. If your shell selects
an alias, script wrapper or a different version, record the full path of
the approved executable.

In a Unix shell, set `codexPath='VERIFIED-PATH-OR-COMMAND'` with the
selected value. Run all checks with the same executable.

```sh
"$codexPath" --version
"$codexPath" login status
"$codexPath" exec --help
```

In PowerShell, set `$codexPath = 'VERIFIED-PATH-OR-COMMAND'` with the
selected value. Use the call operator for paths with spaces.

```powershell
& $codexPath --version
& $codexPath login status
& $codexPath exec --help
```

If signed out, ask the owner to run `"$codexPath" login` or
`& $codexPath login` in the same shell. Repeat the status check.

If the path is stale or the CLI rejects a configured reasoning level,
check other versions with `type -a codex` in Bash or Zsh, or
`Get-Command codex -All` in PowerShell. On macOS, also check the app path
in step 3. Repeat the checks with each candidate's full path. Confirm
the working path with the owner before updating the private override.
Preserve the owner's model settings.

Check that `exec` supports `--sandbox read-only`, `--ephemeral`,
`--disable` and `--output-last-message`. Review any configured hooks and
MCP servers with the owner before [live planning](README.md#draft-an-enterprise-plan).
Avoid `plan` and `revise --agent` during setup. Both can send data to Codex or Claude
Code and may consume credits.

### Verify Claude Code for review and fallback

Check `executables.claude` using the same path rules as Codex. The
profile calls this tool `claude-code`. Its CLI is `claude` on Unix or
`claude.exe` on native Windows. With an override, substitute its verified
absolute path for each command below. Use `&` before a quoted path in
PowerShell.

```sh
claude --version
claude auth status
claude --help
```

If signed out, ask the owner to run `claude auth login` with the same
executable. Confirm support for `--print`, `--safe-mode`, `--strict-mcp-config`,
`--no-session-persistence`, `--permission-mode plan`, `--permission-prompts none`,
`--tools` and `--output-format json`. Report any missing options.
For enterprise planning and implementation, the runner can switch to Claude
only when it confirms Codex did not start. For independent review, it
tries Claude first unless Claude contributed to the change.

### Verify Rovo Dev for internal research

The first Rovo Dev command can download a plug-in for the current
Atlassian CLI version. Confirm approval before that download. Use
`executables.acli` for a private absolute override. Keep account details
and configuration output private.

```sh
acli rovodev --version
acli rovodev auth status
acli rovodev run --help
```

If unauthorised, ask the owner to run `acli rovodev auth login` and
repeat the status check. Confirm that the run command supports
`--config-file`, `--output-schema` and `--output-file` for non-interactive
use. Check the [tool permissions](https://support.atlassian.com/rovo/docs/manage-rovo-dev-cli-settings/)
on the installed version. Research needs `open_files` and read-only Jira
and Confluence searches. The runner validates the private JSON result file
and discards console output. Leave research unavailable if these capabilities
cannot be confirmed. Never enable unrestricted tool execution or run
`research` during setup.

Rovo cannot prompt for a billing site during a factory run. Its isolated
configuration also omits the site from the interactive CLI. Match the
owner's selected billing site to its Atlassian Cloud ID. If the site is
unclear, ask the owner before selecting one. Record that UUID as the
top-level `rovoBillingCloudId` in private `settings.yaml`. Keep it out
of Git and setup reports. The runner passes it to Rovo as
`BILLING_CLOUD_ID`. You can instead set that environment variable for
the research command. If both values are set they must agree. The site
determines billing. It does not restrict which sites a search can access.

### Verify free OpenCode models for experiments

Skip this section for an enterprise-only machine. On Linux, WSL or Windows
leave `freeModels` unset and use [simulation](README.md#simulate-a-change).
On a personal Mac, check for `/usr/bin/sandbox-exec`, `/usr/bin/curl`
and the native single-file OpenCode executable. Use a version supporting
[the current policies](https://opencode.ai/docs/policies/#upgrading-from-integration-use)
(2.2.3 or later). Shell and Node launchers cannot run under this profile.

Run these [OpenCode checks](https://opencode.ai/docs/cli/commands/) in a
personal environment without work credentials, integrations or skills.
If both profiles were requested, keep the environments separate.
Keep account details private. Do not add billing details or credits.
If a check fails, leave experiments disabled.

```sh
opencode --version
opencode serve --help
opencode run --help
```

Require `serve --stdio` with an explicit host and port, and `run` with
`--server`, `--model` and JSON output. Do not start a server during setup.
Do not run `opencode models` or `opencode auth list` for this check.
The CLI can start a persistent server. The runner checks the isolated
model list when a live stage starts. Find an `opencode/<model-id>` listed as free in the
[pricing table](https://opencode.ai/docs/console/models/#pricing).
Check the exact ID in the [public catalogue](https://opencode.ai/inference/v1/models).
Replace `MODEL-ID` below with the part after `opencode/`. Prices can change.

On Unix with `curl` and `jq`, inspect the matching entry. If either tool
is missing, open the catalogue in a browser and inspect the same fields.

```sh
model='MODEL-ID'
curl -q -fsSL https://opencode.ai/inference/v1/models |
	jq -e --arg id "$model" '.data[] | select(.id == $id) | {id, name, status, owned_by, type, recommended_api, api, capabilities, cost}'
```

In PowerShell, inspect the entry with its nested prices.

```powershell
$model = 'MODEL-ID'
$catalogue = Invoke-RestMethod -Uri 'https://opencode.ai/inference/v1/models' -ErrorAction Stop
$catalogue.data | Where-Object { $_.id -ceq $model } | ConvertTo-Json -Depth 20
```

Require one matching entry with `owned_by` set to `opencode`,
`recommended_api` set to `chat-completions`, the Chat Completions base URL
`https://opencode.ai/inference/openai/v1`, `type` set to `chat` and
`capabilities.tools.supported` set to `true`. Exclude entries with status
`deprecated` or `disabled`. Require `api["chat-completions"].sdk.opencodeai`
to be `@opencode/ai/providers/openai-compatible`. Check that
`cost.text.input.price`, `cost.text.output.price` and every applicable
cache or other usage charge are zero. A free label alone is insufficient.

Record the approved IDs in preference order in private `settings.yaml`.
One verified model is enough to start. Replace these examples after
checking current prices. Omit `executables` if the native binary is already
on `PATH`. Preserve unrelated settings.

```yaml
profile: experiment
freeModels:
  - opencode/big-pickle
  - opencode/deepseek-v4.1-flash-free
executables:
  opencode: '/Users/example/.opencode/bin/opencode'
```

The runner uses a fresh signed-out home, a private loopback server and a
local relay. The native worker can read the experiment checkout and use
read, glob and grep. The relay uses system curl with a clean environment
and needs direct HTTPS access to the [pricing document](https://opencode.ai/docs/console/models.md),
the public catalogue and OpenCode's Chat Completions endpoint. It verifies
the model and price before forwarding each request. It accepts a result
only if usage confirms free billing and zero cost. An incompatible CLI,
unavailable isolation or unverifiable prices stop live work. Never supply
a paid key or substitute another provider to make a check pass.

Free providers may retain inputs or use them for training. Keep work
material and secrets out of the entire experiment checkout and requests.
Setup and `init` do not test inference.

## 5. Register approved checkouts

Ask for the profile and absolute path of each checkout. On a replacement
computer, use the owner's private repository list as a reference. Resolve
each path again before using its profile. Never infer permission from the
contents of a parent directory.

For each supplied path, set `checkout='/home/example/work/example-service'`
in a Unix shell or `$checkout = 'C:/Users/example/work/example-service'` in
PowerShell. Replace the example with the actual path. Run
`git -C "$checkout" rev-parse --show-toplevel`. Verify the forge, owner,
and repository name against the local `origin`. For both `demo.git` and
`demo/.git`, register the name as `demo`. Preserve any nested groups in
`owner`. Keep remote URLs private and leave Git remotes unchanged.
Preserve the current branch and all uncommitted files.

Back up any existing repository list privately. Merge approved entries in
`$config/repositories.yaml` by forge, owner, and name. Check with the owner
before replacing a path. The example uses fictional data.

```yaml
enterprise:
  - codeForge: bitbucket
    owner: example-team
    name: example-service
    path: '/Users/example/work/example-service'
experiment: []
```

Use the absolute path reported by Git on the destination. For Linux or WSL,
an example is `'/home/example/work/example-service'`. On Windows, use
`'C:/Users/example/work/example-service'`. Keep the single quotes in YAML.
Double any apostrophe inside a quoted path.
Do not copy a drive letter into a WSL path or use shell variables in YAML.

When migrating between operating systems, you can keep the inactive
profile's absolute Unix, Windows drive or UNC paths in the registry.
Before selecting that profile, verify its checkouts with Git on this
machine and update the paths with the owner's approval.

The runner checks both lists for relative paths, duplicate repository
identities and duplicate registered paths. It resolves checkout paths
only for the selected profile, so an inactive network drive can stay
offline. It detects duplicate link targets within a profile when you
select it. Use direct paths because the runner cannot compare the targets
of two different symbolic links across profiles.

Use the same fields for a personal repository under `experiment`. Include
both profile lists. Write `[]` for an unused profile, as shown above.
The runner rejects missing, blank or `null` lists even for the inactive
profile. Keep each repository in one profile, including other clones and
worktrees of the same repository. Never register work repositories for
experiments.

## 6. Verify the setup

From the factory checkout, check `cargo --version` and `rustc --version`.
The [runner](runner/Cargo.toml) requires stable Rust 1.89 or later. If
either command is missing, install the stable toolchain with
[rustup](https://rustup.rs/) after obtaining the owner's approval. If
the compiler is older, update the toolchain with the owner's approval.
Reopen the shell if needed and recheck both versions. Cargo uses the committed
lockfile and compiles the bundled SQLite library. Confirm the owner's
approval before installing tools or fetching dependencies.

| System | Build prerequisites |
| --- | --- |
| macOS | Check `xcode-select -p`. Install the Command Line Tools from step 1 if missing. |
| Linux and WSL | Check `cc --version`. Install `build-essential` on Debian or Ubuntu, or `gcc` on Fedora. |
| Native Windows | Use the MSVC Rust toolchain and Visual Studio Build Tools with the Desktop development with C++ workload and Windows SDK. Prefer Rust 1.100 or later so [verification](README.md#verify-the-staged-change) can assign checks to a Windows job before they start. |

Run the definition and runner tests together from the repository root.
Cargo may download dependencies on the first run. Once the dependencies
are cached, add `--offline` to the Cargo command. The definition tests
read Warp's JSON schemas directly from this checkout.

```sh
cargo test --locked --manifest-path factory/runner/Cargo.toml
git status --short --branch
git ls-files --error-unmatch factory/SETUP.md factory/runner/Cargo.toml factory/runner/Cargo.lock
```

Expect all tests to pass, a clean working tree and the tracked paths.
The tests check Warp schema compatibility, profile routes and local plan
review with disposable repositories. On Unix the CLI tests use local
stand-ins and synthetic data. They do not check private settings or sign-ins.
Report skipped tests. If a suite fails or cannot run,
report the reason and mark validation incomplete.

Repeat the permission checks from step 3 for both YAML files. On Unix,
run `ls -l "$config/settings.yaml"` too. On Windows, include
`(Join-Path $config 'settings.yaml')` in `$paths` before calling `Get-Acl`.
Verify each path in the requested profiles and check both lists for overlap.

### Initialise and verify each requested profile

The runner recognises GitHub, Bitbucket Cloud and GitLab.com origins over
SSH or HTTPS. Each registered checkout needs a commit on `HEAD`. Use the
absolute root and a single `origin` URL for each checkout. Each environment
needs only the checkouts for the profiles you are setting up there.

The runner rejects additional hard links to `settings.yaml`,
`repositories.yaml` or `runs.sqlite3` on Unix and Windows. If it reports
one, check the other file locations with the owner before removing any links.
On Windows, confirm the inherited access rules in step 3 before continuing.
The runner checks Unix permissions but cannot verify Windows ACLs.

Each command reads `profile` from `$config/settings.yaml`. Step 3 prepares
both state directories. Run `init` and `status` for each requested profile.

For **one profile**, run the checks below once with that profile selected.
For **both profiles in separate environments**, do this in each environment
using its own settings and state.

For **both profiles sharing one settings file**, follow these steps.

1. Run the checks below for the owner's agreed default profile.
2. Save a private copy of the current `settings.yaml`. Temporarily change
   only the top-level `profile` to the other value (`enterprise` or
   `experiment`). Preserve UTF-8, all other settings and file permissions.
   In PowerShell, follow the [YAML editing steps](#edit-yaml-in-powershell).
   Repeat the checks for the second profile.
3. Restore the saved settings and permissions **even if a check fails**.
   Confirm the default is selected and run `status` again before finishing
   or reporting a failure.

Run these commands from the factory checkout. Check that `init` succeeds
before running `status`. In PowerShell, check that `$LASTEXITCODE` is zero
after each command.

```sh
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- init
cargo run --quiet --locked --manifest-path factory/runner/Cargo.toml -- status
```

For each profile, match the name and checkout count from `init` against
its list in `repositories.yaml`. Check `$state/enterprise/runs.sqlite3`
for enterprise and `$state/experiment/runs.sqlite3` for experiments.
Confirm owner-only access on Unix or review the file's ACL on Windows.
`status` must succeed and show only that profile's runs. A new database
has no runs. The Rust runner reads the existing SQLite format. Repeating
`init` preserves plans, revisions and decisions. On an existing installation,
older runs marked `retired` are read-only. Keep their records and worktrees
intact. Continuing that work requires a new request and a fresh plan decision
after setup. See [resuming a workflow](README.md#resume-a-workflow-after-an-interruption).
Keep all state files outside Git and migration bundles.
These checks make no agent calls. Leave [plan review](README.md#review-a-plan-locally)
to the owner.

### Run the command on Windows

From the factory repository root, build the standalone executable in
PowerShell. Select the host platform and output directory explicitly so
custom Cargo settings cannot select an older binary. Keep the resulting
absolute path for use in the same terminal.

```powershell
$rustTarget = (rustc -vV | Select-String '^host: (.+)$').Matches[0].Groups[1].Value
if ($LASTEXITCODE -ne 0 -or -not $rustTarget) { throw 'Cannot identify the Rust host' }
cargo build --locked --release --manifest-path factory/runner/Cargo.toml --target $rustTarget --target-dir factory/runner/target
if ($LASTEXITCODE -ne 0) { throw 'Factory build failed' }
$factory = (Resolve-Path -LiteralPath ".\factory\runner\target\$rustTarget\release\factory.exe" -ErrorAction Stop).Path
& $factory status
```

Use `& $factory` in place of `factory` in the guide. The explicit
`--target-dir` overrides `CARGO_TARGET_DIR` for this build.
For WSL, follow the Linux instructions below.

### Make the command available across checkouts on macOS and Linux

For a per-user installation, check `command -v factory` and confirm that
`$HOME/.local/bin` is on the owner's `PATH`. If another command or file
already uses that name, confirm which installation to keep before replacing
anything. From the factory repository root, for a fresh installation run

```sh
rust_target=$(rustc -vV | sed -n 's/^host: //p')
binary="factory/runner/target/$rust_target/release/factory"
test -n "$rust_target" &&
cargo build --locked --release --manifest-path factory/runner/Cargo.toml --target "$rust_target" --target-dir factory/runner/target &&
mkdir -p "$HOME/.local/bin" &&
install -m 700 "$binary" "$HOME/.local/bin/factory" &&
cmp "$binary" "$HOME/.local/bin/factory"
```

In a fresh terminal, check `command -v factory` and run `factory status`
from a registered checkout. The command uses the same private registry
and database from every directory. Register each new repository in step 5
and run `factory init` again. After a runner or bundled workflow update,
rebuild and reinstall the executable.

### Report the setup

Report the branch, upstream counts, identity match, test result and final
default profile. For each requested profile, report whether `init`, `status`
and the database permission check passed, failed or were skipped. Include
the repository count, CLI versions, missing tools and outstanding sign-ins.
For enterprise, report whether planning, independent review and internal
research have the required tools. For experiments, give the free-model
check result. Report setup only.
Omit private names, paths, credentials and raw command output.
