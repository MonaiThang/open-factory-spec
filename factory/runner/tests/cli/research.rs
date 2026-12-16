#![cfg(unix)]

use super::*;

const QUESTION: &str = "Private question: how does the service recover?";
const FINDINGS: &str = r#"{"findings":[{"claim":"Recovery is automatic.","source":{"title":"Recovery guide","url":"https://docs.example.invalid/wiki/guide","date":"2026-02-28"}}],"uncertainties":["The rollout date is unknown."]}"#;

fn stub(fixture: &mut Fixture, mode: &str) {
    let executable = fixture.home.join("acli-stub");
    let script = r##"#!/bin/sh
set -eu
printf '%s\n' "$@" > "$STUB_DIR/research-args"
pwd -P > "$STUB_DIR/research-cwd"
cat question.md > "$STUB_DIR/research-question"
cp "$4" "$STUB_DIR/research-config"
test "$5" = --output-schema
printf '%s' "$6" > "$STUB_DIR/research-schema"
test "$7" = --output-file
test -f "$8"
printf '%s' "${BILLING_CLOUD_ID:-}" > "$STUB_DIR/research-billing"
printf 'CLI progress\nResponse\n%s\nSession context\n' "$STUB_FINDINGS"
case "$STUB_MODE" in
  invalid) printf '{"findings":[{"claim":"secret","source":{"title":"X","url":"http://example.org","date":"2026-02-30"}}],"uncertainties":[]}' > "$8" ;;
  failed) printf '%s' "$STUB_FINDINGS" > "$8"; printf 'private failure' >&2; exit 23 ;;
  missing) unlink "$8" ;;
  oversized) printf '%65537s' ' ' > "$8"; printf '%s' "$STUB_FINDINGS" >> "$8" ;;
  linked) umask 077; printf '%s' "$STUB_FINDINGS" > "$STUB_DIR/alternate"; unlink "$8"; ln -s "$STUB_DIR/alternate" "$8" ;;
  *) printf '%s' "$STUB_FINDINGS" > "$8" ;;
esac
"##;
    fixture.write_private(&executable, script);
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
        .env
        .insert("STUB_DIR".into(), fixture.home.clone().into_os_string());
    fixture.env.insert("STUB_MODE".into(), mode.into());
    fixture.env.insert("STUB_FINDINGS".into(), FINDINGS.into());
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(&json!({
            "profile": "enterprise", "executables": { "acli": executable }
        }))
        .unwrap(),
    );
}

fn question(fixture: &Fixture) -> PathBuf {
    let path = fixture.home.join("question.txt");
    fixture.write_private(&path, QUESTION);
    path
}

fn research(fixture: &Fixture, question: &Path) -> Output {
    fixture
        .command()
        .arg("research")
        .arg("--question")
        .arg(question)
        .args(["--jira", "DEMO-123"])
        .output()
        .unwrap()
}

