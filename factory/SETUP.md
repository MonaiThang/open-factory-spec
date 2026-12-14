# Set up the personal factory on macOS, Linux or Windows

Give the setup agent this prompt. Replace the profile choice before you send it.

> Set up `MonaiThang/open-factory-spec` on this computer for [enterprise,
> experiment, or both]. Identify the operating system and shell. Follow
> `factory/SETUP.md` on `feature/monai-personal-factory`.
> Use the supplied Git bundle if the branch is unpublished.
> Ask me for missing checkout paths and tool approvals. Preserve existing
> settings. Report what you verified and what still needs attention. Keep
> private details out of Git.

This guide prepares the checkout and private configuration for the
[personal factory](README.md). The local runner is still pending. Stop
after the setup checks. Do not start a coding job, enable a trigger, or
create an approval database by hand.

## 1. Choose a shell and check Git

Run `git --version`. Use Git 2.23 or later for `git switch`. If Git is
missing, use the installation method for your system with the owner's approval.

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
as the signed-in user. Stop if a command fails.

## 2. Check out the personal branch

Choose one method below. The Git commands work in Unix shells and PowerShell.
Warp's `main` contains only the specification.

### Clone the published branch

Run this command from the parent directory for the new checkout.

```sh
git clone --branch feature/monai-personal-factory https://github.com/MonaiThang/open-factory-spec.git
```

### Transfer an unpublished branch

On the source computer, check that the branch contains the reviewed setup guide.
Bundles include commit messages, author and committer details, and earlier
file versions. Check the full branch history for private information before
transfer. Keep the private configuration separate.
If the bundle already exists, choose a fresh filename on both computers.

