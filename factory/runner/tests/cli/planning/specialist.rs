use super::*;

const SKILL: &str = "synthetic-specialist-skill";
const INSTRUCTIONS: &str = "Synthetic skill instructions for the specialist only.";
const SOURCE: &str = "synthetic-event-source";
const EVENT: &str = "synthetic-event-reference";
const DETAILS: &str = "Synthetic private event detail";
const PATCH: &str = "diff --git a/specialist-result.txt b/specialist-result.txt\n\
new file mode 100644\n\
--- /dev/null\n\
+++ b/specialist-result.txt\n\
@@ -0,0 +1 @@\n\
+specialist implementation\n";

fn grok() -> (Fixture, Repo) {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let script = r#"#!/bin/sh
set -eu
case "$*" in
    'inspect --json')
        pwd -P >> "$STUB_DIR/grok-inspections"
        cat "$STUB_DIR/grok-inspection"
        exit
        ;;
    *' agent stdio') ;;
    *) exit 99 ;;
esac
pwd -P >> "$STUB_DIR/grok-sessions"
printf '%s\n' "$@" > "$STUB_DIR/grok-args"
receive() {
    IFS= read -r request
    printf '%s\n' "$request" >> "$STUB_DIR/grok-stdin"
}
receive
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"authMethods":[{"id":"cached_token"}]}}'
receive
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
receive
if [ -f "$STUB_DIR/pause-grok" ]; then
    touch "$STUB_DIR/grok-ready"
    i=0
    while [ -f "$STUB_DIR/pause-grok" ]; do
        [ "$i" -lt 400 ] || exit 98
        sleep 0.05
        i=$((i + 1))
    done
fi
if [ -n "${STUB_REPLACE_BEFORE_GROK_PROMPT:-}" ]; then
    cat "$STUB_DIR/grok-replacement" > "$STUB_REPLACE_BEFORE_GROK_PROMPT"
fi
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"sessionId":"synthetic-session"}}'
receive
cat "$STUB_DIR/grok-answer"
"#;
    let executable = fixture.home.join("grok");
    fixture.write_private(&executable, script);
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.write_private(&fixture.home.join("SKILL.md"), INSTRUCTIONS);
    let approval = json!({
        "name": SKILL,
        "source": {"type": "user", "path": fixture.home.join("SKILL.md")}
    });
    write_json(
        &fixture,
        &fixture.config.join("settings.yaml"),
        json!({
            "profile": "enterprise",
            "executables": {"codex": fixture.home.join("planner-stub"), "grok": executable},
            "specialistSkills": {"enterprise": {"grok-build": [approval]}},
            "specialistTriggers": {"enterprise": {"grok-build": [trigger()]}}
        }),
    );
    write_json(
        &fixture,
        &fixture.home.join("grok-inspection"),
        json!({
            "skills": [{
                "name": SKILL,
                "source": approval["source"],
                "enabled": true,
                "userInvocable": true
            }],
            "hooks": [],
            "mcpServers": []
        }),
    );
    reply(&fixture, PATCH);
    (fixture, repo)
}

fn trigger() -> serde_json::Value {
    json!({"source": SOURCE, "event": EVENT, "details": {"summary": DETAILS}})
}

fn write_json(fixture: &Fixture, path: &Path, contents: serde_json::Value) {
    fixture.write_private(path, serde_json::to_vec(&contents).unwrap());
}

fn reply(fixture: &Fixture, patch: &str) {
    let chunks = json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": "synthetic-session",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": patch}}
        }
    });
    let end = json!({"jsonrpc": "2.0", "id": 4, "result": {"stopReason": "end_turn"}});
    fixture.write_private(
        &fixture.home.join("grok-answer"),
        format!("{chunks}\n{end}\n"),
    );
}

fn plan_specialist(fixture: &Fixture, repo: &Repo, selection: &str) -> Output {
    let file = fixture.home.join("specialist-selection.yaml");
    fixture.write_private(&file, selection);
    fixture
        .command()
        .arg("plan")
        .arg(&repo.path)
        .arg("--request")
        .arg(request(fixture))
        .arg("--specialist")
        .arg(file)
        .output()
        .unwrap()
}

