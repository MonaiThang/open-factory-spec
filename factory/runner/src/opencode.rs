//! Signed-out OpenCode dispatch with an isolated home and one verified inference route.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use wait_timeout::ChildExt;

use crate::settings::{Profile, Settings};

const PRICING: &str = "https://opencode.ai/docs/console/models.md";
const CATALOGUE: &str = "https://opencode.ai/inference/v1/models";
const GATEWAY: &str = "https://opencode.ai/inference/openai/v1";
const CATALOGUE_LIMIT: usize = 4 * 1024 * 1024;
const REQUEST_LIMIT: usize = 1024 * 1024;
const RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const INFERENCE_TIMEOUT: Duration = Duration::from_secs(120);
const RUN_TIMEOUT: Duration = Duration::from_secs(600);

pub enum Dispatch {
    Unavailable,
    RateLimited,
    Completed(Vec<u8>),
}

fn table<'a>(page: &'a str, heading: &str, columns: &[&str]) -> Result<Vec<Vec<&'a str>>> {
    let section = page
        .lines()
        .skip_while(|line| line.trim() != heading)
        .skip(1)
        .take_while(|line| !line.starts_with("## "));
    fn cells(line: &str) -> Option<Vec<&str>> {
        let line = line.trim().strip_prefix('|')?.strip_suffix('|')?;
        Some(line.split('|').map(str::trim).collect())
    }
    let mut rows = section.skip_while(|line| cells(line).is_none_or(|row| row != columns));
    rows.next();
    let separator = rows.next().and_then(cells);
    ensure!(
        separator.is_some_and(|row| row.len() == columns.len()
            && row
                .iter()
                .all(|cell| !cell.is_empty() && cell.bytes().all(|b| b == b'-'))),
        "Unrecognised OpenCode pricing page."
    );
    Ok(rows
        .map_while(cells)
        .take_while(|row| row.len() == columns.len())
        .collect())
}

fn free_row(page: &str, id: &str, name: &str) -> Result<bool> {
    let endpoints = table(
        page,
        "## Endpoints",
        &["Model", "Model ID", "Endpoint", "AI SDK Package"],
    )?;
    let matches: Vec<_> = endpoints.iter().filter(|row| row[1] == id).collect();
    let endpoint = format!("`{GATEWAY}/chat/completions`");
    if matches.len() != 1 || matches[0][0] != name || matches[0][2] != endpoint {
        return Ok(false);
    }
    let prices = table(
        page,
        "## Pricing",
        &["Model", "Input", "Output", "Cached Read", "Cached Write"],
    )?;
    let matches: Vec<_> = prices.iter().filter(|row| row[0] == name).collect();
    Ok(matches.len() == 1
        && matches[0][1..3] == ["Free", "Free"]
        && matches[0][3..]
            .iter()
            .all(|cell| matches!(*cell, "Free" | "-"))
        && !prices
            .iter()
            .any(|row| row[0].starts_with(&format!("{name} ("))))
}

// Any new cost field must be understood before it can qualify. The public
// catalogue documents absent cache prices as uncharged.
fn free_cost(cost: &Value) -> bool {
    fn zero(value: &Value) -> bool {
        value.as_i64() == Some(0)
    }

    fn direction(value: &Value) -> bool {
        value.as_object().is_some_and(|fields| {
            zero(&value["price"])
                && fields.iter().all(|(key, value)| match key.as_str() {
                    "price" => zero(value),
                    "cache" => value.as_object().is_some_and(|cache| {
                        cache.iter().all(|(key, value)| {
                            matches!(key.as_str(), "read" | "write") && zero(value)
                        })
                    }),
                    _ => false,
                })
        })
    }

    cost.as_object().is_some_and(|fields| {
        !fields.is_empty()
            && fields.iter().all(|(key, value)| {
                key == "text"
                    && value.as_object().is_some_and(|prices| prices.len() == 2)
                    && direction(&value["input"])
                    && direction(&value["output"])
            })
    })
}

fn eligible<'a>(page: &str, catalogue: &'a Value, id: &str) -> Result<Option<&'a Value>> {
    let models = catalogue["data"]
        .as_array()
        .context("Unrecognised OpenCode public catalogue.")?;
    let mut matches = models
        .iter()
        .filter(|model| model["id"].as_str() == Some(id));
    let Some(model) = matches.next() else {
        return Ok(None);
    };
    let Some(name) = model["name"].as_str() else {
        return Ok(None);
    };
    Ok((matches.next().is_none()
        && model["owned_by"] == "opencode"
        && model["type"] == "chat"
        && model["capabilities"]["tools"]["supported"] == true
        && !matches!(model["status"].as_str(), Some("deprecated" | "disabled"))
        && model["recommended_api"] == "chat-completions"
        && model["api"]["chat-completions"]["base_url"] == GATEWAY
        && model["api"]["chat-completions"]["sdk"]["opencodeai"]
            == "@opencode/ai/providers/openai-compatible"
        && free_cost(&model["cost"])
        && free_row(page, id, name)?)
    .then_some(model))
}

