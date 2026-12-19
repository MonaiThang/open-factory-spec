use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

struct Dashboard {
    child: Child,
    address: String,
    token: String,
}

impl Dashboard {
    fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .command()
            .arg("dashboard")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let (address, token) = line
            .trim()
            .strip_prefix("http://")
            .unwrap()
            .split_once("/#")
            .unwrap();
        assert!(address.starts_with("127.0.0.1:"));
        assert!(!token.is_empty());
        Self {
            child,
            address: address.to_owned(),
            token: token.to_owned(),
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        auth: bool,
        origin: Option<&str>,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let body = body.map(|v| v.to_string()).unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.address,
            body.len()
        );
        if auth {
            request.push_str(&format!("Authorization: Bearer {}\r\n", self.token));
        }
        if let Some(origin) = origin {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        if method == "POST" {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str("\r\n");
        request.push_str(&body);
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status = headers
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, body.to_owned())
    }

    fn get(&self, path: &str) -> Value {
        let (status, body) = self.request("GET", path, None, true, None);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn post(&self, path: &str, body: Value) -> (u16, String) {
        self.request(
            "POST",
            path,
            Some(body),
            true,
            Some(&format!("http://{}", self.address)),
        )
    }

    fn implement(&self, id: &str, version: &Value, submission: &Value) -> (u16, String) {
        self.post(
            &format!("/api/runs/{id}/implement"),
            json!({"version": version, "submission": submission}),
        )
    }

    fn assign(&self) -> Value {
        self.assign_ticket(&github_ticket())
    }

    fn assign_ticket(&self, url: &str) -> Value {
        let submission = self.get("/api")["submission"].clone();
        let fetched = self.fetch_issue(url);
        let body = json!({
            "repository": "github/acme/demo", "submission": submission,
            "issue": fetched["issue"]["url"], "version": fetched["version"]
        });
        assert_eq!(self.post("/api/plan", body).0, 202);
        self.settled()
    }

    fn fetch_issue(&self, url: &str) -> Value {
        let (status, body) = self.post("/api/issue", json!(url));
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn settled(&self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state = self.get("/api");
            if state["busy"] == false {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "dashboard did not finish planning"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn calls(fixture: &Fixture) -> String {
    fs::read_to_string(fixture.home.join("calls")).unwrap_or_default()
}

fn install_ticket_tools(fixture: &Fixture) {
    for (name, script) in [
        (
            "gh",
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> \"$HOME/gh-calls\"\ncat \"$HOME/gh-response\"\n",
        ),
        (
            "twg",
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> \"$HOME/twg-calls\"\ncat \"$HOME/twg-response\"\n",
        ),
    ] {
        let executable = fixture.home.join(name);
        fixture.write_private(&executable, script);
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn ticket_fixture(mut settings: Value) -> Fixture {
    let fixture = Fixture::new();
    install_ticket_tools(&fixture);
    settings["executables"] = json!({
        "gh": fixture.home.join("gh"), "twg": fixture.home.join("twg")
    });
    fixture.write_private(
        &fixture.config.join("settings.yaml"),
        serde_json::to_vec(&settings).unwrap(),
    );
    fixture
}

fn github_ticket() -> String {
    "https://github.com/acme/demo/issues/62".to_owned()
}

fn set_github_issue(fixture: &Fixture, title: &str, body: &str) {
    set_github_issue_at(fixture, &github_ticket(), title, body);
}

fn set_github_issue_at(fixture: &Fixture, url: &str, title: &str, body: &str) {
    fixture.write_private(
        &fixture.home.join("gh-response"),
        serde_json::to_vec(&json!({"html_url": url, "title": title, "body": body})).unwrap(),
    );
}

fn set_jira_issue(fixture: &Fixture, url: &str, summary: &str, description: Value) {
    set_jira_response(
        fixture,
        json!({"key": "DEMO-123", "url": url, "summary": summary, "description": description}),
    );
}

fn set_jira_response(fixture: &Fixture, data: Value) {
    fixture.write_private(
        &fixture.home.join("twg-response"),
        serde_json::to_vec(&json!({"data": data})).unwrap(),
    );
}

fn reject_github_issue_fetch(fixture: &Fixture) {
    let executable = fixture.home.join("gh");
    fixture.write_private(&executable, "#!/bin/sh\nexit 17\n");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
}

fn planner_with_ticket_tools(fixture: &mut Fixture, repo: &Repo, mode: &str) {
    planner(fixture, repo, mode);
    install_ticket_tools(fixture);
    set_github_issue(
        fixture,
        "Improve the demo widget",
        "Acceptance details for the widget.",
    );
}

fn approve(dashboard: &Dashboard, id: &str, pending: &Value) -> Value {
    let path = format!("/api/runs/{id}");
    let (status, body) = dashboard.post(
        &format!("{path}/decision"),
        json!({"version": pending["version"], "decision": "approve"}),
    );
    assert_eq!(status, 200, "{body}");
    dashboard.get(&path)
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn jira_ticket(scheme: &str) -> String {
    let site = uuid::Uuid::new_v4();
    format!("{scheme}://{site}.atlassian.net/browse/DEMO-123")
}

#[test]
fn experiment_fetches_github_issues_only_from_registered_personal_repositories() {
    let fixture = ticket_fixture(json!({"profile": "experiment"}));
    let personal = fixture.repo("personal", "demo");
    let work = fixture.repo("work", "work");
    fixture.set_repositories(&[work.config()], &[personal.config()]);
    fixture.init();
    let work_issue = "https://github.com/acme/work/issues/62";
    set_github_issue_at(&fixture, work_issue, "Work task", "Work requirements");
    let dashboard = Dashboard::start(&fixture);
    let initial = dashboard.get("/api");
    assert_eq!(initial["repositories"], json!(["github/acme/demo"]));

    let github = "Use a GitHub issue from a repository registered for experiments.";
    let jira = "Use a personal GitHub issue for an experiment.";
    let invalid =
        "Paste a direct HTTPS link to a GitHub issue in a registered personal repository.";
    for (issue, expected) in [
        ("https://github.com/acme/demo", invalid),
        ("https://github.com/acme/demo/pull/62", invalid),
        (work_issue, github),
        ("https://github.com/other/demo/issues/62", github),
        (&jira_ticket("https"), jira),
        ("https://tickets.example.invalid/jira/browse/DEMO-123", jira),
        ("https://tickets.example.invalid/browse/DEMO-123", jira),
    ] {
        let plan = json!({
            "repository": "github/acme/demo", "submission": initial["submission"],
            "issue": issue, "version": "unused"
        });
        for (endpoint, input) in [("/api/issue", json!(issue)), ("/api/plan", plan)] {
            let (status, body) = dashboard.post(endpoint, input);
            assert_eq!(status, 400, "{endpoint} {issue}");
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                json!({"error": expected})
            );
        }
    }
    assert!(!fixture.home.join("gh-calls").exists());
    assert!(!fixture.home.join("twg-calls").exists());
    assert!(dashboard.get("/api")["runs"].as_array().unwrap().is_empty());

    set_github_issue(&fixture, "Personal task", "Demo requirements");
    let fetched = dashboard.fetch_issue("https://github.com/Acme/Demo/issues/62");
    assert_eq!(fetched["title"], "Personal task");
    assert_eq!(fetched["description"], "Demo requirements");
}

#[test]
fn experiment_rechecks_the_issue_checkout_before_calling_github() {
    let fixture = ticket_fixture(json!({"profile": "experiment"}));
    let issues = fixture.repo("issues", "demo");
    fixture.set_repositories(&[], &[issues.config()]);
    fixture.init();
    set_github_issue(&fixture, "Personal task", "Demo requirements");
    let dashboard = Dashboard::start(&fixture);
    let change_origin = |url: &str| {
        fixture.git(&issues.path, &["remote", "set-url", "origin", url]);
    };
    change_origin("https://github.com/other/demo.git");
    let (status, body) = dashboard.post("/api/issue", json!(github_ticket()));
    assert_eq!(status, 400);
    assert!(body.contains("origin"));
    assert!(!body.contains("other/demo"));
    assert!(!fixture.home.join("gh-calls").exists());

    change_origin(&issues.origin());
    assert_eq!(
        dashboard.fetch_issue(&github_ticket())["title"],
        "Personal task"
    );
}

#[test]
fn removing_a_custom_jira_host_during_fetch_discards_the_preview() {
    let fixture = ticket_fixture(json!({
        "profile": "enterprise", "jiraHosts": ["tickets.example.invalid"]
    }));
    fixture.init();
    let ticket = "https://tickets.example.invalid/browse/DEMO-123";
    set_jira_issue(&fixture, ticket, "Private summary", Value::Null);
    let twg = fixture.home.join("twg");
    fixture.write_private(
        &twg,
        r#"#!/bin/sh
set -eu
printf 'profile: enterprise\n' > "$HOME/.config/open-factory/settings.yaml"
cat "$HOME/twg-response"
"#,
    );
    fs::set_permissions(twg, fs::Permissions::from_mode(0o700)).unwrap();
    let dashboard = Dashboard::start(&fixture);
    let (status, body) = dashboard.post("/api/issue", json!(ticket));
    assert_eq!(status, 412);
    assert!(!body.contains("Private summary"));
}

#[test]
fn removing_the_issue_repository_during_approval_leaves_the_plan_pending() {
    let fixture = ticket_fixture(json!({"profile": "experiment"}));
    let target = fixture.repo("checkout", "widget");
    let issues = fixture.repo("issues", "demo");
    fixture.set_repositories(&[], &[target.config(), issues.config()]);
    fixture.init();
    set_github_issue(&fixture, "Personal task", "Demo requirements");
    let preview = Dashboard::start(&fixture).fetch_issue(&github_ticket());
    let id = saved_experiment_plan(&fixture, &target, &preview);
    let path = format!("/api/runs/{id}");
    fixture.write_private(
        &fixture.home.join("target-only"),
        json!({"enterprise": [], "experiment": [target.config()]}).to_string(),
    );
    let gh = fixture.home.join("gh");
    fixture.write_private(
        &gh,
        r#"#!/bin/sh
set -eu
cat "$HOME/target-only" > "$HOME/.config/open-factory/repositories.yaml"
cat "$HOME/gh-response"
"#,
    );
    fs::set_permissions(gh, fs::Permissions::from_mode(0o700)).unwrap();
    let dashboard = Dashboard::start(&fixture);
    let pending = dashboard.get(&path);
    let decision = json!({"version": pending["version"], "decision": "approve"});
    let (status, _) = dashboard.post(&format!("{path}/decision"), decision);
    assert_eq!(status, 412);
    drop(dashboard);
    let restarted = Dashboard::start(&fixture);
    assert_eq!(restarted.get(&path)["state"], "pending");
    assert_eq!(
        restarted.get("/api")["repositories"],
        json!(["github/acme/widget"])
    );
}

#[test]
fn experiment_rechecks_the_issue_repository_before_approving_a_saved_plan() {
    let fixture = ticket_fixture(json!({"profile": "experiment"}));
    let target = fixture.repo("checkout", "widget");
    let issues = fixture.repo("issues", "demo");
    let registered = [target.config(), issues.config()];
    fixture.set_repositories(&[], &registered);
    fixture.init();
    set_github_issue(&fixture, "Personal task", "Demo requirements");
    let preview = Dashboard::start(&fixture).fetch_issue(&github_ticket());
    let id = saved_experiment_plan(&fixture, &target, &preview);
    let path = format!("/api/runs/{id}");
    let log = fixture.home.join("gh-calls");
    let before = fs::read_to_string(&log).unwrap();

    fixture.set_repositories(&[], &[target.config()]);
    let dashboard = Dashboard::start(&fixture);
    let pending = dashboard.get(&path);
    assert_eq!(pending["issue"], preview["issue"]);
    assert_eq!(pending["ticketVersion"], preview["version"]);
    let decision = json!({"version": pending["version"], "decision": "approve"});
    let (status, body) = dashboard.post(&format!("{path}/decision"), decision);
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        before,
        "Fetched a removed repository"
    );
    assert_eq!(dashboard.get(&path)["state"], "pending");
    drop(dashboard);

    fixture.set_repositories(&[], &registered);
    let restored = Dashboard::start(&fixture);
    let approved = approve(&restored, &id, &restored.get(&path));
    assert_eq!(approved["state"], "approved");
    assert_ne!(fs::read_to_string(&log).unwrap(), before);
}

// Use a real worktree and a fetched ticket without invoking a live experiment planner.
fn saved_experiment_plan(fixture: &Fixture, target: &Repo, preview: &Value) -> String {
    let id = fixture.approved_workflow_in(target, "experiment");
    let prepared = fixture.cli(["prepare", &id]);
    assert!(prepared.status.success(), "{}", text(&prepared.stderr));
    let mut db = rusqlite::Connection::open(fixture.state.join("experiment/runs.sqlite3")).unwrap();
    let tx = db.transaction().unwrap();
    tx.execute(
        "UPDATE plans SET state='pending', decided_at=NULL WHERE run_id=?",
        [&id],
    )
    .unwrap();
    super::experiment::link_issue(
        &tx,
        &id,
        preview["issue"]["url"].as_str().unwrap(),
        Some(preview["version"].as_str().unwrap()),
    );
    tx.commit().unwrap();
    id
}

#[test]
fn dashboard_fetches_jira_links_only_for_the_configured_custom_host() {
    let host = "tickets.example.invalid";
    let fixture = ticket_fixture(json!({"profile": "enterprise", "jiraHosts": [host]}));
    fixture.init();
    let ticket = format!("https://{host}/jira/browse/DEMO-123");
    let returned = format!("https://{host}/browse/DEMO-123");
    set_jira_response(
        &fixture,
        json!([{"key": "DEMO-123", "url": returned, "summary": "Title", "description": null}]),
    );
    let dashboard = Dashboard::start(&fixture);
    let site = uuid::Uuid::new_v4();
    for unlisted in [
        format!("other.{host}"),
        format!("{host}.other"),
        format!("{site}.atlassian.net.invalid"),
        format!("extra.{site}.atlassian.net"),
        format!("{site}.atlassian.com"),
    ] {
        let link = format!("https://{unlisted}/browse/DEMO-123");
        let (status, body) = dashboard.post("/api/issue", json!(link));
        assert_eq!(status, 400);
        assert!(body.contains("jiraHosts"));
        assert!(!body.contains(&unlisted));
    }
    assert!(!fixture.home.join("twg-calls").exists());

    let fetched = dashboard.fetch_issue(&ticket);
    assert_eq!(
        fetched["issue"],
        json!({"label": "DEMO-123", "url": ticket})
    );
    assert_eq!(fetched["title"], "Title");
    assert_eq!(
        fs::read_to_string(fixture.home.join("twg-calls")).unwrap(),
        format!(
            "jira workitem get DEMO-123 --site {host} --fields summary,description --output json --output-summary none --timeout-ms 15000\n"
        )
    );
    let root = dashboard.fetch_issue(&returned);
    assert_eq!(root["issue"]["url"], returned);
    assert_eq!(root["version"], fetched["version"]);
    set_jira_issue(&fixture, &ticket, "Title", Value::Null);
    assert_eq!(dashboard.fetch_issue(&returned), root);
    assert_eq!(dashboard.fetch_issue(&ticket), fetched);
}

#[test]
fn custom_jira_root_link_survives_planning_and_a_change_of_host_settings() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let settings = fixture.config.join("settings.yaml");
    let original = fs::read(&settings).unwrap();
    let mut configured: Value = serde_json::from_slice(&original).unwrap();
    configured["jiraHosts"] = json!(["tickets.example.invalid"]);
    fixture.write_private(&settings, configured.to_string());
    let root = "https://tickets.example.invalid/browse/DEMO-123";
    let alternate = "https://tickets.example.invalid/jira/browse/DEMO-123";
    set_jira_issue(&fixture, alternate, "Title", Value::Null);
    let state = Dashboard::start(&fixture).assign_ticket(root);
    let run = &state["runs"][0];
    assert_eq!(run["issue"]["url"], root);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(root));
    assert!(!prompt.contains(alternate));

    let id = run["id"].as_str().unwrap();
    let path = format!("/api/runs/{id}");
    let log = fixture.home.join("twg-calls");
    let calls = fs::read(&log).unwrap();
    fixture.write_private(&settings, original);
    let dashboard = Dashboard::start(&fixture);
    let pending = dashboard.get(&path);
    assert_eq!(pending["issue"]["url"], root);
    let decision = json!({"version": pending["version"], "decision": "approve"});
    assert_eq!(dashboard.post(&format!("{path}/decision"), decision).0, 409);
    assert_eq!(fs::read(&log).unwrap(), calls);
    drop(dashboard);

    fixture.write_private(&settings, configured.to_string());
    set_jira_issue(&fixture, root, "Title", Value::Null);
    let restored = Dashboard::start(&fixture);
    let approved = approve(&restored, id, &restored.get(&path));
    assert_eq!(approved["state"], "approved");
    assert_eq!(approved["issue"]["url"], root);
}

#[test]
fn dashboard_rejects_ambiguous_or_mismatched_jira_results() {
    let fixture = ticket_fixture(json!({"profile": "enterprise"}));
    fixture.init();
    let dashboard = Dashboard::start(&fixture);
    let ticket = jira_ticket("https");
    let issue = json!({"key": "DEMO-123", "url": ticket, "summary": "Title", "description": null});
    let mut other_site = issue.clone();
    other_site["url"] = json!(jira_ticket("https"));
    let mut other_key = issue.clone();
    other_key["key"] = json!("KEY-123");
    let mut other_url = issue.clone();
    other_url["url"] = json!(ticket.replace("DEMO-123", "KEY-123"));
    for (case, data) in [
        ("empty list", json!([])),
        ("multiple issues", json!([issue, other_site])),
        ("different site", json!([other_site])),
        ("different key", json!([other_key])),
        ("different key in URL", json!([other_url])),
    ] {
        set_jira_response(&fixture, data);
        let (status, body) = dashboard.post("/api/issue", json!(ticket));
        assert_eq!(status, 502, "{case}: {body}");
    }
    set_jira_response(&fixture, json!([issue]));
    assert_eq!(dashboard.fetch_issue(&ticket)["title"], "Title");
}

#[test]
fn dashboard_plans_and_reviews_a_registered_checkout() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    assert_eq!(dashboard.request("GET", "/", None, false, None).0, 200);
    let initial = dashboard.get("/api");
    assert_eq!(initial["profile"], "enterprise");
    assert!(
        initial["repositories"]
            .as_array()
            .unwrap()
            .contains(&json!("github/acme/demo"))
    );
    let submission = initial["submission"].as_str().unwrap();
    uuid::Uuid::parse_str(submission).unwrap();
    let ticket = jira_ticket("https");
    set_jira_issue(
        &fixture,
        &ticket,
        "Improve the demo widget",
        json!({"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Acceptance details for the widget."}]}]}),
    );
    let fetched = dashboard.fetch_issue(&format!("{ticket}?foo=abc"));
    assert_eq!(fetched["title"], "Improve the demo widget");
    assert_eq!(fetched["description"], "Acceptance details for the widget.");
    assert_eq!(
        fs::read_to_string(fixture.home.join("twg-calls")).unwrap(),
        format!(
            "jira workitem get DEMO-123 --site {} --fields summary,description --output json --output-summary none --timeout-ms 15000\n",
            ticket
                .trim_start_matches("https://")
                .trim_end_matches("/browse/DEMO-123")
        )
    );
    let plan_request = json!({
        "repository": "github/acme/demo", "submission": submission,
        "issue": fetched["issue"]["url"], "version": fetched["version"]
    });
    let issue = json!({"label": "DEMO-123", "url": ticket});
    assert_eq!(dashboard.post("/api/plan", plan_request.clone()).0, 202);
    let state = dashboard.settled();
    let runs = state["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    let id = runs[0]["id"].as_str().unwrap();
    uuid::Uuid::parse_str(id).unwrap();
    assert_eq!(runs[0]["repository"], "github/acme/demo");
    assert_eq!(runs[0]["issue"], issue);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(issue["url"].as_str().unwrap()));
    assert!(prompt.contains("Improve the demo widget"));
    assert!(prompt.contains("Acceptance details for the widget."));
    assert!(!prompt.contains("foo=abc"));
    assert_eq!(runs[0]["state"], "pending");
    assert!(runs[0]["revision"].is_number());
    assert!(!runs[0]["created"].is_null());
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(review["id"], id);
    assert_eq!(review["repository"], "github/acme/demo");
    assert_eq!(review["issue"], issue);
    assert_eq!(review["text"], PLAN);
    assert_eq!(review["state"], "pending");
    assert_ne!(review["version"], fetched["version"]);
    for key in ["base", "checkout", "digest", "workflow", "version"] {
        assert!(!review[key].is_null(), "missing {key}");
    }
    assert!(text(&fixture.status(Some(id)).stdout).contains("pending"));

    let decision = format!("{path}/decision");
    let version = review["version"].clone();
    let feedback = json!({
        "version": version, "decision": "revise", "feedback": "Include accessibility"
    });
    assert_eq!(dashboard.post(&decision, feedback).0, 200);
    let requested = dashboard.get(&path);
    assert_eq!(requested["state"], "revision_requested");
    assert_eq!(requested["canRevise"], true);
    assert_eq!(requested["feedback"], "Include accessibility");
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
    assert_ne!(requested["version"], version);
    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.post(
        &format!("{path}/revise"),
        json!({"version": requested["version"], "submission": submission}),
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({}));
    let state = dashboard.settled();
    assert_eq!(state["runs"].as_array().unwrap().len(), 1);
    assert_eq!(state["runs"][0]["revision"], 2);
    let revised = dashboard.get(&path);
    assert_eq!(revised["state"], "pending");
    assert_ne!(revised["version"], requested["version"]);
    let (status, _) = dashboard.post(
        &decision,
        json!({"version": version, "decision": "approve"}),
    );
    assert!((400..500).contains(&status));
    assert_eq!(
        dashboard
            .post(
                &decision,
                json!({"version": revised["version"], "decision": "approve"})
            )
            .0,
        200
    );
    let approved = dashboard.get(&path);
    assert_eq!(approved["issue"], issue);
    assert_eq!(dashboard.get("/api")["runs"][0]["issue"], issue);
    assert!(text(&fixture.status(Some(id)).stdout).contains("approved"));
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains("Include accessibility"));
    assert!(prompt.contains(issue["url"].as_str().unwrap()));
    assert!(prompt.contains("Improve the demo widget"));
    assert!(prompt.contains("Acceptance details for the widget."));
    assert!(!prompt.contains("foo=abc"));
    assert_eq!(dashboard.post("/api/plan", plan_request).0, 409);
    assert_eq!(dashboard.settled()["runs"].as_array().unwrap().len(), 1);
    let id = id.to_owned();
    drop(dashboard);
    let reopened = Dashboard::start(&fixture);
    assert_eq!(reopened.get("/api")["runs"][0]["issue"], issue);
    assert_eq!(reopened.get(&format!("/api/runs/{id}"))["issue"], issue);
}