fn approved(fixture: &Fixture, repo: &Repo, selection: &str, gate_text: &str) -> String {
    let plan = plan_specialist(fixture, repo, selection);
    assert!(plan.status.success(), "{}", text(&plan.stderr));
    assert_specialist_private(fixture, &plan);
    let summary = text(&plan.stdout);
    let id = summary.split_whitespace().next().unwrap();
    assert!(!fixture.home.join("grok-sessions").exists());
    assert!(!fixture.cli(["implement", id]).status.success());
    assert!(!fixture.home.join("grok-sessions").exists());
    let mut review = Terminal::review(fixture, id);
    assert!(
        text(&review.output).contains(gate_text),
        "{}",
        text(&review.output)
    );
    assert!(!text(&review.output).contains(INSTRUCTIONS));
    review.send(b"approve\n");
    assert!(review.wait().success());
    id.to_owned()
}

fn assert_specialist_private(fixture: &Fixture, output: &Output) {
    assert_private(fixture, output);
    let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
    for datum in [SKILL, INSTRUCTIONS, SOURCE, EVENT, DETAILS, PATCH] {
        assert!(
            !combined.contains(datum),
            "Disclosed {datum:?} in {combined:?}"
        );
    }
}

#[test]
fn specialist_rehearsals_use_only_grok_and_keep_both_reviewers_eligible() {
    for available in [true, false] {
        let (fixture, repo) = grok();
        let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
        let outcome = if available { "success" } else { "unavailable" };
        let result = fixture.cli(["simulate", &id, "--outcomes", outcome]);
        assert_eq!(result.status.success(), available);
        assert_specialist_private(&fixture, &result);
        let resumed = fixture.cli(["resume", &id]);
        let summary = text(&resumed.stdout);
        assert!(
            summary.contains(&format!("grok-build {outcome}")),
            "{summary}"
        );
        assert!(!summary.contains("codex") && !summary.contains("claude-code"));
        if available {
            let mut review = Terminal::open_args(
                &fixture,
                &["review-change", &id, "--outcomes", "unavailable,success"],
            );
            let shown = text(&review.output);
            assert!(
                shown.contains("Simulated contributors  grok-build"),
                "{shown}"
            );
            assert!(shown.contains("Simulated reviewer  codex"), "{shown}");
            review.send(b"approve\n");
            assert!(review.wait().success());
        }
        assert!(!fixture.home.join("grok-sessions").exists());
        assert_eq!(
            fs::read_to_string(fixture.home.join("calls")).unwrap(),
            "call\n"
        );
    }
}

