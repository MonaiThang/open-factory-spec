use crate::checkout::Target;
use crate::failover::{self, Outcome};
use crate::opencode::Dispatch;
use crate::settings::{Profile, Settings};
use crate::store::Store;
use crate::worktree::Prepared;
use anyhow::{Context, Result, ensure};
use factory::parse_yaml_mapping;
use rusqlite::{Connection, params};
use uuid::Uuid;

impl Store {
    pub fn experiment(
        &self,
        settings: &Settings,
        target: &Target,
        tree: &Prepared,
        prompt: &str,
        key: (Uuid, i64),
        role: &str,
    ) -> Result<Vec<u8>> {
        let policy = parse_yaml_mapping(include_str!("../../profiles/experiment.yaml"))?;
        let route = match role {
            "plan" => "planner",
            "implement" => "implementer",
            "review" => "reviewer",
            _ => anyhow::bail!("Unknown experiment role."),
        };
        let tools = policy["routes"][route]
            .as_sequence()
            .context("Missing experiment route.")?;
        ensure!(
            settings.profile == Profile::Experiment
                && tools.len() == 1
                && tools[0].as_str() == Some("opencode")
                && policy["models"]["source"].as_str() == Some("opencode")
                && policy["models"]["freeOnly"].as_bool() == Some(true)
                && policy["review"].as_str() == Some("fresh-session")
                && policy["retryBy"].as_str() == Some("model"),
            "Experiments require a single free-only OpenCode route and fresh sessions."
        );
        let check = || -> Result<()> {
            let current = Settings::load()?;
            ensure!(
                current.profile == Profile::Experiment
                    && current.state == settings.state
                    && current.free_models()? == settings.free_models()?
                    && current.experiment_executable()? == settings.experiment_executable()?,
                "The experiment selection changed."
            );
            current.verify_target(target)
        };
        let result = try_models(&self.db, key, role, &settings.free_models()?, |model| {
            check()?;
            crate::opencode::dispatch(settings, &tree.path, prompt, model)
                .context("OpenCode could not produce a verified free response. Check the isolated CLI and live pricing.")
        })?;
        check()?;
        Ok(result)
    }
}

// The caller reserves each stage once. Record the candidate before preflight
// so that even an interrupted attempt has a durable, non-replayable record.
fn try_models(
    db: &Connection,
    (run, revision): (Uuid, i64),
    role: &str,
    models: &[String],
    mut send: impl FnMut(&str) -> Result<Dispatch>,
) -> Result<Vec<u8>> {
    let retry = failover::retry_policy()?;
    let id = run.to_string();
    for (position, model) in models.iter().enumerate() {
        db.prepare(
            "INSERT INTO experiment_attempts(run_id,revision,role,position,model)
             VALUES(?,?,?,?,?)",
        )?
        .insert(params![id, revision, role, position, model])
        .context("Cannot reserve this experiment model. Check status before continuing.")?;
        let response = send(model)?;
        let outcome = match response {
            Dispatch::Unavailable => Outcome::Unavailable,
            Dispatch::RateLimited => Outcome::RateLimited,
            Dispatch::Completed(_) => Outcome::Success,
        };
        let saved = db.execute(
            "UPDATE experiment_attempts SET outcome=?
             WHERE run_id=? AND revision=? AND role=? AND position=? AND model=? AND outcome IS NULL",
            params![outcome.name(), id, revision, role, position, model],
        )?;
        ensure!(saved == 1, "Cannot confirm the experiment attempt.");
        if let Dispatch::Completed(bytes) = response {
            return Ok(bytes);
        }
        ensure!(retry.contains(&outcome), "No approved free model retry.");
    }
    anyhow::bail!("No available OpenCode model with verified free pricing remains.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_and_rate_limit_history_survive_an_interruption_without_replay() {
        let path = tempfile::tempdir().unwrap();
        let open = || Connection::open(path.path().join("runs.sqlite3")).unwrap();
        let db = open();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        let id = Uuid::new_v4();
        let models = ["absent", "limited", "next", "unused"].map(|name| format!("opencode/{name}"));
        let send = |model: &str| match model {
            "opencode/absent" => Ok(Dispatch::Unavailable),
            "opencode/limited" => Ok(Dispatch::RateLimited),
            "opencode/next" => anyhow::bail!("interrupted"),
            _ => panic!("An uncertain failure cannot advance to another model"),
        };
        assert!(try_models(&db, (id, 1), "plan", &models, send).is_err());
        drop(db);
        let db = open();
        let result = try_models(&db, (id, 1), "plan", &models[3..], |_| panic!("replayed"));
        assert!(result.is_err());
        let attempts: Vec<(String, Option<String>)> = db
            .prepare("SELECT model, outcome FROM experiment_attempts ORDER BY position")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            attempts,
            vec![
                (models[0].clone(), Some("unavailable".into())),
                (models[1].clone(), Some("rate-limited".into())),
                (models[2].clone(), None),
            ]
        );
        for (revision, role) in [(2, "plan"), (2, "implement"), (2, "review")] {
            let reply = try_models(&db, (id, revision), role, &models, |model| {
                assert_eq!(model, models[0]);
                Ok(Dispatch::Completed(b"accepted".to_vec()))
            })
            .unwrap();
            assert_eq!(reply, b"accepted");
        }
    }
}
