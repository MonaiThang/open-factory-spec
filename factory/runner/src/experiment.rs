use crate::checkout::Target;
use crate::settings::{Profile, Settings};
use crate::store::Store;
use crate::worktree::Prepared;
use anyhow::{Context, Result, ensure};
use factory::parse_yaml_mapping;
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
        check()?;
        // The caller durably reserves this stage before dispatch. An interruption
        // leaves that reservation in place, even if we never receive a model ID.
        let result = crate::opencode::dispatch(settings, &tree.path, prompt)
            .context("OpenCode could not produce a verified free response. Check the isolated CLI and live pricing.")?;
        check()?;
        ensure!(
            settings.free_models()?.contains(&result.model),
            "Unexpected response model."
        );
        self.db
            .prepare("INSERT INTO experiment_models(run_id,revision,role,model) VALUES(?,?,?,?)")?
            .insert(rusqlite::params![
                key.0.to_string(),
                key.1,
                role,
                result.model
            ])
            .context("Cannot save the experiment model.")?;
        Ok(result.text)
    }
}