#[test]
fn browser_implementation_requires_approval_and_persists_its_staged_result() {
    let (mut fixture, repo) = registered_checkout();
    super::live::codex(&mut fixture, &repo, "success");
    let id = fixture.start_workflow_with_plan(&repo, PLAN);
    let head = fixture.git_output(&repo.path, &["rev-parse", "HEAD"]);
    let dashboard = Dashboard::start(&fixture);
    let path = format!("/api/runs/{id}");
    let pending = dashboard.get(&path);
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["canImplement"], false);

    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.implement(&id, &pending["version"], &submission);
    assert_eq!(status, 409, "{body}");
    let (status, body) = dashboard.implement(&id, &json!("stale-version"), &submission);
    assert_eq!(status, 409, "{body}");
    assert!(calls(&fixture).is_empty());

    let approved = approve(&dashboard, &id, &pending);
    assert_eq!(approved["state"], "approved");
    assert_eq!(approved["canImplement"], true);
    assert!(calls(&fixture).is_empty(), "approval started the agent");

    let (status, body) = dashboard.implement(&id, &pending["version"], &submission);
    assert_eq!(status, 409, "{body}");
    assert!(calls(&fixture).is_empty());

    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.implement(&id, &approved["version"], &submission);
    assert_eq!(status, 202, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), json!({}));
    let state = dashboard.settled();
    assert_eq!(calls(&fixture), "call\n");
    let staged = dashboard.get(&path);
    assert_eq!(staged["implementation"], "staged");
    assert_eq!(staged["canImplement"], false);
    assert_eq!(state["runs"][0]["implementation"], "staged");
    for view in [&state, &staged] {
        assert!(!view.to_string().contains("private implementation content"));
    }

    let tree = fixture.worktree(&repo, &id);
    assert_eq!(
        fs::read_to_string(tree.join("implementation.txt")).unwrap(),
        "private implementation content\n"
    );
    assert_eq!(
        fixture.git_output(&tree, &["diff", "--cached", "--name-status"]),
        "A\timplementation.txt"
    );
    assert!(
        fixture
            .git_output(&tree, &["diff", "--name-only"])
            .is_empty()
    );
    assert!(!repo.path.join("implementation.txt").exists());
    assert_eq!(fixture.git_output(&repo.path, &["rev-parse", "HEAD"]), head);
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );

    let reused = dashboard.implement(&id, &approved["version"], &submission);
    assert_eq!(reused.0, 409, "{}", reused.1);
    let next_submission = dashboard.get("/api")["submission"].clone();
    let repeated = dashboard.implement(&id, &staged["version"], &next_submission);
    assert_eq!(repeated.0, 409, "{}", repeated.1);
    assert_eq!(calls(&fixture), "call\n", "implementation was replayed");

    drop(dashboard);
    let reopened = Dashboard::start(&fixture);
    let restored = reopened.get(&path);
    assert_eq!(restored["implementation"], "staged");
    assert_eq!(restored["canImplement"], false);
    assert_eq!(calls(&fixture), "call\n", "restart replayed implementation");
}