#[test]
fn research_is_private_scoped_and_saved_with_dated_sources() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    fixture.init();
    let output = research(&fixture, &question(&fixture));
    assert!(output.status.success(), "{}", text(&output.stderr));
    let summary = text(&output.stdout);
    let id = summary.split_whitespace().nth(1).unwrap();
    uuid::Uuid::parse_str(id).unwrap();
    assert!(!summary.contains(QUESTION));
    assert!(!summary.contains("Recovery is automatic"));
    let args = fs::read_to_string(fixture.home.join("research-args")).unwrap();
    assert!(args.starts_with("rovodev\nrun\n--config-file\n"));
    assert!(!args.contains(QUESTION));
    assert!(!args.contains("DEMO-123"));
    assert!(!args.contains("--yolo"));
    assert!(args.contains("--output-file\n"));
    let schema: Value =
        serde_json::from_slice(&fs::read(fixture.home.join("research-schema")).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&serde_json::from_str(FINDINGS).unwrap()));
    assert!(
        !validator.is_valid(&json!({"findings": [{"claim":"missing source"}],"uncertainties":[]}))
    );
    assert!(!validator.is_valid(&json!({"findings": []})));
    let captured = fs::read_to_string(fixture.home.join("research-question")).unwrap();
    assert!(captured.contains(QUESTION));
    assert!(captured.contains("DEMO-123"));
    let cwd = PathBuf::from(
        fs::read_to_string(fixture.home.join("research-cwd"))
            .unwrap()
            .trim(),
    );
    assert!(cwd.starts_with(fixture.state.join("enterprise")));
    assert!(!cwd.exists());
    let config: Value =
        serde_json::from_slice(&fs::read(fixture.home.join("research-config")).unwrap()).unwrap();
    assert_eq!(config["toolPermissions"]["default"], "deny");
    assert_eq!(config["agent"]["enableSubagents"], false);
    assert!(config.get("experimental").is_none());
    assert_eq!(config["toolPermissions"]["bash"]["default"], "deny");
    assert_eq!(config["toolPermissions"]["tools"]["open_files"], "allow");
    for tool in ["search_jira_using_jql", "search_confluence_using_cql"] {
        assert_eq!(config["toolPermissions"]["tools"][tool], "allow");
    }
    assert_eq!(
        config["toolPermissions"]["tools"]["searchJiraIssuesUsingJql"],
        "allow"
    );
    assert_eq!(
        config["toolPermissions"]["tools"]["searchConfluence"],
        "allow"
    );
    assert!(
        config["toolPermissions"]["tools"]
            .get("createJiraIssue")
            .is_none()
    );
    let db = fixture.enterprise_db();
    let saved: Vec<u8> = db
        .query_row(
            "SELECT findings FROM research_findings WHERE id=?",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(saved, FINDINGS.as_bytes());
}

#[test]
fn research_preserves_private_output_under_a_group_writable_umask() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    fixture.init();
    // Change only the child process's umask, leaving parallel tests alone.
    let mut command = Command::new("/bin/sh");
    fixture.prepare(&mut command);
    let result = command
        .args([
            "-c",
            r#"umask 0002; exec "$@""#,
            "sh",
            BIN,
            "research",
            "--question",
        ])
        .arg(question(&fixture))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result.stderr));
}

#[test]
fn research_saves_and_displays_uncertainties_without_claims() {
    let response =
        r#"{"findings":[],"uncertainties":["No accessible source covers this question."]}"#;
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    fixture.env.insert("STUB_FINDINGS".into(), response.into());
    fixture.init();
    let result = research(&fixture, &question(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    assert!(!summary.contains("No accessible source"));
    let id = summary.split_whitespace().nth(1).unwrap();
    let mut review = Terminal::spawn(&fixture, &["findings", id]);
    assert!(review.wait().success());
    assert!(text(&review.output).contains(response));
}

#[test]
fn invalid_or_failed_research_is_not_saved_and_does_not_disclose_output() {
    for (mode, response) in [
        ("invalid", FINDINGS),
        ("failed", FINDINGS),
        ("missing", FINDINGS),
        ("oversized", FINDINGS),
        ("linked", FINDINGS),
        ("success", ""),
        ("success", r#"{"findings":[],"uncertainties":[]}"#),
        ("success", r#"{"findings":[],"uncertainties":["  "]}"#),
        (
            "success",
            r#"{"findings":[{"claim":"Recovery is automatic."}],"uncertainties":["No accessible source covers this claim."]}"#,
        ),
    ] {
        let mut fixture = Fixture::new();
        stub(&mut fixture, mode);
        fixture.env.insert("STUB_FINDINGS".into(), response.into());
        fixture.init();
        let output = research(&fixture, &question(&fixture));
        assert!(!output.status.success());
        let public = format!("{}{}", text(&output.stdout), text(&output.stderr));
        assert!(!public.contains(QUESTION));
        assert!(!public.contains("private failure"));
        assert!(!public.contains("secret"));
        let exists: bool = fixture
            .enterprise_db()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='research_findings')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!exists);
    }
}

#[test]
fn research_uses_only_the_configured_site_and_keeps_it_out_of_arguments() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    let site = uuid::Uuid::new_v4().to_string();
    let settings = fixture.config.join("settings.yaml");
    let mut config: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    config["rovoBillingCloudId"] = json!(site);
    fixture.write_private(&settings, serde_json::to_vec(&config).unwrap());
    fixture.init();
    let file = question(&fixture);
    let output = research(&fixture, &file);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        fs::read_to_string(fixture.home.join("research-billing")).unwrap(),
        site
    );
    for path in ["research-args", "research-question", "research-config"] {
        assert!(
            !fs::read_to_string(fixture.home.join(path))
                .unwrap()
                .contains(&site)
        );
    }
    assert!(!text(&output.stdout).contains(&site));
    fixture
        .env
        .insert("BILLING_CLOUD_ID".into(), site.as_str().into());
    assert!(research(&fixture, &file).status.success());
    fs::remove_file(fixture.home.join("research-args")).unwrap();
    fixture.env.insert(
        "BILLING_CLOUD_ID".into(),
        uuid::Uuid::new_v4().to_string().into(),
    );
    let conflict = research(&fixture, &file);
    assert!(!conflict.status.success());
    assert!(!text(&conflict.stderr).contains(&site));
    assert!(!fixture.home.join("research-args").exists());
    fixture.env.remove(OsStr::new("BILLING_CLOUD_ID"));
    config["rovoBillingCloudId"] = json!("invalid");
    fixture.write_private(&settings, serde_json::to_vec(&config).unwrap());
    assert!(!research(&fixture, &file).status.success());
    assert!(!fixture.home.join("research-args").exists());
}