#[test]
fn resume_directs_an_approved_specialist_to_live_implementation() {
    let (fixture, repo) = grok();
    let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
    let output = fixture.cli(["resume", &id]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_specialist_private(&fixture, &output);
    assert!(text(&output.stdout).contains("implement"));
    assert!(fixture.cli(["implement", &id]).status.success());
}

#[test]
fn approved_skill_is_read_in_the_linked_checkout_and_grok_only_returns_a_patch() {
    let (fixture, repo) = grok();
    let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
    let planning_prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(!planning_prompt.contains(SKILL));
    assert!(!planning_prompt.contains(INSTRUCTIONS));
    let inspections = fixture.home.join("grok-inspections");
    let intake_inspections = fs::read_to_string(&inspections).unwrap().lines().count();
    assert!(intake_inspections > 0);
    let output = fixture.cli(["implement", &id]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_specialist_private(&fixture, &output);
    assert_specialist_private(&fixture, &fixture.status(Some(&id)));
    let tree = fixture.worktree(&repo, &id);
    let inspected = fs::read_to_string(inspections).unwrap();
    assert!(inspected.lines().count() > intake_inspections);
    assert!(inspected.lines().all(|path| path == tree.to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(fixture.home.join("grok-sessions"))
            .unwrap()
            .trim(),
        tree.to_str().unwrap()
    );
    let args = fs::read_to_string(fixture.home.join("grok-args")).unwrap();
    for flag in [
        "--sandbox\nread-only",
        "--deny\n*",
        "--no-subagents",
        "agent\nstdio",
    ] {
        assert!(args.contains(flag));
    }
    assert!(!args.contains(INSTRUCTIONS));
    assert!(!args.contains(SKILL));
    let stdin = fs::read_to_string(fixture.home.join("grok-stdin")).unwrap();
    let requests: Vec<serde_json::Value> = stdin
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        requests
            .iter()
            .map(|message| message["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "initialize",
            "authenticate",
            "session/new",
            "session/prompt"
        ]
    );
    assert_eq!(
        requests[0]["params"]["clientCapabilities"]["terminal"],
        false
    );
    assert_eq!(requests[2]["params"]["mcpServers"], json!([]));
    let prompt = requests[3]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(prompt.contains("unified Git patch"));
    assert!(!prompt.contains("repeat the [Grok inspection"));
    assert!(prompt.contains(INSTRUCTIONS));
    assert!(prompt.contains(PLAN.trim()));
    assert!(!prompt.contains(fixture.home.join("SKILL.md").to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n",
        "Codex was called only for planning"
    );
    assert_eq!(
        fixture.git_output(&tree, &["diff", "--cached", "--name-only"]),
        "specialist-result.txt"
    );
    assert!(!repo.path.join("specialist-result.txt").exists());
}

#[test]
fn specialist_review_falls_back_to_codex_only_when_claude_could_not_start() {
    let unavailable = "#!/nonexistent-factory-test-interpreter\n";
    let failed = "#!/bin/sh\nprintf 'started\\n' > \"$STUB_DIR/claude-calls\"\nexit 23\n";
    for (script, fallback) in [(unavailable, true), (failed, false)] {
        let (fixture, repo) = grok();
        let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
        let implemented = fixture.cli(["implement", &id]);
        assert!(
            implemented.status.success(),
            "{}",
            text(&implemented.stderr)
        );

        let checks = fixture.home.join("checks.yaml");
        fixture.write_private(&checks, "- kind: test\n  argv: [/usr/bin/true]\n");
        let mut verify = Terminal::spawn(
            &fixture,
            &["verify", &id, "--checks", checks.to_str().unwrap()],
        );
        verify.read_until_suffix(Some(b"cancel > "));
        verify.send(b"run\n");
        assert!(verify.wait().success(), "{}", text(&verify.output));

        let executable = fixture.home.join("claude-stub");
        fixture.write_private(&executable, script);
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let path = fixture.config.join("settings.yaml");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        settings["executables"]["claude"] = json!(executable);
        write_json(&fixture, &path, settings);

        let mut review = Terminal::spawn(&fixture, &["review-change", &id, "--agent"]);
        if fallback {
            review.read_until_suffix(Some(b"> "));
            let output = text(&review.output);
            assert!(output.contains("Review by codex"), "{output}");
            review.send(b"approve\n");
            assert!(review.wait().success(), "{}", text(&review.output));
        } else {
            assert!(!review.wait().success(), "{}", text(&review.output));
            assert!(fixture.home.join("claude-calls").exists());
        }
        let expected = if fallback { "call\ncall\n" } else { "call\n" };
        let calls = fixture.home.join("calls");
        assert_eq!(fs::read_to_string(&calls).unwrap(), expected);
        let mut replay = Terminal::spawn(&fixture, &["review-change", &id, "--agent"]);
        assert!(!replay.wait().success(), "{}", text(&replay.output));
        assert_eq!(fs::read_to_string(&calls).unwrap(), expected);
    }
}

#[test]
fn specialist_skill_instructions_cannot_be_staged_in_a_patch() {
    let (fixture, repo) = grok();
    let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
    reply(
        &fixture,
        &PATCH.replace("specialist implementation", INSTRUCTIONS),
    );
    let output = fixture.cli(["implement", &id]);
    assert!(!output.status.success());
    assert_specialist_private(&fixture, &output);
    assert!(
        !fixture
            .worktree(&repo, &id)
            .join("specialist-result.txt")
            .exists()
    );
}

#[test]
fn specialist_skill_identity_must_be_unambiguous_and_bytes_must_match_at_dispatch() {
    let (fixture, repo) = grok();
    let report_path = fixture.home.join("grok-inspection");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(&report_path).unwrap()).unwrap();
    let selection = format!("skill: {SKILL}\n");
    let mut ambiguous = report.clone();
    ambiguous["skills"] = json!([report["skills"][0], report["skills"][0]]);
    let mut colliding = report.clone();
    colliding["skills"][0]["collidesWith"] = json!(["other-source"]);
    let mut wrong_path = report.clone();
    wrong_path["skills"][0]["source"]["path"] = json!(fixture.home.join("other-skill"));
    let mut wrong_type = report.clone();
    wrong_type["skills"][0]["source"]["type"] = json!("workspace");
    for invalid in [ambiguous, colliding, wrong_path, wrong_type] {
        write_json(&fixture, &report_path, invalid);
        let output = plan_specialist(&fixture, &repo, &selection);
        assert!(!output.status.success(), "{}", text(&output.stdout));
        assert_specialist_private(&fixture, &output);
        assert!(!fixture.home.join("calls").exists());
    }
    write_json(&fixture, &report_path, report);
    let id = approved(&fixture, &repo, &selection, SKILL);
    fixture.write_private(&fixture.home.join("SKILL.md"), "Changed synthetic skill");
    let output = fixture.cli(["implement", &id]);
    assert!(!output.status.success());
    assert_specialist_private(&fixture, &output);
    assert!(!fixture.home.join("grok-sessions").exists());
}

#[test]
fn stopping_implementation_during_grok_startup_withholds_the_private_prompt() {
    let (fixture, repo) = grok();
    let id = approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL);
    let pause = fixture.home.join("pause-grok");
    fs::write(&pause, "").unwrap();
    let child = fixture
        .command()
        .args(["implement", &id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !fixture.home.join("grok-ready").exists() {
        assert!(std::time::Instant::now() < deadline, "Grok did not start");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut stop = Terminal::open(&fixture, "review-change", &id);
    stop.send(b"stop\n");
    assert!(stop.wait().success(), "{}", text(&stop.output));
    fs::remove_file(pause).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert_specialist_private(&fixture, &result);
    let requests = fs::read_to_string(fixture.home.join("grok-stdin")).unwrap();
    assert!(requests.contains("session/new"));
    assert!(!requests.contains("session/prompt"));
    assert!(text(&fixture.status(Some(&id)).stdout).contains("live change stopped"));
}

#[test]
fn specialist_rechecks_approval_and_registration_before_sending_private_context() {
    for changed in ["trigger", "skill", "registration", "profile", "executable"] {
        let (mut fixture, repo) = grok();
        let id = if changed == "trigger" {
            approved(
                &fixture,
                &repo,
                &json!({"trigger": trigger()}).to_string(),
                EVENT,
            )
        } else {
            approved(&fixture, &repo, &format!("skill: {SKILL}\n"), SKILL)
        };
        let settings_path = fixture.config.join("settings.yaml");
        let mut settings: Value =
            serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
        let (replace, bytes) = match changed {
            "trigger" => {
                settings["specialistTriggers"]["enterprise"]["grok-build"] = json!([]);
                (settings_path, settings.to_string())
            }
            "skill" => (
                fixture.home.join("SKILL.md"),
                "Changed synthetic skill".into(),
            ),
            "registration" => (
                fixture.config.join("repositories.yaml"),
                json!({"enterprise":[],"experiment":[]}).to_string(),
            ),
            "profile" => {
                settings["profile"] = json!("experiment");
                (settings_path, settings.to_string())
            }
            "executable" => {
                let replacement = fixture.home.join("other-grok");
                fs::copy(fixture.home.join("grok"), &replacement).unwrap();
                settings["executables"]["grok"] = json!(replacement);
                (settings_path, settings.to_string())
            }
            _ => unreachable!(),
        };
        fixture.write_private(&fixture.home.join("grok-replacement"), bytes);
        fixture.env.insert(
            "STUB_REPLACE_BEFORE_GROK_PROMPT".into(),
            replace.into_os_string(),
        );
        let output = fixture.cli(["implement", &id]);
        let requests = fs::read_to_string(fixture.home.join("grok-stdin")).unwrap();
        assert!(requests.contains("session/new"), "{changed}");
        assert!(!requests.contains("session/prompt"), "{changed}");
        assert!(!output.status.success(), "{changed}");
        assert_specialist_private(&fixture, &output);
        assert!(
            !fixture
                .worktree(&repo, &id)
                .join("specialist-result.txt")
                .exists(),
            "{changed}"
        );
    }
}

#[test]
fn trigger_details_must_match_private_approval_and_never_appear_in_a_patch() {
    let (fixture, repo) = grok();
    let mut wrong = trigger();
    wrong["details"] = json!({"summary": "different details"});
    let output = plan_specialist(&fixture, &repo, &json!({"trigger": wrong}).to_string());
    assert!(!output.status.success());
    assert_specialist_private(&fixture, &output);
    assert!(!fixture.home.join("calls").exists());

    let selection = json!({"trigger": trigger()}).to_string();
    let id = approved(&fixture, &repo, &selection, EVENT);
    reply(
        &fixture,
        &PATCH.replace("specialist implementation", DETAILS),
    );
    let output = fixture.cli(["implement", &id]);
    assert!(!output.status.success());
    assert_specialist_private(&fixture, &output);
    let input = fs::read_to_string(fixture.home.join("grok-stdin")).unwrap();
    assert!(input.contains(DETAILS));
    assert!(!input.contains(EVENT));
    assert!(!input.contains(SOURCE));
    assert!(
        !fixture
            .worktree(&repo, &id)
            .join("specialist-result.txt")
            .exists()
    );
}

#[test]
fn structured_trigger_keys_and_numbers_cannot_be_staged_in_a_patch() {
    for leaked in [
        "synthetic-private-case-reference",
        "9837421",
        "caseRef: 7",
        r#"{"public":true,"caseRef":7}"#,
    ] {
        let (fixture, repo) = grok();
        let settings_path = fixture.config.join("settings.yaml");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
        let mut event = trigger();
        event["details"] = json!({"synthetic-private-case-reference": 9837421, "caseRef": 7});
        settings["specialistTriggers"]["enterprise"]["grok-build"] = json!([event]);
        write_json(&fixture, &settings_path, settings);
        let selection = json!({"trigger": event}).to_string();
        let id = approved(&fixture, &repo, &selection, EVENT);
        reply(
            &fixture,
            &PATCH.replace("specialist implementation", leaked),
        );
        let output = fixture.cli(["implement", &id]);
        assert!(
            !output.status.success(),
            "Accepted {leaked:?} in the patch."
        );
        assert_specialist_private(&fixture, &output);
        assert!(
            !fixture
                .worktree(&repo, &id)
                .join("specialist-result.txt")
                .exists()
        );
    }
}

#[test]
fn private_details_matching_git_metadata_or_brief_substrings_do_not_block_the_patch() {
    let (fixture, repo) = grok();
    let settings_path = fixture.config.join("settings.yaml");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    let mut event = trigger();
    event["source"] = json!("git");
    event["details"] = json!({"summary": "new file mode", "tag": "a"});
    settings["specialistTriggers"]["enterprise"]["grok-build"] = json!([event]);
    write_json(&fixture, &settings_path, settings);
    let selection = json!({"trigger": event}).to_string();
    let id = approved(&fixture, &repo, &selection, EVENT);
    let output = fixture.cli(["implement", &id]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        fixture
            .worktree(&repo, &id)
            .join("specialist-result.txt")
            .exists()
    );
}

#[test]
fn trigger_revocation_or_unverifiable_extensions_block_dispatch() {
    for changed in ["trigger", "hooks", "mcpServers"] {
        let (fixture, repo) = grok();
        let selection = json!({"trigger": trigger()}).to_string();
        let id = approved(&fixture, &repo, &selection, EVENT);
        if changed == "trigger" {
            let path = fixture.config.join("settings.yaml");
            let mut config: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            config["specialistTriggers"]["enterprise"]["grok-build"] = json!([]);
            write_json(&fixture, &path, config);
        } else {
            let path = fixture.home.join("grok-inspection");
            let mut report: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            report[changed] = json!([{"name": "unapproved-extension"}]);
            write_json(&fixture, &path, report);
        }
        let output = fixture.cli(["implement", &id]);
        assert!(!output.status.success(), "Accepted changed {changed}.");
        assert_specialist_private(&fixture, &output);
        assert!(!fixture.home.join("grok-sessions").exists());
    }
}

#[test]
fn specialist_refuses_tool_requests_and_never_falls_back() {
    let (fixture, repo) = grok();
    let selection = json!({"trigger": trigger()}).to_string();
    let id = approved(&fixture, &repo, &selection, EVENT);
    fixture.write_private(
        &fixture.home.join("grok-answer"),
        format!(
            "{}\n",
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "session/request_permission",
                "params": {"private": DETAILS}
            })
        ),
    );
    let output = fixture.cli(["implement", &id]);
    assert!(!output.status.success());
    assert_specialist_private(&fixture, &output);
    assert!(
        !fixture
            .worktree(&repo, &id)
            .join("specialist-result.txt")
            .exists()
    );
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}