#[test]
fn dashboard_keeps_review_only_and_simulated_plans_out_of_live_implementation() {
    let (mut fixture, repo) = registered_checkout();
    super::live::codex(&mut fixture, &repo, "success");
    let manual = fixture.start(&repo, PLAN);
    let simulated = fixture.start_workflow_with_plan(&repo, PLAN);
    let dashboard = Dashboard::start(&fixture);
    let submission = dashboard.get("/api")["submission"].clone();
    for id in [&manual, &simulated] {
        let path = format!("/api/runs/{id}");
        let approved = approve(&dashboard, id, &dashboard.get(&path));
        if id == &simulated {
            assert!(fixture.cli(["prepare", id]).status.success());
            assert!(fixture.cli(["simulate", id]).status.success());
        }
        let latest = dashboard.get(&path);
        assert_eq!(latest["canImplement"], false);
        for view in [&approved, &latest] {
            assert_eq!(
                dashboard.implement(id, &view["version"], &submission).0,
                409
            );
        }
    }
    assert!(calls(&fixture).is_empty());
    assert!(!fixture.worktree(&repo, &manual).exists());
}

#[test]
fn a_failed_browser_implementation_stays_started_and_cannot_be_replayed() {
    let (mut fixture, repo) = registered_checkout();
    super::live::codex(&mut fixture, &repo, "failed");
    let id = fixture.start_workflow_with_plan(&repo, PLAN);
    let dashboard = Dashboard::start(&fixture);
    let path = format!("/api/runs/{id}");
    let pending = dashboard.get(&path);
    let approved = approve(&dashboard, &id, &pending);
    assert!(calls(&fixture).is_empty());

    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.implement(&id, &approved["version"], &submission);
    assert_eq!(status, 202, "{body}");
    dashboard.settled();
    assert_eq!(calls(&fixture), "call\n");
    let started = dashboard.get(&path);
    assert_eq!(started["implementation"], "started");
    assert_eq!(started["canImplement"], false);
    let tree = fixture.worktree(&repo, &id);
    assert!(!tree.join("implementation.txt").exists());
    assert!(
        fixture
            .git_output(&tree, &["status", "--porcelain"])
            .is_empty()
    );
    assert!(!repo.path.join("implementation.txt").exists());
    assert!(
        fixture
            .git_output(&repo.path, &["status", "--porcelain"])
            .is_empty()
    );

    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.implement(&id, &started["version"], &submission);
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        calls(&fixture),
        "call\n",
        "failed implementation was replayed"
    );
}

