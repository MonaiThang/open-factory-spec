use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use unicode_general_category::{GeneralCategory, get_general_category};
use uuid::Uuid;

use crate::checkout::Target;
use crate::private;
use crate::settings::{Profile, Settings};

const MAX_BYTES: u64 = 64 * 1024;

pub enum Decision {
    Approve,
    Revise(String),
    Stop,
}

pub struct Plan {
    pub id: Uuid,
    pub revision: i64,
    pub target: Target,
    pub state: String,
    pub decided_at: Option<String>,
    pub feedback: Option<String>,
    bytes: Vec<u8>,
    digest: String,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// Keep the BOM and line endings in the saved bytes and their digest.
fn display_text(bytes: &[u8]) -> Result<String> {
    use GeneralCategory::*;
    ensure!(
        bytes.len() <= MAX_BYTES as usize,
        "Plans must be at most 64 KiB."
    );
    let text = std::str::from_utf8(bytes).context("Plans must be UTF-8.")?;
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    ensure!(!text.trim().is_empty(), "Provide a non-empty plan.");
    ensure!(
        text.chars().all(|c| matches!(c, ' ' | '\t' | '\n')
            || !matches!(
                get_general_category(c),
                Control
                    | Format
                    | Surrogate
                    | PrivateUse
                    | Unassigned
                    | LineSeparator
                    | ParagraphSeparator
                    | SpaceSeparator
            )),
        "Remove control or invisible characters from the plan."
    );
    Ok(text)
}

impl Plan {
    pub fn text(&self) -> Result<String> {
        ensure!(
            digest(&self.bytes) == self.digest,
            "The stored plan failed its integrity check."
        );
        display_text(&self.bytes)
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }
}

pub struct Store {
    db: Connection,
    profile: Profile,
}

impl Store {
    pub fn open(settings: &Settings, initialise: bool) -> Result<Self> {
        let profile = settings.profile;
        let file = private::prepare_database(&settings.state, profile.name(), initialise)?;
        let db = Connection::open_with_flags(
            file,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .context("Cannot open the private database.")?;
        if initialise {
            db.execute_batch(include_str!("schema.sql"))
                .context("Cannot initialise plan storage.")?;
        }
        Ok(Self { db, profile })
    }

    pub fn submit(&self, id: Uuid, revision: i64, target: &Target, path: &Path) -> Result<String> {
        let mut bytes = Vec::new();
        private::open_plan(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .context("Cannot read plan file.")?;
        display_text(&bytes)?;
        self.db
            .execute(
                "INSERT INTO plans
             (run_id, revision, profile, checkout, repository, base, plan, digest)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    id.to_string(),
                    revision,
                    self.profile.name(),
                    target.path,
                    target.repository,
                    target.base,
                    bytes,
                    digest(&bytes)
                ],
            )
            .context("Cannot save this revision. Check the current run status.")?;
        Ok(self.summary(id, revision, "pending"))
    }

    pub fn latest(&self, id: Uuid) -> Result<Plan> {
        self.db.query_row(
            "SELECT revision, checkout, repository, base, plan, digest, state, decided_at, feedback
             FROM plans WHERE profile=? AND run_id=? ORDER BY revision DESC LIMIT 1",
            params![self.profile.name(), id.to_string()],
            |row| Ok(Plan {
                id,
                revision: row.get(0)?,
                target: Target { path: row.get(1)?, repository: row.get(2)?, base: row.get(3)? },
                bytes: row.get(4)?,
                digest: row.get(5)?,
                state: row.get(6)?,
                decided_at: row.get(7)?,
                feedback: row.get(8)?,
            }),
        ).optional().context("Cannot read the private database.")?
            .context("Unknown run in this profile.")
    }

    pub fn decide(&self, plan: &Plan, decision: Decision) -> Result<String> {
        let (state, feedback) = match decision {
            Decision::Approve => ("approved", None),
            Decision::Revise(message) => ("revision_requested", Some(message)),
            Decision::Stop => ("stopped", None),
        };
        // Compare and record in one statement. No database lock spans the terminal prompt.
        let changed = self
            .db
            .execute(
                "UPDATE plans SET state=?, feedback=?, decided_at=CURRENT_TIMESTAMP
             WHERE run_id=? AND revision=? AND profile=? AND state='pending'
               AND plan=? AND digest=? AND checkout=? AND repository=? AND base=?",
                params![
                    state,
                    feedback,
                    plan.id.to_string(),
                    plan.revision,
                    self.profile.name(),
                    plan.bytes,
                    plan.digest,
                    plan.target.path,
                    plan.target.repository,
                    plan.target.base
                ],
            )
            .context("Cannot record the decision. Check status.")?;
        ensure!(changed == 1, "This review is stale. Check status.");
        Ok(self.summary(plan.id, plan.revision, state))
    }

    pub fn summary(&self, id: Uuid, revision: i64, state: &str) -> String {
        format!(
            "{id}  {}  revision {revision}  {state}",
            self.profile.name()
        )
    }

    pub fn status(&self, id: Option<Uuid>) -> Result<Vec<String>> {
        // Finish the read transaction before a slow terminal or pipe can block a writer.
        let summaries = self
            .db
            .prepare(
                "SELECT run_id, revision, state FROM plans p
                 WHERE profile=?1 AND (?2 IS NULL OR run_id=?2)
                   AND revision=(SELECT MAX(revision) FROM plans WHERE run_id=p.run_id AND profile=?1)
                 ORDER BY rowid DESC",
            )
            .context("Cannot query run status.")?
            .query_map(
                params![self.profile.name(), id.map(|v| v.to_string())],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .context("Cannot read run status.")?
            .map(|row| {
                let (raw, revision, state) = row.context("Invalid stored run.")?;
                let id = Uuid::parse_str(&raw).context("Invalid stored run ID.")?;
                Ok(self.summary(id, revision, &state))
            })
            .collect::<Result<Vec<_>>>()?;

        if summaries.is_empty() {
            ensure!(id.is_none(), "Unknown run in this profile.");
            return Ok(vec![format!("No runs in {}.", self.profile.name())]);
        }
        Ok(summaries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_accepts_a_single_leading_utf8_bom() {
        assert_eq!(
            display_text("\u{feff}Review café\r\n\tdone".as_bytes()).unwrap(),
            "Review café\n\tdone"
        );
        for invalid in [
            "\u{feff}",
            "\u{feff} \r\n",
            "\u{feff}\u{feff}plan",
            "plan\u{feff}text",
            "plan\n\u{feff}text",
        ] {
            assert!(display_text(invalid.as_bytes()).is_err(), "{invalid:?}");
        }

        let mut bytes = "\u{feff}".as_bytes().to_vec();
        bytes.resize(MAX_BYTES as usize, b'a');
        assert!(display_text(&bytes).is_ok());
        bytes.push(b'a');
        assert!(display_text(&bytes).is_err());
    }

    #[test]
    fn validation_preserves_utf8_and_limits_untrusted_terminal_text() {
        assert_eq!(
            display_text("Review café\r\n\tdone".as_bytes()).unwrap(),
            "Review café\n\tdone"
        );
        assert!(display_text(&vec![b'a'; 65536]).is_ok());
        for value in ["\t\n", "a\rb", "a\u{202e}b", "a\x1b[2J", "a\u{200b}"] {
            assert!(display_text(value.as_bytes()).is_err());
        }
    }
}