fn curl(dir: &Path) -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command
        .env_clear()
        .env("HOME", dir)
        .current_dir(dir)
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--noproxy",
            "*",
            "--connect-timeout",
            "10",
            "--retry",
            "0",
            "--write-out",
            "\n%{http_code}",
        ])
        .stderr(Stdio::null());
    command
}

fn capture(command: &mut Command, dir: &Path, limit: usize, timeout: Duration) -> Result<Vec<u8>> {
    let mut output = tempfile::tempfile_in(dir)?;
    let mut child = command
        .stdout(output.try_clone()?)
        .spawn()
        .context("Cannot start the OpenCode check.")?;
    match child.wait_timeout(timeout) {
        Ok(Some(status)) if status.success() => read_capture(&mut output, limit),
        Ok(Some(_)) => bail!("The OpenCode check failed."),
        _ => {
            stop(&mut child);
            bail!("The OpenCode check timed out.")
        }
    }
}

fn read_capture(file: &mut File, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "OpenCode output exceeded its limit.");
    Ok(bytes)
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

fn https_response(
    command: &mut Command,
    dir: &Path,
    limit: usize,
    timeout: Duration,
) -> Result<HttpResponse> {
    let mut bytes = capture(
        command.args(["--max-filesize", &limit.to_string()]),
        dir,
        limit + 4,
        timeout,
    )?;
    let status_line = bytes
        .len()
        .checked_sub(4)
        .filter(|offset| bytes[*offset] == b'\n')
        .context("OpenCode did not report an HTTP status.")?;
    let status = std::str::from_utf8(&bytes[status_line + 1..])?.parse()?;
    bytes.truncate(status_line);
    Ok(HttpResponse {
        status,
        body: bytes,
    })
}

fn metadata(dir: &Path) -> Result<(String, Value)> {
    let get = |url: &str| {
        let response = https_response(
            curl(dir).stdin(Stdio::null()).args([
                "--header",
                "Cache-Control: no-cache",
                "--url",
                url,
            ]),
            dir,
            CATALOGUE_LIMIT,
            CHECK_TIMEOUT,
        )?;
        ensure!(
            response.status == 200,
            "OpenCode could not verify current pricing and availability."
        );
        Ok::<_, anyhow::Error>(response.body)
    };
    let pricing =
        String::from_utf8(get(PRICING)?).context("Cannot read the OpenCode pricing table.")?;
    let catalogue = serde_json::from_slice(&get(CATALOGUE)?)
        .context("Cannot read the OpenCode public catalogue.")?;
    Ok((pricing, catalogue))
}

