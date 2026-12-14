use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::checkout::{self, Target};
use crate::private;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    Enterprise,
    Experiment,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Enterprise => "enterprise",
            Self::Experiment => "experiment",
        }
    }
}

// Other settings belong to the future CLI adapters.
#[derive(Deserialize)]
struct Preferences {
    profile: Profile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    enterprise: Vec<Registration>,
    experiment: Vec<Registration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registration {
    code_forge: String,
    owner: String,
    name: String,
    path: PathBuf,
}

pub struct Settings {
    pub profile: Profile,
    pub state: PathBuf,
    checkouts: HashMap<PathBuf, String>,
}

fn parse<T: DeserializeOwned>(yaml: &str) -> Result<T> {
    // Validate the entire mapping, including keys unused by this runner.
    let mut document: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml)?;
    ensure!(document.is_mapping(), "Expected a YAML mapping.");
    document.apply_merge()?;
    Ok(serde_yaml_ng::from_value(document)?)
}

impl Settings {
    pub fn load() -> Result<Self> {
        let (config, state) = private::roots()?;
        let Preferences { profile } = parse(&private::read_config(&config, "settings.yaml")?)
            .context("Check settings.yaml and select enterprise or experiment.")?;
        let registry: Registry = parse(&private::read_config(&config, "repositories.yaml")?)
            .context("Provide enterprise and experiment lists in repositories.yaml.")?;

        let mut paths = HashSet::new();
        let mut identities = HashSet::new();
        let mut checkouts = HashMap::new();
        for (group, entries) in [
            (Profile::Enterprise, registry.enterprise),
            (Profile::Experiment, registry.experiment),
        ] {
            for entry in entries {
                let Registration {
                    code_forge,
                    owner,
                    name,
                    path,
                } = entry;
                ensure!(
                    matches!(code_forge.as_str(), "github" | "bitbucket" | "gitlab")
                        && path.is_absolute()
                        && [owner.as_str(), name.as_str()]
                            .iter()
                            .all(|s| !s.is_empty() && s.trim() == *s),
                    "Each registration needs a supported forge, owner, name and absolute path."
                );
                let identity = format!("{code_forge}/{owner}/{name}").to_lowercase();
                // The inactive profile may refer to a checkout on another machine.
                let path = dunce::canonicalize(&path).unwrap_or(path);
                ensure!(
                    paths.insert(path.clone()) && identities.insert(identity.clone()),
                    "Register each repository and path once across profiles."
                );
                if group == profile {
                    checkouts.insert(path, identity);
                }
            }
        }
        Ok(Self {
            profile,
            state,
            checkouts,
        })
    }

    pub fn verify_all(&self) -> Result<usize> {
        for path in self.checkouts.keys() {
            self.target(path)?;
        }
        Ok(self.checkouts.len())
    }

    pub fn target(&self, path: &Path) -> Result<Target> {
        let path =
            dunce::canonicalize(path).context("Missing checkout for the selected profile.")?;
        let identity = self
            .checkouts
            .get(&path)
            .context("Unknown checkout for the selected profile.")?;
        checkout::inspect(&path, identity)
    }

    pub fn verify_target(&self, saved: &Target) -> Result<()> {
        ensure!(
            self.target(Path::new(&saved.path))? == *saved,
            "The checkout, origin or base changed. Start a new run."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_keys_in_unused_settings_are_rejected() {
        let duplicate = "profile: enterprise\nexecutables:\n  codex: first\n  codex: second\n";
        assert!(parse::<Preferences>(duplicate).is_err());
        assert!(parse::<Preferences>("profile: enterprise\nexecutables: {}\n").is_ok());
    }

    #[test]
    fn existing_yaml_merge_keys_resolve_before_validation() {
        let settings = "defaults: &defaults\n  profile: experiment\n<<: *defaults\n";
        assert!(matches!(
            parse::<Preferences>(settings).unwrap().profile,
            Profile::Experiment
        ));
    }
}