```sh
git cat-file -e feature/monai-personal-factory:factory/SETUP.md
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

In a clean checkout, run `git fetch origin` and `git branch --all`.
If the branch exists only on another computer, use the bundle method instead.
Otherwise, run `git switch feature/monai-personal-factory`.
If the remote branch exists, run
`git merge --ff-only origin/feature/monai-personal-factory`.
Stop if the branches have diverged.

### Verify the Warp remote

From the parent directory of a fresh clone, run `cd open-factory-spec`
in a Unix shell or `Set-Location -LiteralPath open-factory-spec` in PowerShell.
In the checkout, run `git remote`. If `upstream` is missing, add it once.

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

Git clones do not carry over repository-local identity settings. Before
committing, confirm the public username and [GitHub no-reply address](https://github.com/settings/emails)
with the owner. Replace both placeholders and set them only in this checkout.

```sh
git config --local user.name "YOUR-GITHUB-USERNAME"
git config --local user.email "YOUR-GITHUB-NOREPLY-ADDRESS"
```

Check `git var GIT_AUTHOR_IDENT` and `git var GIT_COMMITTER_IDENT` privately.
Stop if either identity differs from the approved one. Report only whether
they match. These settings apply to new commits.

## 3. Check the requested tools

Check only the selected profiles. For each command in the table, run
`command -v codex` in a Unix shell or `Get-Command -Name codex` in PowerShell,
replacing `codex` with the command name. Confirm the result points to the
intended tool in the selected environment.

For missing tools, use the vendor's installation instructions with the
owner's approval. Check for command name conflicts before installing.
Let the owner sign in through each tool. Never ask for tokens in chat
or copy credentials from another machine.

| Profile | Command | Use |
| --- | --- | --- |
| Enterprise | `codex` | [Codex](https://developers.openai.com/codex/cli/) handles ordinary coding tasks first. |
| Enterprise | `claude` | [Claude Code](https://code.claude.com/docs/en/setup) reviews changes and takes over eligible failed tasks. |
| Enterprise | `acli` | Use [Rovo Dev](https://support.atlassian.com/rovo/docs/install-and-run-rovo-dev-cli-on-your-device/) only to search internal knowledge sources and return source links. |
| Enterprise | `grok` | [Grok Build](https://docs.x.ai/build/overview) handles approved triggers and specialist skills from the private list. |
| Experiment | `opencode` | [OpenCode](https://opencode.ai/docs/) handles personal experiments exclusively. |

On Linux, Grok Build requires glibc 2.28 or later. If the distribution uses
musl, report Grok tasks as unavailable. On native Windows, use the standalone
OpenCode CLI binary for the machine's architecture.

### Verify enterprise tools

Preserve native model settings. The first Rovo Dev command can download a
plug-in for the current Atlassian CLI version. Confirm approval before
that download. Run these checks locally without submitting a prompt.
Report only versions and sign-in status. Keep account details and
configuration output private.

| Tool | Check | If the check fails |
| --- | --- | --- |
| Codex | `codex --version` and `codex login status` | For a configuration error, check other installed versions first. For a missing sign-in, ask the owner to run `codex login` with the selected executable. |
| Claude Code | `claude --version` and `claude auth status` | Ask the owner to run `claude auth login` if signed out. |
| Rovo Dev | `acli rovodev --version` and `acli rovodev auth status` | If unauthorised, ask the owner to run `acli rovodev auth login`. |
| Grok Build | `grok --version`, `grok whoami` and `grok inspect` | Read the sign-in message. `grok whoami` can exit successfully while signed out. Ask the owner to run `grok login` if needed. |

If Codex rejects a configured reasoning level, list installed versions with
`type -a codex` in Bash or Zsh, or `Get-Command codex -All` in PowerShell.
On macOS the ChatGPT app can include a newer CLI. Check each candidate
with its full path and record the compatible one in step 4. After any
sign-in, repeat the corresponding status check.

On macOS, `grok-build` can launch Cursor. The official Grok installer
can also replace an existing `agent` command. If that name is taken, use
a temporary home for the installer's command links, keep `GROK_HOME`
pointed at the owner's Grok directory, and link only `grok` into the user's
bin directory. Verify the original `agent` still resolves to the same tool.

Compare the skills in `grok inspect` with the owner's approved list in
step 4. Grok searches `~/.agents/skills/` and `~/.grok/skills/`. Installation
alone does not grant approval. Keep skill names and inspection output private.
Report the number of missing or disabled skills.

### Verify experiment tools

For experiments, use a personal environment without work credentials,
internal integrations, or enterprise skills. Compare the [pricing table](https://opencode.ai/docs/console/models/#pricing)
with the [live catalogue](https://opencode.ai/inference/v1/models). Choose
only available OpenCode chat models that support tools and have zero input,
output, and applicable cache charges. Check auxiliary models, including
session titles and subagents. If any price is uncertain or a paid fallback
remains possible, leave experiments disabled. Free providers may retain inputs.

## 4. Create private storage

Check the paths for your platform before writing files. If a target is a
symlink, a Windows junction, or inside a Git checkout, resolve the location
with the owner first. Run only the steps for your shell. Verify permissions
before you restore any private data. Both procedures preserve an existing
repository list.

### macOS, Linux and WSL

```sh
config="$HOME/.config/open-factory"
state="$HOME/.local/state/open-factory"
(
	umask 077
	mkdir -p "$config/skills" "$state/enterprise" "$state/experiment" || exit 1
	set -C
	if [ ! -e "$config/repositories.yaml" ]; then
		printf 'enterprise: []\nexperiment: []\n' > "$config/repositories.yaml"
	fi
)
```

Check the new directories and repository list.

```sh
ls -ld "$config" "$config/skills" "$state" "$state/enterprise" "$state/experiment"
ls -l "$config/repositories.yaml"
```

Expect owner-only access on new directories (`700`) and the repository
list (`600`). Flag wider permissions on existing files for review.

### Native Windows

Use the current user's local application data directory. Check that its
permissions restrict access to the owner and trusted system administrators.

```powershell
$root = Join-Path $env:LOCALAPPDATA 'open-factory'
$config = Join-Path $root 'config'
$state = Join-Path $root 'state'
$registry = Join-Path $config 'repositories.yaml'
$directories = @(
	(Join-Path $config 'skills')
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
$paths = @($root, $config, $state, $registry) + $directories
Get-Acl -LiteralPath $paths -ErrorAction Stop | Format-List Path, Owner, AccessToString
```

Confirm the repository list is a regular file. Review inherited access as
well as explicit grants. Flag unexpected access for the owner before adding
private data. Preserve existing permissions.

### Restore selected private settings

To migrate from another computer, ask the owner to transfer `repositories.yaml`,
optional `settings.yaml`, and selected folders from `skills/` in the old
`$config`. Use an approved encrypted transfer to a private folder outside
Git. Exclude credentials, run history, databases, and approvals.

Review the transferred files locally. Merge only the settings and skills
the owner selects into `$config/settings.yaml` and `$config/skills/`.
Keep a private backup of each existing file before editing it. If no files
are available, create the settings below and register checkouts from scratch.

### Record the selected profile

Record the owner's default profile in `$config/settings.yaml`. Use
`enterprise` or `experiment`. If both are requested, confirm the default.
Omit `executables` unless a tool needs a machine-specific path. Recheck
any paths copied from another computer. This example selects the Codex CLI
bundled with ChatGPT on macOS.

```yaml
profile: enterprise
specialistSkills:
  enterprise:
    grok-build: []
executables:
  codex: '/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex'
```

Use the same private permissions as `repositories.yaml`. On Unix, if the
file is missing, run `(umask 077 && touch "$config/settings.yaml")` before
editing it. Until the runner is available, use the recorded path explicitly
for checks. This file does not change the shell's command search order.

For enterprise use, add only the exact skill names the owner approves to
`specialistSkills.enterprise.grok-build` in this private file. Check each
name against `grok inspect` on this machine. A missing or empty list means
no specialist skills are approved. Keep this section out of experiment
settings and never copy skill names into the public checkout.

## 5. Register approved checkouts

Ask for the profile and absolute path of each checkout. On a replacement
computer, use the owner's private repository list as a reference. Resolve every
path again. Never infer permission from the contents of a parent directory.

For each supplied path, set `checkout='/home/example/work/example-service'`
in a Unix shell or `$checkout = 'C:/Users/example/work/example-service'` in
PowerShell. Replace the example with the actual path. Run
`git -C "$checkout" rev-parse --show-toplevel`. Verify the forge, owner,
and repository name against the local `origin`. Keep remote URLs private.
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
Do not copy a drive letter into a WSL path or use shell variables in YAML.

Use the same fields for a personal repository under `experiment`. Leave
unused lists empty. Keep each repository in one profile, including other
clones and worktrees of the same repository. Never register work repositories
for experiments.

## 6. Verify the setup

From the factory checkout, run these checks in the same shell.

```sh
git status --short --branch
git ls-files --error-unmatch factory/SETUP.md
```

Confirm setup left the checkout unchanged and Git tracks the guide.
Repeat the permission checks from step 4 for both YAML files. On Unix,
run `ls -l "$config/settings.yaml"` too. On Windows, include
`(Join-Path $config 'settings.yaml')` in `$paths` before calling `Get-Acl`.
Verify each registered path and check for overlap between profiles.

Report the branch, upstream counts, number of approved repositories per
profile, missing tools, and outstanding sign-ins. Distinguish a prepared
computer from a verified factory run. Omit private names, paths, and credentials.
