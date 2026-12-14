# /// script
# requires-python = ">=3.11"
# dependencies = ["ruamel.yaml>=0.18,<0.20"]
# ///
"""Exercise the local runner through its command-line interface."""

import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from contextlib import closing, contextmanager
from pathlib import Path
from stat import S_IMODE

from ruamel.yaml import YAML

ROOT = Path(__file__).resolve().parents[1]
RUNNER = ROOT / "run.py"
UUID = re.compile(r"^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$")


class RunnerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not shutil.which("git"):
            raise unittest.SkipTest("git is required for local repository fixtures")

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name).resolve()
        self.home = base / "home"
        self.localappdata = base / "localappdata"
        self.home.mkdir()
        self.localappdata.mkdir()
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith("GIT_")
        }
        self.env.update(HOME=str(self.home), USERPROFILE=str(self.home))
        self.env["LOCALAPPDATA"] = str(self.localappdata)
        git_config = base / "gitconfig"
        git_config.write_text('[protocol "https"]\n\tallow = never\n', encoding="utf-8")
        self.env.update(GIT_CONFIG_GLOBAL=str(git_config), GIT_CONFIG_NOSYSTEM="1")
        if os.name == "nt":
            root = self.localappdata / "open-factory"
            self.config, self.state = root / "config", root / "state"
        else:
            self.config = self.home / ".config" / "open-factory"
            self.state = self.home / ".local" / "state" / "open-factory"
        self.config.mkdir(parents=True)
        self.write_yaml("settings.yaml", {"profile": "enterprise"})
        self.write_repositories()
        if os.name != "nt":
            self.config.chmod(0o700)
            for path in self.config.iterdir():
                path.chmod(0o600)

    def tearDown(self):
        self.tmp.cleanup()

    def write_yaml(self, name, value):
        with (self.config / name).open("w", encoding="utf-8") as stream:
            YAML().dump(value, stream)

    def write_repositories(self, enterprise=None, experiment=None):
        self.write_yaml(
            "repositories.yaml",
            {"enterprise": enterprise or [], "experiment": experiment or []},
        )

    def set_profile(self, profile):
        self.write_yaml("settings.yaml", {"profile": profile})

    def git(self, path, *args):
        subprocess.run(["git", "-C", str(path), *args], check=True, env=self.env)

    def commit(self, checkout):
        self.git(
            checkout,
            "-c",
            "user.name=Factory Test",
            "-c",
            "user.email=factory@example.invalid",
            "commit",
            "--allow-empty",
            "--quiet",
            "-m",
            "fixture",
        )

    def make_repo(self, dirname, name="demo", owner="acme"):
        checkout = Path(self.tmp.name).resolve() / dirname
        checkout.mkdir()
        self.git(checkout, "init", "--quiet")
        self.commit(checkout)
        self.git(
            checkout,
            "remote",
            "add",
            "origin",
            f"https://github.com/{owner}/{name}.git",
        )
        return {
            "codeForge": "github",
            "owner": owner,
            "name": name,
            "path": str(checkout),
        }

    def cli(self, *args, input=None):
        return subprocess.run(
            [sys.executable, str(RUNNER), *map(str, args)],
            cwd=ROOT,
            env=self.env,
            input=input,
            text=True,
            capture_output=True,
        )

    def register_checkout(self):
        repo = self.make_repo("checkout")
        self.write_repositories(enterprise=[repo])
        result = self.cli("init")
        self.assertEqual(result.returncode, 0, result.stderr)
        return repo

    def start(self, checkout, text="PRIVATE_PLAN_CONTENT"):
        plan = Path(self.tmp.name) / "plan.md"
        plan.write_text(text, encoding="utf-8")
        result = self.cli("start", checkout, "--plan", plan)
        self.assertEqual(result.returncode, 0, result.stderr)
        run_id = result.stdout.split(maxsplit=1)[0]
        self.assertRegex(run_id, UUID)
        return run_id

    @contextmanager
    def terminal(self, run_id):
        import pty
        import select

        master, slave = pty.openpty()
        try:
            with subprocess.Popen(
                [sys.executable, str(RUNNER), "review", run_id],
                cwd=ROOT,
                env=self.env,
                stdin=slave,
                stdout=slave,
                stderr=slave,
            ) as process:
                try:
                    output = b""
                    while not output.endswith(b"stop > "):
                        self.assertTrue(select.select([master], [], [], 5)[0], output)
                        output += os.read(master, 8192)
                    yield process, master, output
                finally:
                    if process.poll() is None:
                        process.kill()
        finally:
            os.close(slave)
            os.close(master)

    @unittest.skipUnless(os.name == "posix", "requires a Unix pseudo-terminal")
    def test_review_uses_stored_plan_and_rejects_a_stale_decision(self):
        repo = self.register_checkout()
        run_id = self.start(repo["path"], "First proposal")
        plan = Path(self.tmp.name) / "plan.md"
        plan.write_text("Updated proposal", encoding="utf-8")
        with self.terminal(run_id) as (old, first, text):
            self.assertIn(b"First proposal", text)
            self.assertNotIn(b"Updated proposal", text)
            with self.terminal(run_id) as (live, second, _):
                os.write(second, b"revise\nInclude tests\n")
                self.assertEqual(live.wait(timeout=5), 0)
            self.assertIn("revision_requested", self.cli("status", run_id).stdout)
            result = self.cli("revise", run_id, "--plan", plan)
            self.assertEqual(result.returncode, 0, result.stderr)
            os.write(first, b"approve\n")
            self.assertNotEqual(old.wait(timeout=5), 0)
        self.assertIn("pending", self.cli("status", run_id).stdout)
        with self.terminal(run_id) as (live, fd, text):
            self.assertIn(b"Updated proposal", text)
            os.write(fd, b"approve\n")
            self.assertEqual(live.wait(timeout=5), 0)
        self.assertEqual(self.cli("init").returncode, 0)
        status = self.cli("status").stdout
        self.assertEqual(status.count(run_id), 1)
        self.assertIn("approved", status)
        with closing(sqlite3.connect(self.state / "enterprise" / "runs.sqlite3")) as db:
            rows = db.execute(
                "SELECT state, feedback FROM plans WHERE run_id=? ORDER BY revision",
                (run_id,),
            ).fetchall()
        self.assertEqual(
            rows, [("revision_requested", "Include tests"), ("approved", None)]
        )

    @unittest.skipUnless(os.name == "posix", "requires a Unix pseudo-terminal")
    def test_interrupt_or_changed_base_cannot_approve_but_owner_can_stop(self):
        repo = self.register_checkout()
        run_id = self.start(repo["path"])
        with self.terminal(run_id) as (live, fd, _):
            os.write(fd, b"\x04")
            self.assertNotEqual(live.wait(timeout=5), 0)
        with self.terminal(run_id) as (live, fd, _):
            self.commit(repo["path"])
            os.write(fd, b"approve\n")
            self.assertNotEqual(live.wait(timeout=5), 0)
        self.assertIn("pending", self.cli("status", run_id).stdout)
        with self.terminal(run_id) as (live, fd, _):
            os.write(fd, b"stop\n")
            self.assertEqual(live.wait(timeout=5), 0)
        self.assertIn("stopped", self.cli("status", run_id).stdout)
        result = self.cli("revise", run_id, "--plan", Path(self.tmp.name) / "plan.md")
        self.assertNotEqual(result.returncode, 0)

    def test_invalid_plans_cannot_start(self):
        repo = self.register_checkout()
        plan = Path(self.tmp.name) / "plan.md"
        for data in [b" \n", b"hidden\x1b[2J", b"\xff", b"a" * 65537]:
            plan.write_bytes(data)
            result = self.cli("start", repo["path"], "--plan", plan)
            self.assertNotEqual(result.returncode, 0)
        self.assertIn("No runs", self.cli("status").stdout)

    @unittest.skipUnless(os.name == "posix", "requires Unix permissions")
    def test_status_does_not_initialise_and_init_rejects_unsafe_storage(self):
        self.assertNotEqual(self.cli("status").returncode, 0)
        self.assertFalse(self.state.exists())
        self.config.parent.chmod(0o777)
        self.assertNotEqual(self.cli("init").returncode, 0)
        self.config.parent.chmod(0o700)
        self.state.parent.mkdir(parents=True)
        self.state.symlink_to(self.config, target_is_directory=True)
        self.assertNotEqual(self.cli("init").returncode, 0)
        self.assertFalse((self.config / "enterprise").exists())

    def test_init_separates_profile_state_and_restricts_database(self):
        result = self.cli("init")
        self.assertEqual(result.returncode, 0, result.stderr)
        enterprise_db = self.state / "enterprise" / "runs.sqlite3"
        experiment_db = self.state / "experiment" / "runs.sqlite3"
        self.assertTrue(enterprise_db.is_file())
        self.assertFalse(experiment_db.exists())
        if os.name != "nt":
            self.assertEqual(S_IMODE(enterprise_db.stat().st_mode), 0o600)

        self.set_profile("experiment")
        result = self.cli("init")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(experiment_db.is_file())
        self.assertNotEqual(enterprise_db, experiment_db)

    def test_run_ids_are_isolated_between_profiles(self):
        enterprise = self.make_repo("enterprise", name="enterprise-demo")
        experiment = self.make_repo("experiment", name="experiment-demo")
        self.write_repositories(enterprise=[enterprise], experiment=[experiment])
        self.assertEqual(self.cli("init").returncode, 0)
        enterprise_id = self.start(enterprise["path"])

        self.set_profile("experiment")
        self.assertEqual(self.cli("init").returncode, 0)
        experiment_id = self.start(experiment["path"])
        self.assertNotEqual(enterprise_id, experiment_id)
        self.assertNotEqual(self.cli("status", enterprise_id).returncode, 0)
        self.assertEqual(self.cli("status", experiment_id).returncode, 0)

    def test_start_status_revision_and_non_tty_review(self):
        repo = self.register_checkout()
        private = "owner-only plan text 73c6f4"
        run_id = self.start(repo["path"], private)

        status = self.cli("status", run_id)
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertIn("pending", status.stdout)
        self.assertNotIn(private, status.stdout)

        review = self.cli("review", run_id, input="approve\n")
        self.assertNotEqual(review.returncode, 0)
        self.assertIn("pending", self.cli("status", run_id).stdout)

        revised = Path(self.tmp.name) / "revision.md"
        revised.write_text("second private plan", encoding="utf-8")
        result = self.cli("revise", run_id, "--plan", revised)
        self.assertNotEqual(result.returncode, 0)
        status = self.cli("status", run_id)
        self.assertIn("pending", status.stdout)

    def test_start_rejects_unknown_or_mismatched_repositories(self):
        approved = self.make_repo("approved")
        self.write_repositories(enterprise=[approved])
        self.assertEqual(self.cli("init").returncode, 0)
        unknown = self.make_repo("unknown", name="other")
        plan = Path(self.tmp.name) / "plan.md"
        plan.write_text("private", encoding="utf-8")
        self.assertNotEqual(
            self.cli("start", unknown["path"], "--plan", plan).returncode, 0
        )

        self.git(
            approved["path"],
            "remote",
            "set-url",
            "origin",
            "https://github.com/elsewhere/demo.git",
        )
        self.assertNotEqual(
            self.cli("start", approved["path"], "--plan", plan).returncode, 0
        )

    def test_bitbucket_ssh_origins_and_checkout_root(self):
        repo = self.make_repo("work")
        repo["codeForge"] = "bitbucket"
        self.write_repositories(enterprise=[repo])
        for url in (
            "git@ssh.bitbucket.org:acme/demo.git",
            "ssh://git@bitbucket.org/acme/demo.git",
        ):
            self.git(repo["path"], "remote", "set-url", "origin", url)
            result = self.cli("init")
            self.assertEqual(result.returncode, 0, result.stderr)
        subdirectory = Path(repo["path"]) / "src"
        subdirectory.mkdir()
        self.write_repositories(enterprise=[dict(repo, path=str(subdirectory))])
        self.assertNotEqual(self.cli("init").returncode, 0)

    def test_unknown_profile_and_duplicate_keys_fail_privately(self):
        self.set_profile("unrecognised")
        self.assertNotEqual(self.cli("init").returncode, 0)
        (self.config / "settings.yaml").write_text(
            "profile: enterprise\nprofile: private_value\n", encoding="utf-8"
        )
        result = self.cli("init")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("private_value", result.stderr)
        self.assertNotIn(str(self.home), result.stderr)
        self.assertFalse(self.state.exists())

    def test_rejects_repository_assigned_to_both_profiles(self):
        repo = self.make_repo("shared")
        self.write_repositories(enterprise=[repo], experiment=[repo])
        result = self.cli("init")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.state / "enterprise" / "runs.sqlite3").exists())


if __name__ == "__main__":
    unittest.main()