#[test]
fn dashboard_rejects_unauthorised_and_invalid_requests() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let initial = dashboard.get("/api");
    let fetched = dashboard.fetch_issue(&github_ticket());
    let body = json!({
        "repository": "github/acme/demo", "submission": initial["submission"],
        "issue": fetched["issue"]["url"], "version": fetched["version"]
    });
    let origin = format!("http://{}", dashboard.address);
    let mut unknown = body.clone();
    unknown["repository"] = json!("github/acme/unknown");
    let mut empty = body.clone();
    empty["issue"] = json!("  ");
    for (status, _) in [
        dashboard.request("GET", "/api", None, false, None),
        dashboard.request(
            "POST",
            "/api/plan",
            Some(body.clone()),
            false,
            Some(&origin),
        ),
        dashboard.request("POST", "/api/plan", Some(body.clone()), true, None),
        dashboard.request(
            "POST",
            "/api/plan",
            Some(body.clone()),
            true,
            Some("http://example.invalid"),
        ),
        dashboard.post("/api/plan", unknown),
        dashboard.post("/api/plan", empty),
    ] {
        assert!((400..500).contains(&status), "unexpected status {status}");
    }
    for issue in [
        "not a URL",
        &jira_ticket("http"),
        "https://github.com/acme/demo/pull/62",
        "https://github.com/acme/demo/issues/not-a-number",
    ] {
        assert_eq!(dashboard.post("/api/issue", json!(issue)).0, 400, "{issue}");
    }
    for mut invalid in [
        {
            let mut value = body.clone();
            value.as_object_mut().unwrap().remove("issue");
            value
        },
        {
            let mut value = body.clone();
            value.as_object_mut().unwrap().remove("version");
            value
        },
        {
            let mut value = body.clone();
            value.as_object_mut().unwrap().remove("submission");
            value
        },
        {
            let mut value = body.clone();
            value["request"] = json!(REQUEST);
            value
        },
        {
            let mut value = body.clone();
            value["version"] = json!("stale-version");
            value
        },
    ] {
        let (status, _) = dashboard.post("/api/plan", invalid.take());
        assert!((400..500).contains(&status), "unexpected status {status}");
    }
    assert!(dashboard.get("/api")["runs"].as_array().unwrap().is_empty());
    assert!(!fixture.home.join("calls").exists());
}

