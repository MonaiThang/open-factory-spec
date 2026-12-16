use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::{
    assert_contains, factory, foreman, instructions, object, read, stage_workers, text, yaml,
};

fn profile(local: &Value, name: &str) -> Value {
    yaml(&read(text(&local["profiles"][name])))
}

#[test]
fn profile_boundaries() {
    let factory = factory();
    let local = &factory["x-local"];
    let blueprint = &factory["blueprint"];
    assert_eq!(object(&local["profiles"]).len(), 2);
    let work = profile(local, "enterprise");
    let personal = profile(local, "experiment");

    let mut workers = stage_workers(blueprint);
    workers.remove(text(&blueprint["worker"]));
    let routes = &work["routes"];
    assert_eq!(
        object(routes).keys().cloned().collect::<BTreeSet<_>>(),
        workers
    );
    assert_eq!(work["models"], json!({"source": "native"}));
    assert_eq!(routes["researcher"], json!(["rovo-dev"]));
    assert_eq!(routes["automation"], json!(["grok-build"]));
    for worker in ["planner", "implementer"] {
        assert_eq!(routes[worker], json!(["codex", "claude-code"]), "{worker}");
    }
    assert_eq!(routes["reviewer"], json!(["claude-code", "codex"]));
    assert_eq!(work["review"], "different-tool");

    let models = &personal["models"];
    assert_eq!(models["source"], "opencode");
    assert_eq!(models["freeOnly"], true);
    assert_eq!(
        models["pricing"],
        "https://opencode.ai/docs/console/models/#pricing"
    );
    assert_eq!(
        models["catalogue"],
        "https://opencode.ai/inference/v1/models"
    );
    assert_eq!(personal["review"], "fresh-session");
    assert_eq!(
        personal["routes"],
        json!({
            "planner": ["opencode"],
            "implementer": ["opencode"],
            "reviewer": ["opencode"]
        })
    );
}

#[test]
fn failover_switches_tools_at_work_and_free_models_in_experiments() {
    let factory = factory();
    let local = &factory["x-local"];
    let failover = &local["failover"];
    let mut reasons: Vec<_> = failover["retryOn"]
        .as_array()
        .unwrap()
        .iter()
        .map(text)
        .collect();
    reasons.sort_unstable();
    assert_eq!(reasons, ["rate-limited", "transient-error", "unavailable"]);
    assert_eq!(failover["requireNoSideEffects"], true);
    assert_eq!(profile(local, "enterprise")["retryBy"], "tool");
    assert_eq!(profile(local, "experiment")["retryBy"], "model");

    let blueprint = &factory["blueprint"];
    assert_contains(
        &foreman(blueprint),
        &[
            "next eligible tool in route order",
            "another verified free OpenCode model",
            "each candidate at most once per visit to a stage",
            "across retries and resumed sessions",
        ],
    );
    let intake = &blueprint["stages"]["intake"]["prompt"]["file"];
    assert_contains(
        &instructions(text(intake)),
        &[
            "before every retry",
            "zero input, output, cache and other applicable charges",
            "Pin a verified free model for every call",
            "Stop if prices are unknown, a paid fallback is possible",
        ],
    );
}
