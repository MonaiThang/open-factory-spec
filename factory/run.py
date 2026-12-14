# /// script
# requires-python = ">=3.11"
# dependencies = ["ruamel.yaml>=0.18,<0.20"]
# ///
"""Save and review a local plan. No command dispatches an agent."""

import argparse
import hashlib
import os
import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from uuid import uuid4

from ruamel.yaml.error import YAMLError

from local_settings import (
    SetupError,
    check_location,
    checkout,
    load_settings,
    private_path,
)

SCHEMA = """
CREATE TABLE IF NOT EXISTS plans (
    run_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    profile TEXT NOT NULL,
    checkout TEXT NOT NULL,
    repository TEXT NOT NULL,
    base TEXT NOT NULL,
    plan BLOB NOT NULL,
    digest TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'revision_requested', 'approved', 'stopped')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    decided_at TEXT,
    feedback TEXT,
    PRIMARY KEY (run_id, revision)
)
"""
DECISIONS = {"approve": "approved", "revise": "revision_requested", "stop": "stopped"}
MAX_PLAN_BYTES = 64 * 1024


def database(settings, initialise):
    path = settings.database
    for folder in (settings.state, path.parent):
        if initialise and not folder.exists():
            check_location(folder)
            folder.mkdir(parents=True, mode=0o700, exist_ok=True)
        private_path(folder, directory=True)
    if not path.exists():
        if not initialise:
            raise SetupError("Run init first.")
        with path.open("xb"):
            pass
    private_path(path)
    db = sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)
    db.row_factory = sqlite3.Row
    return db


def plan_text(content):
    if len(content) > MAX_PLAN_BYTES:
        raise SetupError("Provide a non-empty plan of at most 64 KiB.")
    text = content.decode("utf-8").replace("\r\n", "\n")
    if not text.strip():
        raise SetupError("Provide a non-empty plan.")
    if any(not c.isprintable() and c not in "\n\t" for c in text):
        raise SetupError("Remove control or invisible characters from the plan.")
    return text


def latest(db, profile, run_id):
    row = db.execute(
        "SELECT * FROM plans WHERE profile=? AND run_id=? ORDER BY revision DESC LIMIT 1",
        (profile, run_id),
    ).fetchone()
    if row is None:
        raise SetupError("Unknown run in this profile.")
    return row


def summary(row):
    return (
        f"{row['run_id']}  {row['profile']}  revision {row['revision']}  {row['state']}"
    )


def verify_target(settings, row):
    path = Path(row["checkout"])
    if settings.profile != row["profile"] or checkout(settings, path) != (
        row["repository"],
        row["base"],
    ):
        raise SetupError("The profile, checkout or base changed. Start a new run.")


def submit(db, settings, args):
    if args.command == "start":
        path = args.checkout.resolve()
        repository, base = checkout(settings, path)
        run_id, revision = str(uuid4()), 1
    else:
        row = latest(db, settings.profile, args.run_id)
        if row["state"] != "revision_requested":
            raise SetupError("A new plan requires a recorded revision request.")
        verify_target(settings, row)
        path, repository, base = row["checkout"], row["repository"], row["base"]
        run_id, revision = row["run_id"], row["revision"] + 1

    if not args.plan.is_file():
        raise SetupError("Supply a regular UTF-8 plan file.")
    with args.plan.open("rb") as stream:
        plan = stream.read(MAX_PLAN_BYTES + 1)
    plan_text(plan)
    with db:
        db.execute(
            """INSERT INTO plans
               (run_id, revision, profile, checkout, repository, base, plan, digest)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?)""",
            (
                run_id,
                revision,
                settings.profile,
                str(path),
                repository,
                base,
                plan,
                hashlib.sha256(plan).hexdigest(),
            ),
        )
    print(summary(latest(db, settings.profile, run_id)))


