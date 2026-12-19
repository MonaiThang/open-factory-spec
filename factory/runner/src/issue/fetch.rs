use std::io::{Read, Seek};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use url::Url;

use super::{FetchError, Issue, Requirements, Tracker};
use crate::settings::Settings;

const MAX_RESPONSE: u64 = 1024 * 1024;

impl Issue {
    pub fn fetch(&self, settings: &Settings) -> Result<Requirements, FetchError> {
        let check = || {
            if !settings.is_current() {
                return Err(FetchError::SettingsChanged);
            }
            self.check_access(settings).map_err(FetchError::Denied)
        };
        check()?;
        let result = self.read_ticket(settings);
        // The tracker can take several seconds. Discard the response if access
        // changed before it could be displayed or used to approve a plan.
        check()?;
        result.map_err(FetchError::Tracker)
    }

    fn read_ticket(&self, settings: &Settings) -> Result<Requirements> {
        let tool = match self.tracker {
            Tracker::GitHub { .. } => "gh",
            Tracker::Jira { .. } => "twg",
        };
        let program = settings
            .executable(tool)?
            .with_context(|| format!("Install and sign in to {tool} before fetching the issue."))?;
        let mut output = tempfile::tempfile_in(&settings.state)
            .context("Cannot prepare private issue output.")?;
        let mut command = Command::new(program);
        crate::checkout::clear_git_environment(&mut command);
        command
            .current_dir(&settings.state)
            .env("PWD", &settings.state)
            .env_remove("OLDPWD")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(output.try_clone().context("Cannot capture issue output.")?);
        match &self.tracker {
            Tracker::GitHub { repository, number } => {
                command.env("GH_PROMPT_DISABLED", "1");
                command.args([
                    "api",
                    "--hostname",
                    "github.com",
                    &format!("repos/{repository}/issues/{number}"),
                ]);
            }
            Tracker::Jira { host } => {
                command.env("TWG_AGENT_DEFAULTS", "1");
                command.args([
                    "jira",
                    "workitem",
                    "get",
                    &self.label,
                    "--site",
                    host,
                    "--fields",
                    "summary,description",
                    "--output",
                    "json",
                    "--output-summary",
                    "none",
                    "--timeout-ms",
                    "15000",
                ]);
            }
        }
        let child = command
            .spawn()
            .with_context(|| format!("Cannot start {tool}."))?;
        crate::worker::finish(child, tool, Duration::from_secs(20))?;
        let mut bytes = Vec::new();
        output
            .rewind()
            .and_then(|()| output.take(MAX_RESPONSE + 1).read_to_end(&mut bytes))
            .context("Cannot read issue output.")?;
        ensure!(
            bytes.len() <= MAX_RESPONSE as usize,
            "Issue response is too large."
        );
        let value: Value = serde_json::from_slice(&bytes).context("Invalid issue response.")?;
        let (title, description) = match self.tracker {
            Tracker::GitHub { .. } => parse_github(self, &value)?,
            Tracker::Jira { .. } => parse_jira(self, &value)?,
        };
        Requirements::new(self.clone(), title, description)
    }
}

fn matches_issue(expected: &Issue, value: &str) -> bool {
    Issue::parse(value)
        .is_some_and(|actual| actual.identity().eq_ignore_ascii_case(&expected.identity()))
}

fn parse_github(issue: &Issue, value: &Value) -> Result<(String, String)> {
    ensure!(
        value.is_object() && value.get("pull_request").is_none(),
        "Expected a GitHub issue, not a pull request."
    );
    ensure!(
        value
            .get("html_url")
            .and_then(Value::as_str)
            .is_some_and(|url| matches_issue(issue, url)),
        "GitHub returned a different issue."
    );
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .context("GitHub issue has no title.")?;
    let description = match value.get("body") {
        Some(Value::Null) => "",
        Some(Value::String(body)) => body,
        _ => bail!("GitHub issue has an invalid body."),
    };
    Ok((title.to_owned(), description.to_owned()))
}

