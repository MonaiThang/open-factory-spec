use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_yaml_ng::Value;

use crate::checkout::{self, Target};
use crate::private;

const DUPLICATE_REGISTRATION: &str = "Register each repository and path once across profiles.";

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

// apply_merge visits parents first. Resolve each source before merging it so
// an inherited profile in the first source takes precedence over later ones.
fn resolve_merges(value: &mut Value) -> Result<()> {
    match value {
        Value::Mapping(mapping) => {
            for child in mapping.values_mut() {
                resolve_merges(child)?;
            }
            if mapping.contains_key("<<") {
                value.apply_merge()?;
            }
        }
        Value::Sequence(items) => {
            for item in items {
                resolve_merges(item)?;
            }
        }
        Value::Tagged(tag) => resolve_merges(&mut tag.value)?,
        _ => {}
    }
    Ok(())
}

fn parse_mapping(yaml: &str) -> Result<Value> {
    // Validate the entire mapping, including keys unused by this runner.
    let mut document: Value = serde_yaml_ng::from_str(yaml)?;
    ensure!(document.is_mapping(), "Expected a YAML mapping.");
    resolve_merges(&mut document)?;
    Ok(document)
}

fn parse_preferences(yaml: &str) -> Result<Preferences> {
    Ok(serde_yaml_ng::from_value(parse_mapping(yaml)?)?)
}

fn parse_registry(yaml: &str) -> Result<Registry> {
    let document = parse_mapping(yaml)?;
    // serde_yaml_ng would otherwise deserialise a YAML null as an empty Vec.
    ensure!(
        document["enterprise"].is_sequence() && document["experiment"].is_sequence(),
        "Expected two repository lists."
    );
    Ok(serde_yaml_ng::from_value(document)?)
}

// A migrated registry can retain Unix, Windows drive or UNC paths. Never
// resolve a foreign path relative to the runner's working directory.
fn is_absolute_on_supported_system(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    if let [drive, b':', b'/' | b'\\', ..] = path.as_bytes() {
        return drive.is_ascii_alphabetic();
    }
    let Some(unc) = path.strip_prefix(r"\\") else {
        return false;
    };
    let mut parts = unc.split(['\\', '/']);
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    !server.is_empty() && !share.is_empty()
}

// Compare Windows paths without opening them. Mapping one UTF-16 code unit
// at a time prevents full Unicode expansions such as ß to SS.
fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if path.is_absolute() {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Wdk::System::SystemServices::RtlUpcaseUnicodeChar;

        let key: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            // SAFETY: The function accepts any single UTF-16 code unit by value.
            .map(|unit| unsafe { RtlUpcaseUnicodeChar(unit) })
            .collect();
        return PathBuf::from(OsString::from_wide(&key));
    }
    path.to_owned()
}

// Python saved ordinary UNC paths. Rust returns the verbatim UNC prefix.
// Resolving both paths would also accept a moved checkout behind a symlink.
fn matches_legacy_unc(current: &Target, saved: &Target) -> bool {
    let Some(unc) = current.path.strip_prefix(r"\\?\UNC\") else {
        return false;
    };
    saved.path.strip_prefix(r"\\") == Some(unc)
        && current.repository == saved.repository
        && current.base == saved.base
}