def review(db, settings, run_id):
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        raise SetupError(
            "Review requires an interactive terminal for input and output."
        )
    row = latest(db, settings.profile, run_id)
    if hashlib.sha256(row["plan"]).hexdigest() != row["digest"]:
        raise SetupError("The stored plan failed its integrity check.")

    print(summary(row))
    print(f"Repository {row['repository']!r} at {row['checkout']!r}")
    print(f"Base {row['base']}\nPlan SHA-256 {row['digest']}")
    print("\n--- Saved plan ---")
    print(plan_text(row["plan"]))
    print("--- End of plan ---\n")
    if row["state"] != "pending":
        print(f"Decision recorded at {row['decided_at']} UTC.")
        if row["feedback"]:
            print(f"Feedback {row['feedback']!r}")
        return
    decision = input("Type approve, revise or stop > ")
    if decision not in DECISIONS:
        raise SetupError("No decision recorded.")
    feedback = None
    if decision == "revise":
        feedback = input("What needs to change? ").strip()
        if not feedback:
            raise SetupError("Revision feedback is required. No decision recorded.")
    if decision != "stop":
        current = load_settings()
        if current.database != settings.database:
            raise SetupError("The selected profile changed. No decision recorded.")
        verify_target(current, row)

    # Hold no write lock while the owner is reading the plan.
    with db:
        result = db.execute(
            """UPDATE plans SET state=?, feedback=?, decided_at=CURRENT_TIMESTAMP
               WHERE run_id=? AND revision=? AND profile=? AND state='pending'
                 AND plan=? AND digest=? AND checkout=? AND repository=? AND base=?""",
            (
                DECISIONS[decision],
                feedback,
                run_id,
                row["revision"],
                row["profile"],
                row["plan"],
                row["digest"],
                row["checkout"],
                row["repository"],
                row["base"],
            ),
        )
        if result.rowcount != 1:
            raise SetupError("This review is stale. Check status.")
    print(summary(latest(db, settings.profile, run_id)))


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser(
        "init", help="verify registrations and initialise private state"
    )
    start = commands.add_parser("start", help="save a plan for an approved checkout")
    start.add_argument("checkout", type=Path)
    start.add_argument("--plan", type=Path, required=True)
    status = commands.add_parser("status", help="list current run states")
    status.add_argument("run_id", nargs="?")
    gate = commands.add_parser("review", help="read a plan and decide if pending")
    gate.add_argument("run_id")
    revise = commands.add_parser("revise", help="save a requested replacement plan")
    revise.add_argument("run_id")
    revise.add_argument("--plan", type=Path, required=True)
    return parser.parse_args()


def main():
    args = arguments()
    settings = load_settings()
    initialise = args.command == "init"
    if initialise:
        for path in settings.checkouts:
            checkout(settings, path)
    with closing(database(settings, initialise)) as db:
        if initialise:
            with db:
                db.execute(SCHEMA)
            print(
                f"{settings.profile} ready. Verified {len(settings.checkouts)} checkouts."
            )
        elif args.command == "status":
            if args.run_id:
                print(summary(latest(db, settings.profile, args.run_id)))
            else:
                rows = db.execute(
                    """SELECT run_id, profile, revision, state FROM plans
                       WHERE profile=? AND (run_id, revision) IN
                       (SELECT run_id, MAX(revision) FROM plans GROUP BY run_id)
                       ORDER BY rowid DESC""",
                    (settings.profile,),
                ).fetchall()
                for row in rows:
                    print(summary(row))
                if not rows:
                    print(f"No runs in {settings.profile}.")
        elif args.command == "review":
            review(db, settings, args.run_id)
        else:
            submit(db, settings, args)


if __name__ == "__main__":
    os.umask(0o077)
    try:
        main()
    except SetupError as error:
        sys.exit(str(error))
    except (KeyboardInterrupt, EOFError):
        sys.exit("Interrupted. Check status before resuming.")
    except (OSError, ValueError, YAMLError, sqlite3.Error):
        sys.exit(
            "Check the private settings, plan file and SQLite state. See factory/SETUP.md."
        )
