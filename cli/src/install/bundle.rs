//! Install every agent in a registry bundle. Sequential, best-effort.
//!
//! Consumed by Task 11 (aware agent install <bundle>).

use crate::error::AwareError;
use crate::install::registry::RegistryOutcome;
#[cfg(test)]
use crate::paths::Paths;
use crate::registry::Index;

#[derive(Debug)]
pub struct BundleReport {
    pub bundle: String,
    pub installed: Vec<String>,
    pub failed: Vec<(String, String)>, // (agent_spec, error message)
    /// The members, by spec, that installed an older release because a newer one needs a
    /// newer AWARE CLI (#845). Each spec is also in `installed`.
    pub held_back: Vec<(String, RegistryOutcome)>,
}

#[cfg(test)]
pub fn install_bundle(
    name: &str,
    paths: &Paths,
    index: &Index,
    guard: &crate::agent_store::RefGuard,
) -> Result<BundleReport, AwareError> {
    install_bundle_with(name, index, |id, version| {
        crate::install::registry::install_agent_from_registry(id, version, paths, index, guard)
    })
}

pub(crate) fn install_bundle_with(
    name: &str,
    index: &Index,
    mut install: impl FnMut(&str, Option<&str>) -> Result<RegistryOutcome, AwareError>,
) -> Result<BundleReport, AwareError> {
    let bundle = index
        .bundles
        .get(name)
        .ok_or_else(|| AwareError::NotFound(format!("bundle {name} not in registry")))?;

    let mut installed = Vec::new();
    let mut failed = Vec::new();
    let mut held_back = Vec::new();

    for spec in &bundle.agents {
        let (id, version_pin) = match spec.split_once('@') {
            Some((i, v)) => (i, Some(v)),
            None => (spec.as_str(), None),
        };
        match install(id, version_pin) {
            Ok(outcome) => {
                installed.push(spec.clone());
                if outcome.held_back.is_some() {
                    held_back.push((spec.clone(), outcome));
                }
            }
            Err(e) => failed.push((spec.clone(), e.to_string())),
        }
    }

    Ok(BundleReport {
        bundle: name.to_string(),
        installed,
        failed,
        held_back,
    })
}