#[test]
fn changed_ticket_before_plan_is_rejected_without_planning() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let submission = dashboard.get("/api")["submission"].clone();
    let fetched = dashboard.fetch_issue(&github_ticket());
    set_github_issue(
        &fixture,
        "Changed after fetch",
        "Updated acceptance details.",
    );
    let body = json!({
        "repository": "github/acme/demo", "submission": submission,
        "issue": fetched["issue"]["url"], "version": fetched["version"]
    });
    let (status, response) = dashboard.post("/api/plan", body);
    assert_eq!(status, 409, "{response}");
    assert!(calls(&fixture).is_empty());
    assert!(dashboard.get("/api")["runs"].as_array().unwrap().is_empty());
}

#[test]
fn rejected_ticket_fetch_does_not_fall_back_to_the_link() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    reject_github_issue_fetch(&fixture);
    let dashboard = Dashboard::start(&fixture);
    let url = github_ticket();
    let (status, body) = dashboard.post("/api/issue", json!(url));
    assert!(!(200..300).contains(&status), "{status}: {body}");

    let state = dashboard.get("/api");
    let (status, body) = dashboard.post(
        "/api/plan",
        json!({
            "repository": "github/acme/demo", "submission": state["submission"],
            "issue": github_ticket(), "version": ""
        }),
    );
    assert_eq!(status, 502, "{body}");
    assert!(calls(&fixture).is_empty());
    assert!(dashboard.get("/api")["runs"].as_array().unwrap().is_empty());
}

