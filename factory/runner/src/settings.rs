use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use factory::parse_yaml_mapping;
use serde::Deserialize;

use crate::checkout::{self, Target};
use crate::private;

const DUPLICATE_REGISTRATION: &str = "Register each repository and path once across profiles.";
pub const BASE_CHANGED: &str = "The source base changed. Start a new run.";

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

#[derive(Deserialize)]
struct Preferences {
    #[serde(default, rename = "freeModels")]
    free_models: serde_yaml_ng::Value,
    #[serde(default, rename = "rovoBillingCloudId")]
    rovo_billing_cloud_id: serde_yaml_ng::Value,
    #[serde(default, rename = "jiraHosts")]
    jira_hosts: Vec<String>,
    profile: Profile,
    #[serde(default)]
    executables: serde_yaml_ng::Value,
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

#[derive(PartialEq)]
pub struct Settings {
    free_models: serde_yaml_ng::Value,
    rovo_billing_cloud_id: serde_yaml_ng::Value,
    pub profile: Profile,
    pub state: PathBuf,
    pub jira_hosts: HashSet<String>,
    executables: serde_yaml_ng::Value,
    checkouts: HashMap<PathBuf, String>,
}

fn parse_preferences(yaml: &str) -> Result<Preferences> {
    const HOSTS: &str = "Set jiraHosts in settings.yaml to a list of exact Jira hostnames without schemes, paths, ports or wildcards. Use [] for no extra sites.";
    // Keep parser diagnostics private. They can contain the owner's YAML.
    let document = parse_yaml_mapping(yaml)
        .context("Check the YAML syntax and duplicate keys in settings.yaml.")?;
    if let Some(hosts) = document.get("jiraHosts") {
        ensure!(
            hosts
                .as_sequence()
                .is_some_and(|items| items.iter().all(|item| item.is_string())),
            HOSTS
        );
    }
    let mut preferences: Preferences = serde_yaml_ng::from_value(document)
        .context("Check settings.yaml and select enterprise or experiment.")?;
    for host in &mut preferences.jira_hosts {
        host.make_ascii_lowercase();
        ensure!(
            crate::issue::valid_jira_host(host) && host != "github.com",
            HOSTS
        );
    }
    Ok(preferences)
}

fn parse_registry(yaml: &str) -> Result<Registry> {
    let document = parse_yaml_mapping(yaml)?;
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
// Compare checkout identity here and check the commit separately, as for local paths.
fn matches_legacy_unc(current: &Target, saved: &Target) -> bool {
    let Some(unc) = current.path.strip_prefix(r"\\?\UNC\") else {
        return false;
    };
    saved.path.strip_prefix(r"\\") == Some(unc) && current.repository == saved.repository
}

impl Settings {
    pub fn is_current(&self) -> bool {
        Self::load().is_ok_and(|current| &current == self)
    }

    pub fn load() -> Result<Self> {
        let (config, state) = private::roots()?;
        let Preferences {
            free_models,
            rovo_billing_cloud_id,
            jira_hosts,
            profile,
            executables,
        } = parse_preferences(&private::read_config(&config, "settings.yaml")?)?;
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
            free_models,
            rovo_billing_cloud_id,
            jira_hosts: jira_hosts.into_iter().collect(),
            profile,
            state,
            executables,
            checkouts,
        })
    }

    // Validate only when research is requested. Never silently charge a
    // different site because the shell and private settings disagree.
    pub fn rovo_billing_cloud_id(&self) -> Result<Option<uuid::Uuid>> {
        let parse = |text: &str| {
            uuid::Uuid::try_parse(text)
                .ok()
                .filter(|id| !id.is_nil())
                .context("Use a valid cloud ID for Rovo billing.")
        };
        let configured = match &self.rovo_billing_cloud_id {
            serde_yaml_ng::Value::Null => None,
            serde_yaml_ng::Value::String(value) => Some(parse(value)?),
            _ => anyhow::bail!("Check rovoBillingCloudId in settings.yaml."),
        };
        let inherited = std::env::var_os("BILLING_CLOUD_ID")
            .map(|value| parse(value.to_str().context("Check BILLING_CLOUD_ID.")?))
            .transpose()?;
        ensure!(
            configured.is_none() || inherited.is_none() || configured == inherited,
            "BILLING_CLOUD_ID conflicts with rovoBillingCloudId in settings.yaml."
        );
        Ok(configured.or(inherited))
    }

    // Resolve the CLI before changing directories. A broken private override
    // must never silently switch the recipient of a private request.
    pub fn planner_executable(&self, name: &str) -> Result<Option<PathBuf>> {
        ensure!(
            self.profile == Profile::Enterprise && name != "opencode",
            "This worker requires the enterprise profile."
        );
        self.executable(name)
    }

