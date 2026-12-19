//! A private browser session for planning and implementing approved workflows.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::issue::{FetchError, Issue, Requirements};
use crate::settings::{Profile, Settings};
use crate::store::{self, Decision, Plan, Store};
use crate::{decide_plan, live, planning, worktree};

type Session = Arc<Dashboard>;

struct Dashboard {
    settings: Settings,
    host: String,
    origin: String,
    authorisation: String,
    job: Mutex<Job>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Activity {
    Planning,
    Implementing,
}

// The request and plan never live in the job tracker. A submission is single
// use across tabs, including if the connection drops before the 202 arrives.
#[derive(Clone)]
struct Job {
    submission: String,
    activity: Option<Activity>,
    id: Option<String>,
    error: Option<String>,
}

impl Job {
    fn new() -> Self {
        Self {
            submission: Uuid::new_v4().to_string(),
            activity: None,
            id: None,
            error: None,
        }
    }
}

pub fn serve(settings: Settings) -> Result<()> {
    Store::open(&settings, false)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .context("Cannot listen on the local dashboard port.")?;
            let host = listener.local_addr()?.to_string();
            let origin = format!("http://{host}");
            let token = Uuid::new_v4();
            let session = Arc::new(Dashboard {
                settings,
                host,
                origin: origin.clone(),
                authorisation: format!("Bearer {token}"),
                job: Mutex::new(Job::new()),
            });
            let app = Router::new()
                .route(
                    "/",
                    get(async || Html(include_str!("dashboard/index.html"))),
                )
                .route(
                    "/app.js",
                    get(async || {
                        (
                            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                            include_str!("dashboard/app.js"),
                        )
                    }),
                )
                .route(
                    "/app.css",
                    get(async || {
                        (
                            [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                            include_str!("dashboard/app.css"),
                        )
                    }),
                )
                .route("/api", get(index))
                .route("/api/issue", post(fetch_issue))
                .route("/api/plan", post(plan))
                .route("/api/runs/{id}", get(detail))
                .route("/api/runs/{id}/decision", post(decision))
                .route("/api/runs/{id}/revise", post(revise))
                .route("/api/runs/{id}/implement", post(implement))
                .layer(DefaultBodyLimit::max(256 * 1024))
                .layer(middleware::from_fn_with_state(session.clone(), protect))
                .with_state(session);
            // The fragment never travels in a URL to the HTTP server.
            writeln!(io::stdout().lock(), "{origin}/#{token}")?;
            eprintln!(
                "Open this private link in your browser. Press Ctrl+C to stop the dashboard."
            );
            axum::serve(listener, app)
                .await
                .context("The dashboard stopped unexpectedly.")
        })
}

async fn protect(State(session): State<Session>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let matches = |name, value: &str| headers.get(name).is_some_and(|h| h == value);
    if !matches(header::HOST, &session.host)
        || ((request.method() == Method::POST || headers.contains_key(header::ORIGIN))
            && !matches(header::ORIGIN, &session.origin))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if request.uri().path().starts_with("/api")
        && !matches(header::AUTHORIZATION, &session.authorisation)
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"
    ));
    response
}

struct Problem(StatusCode, &'static str);

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

type Api<T> = Result<T, Problem>;
const SETTINGS_CHANGED: Problem = Problem(
    StatusCode::PRECONDITION_FAILED,
    "Factory settings changed. Restart the dashboard.",
);
const STALE: Problem = Problem(
    StatusCode::CONFLICT,
    "This plan has changed. Reopen it before deciding.",
);
const STORAGE: Problem = Problem(
    StatusCode::INTERNAL_SERVER_ERROR,
    "Cannot read the private run history. Check factory status.",
);

// SQLite, Git and the CLI are blocking. Never wait for them on the HTTP loop.
async fn with_store<T: Send + 'static>(
    session: Session,
    action: impl FnOnce(Session, Store) -> Api<T> + Send + 'static,
) -> Api<T> {
    tokio::task::spawn_blocking(move || {
        if !session.settings.is_current() {
            return Err(SETTINGS_CHANGED);
        }
        let store = Store::open(&session.settings, false).map_err(|_| STORAGE)?;
        action(session, store)
    })
    .await
    .map_err(|_| STORAGE)?
}