#[test]
fn changed_ticket_blocks_approval_but_allows_stopping() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let state = dashboard.assign();
    let id = state["runs"][0]["id"].as_str().unwrap();
    assert_eq!(state["runs"][0]["issue"]["label"], "acme/demo#62");
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(review["issue"]["label"], "acme/demo#62");
    set_github_issue(
        &fixture,
        "Changed before approval",
        "Updated acceptance details.",
    );
    let decision = format!("{path}/decision");
    let (status, _) = dashboard.post(
        &decision,
        json!({"version": review["version"], "decision": "approve"}),
    );
    assert_eq!(status, 409);
    assert_eq!(dashboard.get(&path)["state"], "pending");
    assert_eq!(
        dashboard
            .post(
                &decision,
                json!({"version": review["version"], "decision": "stop"})
            )
            .0,
        200
    );
    assert!(text(&fixture.status(Some(id)).stdout).contains("stopped"));
}

#[test]
fn changed_source_blocks_approval_but_allows_stopping() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let state = dashboard.assign();
    let id = state["runs"][0]["id"].as_str().unwrap();
    assert_eq!(state["runs"][0]["issue"]["label"], "acme/demo#62");
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(review["issue"]["label"], "acme/demo#62");
    fixture.commit(&repo.path, "source changed");
    let decision = format!("{path}/decision");
    let (status, _) = dashboard.post(
        &decision,
        json!({"version": review["version"], "decision": "approve"}),
    );
    assert_eq!(status, 409);
    assert_eq!(dashboard.get(&path)["state"], "pending");
    assert_eq!(
        dashboard
            .post(
                &decision,
                json!({"version": review["version"], "decision": "stop"})
            )
            .0,
        200
    );
    assert!(text(&fixture.status(Some(id)).stdout).contains("stopped"));
}