impl Settings {
    pub fn load() -> Result<Self> {
        let (config, state) = private::roots()?;
        let Preferences { profile } =
            parse_preferences(&private::read_config(&config, "settings.yaml")?)
                .context("Check settings.yaml and select enterprise or experiment.")?;
        let registry = parse_registry(&private::read_config(&config, "repositories.yaml")?)
            .context("Provide enterprise and experiment lists in repositories.yaml. Use [] for an unused profile.")?;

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
                        && [owner.as_str(), name.as_str()]
                            .iter()
                            .all(|s| !s.is_empty() && s.trim() == *s),
                    "Each registration needs a supported forge, owner and name."
                );
                if !path.is_absolute() {
                    ensure!(
                        group != profile,
                        "Use an absolute path for this machine in the selected profile."
                    );
                    ensure!(
                        path.to_str().is_some_and(is_absolute_on_supported_system),
                        "Each registration needs an absolute path."
                    );
                }
                let identity = format!("{code_forge}/{owner}/{name}").to_lowercase();
                let registered = path_key(&path);
                ensure!(
                    paths.insert(registered.clone()) && identities.insert(identity.clone()),
                    DUPLICATE_REGISTRATION
                );
                // Resolving an inactive path can contact a disconnected network share.
                if group != profile {
                    continue;
                }
                let root = dunce::canonicalize(&path).unwrap_or(path);
                let resolved = path_key(&root);
                ensure!(
                    registered == resolved || paths.insert(resolved),
                    DUPLICATE_REGISTRATION
                );
                checkouts.insert(root, identity);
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
        let current = self.target(Path::new(&saved.path))?;
        ensure!(
            current == *saved || (cfg!(windows) && matches_legacy_unc(&current, saved)),
            "The checkout, origin or base changed. Start a new run."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_unc_targets_allow_only_the_prefix_to_change() {
        let target = |path: &str| Target {
            path: path.into(),
            repository: "github/acme/demo".into(),
            base: "a".repeat(40),
        };
        let saved = target(r"\\server\share\Demo");
        let mut current = target(r"\\?\UNC\server\share\Demo");
        assert!(matches_legacy_unc(&current, &saved));
        for changed in [
            r"\\?\UNC\other\share\Demo",
            r"\\?\UNC\server\other\Demo",
            r"\\?\UNC\server\share\Other",
            r"\\?\UNC\server\share\demo",
            r"\\?\C:\server\share\Demo",
        ] {
            assert!(!matches_legacy_unc(&target(changed), &saved));
        }
        assert!(!matches_legacy_unc(&current, &target(r"server\share\Demo")));
        current.repository = "github/acme/other".into();
        assert!(!matches_legacy_unc(&current, &saved));
        current.repository = saved.repository.clone();
        current.base = "b".repeat(40);
        assert!(!matches_legacy_unc(&current, &saved));
    }

    #[cfg(windows)]
    #[test]
    fn windows_registration_keys_ignore_case_and_separator_variants() {
        for (first, second) in [
            (r"C:\PROJECTS\DÉMO", "c:/projects/démo"),
            (r"\\Server\Share\Demo", r"\\server\share/demo"),
            (r"\\Server\Share\Straße", r"\\server\share/straße"),
        ] {
            assert_eq!(path_key(Path::new(first)), path_key(Path::new(second)));
        }
        assert_ne!(
            path_key(Path::new(r"\\server\share\straße")),
            path_key(Path::new(r"\\server\share\strasse")),
        );
    }

    #[test]
    fn duplicate_keys_in_unused_settings_are_rejected() {
        let duplicate = "profile: enterprise\nexecutables:\n  codex: first\n  codex: second\n";
        assert!(parse_preferences(duplicate).is_err());
        assert!(parse_preferences("profile: enterprise\nexecutables: {}\n").is_ok());
    }

    #[test]
    fn existing_yaml_merge_keys_resolve_before_validation() {
        let settings = "defaults: &defaults\n  profile: experiment\n<<: *defaults\n";
        assert!(matches!(
            parse_preferences(settings).unwrap().profile,
            Profile::Experiment
        ));
    }

    #[test]
    fn nested_defaults_supply_only_missing_settings() {
        let settings = "base: &base {profile: enterprise}\n\
                        defaults: &defaults {<<: *base}\n\
                        <<: *defaults\n";
        assert!(matches!(
            parse_preferences(settings).unwrap().profile,
            Profile::Enterprise
        ));
        let explicit = format!("{settings}profile: experiment\n");
        assert!(matches!(
            parse_preferences(&explicit).unwrap().profile,
            Profile::Experiment
        ));
    }

    #[test]
    fn invalid_merge_sources_cannot_fall_back_to_another_profile() {
        for invalid in ["scalar", "[invalid]", "[[]]"] {
            let settings = format!(
                "defaults: &defaults {{<<: {invalid}}}\n\
                 <<: [*defaults, {{profile: experiment}}]\n"
            );
            assert!(parse_preferences(&settings).is_err());
        }
    }
}