    pub fn free_models(&self) -> Result<Vec<String>> {
        ensure!(
            self.profile == Profile::Experiment,
            "Free model selection requires experiments."
        );
        let models: Vec<String> = serde_yaml_ng::from_value(self.free_models.clone())
            .context("Supply an ordered freeModels list in settings.yaml.")?;
        let mut seen = HashSet::new();
        ensure!(
            !models.is_empty()
                && models
                    .iter()
                    .all(
                        |m| m.strip_prefix("opencode/").is_some_and(|id| !id.is_empty()
                            && id.bytes().all(|b| b.is_ascii_lowercase()
                                || b.is_ascii_digit()
                                || matches!(b, b'-' | b'.')))
                            && seen.insert(m)
                    ),
            "Select distinct opencode/<id> entries in freeModels."
        );
        Ok(models)
    }

    pub fn experiment_executable(&self) -> Result<PathBuf> {
        self.free_models()?;
        ensure!(
            cfg!(target_os = "macos")
                && Path::new("/usr/bin/sandbox-exec").is_file()
                && Path::new("/usr/bin/curl").is_file(),
            "Live experiments require macOS process isolation and system curl."
        );
        self.executable("opencode")?
            .context("A native OpenCode executable is required.")
    }

    pub(crate) fn executable(&self, name: &str) -> Result<Option<PathBuf>> {
        ensure!(
            self.executables.is_null() || self.executables.is_mapping(),
            "Check executables in settings.yaml."
        );
        let program = if let Some(value) = self.executables.get(name) {
            let path = Path::new(
                value
                    .as_str()
                    .with_context(|| format!("Check executables.{name} in settings.yaml."))?,
            );
            ensure!(
                path.is_absolute() && path.is_file(),
                "Set executables.{name} to the absolute path of the CLI."
            );
            path.to_path_buf()
        } else {
            let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            let mut found = None;
            for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
                if !dir.is_absolute() {
                    continue;
                }
                let path = dir.join(&filename);
                // Only confirmed absence permits fallback. An inaccessible
                // executable or a broken link needs the owner's attention.
                match path.symlink_metadata() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Ok(_) if path.is_file() => {
                        found = Some(path);
                        break;
                    }
                    _ => anyhow::bail!("Cannot verify {name} on PATH. Check executables.{name}."),
                }
            }
            let Some(path) = found else { return Ok(None) };
            path
        };
        #[cfg(windows)]
        ensure!(
            program
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "Use the native {name} executable on Windows."
        );
        dunce::canonicalize(program)
            .map(Some)
            .with_context(|| format!("Cannot resolve the {name} executable."))
    }

    pub fn repositories(&self) -> Vec<String> {
        let mut repositories: Vec<_> = self.checkouts.values().cloned().collect();
        repositories.sort();
        repositories
    }

    pub fn registered_path(&self, repository: &str) -> Result<&Path> {
        self.checkouts
            .iter()
            .find_map(|(path, name)| (name == repository).then_some(path.as_path()))
            .context("Unknown repository for the selected profile.")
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

    // A different HEAD can still identify the same checkout for read-only replay.
    // A changed path, registration or origin must never qualify for that exception.
    pub fn source_base_matches(&self, saved: &Target) -> Result<bool> {
        let current = self.target(Path::new(&saved.path))?;
        ensure!(
            (current.path == saved.path && current.repository == saved.repository)
                || (cfg!(windows) && matches_legacy_unc(&current, saved)),
            "The checkout or origin changed. Start a new run."
        );
        Ok(current.base == saved.base)
    }

    pub fn verify_target(&self, saved: &Target) -> Result<()> {
        ensure!(self.source_base_matches(saved)?, BASE_CHANGED);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jira_hosts_are_exact_dns_names() {
        let settings =
            parse_preferences("profile: enterprise\njiraHosts: [Tickets.Example.Invalid]").unwrap();
        assert_eq!(settings.jira_hosts, ["tickets.example.invalid"]);
        for host in [
            "*.example.invalid",
            "https://tickets.example.invalid",
            "user@tickets.example.invalid",
            "tickets.example.invalid:443",
            "tickets.example.invalid/jira",
            "tickets..invalid",
            "tickets.example.invalid.",
            "-tickets.example.invalid",
            "127.0.0.1",
            "github.com",
        ] {
            let yaml = format!("profile: enterprise\njiraHosts: ['{host}']");
            assert!(parse_preferences(&yaml).is_err(), "{host}");
        }
    }

    #[test]
    fn legacy_unc_checkout_identity_is_independent_of_head() {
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
        assert!(matches_legacy_unc(&current, &saved));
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