#[test]
fn switching_profile_locks_dashboard_reads() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let state = dashboard.assign();
    let id = state["runs"][0]["id"].as_str().unwrap();
    fixture.set_profile("experiment");
    for path in ["/api".to_owned(), format!("/api/runs/{id}")] {
        let (status, _) = dashboard.request("GET", &path, None, true, None);
        assert!((400..500).contains(&status), "{path}: {status}");
    }
}

#[test]
fn failed_planning_is_visible_after_restart_and_cannot_be_approved() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "failed");
    let first = Dashboard::start(&fixture);
    let state = first.assign();
    assert!(state["error"].is_string());
    assert!(!state.to_string().contains("private stdout"));
    assert!(!state.to_string().contains(REQUEST));
    drop(first);

    let reopened = Dashboard::start(&fixture);
    let run = &reopened.get("/api")["runs"][0];
    assert_eq!(run["state"], "no_plan");
    assert_eq!(run["id"], state["active"]);
    let path = format!("/api/runs/{}/decision", run["id"].as_str().unwrap());
    let decision = json!({"version": "", "decision": "approve"});
    assert_eq!(reopened.post(&path, decision).0, 409);
    assert_eq!(
        fs::read_to_string(fixture.home.join("calls")).unwrap(),
        "call\n"
    );
}

