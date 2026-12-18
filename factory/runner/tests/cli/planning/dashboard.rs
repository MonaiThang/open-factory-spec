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
        let submission = self.get("/api")["submission"].clone();
        let body = json!({
            "repository": "github/acme/demo", "request": REQUEST, "submission": submission
        });
        assert_eq!(self.post("/api/plan", body).0, 202);
        self.settled()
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
fn dashboard_plans_and_reviews_a_registered_checkout() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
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
    let plan_request = json!({
        "repository": "github/acme/demo", "request": REQUEST, "submission": submission,
        "issue": format!("{ticket}?foo=abc")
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
    assert!(text(&fixture.status(Some(id)).stdout).contains("approved"));
    let prompt = fs::read_to_string(fixture.home.join("prompt")).unwrap();
    assert!(prompt.contains("Include accessibility"));
    assert!(prompt.contains(issue["url"].as_str().unwrap()));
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
    planner(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let initial = dashboard.get("/api");
    let body = json!({
        "repository": "github/acme/demo", "request": REQUEST, "submission": initial["submission"]
    });
    let origin = format!("http://{}", dashboard.address);
    let mut unknown = body.clone();
    unknown["repository"] = json!("github/acme/unknown");
    let mut empty = body.clone();
    empty["request"] = json!("  ");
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
            Some(body),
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
        let submission = initial["submission"].clone();
        let invalid = json!({"repository": "github/acme/demo", "request": REQUEST, "submission": submission, "issue": issue});
        assert_eq!(dashboard.post("/api/plan", invalid).0, 400, "{issue}");
    }
    assert!(dashboard.get("/api")["runs"].as_array().unwrap().is_empty());
    assert!(!fixture.home.join("calls").exists());
}

#[test]
fn changed_source_blocks_approval_but_allows_stopping() {
    let (mut fixture, repo) = registered_checkout();
    planner(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let state = dashboard.assign();
    let id = state["runs"][0]["id"].as_str().unwrap();
    assert_eq!(state["runs"][0].get("issue"), Some(&Value::Null));
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(review.get("issue"), Some(&Value::Null));
    fixture.commit(&repo.path, "source changed");
    let decision = format!("{path}/decision");
    let (status, _) = dashboard.post(
        &decision,
        json!({"version": review["version"], "decision": "approve"}),
    );
    assert!((400..500).contains(&status));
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
    planner(&mut fixture, &repo, "success");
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
    planner(&mut fixture, &repo, "failed");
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
    planner(&mut fixture, &repo, "success");
    let dashboard = Dashboard::start(&fixture);
    let submission = dashboard.get("/api")["submission"].clone();
    let body = json!({
        "repository": "github/acme/demo", "request": REQUEST, "submission": submission,
        "issue": "https://github.com/acme/demo/issues/62#issuecomment-11"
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
    assert!(!prompt.contains("issuecomment-11"));
    let path = format!("/api/runs/{id}");
    let review = dashboard.get(&path);
    assert_eq!(dashboard.post(&format!("{path}/decision"), json!({
        "version": review["version"], "decision": "revise", "feedback": "Expand the plan"
    })).0, 200);
    let requested = dashboard.get(&path);
    let submission = dashboard.get("/api")["submission"].clone();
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
    assert!(!prompt.contains("issuecomment-11"));
    let id = id.to_owned();
    drop(dashboard);
    let reopened = Dashboard::start(&fixture);
    assert_eq!(reopened.get("/api")["runs"][0]["issue"], expected);
    assert_eq!(reopened.get(&format!("/api/runs/{id}"))["issue"], expected);
}
