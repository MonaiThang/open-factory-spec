use regex::Regex;
use serde_json::Value;

use super::{assert_contains, factory, foreman, instructions, object, read, text};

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
        ("automation", "automation"),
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
fn both_patch_routes_receive_the_approved_context_without_separate_feedback() {
    let factory = factory();
    let stages = &factory["blueprint"]["stages"];
    for stage in ["implement", "automation"] {
        let inputs = text(&stages[stage]["inputs"]).to_lowercase();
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
            "{stage} receives private feedback"
        );
    }
}

#[test]
fn specialist_selection_is_confirmed_before_automation() {
    let factory = factory();
    let blueprint = &factory["blueprint"];
    let stages = &blueprint["stages"];
    assert_contains(
        &text(&stages["intake"]["outputs"]).to_lowercase(),
        &[
            "validated trigger or skill",
            "specialist changes only",
            "private run context",
        ],
    );
    let gate = &stages["plan"]["gates"]["plan_decision"];
    assert_contains(
        &text(&gate["prompt"]).to_lowercase(),
        &["confirm the validated trigger or skill from intake"],
    );
    let automation = &stages["automation"];
    assert_contains(
        &text(&automation["inputs"]).to_lowercase(),
        &[
            "validated trigger or skill from intake",
            "confirmed for this revision",
        ],
    );
    assert_contains(
        &foreman(blueprint),
        &[
            "preserve the validated trigger or skill from intake through research, retries, \
             revisions at either gate and resumed sessions",
            "only to automation after approval",
        ],
    );

    assert_eq!(
        stages["research"]["inputs"],
        "Approved internal search question."
    );
    let private_details =
        Regex::new(r"\b(?:triggers?|skills?|event references?|event details)\b").unwrap();
    for (stage, field) in [
        ("plan", "inputs"),
        ("implement", "inputs"),
        ("review", "inputs"),
        ("automation", "outputs"),
    ] {
        let value = text(&stages[stage][field]).to_lowercase();
        assert!(
            !private_details.is_match(&value),
            "private details in {stage}.{field}"
        );
    }
}

#[test]
fn grok_skill_eligibility_is_rechecked_before_each_automation_attempt() {
    let factory = factory();
    let blueprint = &factory["blueprint"];
    let intake = &blueprint["stages"]["intake"]["prompt"]["file"];
    assert_contains(
        &instructions(text(intake)),
        &[
            "`grok inspect --json` in the isolated checkout",
            "exactly one enabled match for the approved name",
            "`userInvocable` set to `true`",
            "`collidesWith` absent or empty",
            "`source.type` and `source.path` must match the approved entry exactly",
        ],
    );
    assert_contains(
        &foreman(blueprint),
        &["Before each automation attempt, repeat the intake checks for the trigger or skill"],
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
    assert_eq!(stages.len(), 8);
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
            (
                "automation",
                "plan_decision is approve and the work route is specialist."
            ),
            (
                "implement",
                "plan_decision is approve and the work route is standard."
            ),
        ]
    );
    assert_eq!(stages["implement"]["to"], "verify");
    assert_eq!(stages["automation"]["to"], "verify");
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
