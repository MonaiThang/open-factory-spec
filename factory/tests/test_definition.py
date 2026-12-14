# /// script
# requires-python = ">=3.11"
# dependencies = ["jsonschema>=4.22,<5", "referencing>=0.35,<1", "ruamel.yaml>=0.18,<0.20"]
# ///
"""Check the personal factory against this checkout's upstream schemas."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from ruamel.yaml import YAML

ROOT = Path(__file__).resolve().parents[1]
SCHEMAS = ROOT.parent / "schemas"


def load_yaml(text):
    return YAML(typ="safe", pure=True).load(text)


def schema(name):
    return json.loads((SCHEMAS / f"{name}.schema.json").read_text(encoding="utf-8"))


def edges(stage):
    targets = stage["to"]
    if isinstance(targets, str):
        return targets
    return [(edge["stage"], edge["when"]) for edge in targets]


class DefinitionTest(unittest.TestCase):
    def setUp(self):
        self.factory = load_yaml(self.read_file("factory.yaml"))
        self.blueprint = self.factory["blueprint"]
        self.stages = self.blueprint["stages"]
        self.local = self.factory["x-local"]

    def read_file(self, relative):
        self.assertFalse(Path(relative).is_absolute())
        path = ROOT / relative
        self.assertEqual(path.resolve(), path)
        self.assertTrue(path.is_relative_to(ROOT))
        return path.read_text(encoding="utf-8")

    def test_upstream_schemas_and_worker_bindings(self):
        registry = Registry().with_resource(
            "common.schema.json", Resource.from_contents(schema("common"))
        )
        Draft202012Validator(schema("factory"), registry=registry).validate(
            self.factory
        )
        validator = Draft202012Validator(schema("worker"), registry=registry)
        workers = {}
        for path in ROOT.glob("workers/*/worker.md"):
            text = self.read_file(path.relative_to(ROOT))
            self.assertTrue(text.startswith("---\n"))
            header, fence, body = text[4:].partition("\n---\n")
            self.assertTrue(fence and body.strip(), path)
            worker = load_yaml(header)
            validator.validate(worker)
            overrides = {"spawnableBy", "harness", "model", "requiredRepos"}
            self.assertFalse(overrides & worker.keys(), path)
            workers[path.parent.name] = worker["workerRole"]

        foremen = [name for name, role in workers.items() if role == "foreman"]
        self.assertEqual(foremen, [self.blueprint["worker"]])
        self.assertEqual(set(workers), {s["worker"] for s in self.stages.values()})
        self.assertEqual(self.factory["repositories"], [])
        self.assertEqual(
            self.factory["workerDefaults"]["harness"],
            {"type": "local-cli", "model": ""},
        )

    def test_stage_workers_and_prompts(self):
        for stage in ("intake", "verify", "handoff"):
            self.assertEqual(self.stages[stage]["worker"], self.blueprint["worker"])
        self.assertEqual(self.stages["research"]["worker"], "researcher")
        self.assertEqual(self.stages["review"]["worker"], "reviewer")
        self.assertEqual(self.stages["plan"]["worker"], "planner")
        self.assertEqual(self.stages["implement"]["worker"], "implementer")
        self.assertEqual(self.stages["automation"]["worker"], "automation")
        for stage in self.stages.values():
            if isinstance(stage["prompt"], dict):
                self.assertTrue(self.read_file(stage["prompt"]["file"]).strip())

    def test_planner_receives_the_checkout_and_base_from_intake(self):
        intake = self.stages["intake"]
        plan = self.stages["plan"]
        for item in ("isolated checkout", "pinned base revision"):
            self.assertIn(item, intake["outputs"].lower())
            self.assertIn(item, plan["inputs"].lower())
        self.assertIn("read-only", plan["inputs"].lower())

    def test_specialist_selection_is_confirmed_before_automation(self):
        selection = "validated trigger or skill"
        intake = self.stages["intake"]["outputs"].lower()
        self.assertIn(selection, intake)
        self.assertIn("specialist changes only", intake)
        self.assertIn("private run context", intake)

        gate = self.stages["plan"]["gates"]["plan_decision"]
        automation = self.stages["automation"]
        self.assertIn(f"confirm the {selection} from intake", gate["prompt"].lower())
        self.assertIn(f"{selection} from intake", automation["inputs"].lower())
        self.assertIn("confirmed for this revision", automation["inputs"].lower())

        foreman = self.read_file(f"workers/{self.blueprint['worker']}/worker.md")
        instructions = " ".join(foreman.split())
        self.assertIn(
            f"preserve the {selection} from intake through research, retries, "
            "revisions at either gate and resumed sessions",
            instructions,
        )
        self.assertIn("only to automation after approval", instructions)

        self.assertEqual(
            self.stages["research"]["inputs"], "Approved internal search question."
        )
        private_details = r"\b(?:triggers?|skills?|event references?|event details)\b"
        for name in ("plan", "implement", "review"):
            self.assertNotRegex(
                self.stages[name]["inputs"].lower(), private_details, name
            )
        self.assertNotRegex(automation["outputs"].lower(), private_details)

    def test_each_change_requires_two_human_decisions(self):
        self.assertEqual(self.blueprint["start"]["to"], "intake")
        # Warp evaluates conditions in order. An earlier match can skip a gate
        # even when every expected transition is still present.
        routes = {
            "intake": [
                ("research", "Research is requested."),
                ("plan", "Research is skipped."),
            ],
            "research": [
                ("handoff", "The request is for research only."),
                ("plan", "The request includes a change."),
            ],
            "plan": [
                ("handoff", "plan_decision is stop."),
                ("plan", "plan_decision is revise."),
                (
                    "automation",
                    "plan_decision is approve and the work route is specialist.",
                ),
                (
                    "implement",
                    "plan_decision is approve and the work route is standard.",
                ),
            ],
            "implement": "verify",
            "automation": "verify",
            "verify": "review",
            "review": [
                ("plan", "change_decision is revise."),
                ("handoff", "change_decision is stop."),
                (
                    "handoff",
                    "change_decision is approve and all required checks passed for this exact result.",
                ),
            ],
            "handoff": "end",
        }
        required_gates = {"plan": ["plan_decision"], "review": ["change_decision"]}
        self.assertEqual(set(self.stages), set(routes))
        for name, expected in routes.items():
            with self.subTest(stage=name):
                stage = self.stages[name]
                self.assertEqual(edges(stage), expected)
                gates = stage.get("gates", {})
                self.assertEqual(list(gates), required_gates.get(name, []))
                for gate in gates.values():
                    self.assertNotIn("when", gate)

    def test_review_receives_all_contributors_across_revisions(self):
        verify = self.stages["verify"]
        review = self.stages["review"]
        for context in (verify["inputs"], verify["outputs"], review["inputs"]):
            self.assertIn("all contributing tools", context.lower())
        self.assertIn("across revisions", verify["inputs"].lower())

        foreman = self.read_file(f"workers/{self.blueprint['worker']}/worker.md")
        instructions = " ".join(foreman.split())
        self.assertIn("exclude all contributing tools", instructions)
        self.assertIn("every reviewer retry", instructions)

    def test_profile_boundaries(self):
        profiles = self.local["profiles"]
        self.assertEqual(set(profiles), {"enterprise", "experiment"})
        work = load_yaml(self.read_file(profiles["enterprise"]))
        personal = load_yaml(self.read_file(profiles["experiment"]))
        workers = {s["worker"] for s in self.stages.values()} - {
            self.blueprint["worker"]
        }
        self.assertEqual(set(work["routes"]), workers)
        self.assertEqual(work["models"], {"source": "native"})
        self.assertEqual(work["routes"]["researcher"], ["rovo-dev"])
        self.assertEqual(work["routes"]["automation"], ["grok-build"])
        for worker in ("planner", "implementer"):
            self.assertEqual(work["routes"][worker], ["codex", "claude-code"])
        self.assertEqual(work["routes"]["reviewer"], ["claude-code", "codex"])
        self.assertEqual(work["review"], "different-tool")
        self.assertEqual(personal["models"]["source"], "opencode")
        self.assertIs(personal["models"]["freeOnly"], True)
        self.assertEqual(
            personal["models"]["pricing"],
            "https://opencode.ai/docs/console/models/#pricing",
        )
        self.assertEqual(
            personal["models"]["catalogue"], "https://opencode.ai/inference/v1/models"
        )
        self.assertEqual(personal["review"], "fresh-session")
        self.assertEqual(
            personal["routes"],
            {worker: ["opencode"] for worker in ("planner", "implementer", "reviewer")},
        )

    def test_failover_switches_tools_at_work_and_free_models_in_experiments(self):
        failover = self.local["failover"]
        self.assertCountEqual(
            failover["retryOn"], ["unavailable", "rate-limited", "transient-error"]
        )
        self.assertIs(failover["requireNoSideEffects"], True)
        retry_by = {
            name: load_yaml(self.read_file(path)).get("retryBy")
            for name, path in self.local["profiles"].items()
        }
        self.assertEqual(retry_by, {"enterprise": "tool", "experiment": "model"})

        foreman = self.read_file(f"workers/{self.blueprint['worker']}/worker.md")
        instructions = " ".join(foreman.split())
        self.assertIn("next eligible tool in route order", instructions)
        self.assertIn("another verified free OpenCode model", instructions)
        self.assertIn("each candidate at most once per visit to a stage", instructions)
        self.assertIn("across retries and resumed sessions", instructions)

        intake = self.read_file(self.stages["intake"]["prompt"]["file"])
        checks = " ".join(intake.split())
        self.assertIn("before every retry", checks)
        self.assertIn("zero input, output, cache and other applicable charges", checks)
        self.assertIn("Pin a verified free model for every call", checks)
        self.assertIn("Stop if prices are unknown, a paid fallback is possible", checks)


if __name__ == "__main__":
    unittest.main()