#[test]
fn github_issue_link_is_canonical_and_persists() {
    let (mut fixture, repo) = registered_checkout();
    planner_with_ticket_tools(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let submission = dashboard.get("/api")["submission"].clone();
    let fetched = dashboard.fetch_issue("https://github.com/acme/demo/issues/62#issuecomment-11");
    assert_eq!(
        fs::read_to_string(fixture.home.join("gh-calls")).unwrap(),
        "api --hostname github.com repos/acme/demo/issues/62\n"
    );
    let body = json!({
        "repository": "github/acme/demo", "submission": submission,
        "issue": fetched["issue"]["url"], "version": fetched["version"]
    });
    assert_eq!(dashboard.post("/api/plan", body).0, 202);
    let state = dashboard.settled();
    let run = &state["runs"][0];
    let id = run["id"].as_str().unwrap();
    let expected =
        json!({"label": "acme/demo#62", "url": "https://github.com/acme/demo/issues/62"});
    assert_eq!(run["issue"], expected);
    assert_eq!(dashboard.get(&format!("/api/runs/{id}"))["issue"], expected);
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(expected["url"].as_str().unwrap()));
    assert!(prompt.contains("Improve the demo widget"));
    assert!(prompt.contains("Acceptance details for the widget."));
    assert!(!prompt.contains("issuecomment-11"));
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(dashboard.post(&format!("{path}/decision"), json!({
        "version": review["version"], "decision": "revise", "feedback": "Expand the plan"
    })).0, 200);
    let requested = dashboard.get(&path);
    let submission = dashboard.get("/api")["submission"].clone();
    set_github_issue(
        &fixture,
        "Fresh revision title",
        "Fresh revision acceptance criteria.",
    );
    assert_eq!(
        dashboard
            .post(
                &format!("{path}/revise"),
                json!({
                    "version": requested["version"], "submission": submission
                })
            )
            .0,
        202
    );
    dashboard.settled();
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains(expected["url"].as_str().unwrap()));
    assert!(prompt.contains("Fresh revision title"));
    assert!(prompt.contains("Fresh revision acceptance criteria."));
    assert!(!prompt.contains("Acceptance details for the widget."));
    assert!(!prompt.contains("issuecomment-11"));
    let revised = dashboard.get(&path);
    assert_eq!(revised["state"], "pending");
    assert_eq!(
        dashboard
            .post(
                &format!("{path}/decision"),
                json!({"version": revised["version"], "decision": "approve"})
            )
            .0,
        200
    );
    let approved = dashboard.get(&path);
    assert_eq!(approved["state"], "approved");
    let calls_before_edit = calls(&fixture);
    assert_eq!(calls_before_edit, "call\ncall\n");
    set_github_issue(
        &fixture,
        "Edited after approval",
        "Changed acceptance criteria after approval.",
    );
    let submission = dashboard.get("/api")["submission"].clone();
    let (status, body) = dashboard.implement(id, &approved["version"], &submission);
    assert_eq!(status, 202, "{body}");
    let state = dashboard.settled();
    assert!(state["error"].is_string(), "{state}");
    assert!(
        state["error"]
            .as_str()
            .unwrap()
            .contains("Ticket requirements changed")
    );
    assert_eq!(
        calls(&fixture),
        calls_before_edit,
        "implementation invoked the agent"
    );
    let id = id.to_owned();
    drop(dashboard);
    let reopened = Dashboard::start(&fixture);
    assert_eq!(reopened.get("/api")["runs"][0]["issue"], expected);
    assert_eq!(reopened.get(&format!("/api/runs/{id}"))["issue"], expected);
}