fn isolated_cli(
    program: &Path,
    scratch: &Path,
    checkout: &Path,
    outbound: u16,
    inbound: Option<u16>,
) -> Result<Command> {
    let quoted = |path: &Path| -> Result<String> {
        let path = path
            .to_str()
            .context("OpenCode isolation requires UTF-8 paths.")?;
        ensure!(
            !path.chars().any(char::is_control),
            "An OpenCode path contains control characters."
        );
        Ok(serde_json::to_string(path)?)
    };
    let (binary, home, tree) = (quoted(program)?, quoted(scratch)?, quoted(checkout)?);
    let search = quoted(&scratch.join("cache/opencode/bin/ripgrep"))?;
    let inbound = inbound.map_or_else(String::new, |port| {
        format!(r#"(allow network-bind network-inbound (local ip "localhost:{port}"))"#)
    });
    let policy = format!(
        r#"(version 1)
        (deny default)
        (import "dyld-support.sb")
        (allow sysctl-read)
        (allow process-fork process-info*)
        (allow process-exec (literal {binary}) (literal "/usr/bin/git") (literal "/bin/sh") (subpath {search}))
        (allow file-map-executable (literal {binary}) (literal "/usr/bin/git") (literal "/bin/sh")
          (subpath {search}) (subpath "/System") (subpath "/usr/lib"))
        (allow file-read-metadata)
        (allow file-read* (literal {binary}) (subpath {home}) (subpath {tree})
          (subpath "/System") (subpath "/usr/lib") (subpath "/usr/bin") (subpath "/bin")
          (subpath "/usr/share/zoneinfo") (subpath "/usr/share/icu")
          (literal "/dev/null") (literal "/dev/urandom") (literal "/dev/random"))
        (deny file-read-data (regex #"/\.env(\.|$)" #"/\.git(/|$)"))
        (allow file-write* (subpath {home}) (literal "/dev/null"))
        (allow network-outbound (remote ip "localhost:{outbound}"))
        {inbound}"#
    );
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", &policy])
        .arg(program)
        .current_dir(checkout)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch)
        .env("TMPDIR", scratch)
        .env("XDG_CONFIG_HOME", scratch.join("config"))
        .env("XDG_CACHE_HOME", scratch.join("cache"))
        .env("XDG_STATE_HOME", scratch.join("state"))
        .env("XDG_DATA_HOME", scratch.join("data"))
        .env("OPENCODE_MODELS_PATH", scratch.join("models.json"))
        .env("OPENCODE_DISABLE_MODELS_FETCH", "1")
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_CLAUDE_CODE", "1")
        .env("OPENCODE_DISABLE_FILEWATCHER", "1")
        .env("OPENCODE_DISABLE_FFF", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stderr(Stdio::null());
    Ok(command)
}

struct PrivateServer {
    child: Child,
    port: u16,
    url: String,
    password: String,
}

impl PrivateServer {
    fn start(
        program: &Path,
        scratch: &Path,
        checkout: &Path,
        relay: u16,
        config: &str,
    ) -> Result<Self> {
        let reservation = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = reservation.local_addr()?.port();
        let url = format!("http://127.0.0.1:{port}");
        let password = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut ready = tempfile::NamedTempFile::new_in(scratch)?;
        let mut command = isolated_cli(program, scratch, checkout, relay, Some(port))?;
        command
            .env("OPENCODE_CONFIG_CONTENT", config)
            .env("OPENCODE_PASSWORD", &password)
            .args([
                "serve",
                "--stdio",
                "--hostname",
                "127.0.0.1",
                "--port",
                &port.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(ready.reopen()?);
        drop(reservation);
        let child = command
            .spawn()
            .context("Cannot start a private OpenCode server.")?;
        let mut server = Self {
            child,
            port,
            url,
            password,
        };
        let deadline = Instant::now() + CHECK_TIMEOUT;
        loop {
            ensure!(
                server.child.try_wait()?.is_none(),
                "The private OpenCode server stopped before it was ready."
            );
            let bytes = read_capture(ready.as_file_mut(), 4096)?;
            if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
                let ready: Value = serde_json::from_slice(&bytes[..end])
                    .context("Invalid OpenCode server readiness response.")?;
                ensure!(
                    ready["url"] == server.url,
                    "OpenCode reported an unexpected private server address."
                );
                return Ok(server);
            }
            ensure!(
                Instant::now() < deadline,
                "The private OpenCode server did not start in time."
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn client(
        &self,
        program: &Path,
        scratch: &Path,
        checkout: &Path,
        command: &str,
    ) -> Result<Command> {
        let mut cli = isolated_cli(program, scratch, checkout, self.port, None)?;
        cli.env("OPENCODE_PASSWORD", &self.password)
            .args([command, "--server", &self.url]);
        Ok(cli)
    }
}

impl Drop for PrivateServer {
    fn drop(&mut self) {
        // The private server owns the lease until this pipe closes.
        drop(self.child.stdin.take());
        if !matches!(self.child.wait_timeout(Duration::from_secs(3)), Ok(Some(_))) {
            stop(&mut self.child);
        }
    }
}

fn session_config(model: &str) -> Value {
    let rules = [
        ("provider.use", "*", "deny"),
        ("provider.use", "opencode", "allow"),
        ("integration.connect", "*", "deny"),
        ("integration.use", "*", "deny"),
        ("integration.use", "opencode", "allow"),
        ("mcp.use", "*", "deny"),
        ("plugin.use", "*", "deny"),
        ("skill.use", "*", "deny"),
        ("websearch.use", "*", "deny"),
        ("tool.use", "*", "deny"),
        ("tool.use", "read:*", "allow"),
        ("tool.use", "glob:*", "allow"),
        ("tool.use", "grep:*", "allow"),
    ];
    let policies: Vec<_> = rules.iter().map(|(action, resource, effect)| {
        json!({"action":action,"resource":resource,"effect":effect})
    }).collect();
    json!({
        "model": model,
        "small_model": model,
        // The relay verifies pricing and waits for final usage before returning headers.
        "providers": {"opencode": {"settings": {"headerTimeout": (CHECK_TIMEOUT * 2 + INFERENCE_TIMEOUT + Duration::from_secs(10)).as_millis() as u64}}},
        "update": "disable",
        "share": "disabled",
        "automations": false,
        "snapshots": false,
        "formatter": false,
        "lsp": false,
        "warming": false,
        "compaction": {"auto":false,"background":false},
        "policies": policies,
        "permissions": [
            {"action":"*","resource":"*","effect":"deny"},
            {"action":"read","resource":"*","effect":"allow"},
            {"action":"glob","resource":"*","effect":"allow"},
            {"action":"grep","resource":"*","effect":"allow"}
        ],
        "agents": {
            "build":{"model":model},
            "title":{"disabled":true},
            "summary":{"disabled":true},
            "compaction":{"disabled":true}
        }
    })
}

fn write_catalogue(scratch: &Path, id: &str, model: &Value, local_base: &str) -> Result<()> {
    let mut model = model.clone();
    model["api"] = json!({"chat-completions": model["api"]["chat-completions"].clone()});
    model["api"]["chat-completions"]["base_url"] = json!(local_base);
    // Media and service tier variants are outside the verified text route.
    model["modalities"] = json!({"input":["text"],"output":["text"]});
    if let Some(fields) = model["capabilities"].as_object_mut() {
        fields.remove("service_tier");
    }
    model
        .as_object_mut()
        .context("Invalid OpenCode catalogue model.")?
        .remove("experimental");
    fs::write(
        scratch.join("models.json"),
        serde_json::to_vec(&json!({
            "opencode": {"id":"opencode","name":"OpenCode","env":[],"models":{(id):model}}
        }))?,
    )?;
    Ok(())
}

struct Request {
    headers: Vec<(String, String)>,
    body: Value,
}

fn request(mut reader: impl BufRead, route: &str, model: &str) -> Result<Request> {
    // Do not accept chunking or unbounded header lines.
    let mut headers = (&mut reader).take(16 * 1024);
    let mut line = String::new();
    headers.read_line(&mut line)?;
    ensure!(
        line == format!("POST {route} HTTP/1.1\r\n"),
        "Unrecognised OpenCode request route."
    );
    let mut transfer = Request {
        headers: Vec::new(),
        body: Value::Null,
    };
    let mut length: Option<usize> = None;
    let mut public = false;
    loop {
        line.clear();
        ensure!(
            headers.read_line(&mut line)? > 0 && line.ends_with("\r\n"),
            "Invalid OpenCode HTTP headers."
        );
        if line == "\r\n" {
            break;
        }
        let (name, value) = line
            .trim_end_matches("\r\n")
            .split_once(':')
            .context("Invalid OpenCode HTTP header.")?;
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        ensure!(
            !value.chars().any(char::is_control),
            "Invalid OpenCode HTTP header value."
        );
        match name.as_str() {
            "content-length" if length.is_none() => length = Some(value.parse()?),
            "authorization" if !public && value == "Bearer public" => {
                public = true;
                transfer.headers.push((name, value.to_owned()));
            }
            "content-length"
            | "transfer-encoding"
            | "content-encoding"
            | "cookie"
            | "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "x-org-id" => bail!("Unexpected OpenCode HTTP credentials or framing."),
            // Forward native attribution unchanged. No account or general proxy headers.
            "user-agent"
            | "x-opencode-client"
            | "x-opencode-session"
            | "x-opencode-session-id"
            | "x-session-affinity"
            | "x-session-id" => transfer.headers.push((name, value.to_owned())),
            _ => {}
        }
    }
    let length = length
        .filter(|length| *length <= REQUEST_LIMIT)
        .context("Invalid OpenCode HTTP body length.")?;
    ensure!(
        public,
        "The OpenCode CLI did not use its signed-out public route."
    );
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    transfer.body = serde_json::from_slice(&bytes).context("Invalid OpenCode HTTP body.")?;
    validate_body(&transfer.body, model)?;
    if transfer.body["stream"] == true {
        transfer.body["stream_options"] = json!({"include_usage":true});
    }
    Ok(transfer)
}

fn validate_body(body: &Value, model: &str) -> Result<()> {
    const FIELDS: &[&str] = &[
        "model",
        "messages",
        "stream",
        "stream_options",
        "tools",
        "tool_choice",
        "tool_stream",
        "parallel_tool_calls",
        "prompt_cache_key",
        "store",
        "verbosity",
        "max_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
        "top_k",
        "stop",
        "seed",
        "reasoning_effort",
        "include_reasoning",
        "thinking",
        "chat_template_kwargs",
        "presence_penalty",
        "frequency_penalty",
        "response_format",
    ];
    ensure!(
        body["model"].as_str() == Some(model)
            && body["messages"]
                .as_array()
                .is_some_and(|messages| !messages.is_empty() && messages.iter().all(text_message))
            && body["stream"].as_bool().is_some()
            && (body["stream_options"].is_null()
                || body["stream_options"].as_object().is_some_and(|options| {
                    options.len() == 1 && body["stream_options"]["include_usage"].is_boolean()
                }))
            && (body["store"].is_null() || body["store"] == false)
            && body
                .as_object()
                .is_some_and(|fields| fields.keys().all(|name| FIELDS.contains(&name.as_str())))
            && (body["tools"].is_null()
                || body["tools"]
                    .as_array()
                    .is_some_and(|tools| tools.iter().all(|tool| tool["type"] == "function"))),
        "OpenCode attempted an unverified model or request option."
    );
    Ok(())
}

fn text_message(message: &Value) -> bool {
    let content = &message["content"];
    matches!(
        message["role"].as_str(),
        Some("system" | "developer" | "user" | "assistant" | "tool")
    ) && (content.is_string()
        || content.is_null() && message["role"] == "assistant"
        || content.as_array().is_some_and(|parts| {
            parts
                .iter()
                .all(|part| part["type"] == "text" && part["text"].is_string())
        }))
}

// V2 includes absolute paths in its built-in environment block and search results.
fn hide_local_paths(value: &mut Value, checkout: &str, scratch: &str) {
    match value {
        Value::String(value) => {
            *value = value
                .replace(scratch, "[private temporary directory]")
                .replace(checkout, ".");
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| hide_local_paths(value, checkout, scratch)),
        Value::Object(fields) => fields
            .values_mut()
            .for_each(|value| hide_local_paths(value, checkout, scratch)),
        _ => {}
    }
}

fn forward(dir: &Path, request: &Request) -> Result<HttpResponse> {
    let mut input = tempfile::tempfile_in(dir)?;
    serde_json::to_writer(&mut input, &request.body)?;
    input.rewind()?;
    let mut command = curl(dir);
    command.stdin(input).args([
        "--header",
        "Content-Type: application/json",
        "--header",
        "Expect:",
        "--data-binary",
        "@-",
        "--url",
        &format!("{GATEWAY}/chat/completions"),
    ]);
    for (name, value) in &request.headers {
        command.args(["--header", &format!("{name}: {value}")]);
    }
    https_response(&mut command, dir, RESPONSE_LIMIT, INFERENCE_TIMEOUT)
}

fn validated_response(bytes: &[u8], stream: bool, model: &str) -> Result<()> {
    let validate = |value: &Value| -> Result<bool> {
        ensure!(
            value.is_object()
                && value["error"].is_null()
                && value.get("model").is_none_or(|name| name == model),
            "OpenCode returned an error or substituted the model."
        );
        if value["usage"].is_null() {
            return Ok(false);
        }
        ensure!(
            value["model"] == model
                && value["usage"]["cost"].as_f64() == Some(0.0)
                && value["usage"]["opencode"]["billing_source"] == "free"
                && value
                    .pointer("/usage/opencode/list_cost")
                    .is_none_or(|cost| cost.as_f64() == Some(0.0)),
            "OpenCode did not return a verified free response."
        );
        Ok(true)
    };
    if stream {
        let text = std::str::from_utf8(bytes)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text.split_inclusive(['\r', '\n']).peekable();
        let mut event = String::new();
        let mut complete = false;
        let mut verified = false;
        while let Some(line) = lines.next() {
            if line.ends_with('\r') && lines.peek() == Some(&"\n") {
                lines.next();
            }
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(data) = line
                .strip_prefix("data:")
                .or_else(|| (line == "data").then_some(""))
            {
                event.push_str(data.strip_prefix(' ').unwrap_or(data));
                event.push('\n');
            }
            if !line.is_empty() || event.is_empty() {
                continue;
            }
            ensure!(
                !complete,
                "OpenCode returned data after the end of its stream."
            );
            if event.trim() == "[DONE]" {
                complete = true;
            } else {
                ensure!(!verified, "OpenCode returned data after final usage.");
                verified = validate(&serde_json::from_str(&event)?)?;
            }
            event.clear();
        }
        ensure!(
            complete && event.is_empty(),
            "OpenCode did not complete its response stream."
        );
        ensure!(verified, "OpenCode did not report verified free usage.");
    } else {
        ensure!(
            validate(&serde_json::from_slice(bytes)?)?,
            "OpenCode did not report verified free usage."
        );
    }
    Ok(())
}

enum Attempt<T> {
    Completed(T),
    RateLimited,
}

fn inference_response(
    response: HttpResponse,
    stream: bool,
    id: &str,
    sent: usize,
) -> Result<Attempt<Vec<u8>>> {
    if response.status == 429 && sent == 1 {
        return Ok(Attempt::RateLimited);
    }
    ensure!(
        response.status == 200,
        "OpenCode inference failed. Inspect the attempt before retrying."
    );
    validated_response(&response.body, stream, id)?;
    Ok(Attempt::Completed(response.body))
}

fn checked_inference(
    id: &str,
    stream: bool,
    sent: usize,
    prices: impl FnOnce() -> Result<(String, Value)>,
    check_selection: &dyn Fn() -> Result<()>,
    send: impl FnOnce() -> Result<HttpResponse>,
) -> Result<Attempt<Vec<u8>>> {
    let (pricing, catalogue) = prices()?;
    ensure!(
        eligible(&pricing, &catalogue, id)?.is_some(),
        "The OpenCode model no longer has verified free pricing."
    );
    // Pricing can take long enough for the owner to withdraw the checkout
    // or stop the stage. Check again for every request in a tool session.
    check_selection()?;
    inference_response(send()?, stream, id, sent)
}

fn relay(
    scratch: &Path,
    checkout: &Path,
    stream: &mut TcpStream,
    route: &str,
    id: &str,
    seen: &mut HashSet<[u8; 32]>,
    check_selection: &dyn Fn() -> Result<()>,
) -> Result<Attempt<()>> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut request = request(BufReader::new(&mut *stream), route, id)?;
    hide_local_paths(
        &mut request.body["messages"],
        checkout
            .to_str()
            .context("Invalid OpenCode checkout path.")?,
        scratch
            .to_str()
            .context("Invalid OpenCode temporary path.")?,
    );
    let digest = Sha256::digest(serde_json::to_vec(&request.body["messages"])?).into();
    ensure!(
        seen.insert(digest),
        "OpenCode attempted to retry a model call."
    );
    let streamed = request.body["stream"] == true;
    let Attempt::Completed(body) = checked_inference(
        id,
        streamed,
        seen.len(),
        || metadata(scratch),
        check_selection,
        || forward(scratch, &request),
    )?
    else {
        return Ok(Attempt::RateLimited);
    };
    let kind = if streamed {
        "text/event-stream"
    } else {
        "application/json"
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)?;
    Ok(Attempt::Completed(()))
}

fn run(
    command: &mut Command,
    listener: &TcpListener,
    scratch: &Path,
    checkout: &Path,
    route: &str,
    id: &str,
    check_selection: &dyn Fn() -> Result<()>,
) -> Result<Attempt<Vec<u8>>> {
    let mut output = tempfile::tempfile_in(scratch)?;
    check_selection()?;
    let mut child = command
        .stdout(output.try_clone()?)
        .spawn()
        .context("Cannot start isolated OpenCode.")?;
    let mut seen = HashSet::new();
    let deadline = Instant::now() + RUN_TIMEOUT;
    let result = (|| {
        loop {
            if let Some(status) = child.wait_timeout(Duration::from_millis(25))? {
                ensure!(
                    status.success() && !seen.is_empty(),
                    "Isolated OpenCode did not complete a verified request."
                );
                let text = assistant_text(&read_capture(&mut output, RESPONSE_LIMIT)?)?;
                return Ok(Attempt::Completed(text));
            }
            ensure!(
                Instant::now() < deadline,
                "OpenCode did not finish in time."
            );
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if let Attempt::RateLimited = relay(
                        scratch,
                        checkout,
                        &mut stream,
                        route,
                        id,
                        &mut seen,
                        check_selection,
                    )? {
                        return Ok(Attempt::RateLimited);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
    })();
    if !matches!(&result, Ok(Attempt::Completed(_))) {
        stop(&mut child);
    }
    result
}

fn assistant_text(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut text = String::new();
    let mut message = String::new();
    let mut finished = false;
    for line in std::str::from_utf8(bytes)?.lines() {
        let event: Value = serde_json::from_str(line).context("Invalid OpenCode JSON output.")?;
        let part = &event["part"];
        let id = part["messageID"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("Invalid OpenCode message event.")?;
        match event["type"].as_str() {
            Some("step_start") => {
                message = id.to_owned();
                finished = false;
                text.clear();
            }
            Some("tool_use") => {
                if message == id {
                    finished = false;
                }
            }
            Some("text") => {
                // V2 reconciles missed text events after live step completion.
                if message == id {
                    text.push_str(
                        part["text"]
                            .as_str()
                            .context("Invalid OpenCode text event.")?,
                    );
                }
            }
            Some("step_finish") => {
                ensure!(
                    part["cost"].as_f64() == Some(0.0),
                    "OpenCode did not report zero cost."
                );
                if message == id {
                    finished = part["reason"] == "stop";
                }
            }
            _ => bail!("OpenCode returned an error or unexpected event."),
        }
    }
    ensure!(finished, "OpenCode did not finish its answer.");
    crate::store::display_text(text.as_bytes()).map(String::into_bytes)
}

pub fn dispatch(
    settings: &Settings,
    program: &Path,
    checkout: &Path,
    prompt: &str,
    model: &str,
    check_selection: &dyn Fn() -> Result<()>,
) -> Result<Dispatch> {
    ensure!(
        settings.profile == Profile::Experiment,
        "OpenCode requires the experiment profile."
    );
    ensure!(
        settings.free_models()?.iter().any(|entry| entry == model),
        "Unapproved experiment model."
    );
    let checkout =
        dunce::canonicalize(checkout).context("Cannot resolve the experiment checkout.")?;

    let id = model
        .strip_prefix("opencode/")
        .context("Select an opencode/<model-id> experiment model.")?;
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.')),
        "Select an exact OpenCode model ID."
    );
    let scratch = tempfile::Builder::new()
        .prefix("opencode-")
        .tempdir_in(settings.state.join("experiment"))?;
    let scratch_path =
        dunce::canonicalize(scratch.path()).context("Cannot prepare an isolated OpenCode home.")?;
    let scratch = scratch_path.as_path();
    let (pricing, catalogue) = metadata(scratch)
        .context("Cannot verify current OpenCode pricing or model availability.")?;
    let Some(entry) = eligible(&pricing, &catalogue, id)? else {
        return Ok(Dispatch::Unavailable);
    };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .context("Cannot start the local free inference relay.")?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let prefix = format!("/{}", Uuid::new_v4().simple());
    let base = format!("http://{address}{prefix}");
    let route = format!("{prefix}/chat/completions");
    write_catalogue(scratch, id, entry, &base)?;
    let config = session_config(model).to_string();
    check_selection()?;
    let server = PrivateServer::start(program, scratch, &checkout, address.port(), &config)
        .context(
            "Cannot start the isolated OpenCode server. Check the native CLI and macOS isolation.",
        )?;
    let available = capture(
        server
            .client(program, scratch, &checkout, "models")?
            .stdin(Stdio::null()),
        scratch,
        CATALOGUE_LIMIT,
        CHECK_TIMEOUT,
    )?;
    let listed = std::str::from_utf8(&available)?.lines().collect::<Vec<_>>();
    ensure!(
        listed.is_empty() || listed == [model],
        "OpenCode exposed an unverified model in isolation."
    );
    if listed.is_empty() {
        return Ok(Dispatch::Unavailable);
    }
    let mut input = tempfile::tempfile_in(scratch)?;
    input.write_all(prompt.as_bytes())?;
    input.rewind()?;
    let result = run(
        server
            .client(program, scratch, &checkout, "run")?
            .args([
                "--format",
                "json",
                "--title",
                "Factory experiment",
                "--model",
                model,
            ])
            .stdin(input),
        &listener,
        scratch,
        &checkout,
        &route,
        id,
        check_selection,
    )?;
    Ok(match result {
        Attempt::Completed(text) => Dispatch::Completed(text),
        Attempt::RateLimited => Dispatch::RateLimited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pricing() -> String {
        format!(
            "## Endpoints\n\n| Model | Model ID | Endpoint | AI SDK Package |\n| --- | --- | --- | --- |\n| Synthetic Free | synthetic-free | `{GATEWAY}/chat/completions` | `@ai-sdk/openai-compatible` |\n\n\
            ## Pricing\n\n| Model | Input | Output | Cached Read | Cached Write |\n| --- | --- | --- | --- | --- |\n| Synthetic Free | Free | Free | Free | - |\n"
        )
    }

    fn catalogue() -> Value {
        json!({"data":[{
            "id":"synthetic-free", "name":"Synthetic Free", "owned_by":"opencode", "type":"chat",
            "capabilities":{"tools":{"supported":true}},
            "cost":{"text":{"input":{"price":0,"cache":{"read":0}},"output":{"price":0}}},
            "recommended_api":"chat-completions",
            "api":{"chat-completions":{
                "base_url":GATEWAY, "sdk":{"opencodeai":"@opencode/ai/providers/openai-compatible"}
            }}
        }]})
    }

    #[test]
    fn a_checkout_removed_during_pricing_is_not_sent_to_inference() {
        use std::cell::Cell;

        for request in [1, 2] {
            let registered = Cell::new(true);
            let check = || {
                ensure!(registered.get(), "Checkout no longer registered.");
                Ok(())
            };
            check().unwrap();
            let result = checked_inference(
                "synthetic-free",
                true,
                request,
                || {
                    registered.set(false);
                    Ok((pricing(), catalogue()))
                },
                &check,
                || panic!("Sent an inference request after the checkout was removed"),
            );
            assert!(
                matches!(result, Err(error) if error.to_string().contains("no longer registered"))
            );
        }
    }

    #[test]
    fn free_model_requires_exact_docs_and_catalogue_with_known_zero_charges() {
        let page = pricing();
        let valid = catalogue();
        let allowed = |page: &str, catalogue: &Value| {
            eligible(page, catalogue, "synthetic-free")
                .unwrap()
                .is_some()
        };
        assert!(allowed(&page, &valid));
        assert!(!allowed(
            &page.replace("| Free | - |", "| Free | $1 |"),
            &valid
        ));
        assert!(!allowed(
            &page.replace("| synthetic-free |", "| other-free |"),
            &valid
        ));
        assert!(!allowed(
            &format!("{page}| Synthetic Free (> 100K) | $1 | Free | Free | - |\n"),
            &valid
        ));
        for (field, value) in [
            ("/cost/text/input/price", json!(null)),
            ("/cost/text/input/price", json!("0")),
            ("/cost/text/output/price", json!(1)),
            ("/cost/text/input/cache/read", json!(0.1)),
            ("/cost/text/input/cache", json!({"read":0,"write":1})),
            (
                "/cost",
                json!({"other":{"price":0},"text":{"input":{"price":0},"output":{"price":0}}}),
            ),
            ("/capabilities/tools/supported", json!(false)),
            ("/type", json!("decision")),
        ] {
            let mut changed = valid.clone();
            *changed["data"][0].pointer_mut(field).unwrap() = value;
            assert!(!allowed(&page, &changed), "{field}");
        }
        let duplicate = json!({"data":[valid["data"][0].clone(),valid["data"][0].clone()]});
        assert!(!allowed(&page, &duplicate));
    }

    #[test]
    fn relay_checks_route_public_auth_model_and_billable_request_options() {
        let mock = |route: &str, headers: &str, body: &str| {
            format!(
                "POST {route} HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        let route = "/local/chat/completions";
        let auth = "Authorization: Bearer public\r\n";
        let body = r#"{"model":"synthetic-free","messages":[{"role":"user","content":"Synthetic prompt"}],"stream":true}"#;
        let parse = |raw: String| request(raw.as_bytes(), route, "synthetic-free");
        assert_eq!(
            parse(mock(route, auth, body)).unwrap().body["stream_options"]["include_usage"],
            true
        );
        assert!(parse(mock("/wrong", auth, body)).is_err());
        assert!(parse(mock(route, "Authorization: Bearer secret\r\n", body)).is_err());
        assert!(parse(mock(route, &format!("{auth}Cookie: secret\r\n"), body)).is_err());
        assert!(parse(mock(route, auth, &body.replace("synthetic-free", "paid"))).is_err());
        assert!(
            parse(mock(
                route,
                auth,
                &body.replace(
                    "\"Synthetic prompt\"",
                    r#"[{"type":"image_url","image_url":{"url":"https://example.invalid/image"}}]"#
                )
            ))
            .is_err()
        );
        assert!(
            parse(mock(
                route,
                auth,
                &body.replace(
                    r#""stream":true"#,
                    r#""stream":true,"service_tier":"premium""#
                )
            ))
            .is_err()
        );
        assert!(
            parse(mock(
                route,
                auth,
                &body.replace(
                    r#""stream":true"#,
                    r#""stream":true,"tools":[{"type":"web_search"}]"#
                )
            ))
            .is_err()
        );
    }

    #[test]
    fn relay_uses_relative_checkout_paths_and_hides_the_private_home() {
        let checkout = "/Users/example/project";
        let scratch = "/Users/example/state/opencode-synthetic";
        let mut messages = json!([
            {"role":"system", "content":format!("Working directory: {checkout}\nPrefer {scratch}/opencode")},
            {"role":"tool", "content":[{"type":"text", "text":format!("{checkout}/lib.rs")}]}
        ]);
        hide_local_paths(&mut messages, checkout, scratch);
        assert_eq!(
            messages[0]["content"],
            "Working directory: .\nPrefer [private temporary directory]/opencode"
        );
        assert_eq!(messages[1]["content"][0]["text"], "./lib.rs");
    }

    #[test]
    fn isolated_dispatch_uses_only_the_final_completed_free_answer() {
        let mut events = [
            json!({"type":"step_start","part":{"messageID":"first"}}),
            json!({"type":"text","part":{"messageID":"first","text":"I will look at the file."}}),
            json!({"type":"tool_use","part":{"messageID":"first"}}),
            json!({"type":"step_finish","part":{"messageID":"first","reason":"tool-calls","cost":0}}),
            json!({"type":"step_start","part":{"messageID":"final"}}),
            json!({"type":"step_finish","part":{"messageID":"final","reason":"stop","cost":0}}),
            json!({"type":"text","part":{"messageID":"first","text":"Late intermediate text."}}),
            json!({"type":"text","part":{"messageID":"final","text":"Synthetic answer."}}),
        ];
        let output = |events: &[Value]| {
            events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            assistant_text(output(&events).as_bytes()).unwrap(),
            b"Synthetic answer."
        );
        events[5]["part"]["cost"] = json!(0.005);
        assert!(assistant_text(output(&events).as_bytes()).is_err());
        assert!(assistant_text(output(&events[..5]).as_bytes()).is_err());
    }

    #[test]
    fn streaming_usage_is_validated_at_sse_event_boundaries() {
        let response = concat!(
            "\u{feff}: gateway preamble\n",
            "data: {\"model\":\"synthetic-free\",\"usage\":null}\n\n",
            "data: {\"model\":\"synthetic-free\",\"choices\":[],\n",
            "data: \"usage\":{\"cost\":0,\"opencode\":{\"billing_source\":\"free\"}}}\n\n",
            "data: [DONE]\n\n"
        );
        for line_ending in ["\n", "\r\n", "\r"] {
            let body = response.replace('\n', line_ending);
            assert!(validated_response(body.as_bytes(), true, "synthetic-free").is_ok());
        }
        let unframed = response.replace("\n\ndata: {", "\ndata: {");
        assert!(validated_response(unframed.as_bytes(), true, "synthetic-free").is_err());
        assert!(
            validated_response(response.trim_end().as_bytes(), true, "synthetic-free").is_err()
        );
    }

    #[test]
    fn incomplete_or_substituted_response_cannot_reach_the_cli() {
        let data = "data: {\"model\":\"synthetic-free\",\"usage\":null}\n\n";
        let usage = r#"data: {"model":"synthetic-free","choices":[],"usage":{"cost":0,"opencode":{"billing_source":"free","list_cost":0}}}"#;
        let complete = format!("{data}{usage}\n\ndata: [DONE]\n\n");
        assert!(validated_response(complete.as_bytes(), true, "synthetic-free").is_ok());
        assert!(validated_response(data.as_bytes(), true, "synthetic-free").is_err());
        for invalid in [
            format!("{data}data: [DONE]\n\n"),
            complete.replace(r#""cost":0"#, r#""cost":0.01"#),
            complete.replace(r#""list_cost":0"#, r#""list_cost":0.01"#),
            complete.replace(
                r#""billing_source":"free""#,
                r#""billing_source":"balance""#,
            ),
            complete.replace(usage, &format!("{usage}\n\n{data}")),
        ] {
            assert!(validated_response(invalid.as_bytes(), true, "synthetic-free").is_err());
        }
        assert!(
            validated_response(
                complete.replace("synthetic-free", "paid").as_bytes(),
                true,
                "synthetic-free"
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_a_first_gateway_rate_limit_can_select_another_model() {
        let scratch = tempfile::tempdir().unwrap();
        let http = |output: &str| {
            https_response(
                Command::new("/bin/sh").args(["-c", "printf %s \"$0\"", output]),
                scratch.path(),
                RESPONSE_LIMIT,
                CHECK_TIMEOUT,
            )
        };
        let limited = || http("{\"error\":\"synthetic rate limit\"}\n429").unwrap();
        assert!(matches!(
            inference_response(limited(), true, "synthetic-free", 1).unwrap(),
            Attempt::RateLimited
        ));
        assert!(inference_response(limited(), true, "synthetic-free", 2).is_err());
        for code in [401, 403, 500, 503] {
            assert!(
                inference_response(
                    http(&format!("{{}}\n{code}")).unwrap(),
                    true,
                    "synthetic-free",
                    1
                )
                .is_err()
            );
        }
        assert!(http(r#"{"error":"no HTTP status"}"#).is_err());
    }
}