fn jira_field<'a>(data: &'a Value, name: &str) -> Result<&'a Value> {
    let direct = data.get(name);
    let nested = data.get("fields").and_then(|fields| fields.get(name));
    match (direct, nested) {
        (Some(a), Some(b)) if a != b => bail!("Jira returned conflicting issue fields."),
        (Some(a), _) | (_, Some(a)) => Ok(a),
        _ => bail!("Jira issue is missing a requested field."),
    }
}

fn parse_jira(issue: &Issue, value: &Value) -> Result<(String, String)> {
    let data = match value.get("data") {
        Some(item @ Value::Object(_)) => item,
        Some(Value::Array(items)) if items.len() == 1 => &items[0],
        _ => bail!("Expected a single Jira issue."),
    };
    ensure!(
        data.get("key")
            .and_then(Value::as_str)
            .is_some_and(|key| key.eq_ignore_ascii_case(&issue.label))
            && data
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(|url| matches_issue(issue, url)),
        "Jira returned a different issue."
    );
    let title = jira_field(data, "summary")?
        .as_str()
        .context("Jira issue has no summary.")?;
    let description = match jira_field(data, "description")? {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        doc @ Value::Object(_) => render_adf(doc)?,
        _ => bail!("Jira issue has an invalid description."),
    };
    Ok((title.to_owned(), description))
}

fn render_adf(doc: &Value) -> Result<String> {
    ensure!(
        doc.get("type").and_then(Value::as_str) == Some("doc"),
        "Unsupported Jira description."
    );
    let mut result = String::new();
    render_node(doc, &mut result, 0)?;
    Ok(result.trim_end().to_owned())
}

