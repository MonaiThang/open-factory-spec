# Set up the personal factory on another Mac

Give the setup agent this prompt. Replace the profile choice before you send it.

> Set up `MonaiThang/open-factory-spec` on this Mac for [enterprise, experiment,
> or both]. Follow `factory/SETUP.md` on `feature/monai-personal-factory`.
> Use the supplied Git bundle if the branch is unpublished.
> Ask me for missing checkout paths and tool approvals. Preserve existing
> settings. Report what you verified and what still needs attention. Keep
> private details out of Git.

This revision prepares the checkout and private configuration. The local
runner is still pending. Stop after the setup checks. Do not start a coding
job, enable a trigger, or create an approval database by hand.

## 1. Check out the personal branch

Run `git --version` in Terminal. If Git is missing, install the Xcode Command
Line Tools with `xcode-select --install` and wait for installation to finish.

Choose one checkout method. Stop if a command fails. Warp's `main` contains
only the specification.

### Clone the published branch

From the parent directory for the new checkout, run these commands.

```sh
git clone --branch feature/monai-personal-factory https://github.com/MonaiThang/open-factory-spec.git
cd open-factory-spec
```

### Transfer an unpublished branch

On the source Mac, check that the branch contains the reviewed setup guide.
Bundles include commit messages, author and committer details, and earlier
file versions. Check the full branch history for private information before
transfer. Keep the private configuration separate.
If the bundle already exists, choose a fresh filename on both Macs.

```sh
git cat-file -e feature/monai-personal-factory:factory/SETUP.md
git bundle create "$HOME/monai-factory.bundle" feature/monai-personal-factory
```

Have the owner transfer the bundle to the new Mac's home directory.
On the new Mac, clone the bundle and point `origin` at the fork.

```sh
git clone --branch feature/monai-personal-factory "$HOME/monai-factory.bundle" open-factory-spec
cd open-factory-spec
git remote set-url origin https://github.com/MonaiThang/open-factory-spec.git
```

### Reuse an existing checkout

Confirm that `origin` points to the personal fork. Run `git status --short --branch`.
If you find local changes, leave that checkout untouched. Use a fresh clone
in another directory. Do not stash or reset the owner's work.

In a clean checkout, run `git fetch origin` and `git switch feature/monai-personal-factory`.
If the branch exists only on another Mac, use the bundle method instead.
If the remote branch exists, run
`git merge --ff-only origin/feature/monai-personal-factory`.
Stop if the branches have diverged.

### Verify the Warp remote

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

## 2. Check the requested tools

Check only the selected profiles. Use `command -v` to find each executable.
For missing tools, use the vendor's installation instructions with the
owner's approval. Let the owner sign in through each tool. Never ask for
tokens in chat or copy credentials from another machine.

| Profile | Check | Use |
| --- | --- | --- |
| Enterprise | `command -v codex` | [Codex](https://developers.openai.com/codex/cli/) handles ordinary coding tasks first. |
| Enterprise | `command -v claude` | [Claude Code](https://code.claude.com/docs/en/overview) reviews changes and takes over eligible failed tasks. |
| Enterprise | `command -v acli` | Use [Rovo Dev](https://support.atlassian.com/rovo/docs/install-and-run-rovo-dev-cli-on-your-device/) only to search internal knowledge sources and return source links. |
| Enterprise | `command -v grok` | [Grok Build](https://docs.x.ai/build/overview) handles approved triggers and specialist skills from the private list. |
| Experiment | `command -v opencode` | [OpenCode](https://opencode.ai/docs/cli/) handles personal experiments exclusively. |

For enterprise tools, preserve native model settings. Verify that the
Atlassian CLI includes `acli rovodev`. Check that Grok can find the required
skills. Record any missing skill as a blocker for that task. A binary
named `grok-build` may point to an editor. Check the actual `grok` executable.

For experiments, use a personal environment without work credentials,
internal integrations, or enterprise skills. Compare the [pricing table](https://opencode.ai/docs/console/models/#pricing)
with the [live catalogue](https://opencode.ai/inference/v1/models). Choose
only available OpenCode chat models that support tools and have zero input,
output, and applicable cache charges. Check auxiliary models, including
session titles and subagents. If any price is uncertain or a paid fallback
remains possible, leave experiments disabled. Free providers may retain inputs.

## 3. Create private storage

Before writing files, check the paths below. If a target is a symlink or
lies inside a Git checkout, resolve the location with the owner first.
Run this block in one terminal. It leaves existing files intact.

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

To migrate from another Mac, ask the owner to transfer `repositories.yaml`,
optional `settings.yaml`, and selected folders from `skills/` in the old
`$config`. Use an approved encrypted transfer to a private folder outside
Git. Exclude credentials, run history, databases, and approvals.

Review the transferred files locally. Merge only the settings and skills
the owner selects into `$config/settings.yaml` and `$config/skills/`.
Keep a private backup of each existing file before editing it. If no files
are available, skip the optional settings and register checkouts from scratch.

## 4. Register approved checkouts

Ask for the profile and absolute path of each checkout. On a replacement
Mac, use the owner's private repository list as a reference. Resolve every
path again. Never infer permission from the contents of a parent directory.

For each supplied path, set `checkout` to that path and run
`git -C "$checkout" rev-parse --show-toplevel`. Verify the forge, owner,
and repository name against the local `origin`. Keep remote URLs private.
Preserve the current branch and all uncommitted files.

Back up any existing repository list privately. Merge approved entries in
`$config/repositories.yaml` by forge,
owner, and name. Check with the owner before replacing a path. The example
uses fictional data.

```yaml
enterprise:
  - codeForge: bitbucket
    owner: example-team
    name: example-service
    path: /Users/example/work/example-service
experiment: []
```

Use the same fields for a personal repository under `experiment`. Leave
unused lists empty. Keep each repository in one profile, including other
clones and worktrees of the same repository. Never register work repositories
for experiments.

## 5. Verify the setup

From the factory checkout, run these checks in the same terminal.

```sh
git status --short --branch
git ls-files --error-unmatch factory/SETUP.md
ls -ld "$config" "$config/skills" "$state" "$state/enterprise" "$state/experiment"
ls -l "$config/repositories.yaml"
```

Confirm setup left the checkout unchanged. Expect owner-only access on new
directories (`700`) and the repository list (`600`). Flag wider permissions
on existing files for review. Verify each registered path and check for
overlap between profiles.

Report the branch, upstream counts, number of approved repositories per
profile, missing tools, and outstanding sign-ins. Distinguish a prepared
Mac from a verified factory run. Omit private names, paths, and credentials.
