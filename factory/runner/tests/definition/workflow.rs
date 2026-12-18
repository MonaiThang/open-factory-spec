use serde_json::Value;

use super::{assert_contains, factory, foreman, object, read, text};

#[test]
fn stage_workers_and_prompts() {
    let factory = factory();
    let blueprint = &factory["blueprint"];
    let stages = object(&blueprint["stages"]);
    for name in ["intake", "verify", "handoff"] {
        assert_eq!(stages[name]["worker"], blueprint["worker"], "{name}");
    }
    for (name, worker) in [
        ("research", "researcher"),
        ("review", "reviewer"),
        ("plan", "planner"),
        ("implement", "implementer"),
    ] {
        assert_eq!(stages[name]["worker"], worker, "{name}");
    }
    for (name, stage) in stages {
        let prompt = stage
            .get("prompt")
            .unwrap_or_else(|| panic!("missing prompt for {name}"));
        if prompt.is_object() {
            let file = text(&prompt["file"]);
            assert!(!read(file).trim().is_empty(), "empty prompt for {name}");
        }
    }
}

#[test]
fn planner_receives_the_checkout_and_base_from_intake() {
    let factory = factory();
    let stages = &factory["blueprint"]["stages"];
    let inputs = text(&stages["plan"]["inputs"]).to_lowercase();
    let context = ["isolated checkout", "pinned base revision"];
    assert_contains(&text(&stages["intake"]["outputs"]).to_lowercase(), &context);
    assert_contains(&inputs, &context);
    assert_contains(&inputs, &["read-only"]);
}

#[test]
fn implementation_receives_approved_context_without_separate_feedback() {
    let factory = factory();
    let stages = &factory["blueprint"]["stages"];
    let implement = &stages["implement"];
    let inputs = text(&implement["inputs"]).to_lowercase();
    assert_contains(
        &inputs,
        &[
            "approved plan revision",
            "isolated checkout",
            "pinned base revision",
            "current staged diff",
        ],
    );
    assert!(
        !inputs.contains("feedback"),
        "implement receives private feedback"
    );
    assert_contains(
        &text(&implement["outputs"]).to_lowercase(),
        &[
            "incremental unified git patch",
            "runner to validate and stage",
        ],
    );
    assert_eq!(
        stages["research"]["inputs"],
        "Approved internal search question."
    );
}

// Warp evaluates conditions in order. An earlier match can bypass a gate
// even when every expected transition is still present.
fn edges(stage: &Value) -> Vec<(&str, &str)> {
    stage["to"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| (text(&edge["stage"]), text(&edge["when"])))
        .collect()
}

#[test]
fn each_change_requires_two_human_decisions() {
    let factory = factory();
    let blueprint = &factory["blueprint"];
    assert_eq!(blueprint["start"]["to"], "intake");
    let stages = object(&blueprint["stages"]);
    assert_eq!(stages.len(), 7);
    assert_eq!(
        edges(&stages["intake"]),
        [
            ("research", "Research is requested."),
            ("plan", "Research is skipped."),
        ]
    );
    assert_eq!(
        edges(&stages["research"]),
        [
            ("handoff", "The request is for research only."),
            ("plan", "The request includes a change."),
        ]
    );
    assert_eq!(
        edges(&stages["plan"]),
        [
            ("handoff", "plan_decision is stop."),
            ("plan", "plan_decision is revise."),
            ("implement", "plan_decision is approve."),
        ]
    );
    assert_eq!(stages["implement"]["to"], "verify");
    assert_eq!(stages["verify"]["to"], "review");
    assert_eq!(
        edges(&stages["review"]),
        [
            ("plan", "change_decision is revise."),
            ("handoff", "change_decision is stop."),
            (
                "handoff",
                "change_decision is approve and all required checks passed for this exact result."
            ),
        ]
    );
    assert_eq!(stages["handoff"]["to"], "end");

    for (name, stage) in stages {
        let required = match name.as_str() {
            "plan" => "plan_decision",
            "review" => "change_decision",
            _ => {
                assert!(stage.get("gates").is_none(), "unexpected gates on {name}");
                continue;
            }
        };
        let gates = object(&stage["gates"]);
        assert_eq!(gates.len(), 1, "{name}");
        assert!(
            gates[required].get("when").is_none(),
            "conditional {required}"
        );
    }

    let plan_gate = &stages["plan"]["gates"]["plan_decision"];
    assert_contains(
        &text(&plan_gate["prompt"]).to_lowercase(),
        &["plan revision", "before any edits"],
    );
    assert_contains(
        &text(&plan_gate["outputs"]).to_lowercase(),
        &["approve", "revise", "stop"],
    );
    let review_gate = &stages["review"]["gates"]["change_decision"];
    assert_contains(
        &text(&review_gate["prompt"]).to_lowercase(),
        &["exact changes", "verification evidence", "findings"],
    );
    assert_contains(
        &text(&review_gate["outputs"]).to_lowercase(),
        &[
            "revise",
            "stop",
            "approve",
            "all required checks pass",
            "exact result",
        ],
    );
    assert_contains(
        &foreman(blueprint),
        &[
            "Accept plan decisions only from the human in the private local dashboard",
            "Require separate human confirmation in the dashboard or an explicit terminal command to implement an approved plan",
            "Accept all other decisions only from the human at the terminal",
            "exact plan or reviewed result",
            "A revision requires a new decision",
            "A stopped run cannot dispatch more work",
        ],
    );
}

#[test]
fn review_receives_all_contributors_across_revisions() {
    let factory = factory();
    let blueprint = &factory["blueprint"];
    let stages = &blueprint["stages"];
    let verify = &stages["verify"];
    for context in [
        &verify["inputs"],
        &verify["outputs"],
        &stages["review"]["inputs"],
    ] {
        assert_contains(&text(context).to_lowercase(), &["all contributing tools"]);
    }
    assert_contains(
        &text(&verify["inputs"]).to_lowercase(),
        &["across revisions"],
    );
    assert_contains(
        &foreman(blueprint),
        &["exclude all contributing tools", "every reviewer retry"],
    );
}
