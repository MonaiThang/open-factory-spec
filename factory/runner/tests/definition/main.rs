//! Check the public factory files independently of the runner's private settings.

mod profiles;
mod workflow;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use factory::parse_yaml_mapping;
use serde_json::{Map, Value, json};

fn factory_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

fn local_path(relative: impl AsRef<Path>) -> PathBuf {
    let relative = relative.as_ref();
    assert!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "expected a relative factory path, got {relative:?}"
    );
    // Canonicalise the root first so Windows uses the same prefix on both paths.
    let path = factory_root().canonicalize().unwrap().join(relative);
    let resolved = path
        .canonicalize()
        .unwrap_or_else(|err| panic!("{path:?}: {err}"));
    assert_eq!(resolved, path, "indirect factory path {relative:?}");
    path
}

fn read(relative: impl AsRef<Path>) -> String {
    let path = local_path(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{path:?}: {err}"))
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn yaml(source: &str) -> Value {
    serde_json::to_value(parse_yaml_mapping(source).unwrap()).unwrap()
}

fn factory() -> Value {
    yaml(&read("factory.yaml"))
}

#[track_caller]
fn object(value: &Value) -> &Map<String, Value> {
    value.as_object().expect("expected a mapping")
}

#[track_caller]
fn text(value: &Value) -> &str {
    value.as_str().expect("expected a string")
}

fn stage_workers(blueprint: &Value) -> BTreeSet<String> {
    object(&blueprint["stages"])
        .values()
        .map(|stage| text(&stage["worker"]).to_owned())
        .collect()
}

fn instructions(path: &str) -> String {
    read(path).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[track_caller]
fn assert_contains(source: &str, phrases: &[&str]) {
    for phrase in phrases {
        assert!(source.contains(phrase), "missing {phrase:?}");
    }
}

fn foreman(blueprint: &Value) -> String {
    instructions(&format!("workers/{}/worker.md", text(&blueprint["worker"])))
}

fn schema(name: &str) -> Value {
    let schemas = factory_root().parent().unwrap().join("schemas");
    let path = schemas.join(format!("{name}.schema.json"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn upstream_schemas_and_worker_bindings() {
    // The upstream schemas use relative references and have no $id. Resolve
    // them against the same in-memory registry without fetching external files.
    let registry = jsonschema::Registry::new()
        .add("file:///schemas/common.schema.json", schema("common"))
        .unwrap()
        .prepare()
        .unwrap();
    let options = jsonschema::draft202012::options()
        .with_base_uri("file:///schemas/")
        .with_registry(&registry)
        .offline();
    let factory = factory();
    let blueprint = &factory["blueprint"];
    options
        .build(&schema("factory"))
        .unwrap()
        .validate(&factory)
        .unwrap();
    assert_eq!(factory["repositories"], json!([]));
    assert_eq!(
        factory["workerDefaults"]["harness"],
        json!({"type": "local-cli", "model": ""})
    );

    let validator = options.build(&schema("worker")).unwrap();
    let mut workers = BTreeSet::new();
    let mut foremen = Vec::new();
    for entry in fs::read_dir(local_path("workers")).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if !path.is_dir() || !path.join("worker.md").try_exists().unwrap() {
            continue;
        }
        let name = entry.file_name().into_string().unwrap();
        let source = read(Path::new("workers").join(&name).join("worker.md"));
        let (header, body) = source
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---\n"))
            .unwrap_or_else(|| panic!("missing front matter for {name}"));
        assert!(!body.trim().is_empty(), "empty instructions for {name}");
        let worker = yaml(header);
        validator
            .validate(&worker)
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        for key in ["spawnableBy", "harness", "model", "requiredRepos"] {
            assert!(worker.get(key).is_none(), "{name} overrides {key}");
        }
        let role = worker
            .get("workerRole")
            .unwrap_or_else(|| panic!("missing workerRole for {name}"));
        if role == "foreman" {
            foremen.push(name.clone());
        }
        workers.insert(name);
    }
    assert_eq!(foremen, [text(&blueprint["worker"])]);
    assert_eq!(workers, stage_workers(blueprint));
}