async fn index(State(session): State<Session>) -> Api<Json<Value>> {
    with_store(session, |session, store| {
        let job = session.job.lock().map_err(|_| STORAGE)?.clone();
        let runs = store.plan_runs().map_err(|_| STORAGE)?;
        Ok(Json(json!({
            "profile": session.settings.profile.name(),
            "repositories": session.settings.repositories(),
            "runs": runs,
            "busy": job.activity.is_some(),
            "activity": job.activity,
            "submission": job.submission,
            "active": job.id,
            "error": job.error
        })))
    })
    .await
}

fn dispatch(
    session: Session,
    submission: String,
    activity: Activity,
    id: Option<Uuid>,
    work: impl FnOnce(&Dashboard) -> Result<String> + Send + 'static,
) -> Api<(StatusCode, Json<Value>)> {
    {
        let mut job = session.job.lock().map_err(|_| STORAGE)?;
        if job.activity.is_some() || job.submission != submission {
            return Err(Problem(
                StatusCode::CONFLICT,
                "A request was already submitted. Check the plan history.",
            ));
        }
        *job = Job {
            activity: Some(activity),
            id: id.map(|i| i.to_string()),
            ..Job::new()
        };
    }
    tokio::task::spawn_blocking(move || {
        let result = work(&session);
        let mut job = session.job.lock().expect("job tracker");
        job.activity = None;
        // Only present the outer runner diagnostic, never underlying tool output.
        job.error = result.err().map(|error| error.to_string());
    });
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    repository: String,
    issue: String,
    version: String,
    submission: String,
}

fn parse_issue(profile: Profile, value: &str) -> Api<Issue> {
    let message = match profile {
        Profile::Enterprise => {
            "Paste a direct HTTPS link to a Jira Cloud ticket or a GitHub issue."
        }
        Profile::Experiment => {
            "Paste a direct HTTPS link to a GitHub issue in a registered personal repository."
        }
    };
    Issue::parse(value).ok_or(Problem(StatusCode::BAD_REQUEST, message))
}

fn fetch(settings: &Settings, issue: &Issue) -> Api<Requirements> {
    let message = if issue.is_github() {
        "Cannot read this GitHub issue. Check the URL, access and gh sign-in."
    } else {
        "Cannot read this Jira ticket. Check the URL, access and twg sign-in."
    };
    issue.fetch(settings).map_err(|error| match error {
        FetchError::Denied(reason) => Problem(StatusCode::BAD_REQUEST, reason),
        FetchError::SettingsChanged => SETTINGS_CHANGED,
        FetchError::Tracker(_) => Problem(StatusCode::BAD_GATEWAY, message),
    })
}

async fn fetch_issue(
    State(session): State<Session>,
    Json(value): Json<String>,
) -> Api<Json<Requirements>> {
    let issue = parse_issue(session.settings.profile, &value)?;
    with_store(session, move |session, _| {
        fetch(&session.settings, &issue).map(Json)
    })
    .await
}

async fn plan(
    State(session): State<Session>,
    Json(input): Json<Assignment>,
) -> Api<(StatusCode, Json<Value>)> {
    let issue = parse_issue(session.settings.profile, &input.issue)?;
    with_store(session, move |session, _| {
        let checkout = session
            .settings
            .registered_path(&input.repository)
            .map_err(|_| Problem(StatusCode::BAD_REQUEST, "Select a registered repository."))?
            .to_owned();
        // Trust the tracker, never a browser-supplied copy of its contents.
        let requirements = fetch(&session.settings, &issue)?;
        if requirements.version != input.version {
            return Err(Problem(
                StatusCode::CONFLICT,
                "Ticket requirements changed. Refresh the ticket and review it before drafting.",
            ));
        }
        dispatch(
            session,
            input.submission,
            Activity::Planning,
            None,
            move |dashboard| {
                planning::request_plan(&dashboard.settings, &checkout, &requirements, |id| {
                    dashboard.job.lock().expect("job tracker").id = Some(id.to_string());
                })
            },
        )
    })
    .await
}