#[test]
fn research_accepts_a_site_from_the_environment_without_a_private_override() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    let site = uuid::Uuid::new_v4().to_string();
    fixture
        .env
        .insert("BILLING_CLOUD_ID".into(), site.as_str().into());
    fixture.init();
    let result = research(&fixture, &question(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(
        fs::read_to_string(fixture.home.join("research-billing")).unwrap(),
        site
    );
}

#[test]
fn profile_and_invalid_jira_are_rejected_before_starting_the_cli() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    fixture.init();
    let file = question(&fixture);
    let invalid = fixture
        .command()
        .arg("research")
        .arg("--question")
        .arg(&file)
        .args(["--jira", "BAD key"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(!fixture.home.join("research-args").exists());
    fixture.set_profile("experiment");
    let output = research(&fixture, &file);
    assert!(!output.status.success());
    assert!(!fixture.home.join("research-args").exists());
}

#[test]
fn only_explicitly_selected_research_reaches_the_planner() {
    let (mut fixture, repo) = registered_checkout();
    stub(&mut fixture, "success");
    let result = research(&fixture, &question(&fixture));
    assert!(result.status.success());
    let id = text(&result.stdout)
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    super::planning::planner(&mut fixture, &repo, "success");
    let request = fixture.home.join("request");
    fixture.write_private(&request, "Improve recovery");
    let plan = fixture
        .command()
        .arg("plan")
        .arg(&repo.path)
        .arg("--request")
        .arg(&request)
        .args(["--research", &id])
        .output()
        .unwrap();
    assert!(plan.status.success(), "{}", text(&plan.stderr));
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(FINDINGS) && !prompt.contains(QUESTION));
    assert!(!text(&plan.stdout).contains(FINDINGS));
    let again = fixture
        .command()
        .arg("plan")
        .arg(&repo.path)
        .arg("--request")
        .arg(&request)
        .output()
        .unwrap();
    assert!(again.status.success());
    assert!(
        !fs::read_to_string(fixture.home.join("prompt"))
            .unwrap()
            .contains(FINDINGS)
    );
}

#[test]
fn findings_are_reviewable_and_tampering_is_rejected() {
    let mut fixture = Fixture::new();
    stub(&mut fixture, "success");
    fixture.init();
    let result = research(&fixture, &question(&fixture));
    assert!(result.status.success(), "{}", text(&result.stderr));
    let summary = text(&result.stdout);
    let id = summary.split_whitespace().nth(1).unwrap();
    let mut review = Terminal::spawn(&fixture, &["findings", id]);
    assert!(review.wait().success());
    assert!(text(&review.output).contains("Recovery is automatic."));
    let db = fixture.enterprise_db();
    db.execute(
        "UPDATE research_findings SET findings=? WHERE id=?",
        rusqlite::params![b"{}".as_slice(), id],
    )
    .unwrap();
    let mut altered = Terminal::spawn(&fixture, &["findings", id]);
    assert!(!altered.wait().success());
    assert!(text(&altered.output).contains("integrity check"));
}
