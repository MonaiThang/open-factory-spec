"""Resolve private factory settings and identify local Git checkouts."""

import os
import re
import stat
import subprocess
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit

from ruamel.yaml import YAML

PROFILES = ("enterprise", "experiment")
FORGES = {
    "github.com": "github",
    "ssh.github.com": "github",
    "bitbucket.org": "bitbucket",
    "ssh.bitbucket.org": "bitbucket",
    "altssh.bitbucket.org": "bitbucket",
    "gitlab.com": "gitlab",
}


class SetupError(Exception):
    """A message that can be displayed without exposing private settings."""


def check_location(path):
    if not path.is_absolute() or path.resolve() != path:
        raise SetupError("Use a direct, absolute path for private storage.")
    if any((parent / ".git").exists() for parent in (path, *path.parents)):
        raise SetupError("Keep factory settings and state outside Git checkouts.")
    if os.name != "nt":
        for parent in path.parents:
            if not parent.exists():
                continue
            info = parent.stat()
            shared = info.st_mode & 0o022 and not info.st_mode & stat.S_ISVTX
            if info.st_uid not in (0, os.getuid()) or shared:
                raise SetupError(
                    "Check ownership and write access above private storage."
                )


def private_path(path, *, directory=False):
    check_location(path)
    if directory:
        if not path.is_dir():
            raise SetupError("Missing private directory. Follow factory/SETUP.md.")
    elif not path.is_file() or path.stat().st_nlink != 1:
        raise SetupError("Expected a private, regular file with no other links.")
    info = path.stat()
    if os.name != "nt" and (info.st_uid != os.getuid() or info.st_mode & 0o077):
        raise SetupError("Private storage must be owned by you with owner-only access.")


def read_config(path):
    private_path(path)
    data = YAML(typ="safe", pure=True).load(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise SetupError("Expected a YAML mapping in the private configuration.")
    return data


def registration(entry):
    if not isinstance(entry, dict):
        raise SetupError("Invalid repository entry.")
    values = [entry.get(key) for key in ("codeForge", "owner", "name", "path")]
    if not all(isinstance(v, str) and v and v.strip() == v for v in values):
        raise SetupError("Each repository needs a forge, owner, name and path.")
    forge, owner, name, path = values
    if forge not in FORGES.values() or not Path(path).is_absolute():
        raise SetupError("Unsupported forge or non-absolute checkout path.")
    return Path(path).resolve(), f"{forge}/{owner}/{name}".casefold()


@dataclass(frozen=True)
class Settings:
    profile: str
    state: Path
    checkouts: dict[Path, str]

    @property
    def database(self):
        return self.state / self.profile / "runs.sqlite3"


def load_settings():
    if os.name == "nt":
        root = Path(os.environ.get("LOCALAPPDATA", "")) / "open-factory"
        config, state = root / "config", root / "state"
    else:
        config = Path.home() / ".config/open-factory"
        state = Path.home() / ".local/state/open-factory"
    private_path(config, directory=True)
    profile = read_config(config / "settings.yaml").get("profile")
    if profile not in PROFILES:
        raise SetupError("Select enterprise or experiment in settings.yaml.")
    registry = read_config(config / "repositories.yaml")
    if set(registry) != set(PROFILES):
        raise SetupError(
            "Provide enterprise and experiment lists in repositories.yaml."
        )

    paths, identities = set(), set()
    selected = {}
    for group, entries in registry.items():
        if not isinstance(entries, list):
            raise SetupError("Each profile needs a repository list.")
        for entry in entries:
            path, identity = registration(entry)
            if identity in identities or path in paths:
                raise SetupError(
                    "Register each repository and path once across profiles."
                )
            paths.add(path)
            identities.add(identity)
            if group == profile:
                selected[path] = identity
    return Settings(profile, state, selected)


def git(path, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_TERMINAL_PROMPT="0", GIT_NO_LAZY_FETCH="1")
    try:
        result = subprocess.run(
            ["git", "-C", str(path), *args],
            capture_output=True,
            text=True,
            timeout=15,
            env=env,
        )
    except subprocess.TimeoutExpired:
        raise SetupError("Git timed out while verifying the checkout.") from None
    if result.returncode or len(result.stdout.splitlines()) != 1:
        raise SetupError("Cannot verify the Git root, single origin or base commit.")
    return result.stdout.rstrip("\n")


def origin_identity(remote):
    if "://" not in remote:
        # Git also accepts SSH URLs in scp form.
        match = re.fullmatch(r"(?:[^@/]+@)?([^:/]+):(.+)", remote)
        if not match:
            raise SetupError("Unsupported Git origin.")
        remote = f"ssh://{match[1]}/{match[2]}"
    url = urlsplit(remote)
    if url.scheme not in {"ssh", "https"} or url.query or url.fragment:
        raise SetupError("Use an SSH or HTTPS Git origin.")
    forge = FORGES.get(url.hostname)
    project = url.path.strip("/").removesuffix(".git")
    if not forge or "/" not in project:
        raise SetupError("Unrecognised Git host or project.")
    return f"{forge}/{project}".casefold()


def checkout(settings, path):
    identity = settings.checkouts.get(path)
    if not identity or not path.is_dir():
        raise SetupError("Unknown or missing checkout for the selected profile.")
    if Path(git(path, "rev-parse", "--show-toplevel")).resolve() != path:
        raise SetupError("Register the checkout root.")
    if origin_identity(git(path, "remote", "get-url", "--all", "origin")) != identity:
        raise SetupError("The checkout origin differs from the private registration.")
    return identity, git(path, "rev-parse", "--verify", "HEAD^{commit}")