// Bind browser actions to the exact snapshot displayed, including the target
// and prior feedback. The store performs a second check at the write itself.
fn review(store: &Store, id: &str) -> Api<(Plan, Value)> {
    let id = Uuid::parse_str(id).map_err(|_| STALE)?;
    let plan = store.latest(id).map_err(|_| STALE)?;
    let approved = plan.workflow && plan.state == "approved";
    let implementation = if approved {
        store.implementation(&plan).map_err(|_| STORAGE)?
    } else {
        None
    };
    let mut view = json!({
        "id": id.to_string(), "repository": plan.target.repository,
        "issue": store.issue(id).map_err(|_| STORAGE)?,
        "ticketVersion": store.ticket_version(&plan).map_err(|_| STORAGE)?,
        "checkout": plan.target.path, "base": plan.target.base,
        "revision": plan.revision, "workflow": plan.workflow, "state": plan.state,
        "canRevise": store.can_request_revision(&plan).map_err(|_| STORAGE)?,
        "canImplement": approved && implementation.is_none() && plan.verify_saved_approval().is_ok(),
        "implementation": implementation,
        "text": plan.text().map_err(|_| STORAGE)?, "digest": plan.digest(),
        "feedback": plan.feedback, "decided": plan.decided_at, "stopped": plan.stopped_at
    });
    view["version"] = Value::String(store::digest(view.to_string().as_bytes()));
    Ok((plan, view))
}

async fn detail(State(session): State<Session>, Path(id): Path<String>) -> Api<Json<Value>> {
    with_store(session, move |_, store| Ok(Json(review(&store, &id)?.1))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    version: String,
    decision: String,
    feedback: Option<String>,
}

async fn decision(
    State(session): State<Session>,
    Path(id): Path<String>,
    Json(input): Json<Answer>,
) -> Api<Json<Value>> {
    with_store(session, move |session, mut store| {
        let (plan, view) = review(&store, &id)?;
        if view["version"] != input.version {
            return Err(STALE);
        }
        let decision = match (input.decision.as_str(), input.feedback) {
            ("approve", None) => Decision::Approve,
            ("stop", None) => Decision::Stop,
            ("revise", Some(text)) => {
                let feedback = store::display_text(text.trim().as_bytes()).map_err(|_| {
                    Problem(
                        StatusCode::BAD_REQUEST,
                        "Enter feedback of up to 64 KiB without control or invisible characters.",
                    )
                })?;
                Decision::Revise(feedback)
            }
            _ => return Err(Problem(StatusCode::BAD_REQUEST, "Invalid plan decision.")),
        };
        if plan.state == "revision_requested" && matches!(decision, Decision::Stop) {
            store.stop_revision_request(&plan).map_err(|_| STALE)?;
        } else if plan.state == "pending" {
            decide_plan(&session.settings, &store, &plan, decision).map_err(|_| {
                if !session.settings.is_current() {
                    return SETTINGS_CHANGED;
                }
                Problem(
                    StatusCode::CONFLICT,
                    "Cannot record this decision. Check the ticket, base commit and checkout. If the ticket changed, request a revised plan.",
                )
            })?;
        } else {
            return Err(STALE);
        }
        Ok(Json(json!({})))
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanAction {
    version: String,
    submission: String,
}

async fn revise(
    State(session): State<Session>,
    Path(id): Path<String>,
    Json(input): Json<PlanAction>,
) -> Api<(StatusCode, Json<Value>)> {
    with_store(session, move |session, mut store| {
        let (plan, view) = review(&store, &id)?;
        if view["version"] != input.version || view["canRevise"] != true {
            return Err(STALE);
        }
        dispatch(
            session,
            input.submission,
            Activity::Planning,
            Some(plan.id),
            move |dashboard| planning::revise(&dashboard.settings, &mut store, &plan),
        )
    })
    .await
}

async fn implement(
    State(session): State<Session>,
    Path(id): Path<String>,
    Json(input): Json<PlanAction>,
) -> Api<(StatusCode, Json<Value>)> {
    with_store(session, move |session, mut store| {
        let (plan, view) = review(&store, &id)?;
        if view["version"] != input.version || view["canImplement"] != true {
            return Err(STALE);
        }
        dispatch(
            session,
            input.submission,
            Activity::Implementing,
            Some(plan.id),
            move |dashboard| {
                worktree::prepare(&dashboard.settings, &mut store, &plan)?;
                live::implement(&dashboard.settings, &mut store, &plan)
            },
        )
    })
    .await
}
