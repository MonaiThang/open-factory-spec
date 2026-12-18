//! Canonical issue references. Only the URL is persisted, never share parameters.

use serde::Serialize;
use url::Url;

#[derive(Debug, Serialize)]
pub struct Issue {
    pub label: String,
    pub url: String,
}

impl Issue {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.contains(char::is_control) || value.contains('\\') {
            return None;
        }
        let link = Url::parse(value).ok()?;
        if link.scheme() != "https"
            || !link.username().is_empty()
            || link.password().is_some()
            || link.port().is_some()
        {
            return None;
        }
        let host = link.domain()?;
        let path = link.path().trim_end_matches('/');
        if host == "github.com" {
            let segments = path.strip_prefix('/')?.split('/').collect::<Vec<_>>();
            let [owner, repo, "issues", number] = segments.as_slice() else {
                return None;
            };
            if !valid_name(owner, 39, b"-")
                || !valid_name(repo, 100, b"._-")
                || !number.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let number = number.parse::<std::num::NonZeroU64>().ok()?;
            return Some(Self {
                label: format!("{owner}/{repo}#{number}"),
                url: format!("https://github.com/{owner}/{repo}/issues/{number}"),
            });
        }
        match host.split_once('.')? {
            ("jira", "atlassian.com") => {}
            (site, "atlassian.net") if valid_name(site, 63, b"-") => {}
            _ => return None,
        }
        let key = path.strip_prefix("/browse/")?.to_ascii_uppercase();
        crate::research::jira_key(&key).then(|| Self {
            url: format!("https://{host}/browse/{key}"),
            label: key,
        })
    }

    pub fn append_reference(&self, text: &mut String) {
        text.push_str("\n\nLinked issue (reference only, do not open): ");
        text.push_str(&self.url);
    }
}

fn valid_name(name: &str, max: usize, extra: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= max
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_issue_links_drop_share_and_comment_details() {
        for (site, domain) in [("example", "atlassian.net"), ("jira", "atlassian.com")] {
            let base = format!("https://{site}.{domain}/browse");
            let jira = Issue::parse(&format!("{base}/demo-123/?share=abc")).unwrap();
            assert_eq!(jira.url, format!("{base}/DEMO-123"));
            assert_eq!(jira.label, "DEMO-123");
        }
        let github =
            Issue::parse("https://github.com/acme/.github/issues/8#issuecomment-42").unwrap();
        assert_eq!(github.url, "https://github.com/acme/.github/issues/8");
        assert_eq!(github.label, "acme/.github#8");
    }

    #[test]
    fn only_direct_issue_links_are_accepted() {
        let site = uuid::Uuid::new_v4();
        let host = format!("{site}.atlassian.net");
        for url in [
            "http://github.com/acme/demo/issues/3",
            "https://github.com/acme/demo/pull/3",
            "https://github.com/acme/demo/issues/0",
            "https://github.com/acme/demo/issues/3/more",
            "https://github.com/acme/demo/issues/%0a",
            "https://github.com.invalid/acme/demo/issues/3",
            "https://user@github.com/acme/demo/issues/3",
            &format!("https://{host}:8000/browse/DEMO-123"),
            &format!("https://{host}/browse/DEMO-123/edit"),
            &format!("https://{host}/browse/DEMO"),
            &format!("https://{host}.invalid/browse/DEMO-123"),
            &format!("https://extra.{host}/browse/DEMO-123"),
            &format!("https://{site}.atlassian.com/browse/DEMO-123"),
        ] {
            assert!(Issue::parse(url).is_none(), "{url}");
        }
    }
}
