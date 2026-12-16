//! YAML decoding shared by the local runner and the factory definition tests.

use anyhow::{Result, ensure};
use serde_yaml_ng::Value;

/// Reject duplicate keys throughout the document and resolve inherited values
/// before callers select fields or convert the mapping to JSON.
pub fn parse_yaml_mapping(yaml: &str) -> Result<Value> {
    let mut document: Value = serde_yaml_ng::from_str(yaml)?;
    ensure!(document.is_mapping(), "Expected a YAML mapping.");
    resolve_merges(&mut document)?;
    Ok(document)
}

// apply_merge visits parents first. Resolve each source before merging it so
// an inherited value in the first source takes precedence over later ones.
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