fn render_node(node: &Value, out: &mut String, depth: usize) -> Result<()> {
    ensure!(depth <= 64, "Jira description is too deeply nested.");
    let kind = node
        .get("type")
        .and_then(Value::as_str)
        .context("Invalid Jira description node.")?;
    match kind {
        "text" => {
            let text = node
                .get("text")
                .and_then(Value::as_str)
                .context("Invalid Jira text.")?;
            out.push_str(text);
            if let Some(marks) = node.get("marks") {
                for mark in marks.as_array().context("Invalid Jira text marks.")? {
                    if mark.get("type").and_then(Value::as_str) == Some("link") {
                        let href = mark
                            .pointer("/attrs/href")
                            .and_then(Value::as_str)
                            .context("Invalid Jira link.")?;
                        if href != text
                            && Url::parse(href)
                                .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
                        {
                            out.push_str(" (");
                            out.push_str(href);
                            out.push(')');
                        }
                    }
                }
            }
        }
        "hardBreak" => out.push('\n'),
        "rule" => out.push_str("---\n"),
        "inlineCard" => {
            let href = node
                .pointer("/attrs/url")
                .and_then(Value::as_str)
                .context("Invalid Jira link.")?;
            ensure!(
                Url::parse(href).is_ok_and(|url| matches!(url.scheme(), "http" | "https")),
                "Invalid Jira link."
            );
            out.push_str(href);
        }
        "mention" => out.push_str(
            node.pointer("/attrs/text")
                .and_then(Value::as_str)
                .context("Invalid Jira mention.")?,
        ),
        "emoji" => out.push_str(
            node.pointer("/attrs/text")
                .and_then(Value::as_str)
                .or_else(|| node.pointer("/attrs/shortName").and_then(Value::as_str))
                .context("Invalid Jira emoji.")?,
        ),
        "bulletList" | "orderedList" | "taskList" => {
            let children = node
                .get("content")
                .and_then(Value::as_array)
                .context("Invalid Jira list.")?;
            for (index, child) in children.iter().enumerate() {
                if kind == "orderedList" {
                    out.push_str(&format!("{}. ", index + 1));
                } else if kind == "bulletList" {
                    out.push_str("- ");
                }
                render_node(child, out, depth + 1)?;
            }
        }
        "tableRow" => {
            let cells = node
                .get("content")
                .and_then(Value::as_array)
                .context("Invalid Jira table.")?;
            for (index, cell) in cells.iter().enumerate() {
                let mut text = String::new();
                render_node(cell, &mut text, depth + 1)?;
                if index > 0 {
                    out.push_str(" | ");
                }
                out.push_str(text.trim_end());
            }
            out.push('\n');
        }
        "doc" | "paragraph" | "heading" | "listItem" | "taskItem" | "panel" | "table"
        | "tableHeader" | "tableCell" | "blockquote" | "codeBlock" => {
            if kind == "taskItem" {
                let checked = node.pointer("/attrs/state").and_then(Value::as_str) == Some("DONE");
                out.push_str(if checked { "- [x] " } else { "- [ ] " });
            }
            let children = node
                .get("content")
                .map(|v| v.as_array().context("Invalid Jira description content."))
                .transpose()?;
            if let Some(children) = children {
                for child in children {
                    render_node(child, out, depth + 1)?;
                }
            }
            if matches!(
                kind,
                "paragraph"
                    | "heading"
                    | "codeBlock"
                    | "taskItem"
                    | "tableCell"
                    | "tableHeader"
                    | "tableRow"
            ) && !out.ends_with('\n')
            {
                out.push('\n');
            }
        }
        _ => bail!("Unsupported Jira description content."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn github_rejects_mismatches_and_pull_requests() {
        let issue = Issue::parse("https://github.com/acme/demo/issues/8").unwrap();
        let mut value = json!({"html_url": issue.url, "title": "A title", "body": null});
        assert_eq!(parse_github(&issue, &value).unwrap().1, "");
        value["pull_request"] = json!({});
        assert!(parse_github(&issue, &value).is_err());
        value.as_object_mut().unwrap().remove("pull_request");
        value["html_url"] = json!("https://github.com/acme/demo/issues/9");
        assert!(parse_github(&issue, &value).is_err());
    }

    #[test]
    fn jira_renders_adf_and_checks_identity_and_conflicts() {
        let host = format!("{}.atlassian.net", uuid::Uuid::new_v4());
        let issue = Issue::parse(&format!("https://{host}/browse/DEMO-123")).unwrap();
        let mut value = json!({"data": {"key": "DEMO-123", "url": issue.url, "fields": {"summary": "Title", "description": {"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": "See", "marks": [{"type": "link", "attrs": {"href": "https://example.com/details"}}]}]},
            {"type": "bulletList", "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "First"}]}]}]}
        ]}}}});
        assert_eq!(
            parse_jira(&issue, &value).unwrap().1,
            "See (https://example.com/details)\n- First"
        );
        value["data"]["summary"] = json!("Different");
        assert!(parse_jira(&issue, &value).is_err());
        value["data"]["key"] = json!("KEY-123");
        assert!(parse_jira(&issue, &value).is_err());
    }
    #[test]
    fn jira_preserves_tasks_tables_and_ordered_lists() {
        let doc = json!({"type":"doc", "content":[
            {"type":"orderedList", "content":[{"type":"listItem", "content":[{"type":"paragraph", "content":[{"type":"text", "text":"First"}]}]}]},
            {"type":"taskList", "content":[{"type":"taskItem", "attrs":{"state":"DONE"}, "content":[{"type":"text", "text":"Done"}]}]},
            {"type":"panel", "content":[{"type":"table", "content":[{"type":"tableRow", "content":[
                {"type":"tableCell", "content":[{"type":"paragraph", "content":[{"type":"text", "text":"A"}]}]},
                {"type":"tableCell", "content":[{"type":"paragraph", "content":[{"type":"text", "text":"B"}]}]}
            ]}]}]}, {"type":"rule"}
        ]});
        assert_eq!(
            render_adf(&doc).unwrap(),
            "1. First\n- [x] Done\nA | B\n---"
        );
    }
}
