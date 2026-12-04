//! Install an agent by resolving `<id>[@version]` in the registry index,
//! fetching the tarball, extracting the agent's subdirectory, then handing
//! off to `local::install_agent_from_path`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tar::Archive;

use crate::agent_store::RefGuard;
use crate::error::AwareError;
use crate::install::local::copy_dir_recursive;
use crate::install::swap;
use crate::manifest::loader::load_agent;
use crate::paths::Paths;
use crate::registry::VersionEntry;
use crate::registry::fetch::CACHE_TTL;
use crate::registry::{Index, RegistryTrust};
use crate::validate::{CURRENT_CLI_VERSION, error_summary, validate_agent_on_disk};

/// A newer release a version-less install or update passed over because the running AWARE CLI
/// is too old to run it (#845). Shown as `script 0.2.0 needs AWARE 0.180.0 or newer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldBack {
    /// The registry key, as the person named the agent.
    pub key: String,
    /// The registry version that was passed over.
    pub version: String,
    /// The CLI it needs.
    pub minimum_cli_version: String,
}

impl std::fmt::Display for HeldBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} needs AWARE {} or newer",
            self.key, self.version, self.minimum_cli_version
        )
    }
}

/// What a registry install or update put under `agents/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryOutcome {
    /// The installed agent id (the payload's `manifest.agent`).
    pub agent: String,
    /// The registry version that was installed.
    pub registry_version: String,
    /// The newest release it passed over, when it had to (#845). Always `None` for an
    /// explicit `<id>@<version>`.
    pub held_back: Option<HeldBack>,
}

#[cfg(test)]
pub fn install_agent_from_registry(
    id: &str,
    version_pin: Option<&str>,
    paths: &Paths,
    index: &Index,
    guard: &RefGuard,
) -> Result<RegistryOutcome, AwareError> {
    let mut prepared = prepare_registry_install(id, version_pin, paths, index)?;
    promote_registry_install(paths, guard, &mut prepared, &mut None)
}

pub(crate) fn install_registry_with_repair(
    id: &str,
    version_pin: Option<&str>,
    paths: &Paths,
    index: &Index,
    repaired: &mut Option<crate::agent_store::repair::Repair>,
) -> Result<RegistryOutcome, AwareError> {
    let mut prepared = None;
    crate::agent_store::repair::with_install_guard(paths, |guard| {
        if prepared.is_none() {
            prepared = Some(prepare_registry_install(id, version_pin, paths, index)?);
        }
        let stage = prepared
            .as_mut()
            .ok_or_else(|| AwareError::Internal("missing registry stage".into()))?;
        promote_registry_install(paths, guard, stage, repaired)
    })
}

struct RegistryStage {
    incoming: Option<swap::Staged>,
    digest: String,
    outcome: RegistryOutcome,
}

fn prepare_registry_install(
    id: &str,
    version_pin: Option<&str>,
    paths: &Paths,
    index: &Index,
) -> Result<RegistryStage, AwareError> {
    let index_entry = index
        .agents
        .get(id)
        .ok_or_else(|| AwareError::NotFound(format!("agent {id} not in registry")))?;
    let release = stage_release(id, version_pin, paths, index)?;
    let check = ReleaseCheck {
        trust: index.trust,
        key: id,
        registry_version: release.version,
        index_entry,
        release: release.release,
    };
    let (incoming, digest, agent) = stage_registry_tree(&release.subdir, paths, &check)?;
    Ok(RegistryStage {
        incoming: Some(incoming),
        digest,
        outcome: RegistryOutcome {
            agent,
            registry_version: release.version.to_owned(),
            held_back: release.held_back,
        },
    })
}

fn promote_registry_install(
    paths: &Paths,
    guard: &RefGuard,
    stage: &mut RegistryStage,
    repaired: &mut Option<crate::agent_store::repair::Repair>,
) -> Result<RegistryOutcome, AwareError> {
    let id = stage.outcome.agent.as_str();
    let mut txn = swap::begin(paths, guard, &[id], None)?;
    if crate::agent_store::probe(&paths.agents_dir().join(id))?.is_some() {
        return Err(registry_already_installed(id));
    }
    let incoming = stage
        .incoming
        .as_ref()
        .ok_or_else(|| AwareError::Internal("missing registry stage".into()))?
        .incoming();
    let package =
        crate::agent_store::repair::snapshot_for_install(paths, guard, &incoming, None, repaired)?
            .package;
    if package.agent != id || package.digest != stage.digest {
        return Err(AwareError::Conflict(
            "[E_AGENT_DIGEST_MISMATCH] the staged registry bundle changed".into(),
        ));
    }
    txn.set_staged(
        stage
            .incoming
            .take()
            .ok_or_else(|| AwareError::Internal("missing registry stage".into()))?,
    );
    txn.execute(
        swap::Op::Install,
        Some(id),
        Some(stage.digest.clone()),
        Vec::new(),
    )?;
    Ok(stage.outcome.clone())
}

fn registry_already_installed(id: &str) -> AwareError {
    AwareError::Conflict(format!(
        "agent {id} already installed; use `aware agent update {id}` to refresh"
    ))
}

/// A registry release fetched, extracted and checked into scratch, ready for the install or
/// update to validate and promote.
struct StagedRelease<'i> {
    version: &'i str,
    release: &'i VersionEntry,
    /// Owns the scratch directory `subdir` lives in; the copy is gone when this drops.
    _scratch: tempfile::TempDir,
    subdir: PathBuf,
    held_back: Option<HeldBack>,
}

/// Fetch the release an install or update promotes: exactly `key@pin`, or with no pin the newest
/// release the running CLI can run (#845).
fn stage_release<'i>(
    key: &str,
    pin: Option<&str>,
    paths: &Paths,
    index: &'i Index,
) -> Result<StagedRelease<'i>, AwareError> {
    let index_entry = index
        .agents
        .get(key)
        .ok_or_else(|| AwareError::NotFound(format!("agent {key} not in registry")))?;
    let Some(pin) = pin else {
        return stage_newest_runnable(key, index_entry, paths, index, CURRENT_CLI_VERSION);
    };
    // An explicit version is resolved and judged exactly as before #845: a release this CLI
    // cannot run is refused by the validation that follows, never swapped for another.
    let (version, release) = index.resolve(key, Some(pin))?;
    crate::registry::index::validate_release_contract(key, version, index_entry, release)
        .map_err(AwareError::Validation)?;
    let (scratch, subdir) = stage_agent_from_registry(key, Some(version), paths, index)?;
    Ok(StagedRelease {
        version,
        release,
        _scratch: scratch,
        subdir,
        held_back: None,
    })
}

/// #845: walk `key`'s releases newest-first and stage the first one `current` can run.
///
/// A release is held back (passed over and remembered) only for being too new:
/// - when its index entry records a floor above `current`, without downloading it — the
///   official registry records every floor, so this is the normal route;
/// - when its entry records none (a custom or older registry), after staging it, if the floor
///   in its manifest is above `current` and nothing else is wrong with it. Staging has by then
///   verified everything else (binding, files, the official digest), so a broken release is
///   reported here, never passed over for an older one.
///
/// A release that fails any other check stops the walk with that error. When every release is
/// held back, the refusal names the lowest floor any of them needs.
fn stage_newest_runnable<'i>(
    key: &str,
    index_entry: &crate::registry::IndexEntry,
    paths: &Paths,
    index: &'i Index,
    current: &str,
) -> Result<StagedRelease<'i>, AwareError> {
    let mut releases = index.newest_first(key)?;
    // A key that is not strict SemVer is never what an unpinned install fetches while any key
    // is (cli-spec § What "latest" means). Ranking it last is not enough once every SemVer
    // release is held back, so it leaves the walk; it heads it only when no key is SemVer.
    if releases
        .iter()
        .any(|(version, _)| crate::validate::parse_semver(version).is_some())
    {
        releases.retain(|(version, _)| crate::validate::parse_semver(version).is_some());
    }
    let count = releases.len();
    // The newest release passed over (what the success line names) and the one with the
    // lowest floor (what the refusal names: floors need not rise with versions).
    let mut newest_held: Option<HeldBack> = None;
    let mut lowest_held: Option<HeldBack> = None;
    let mut hold = |version: &str, floor: &str| {
        let held = HeldBack {
            key: key.to_owned(),
            version: version.to_owned(),
            minimum_cli_version: floor.to_owned(),
        };
        if lowest_held.as_ref().is_none_or(|lowest: &HeldBack| {
            crate::validate::compare_version_keys(floor, &lowest.minimum_cli_version).is_lt()
        }) {
            lowest_held = Some(held.clone());
        }
        newest_held.get_or_insert(held);
    };
    let mut staged = None;
    for (version, release) in releases {
        crate::registry::index::validate_release_contract(key, version, index_entry, release)
            .map_err(AwareError::Validation)?;
        if let Some(floor) = release.minimum_cli_version.as_deref()
            && crate::validate::compare_version_keys(current, floor).is_lt()
        {
            hold(version, floor);
            continue;
        }
        let (scratch, subdir) = stage_agent_from_registry(key, Some(version), paths, index)?;
        if let Some(floor) = staged_floor_above(&subdir.join("manifest.yaml"), current)? {
            hold(version, &floor);
            continue;
        }
        staged = Some((version, release, scratch, subdir));
        break;
    }
    if let Some((version, release, scratch, subdir)) = staged {
        return Ok(StagedRelease {
            version,
            release,
            _scratch: scratch,
            subdir,
            held_back: newest_held,
        });
    }
    let lowest = lowest_held.ok_or_else(|| {
        AwareError::NotFound(format!("agent {key} has no release this CLI can resolve"))
    })?;
    Err(no_release_runs_here(key, current, count, &lowest))
}

/// The CLI floor a staged release needs when `current` is below it (#845), from its manifest —
/// or, when this CLI cannot parse that manifest at all, from its raw `minimum-cli-version`: a
/// release made for a newer AWARE may use manifest syntax this one does not know yet. Any other
/// manifest that does not load is the error it always was.
fn staged_floor_above(manifest: &Path, current: &str) -> Result<Option<String>, AwareError> {
    match load_agent(manifest) {
        Ok(agent) => Ok(crate::validate::runtime_floor_above(&agent, current).map(str::to_owned)),
        Err(error) => raw_floor_above(manifest, current).map(Some).ok_or(error),
    }
}

/// The `minimum-cli-version` a manifest this CLI cannot parse declares, when it is strict SemVer
/// and above `current` (#845). Read from the YAML alone, so it says only what the file claims;
/// it is used to pass a release over or to keep its archive cacheable, never to install it.
fn raw_floor_above(manifest: &Path, current: &str) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let value: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    let floor = value.get("minimum-cli-version")?.as_str()?;
    (crate::validate::parse_semver(floor).is_some()
        && crate::validate::compare_version_keys(current, floor).is_lt())
    .then(|| floor.to_owned())
}

/// The `agent` and `version` a manifest this CLI cannot parse declares, read from the YAML
/// alone; an absent or non-string field reads as empty, which no release binding accepts.
fn raw_identity(manifest: &Path) -> (String, String) {
    let value: Option<serde_yaml::Value> = std::fs::read_to_string(manifest)
        .ok()
        .and_then(|text| serde_yaml::from_str(&text).ok());
    let field = |name: &str| {
        value
            .as_ref()
            .and_then(|v| v.get(name))
            .and_then(serde_yaml::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    (field("agent"), field("version"))
}

/// The refusal when every release of `key` needs a newer CLI. One release reads exactly as the
/// runtime gate's own refusal; several name the lowest floor, which is the upgrade that makes
/// any of them installable.
fn no_release_runs_here(key: &str, current: &str, count: usize, lowest: &HeldBack) -> AwareError {
    let floor = &lowest.minimum_cli_version;
    let code = crate::validate::RUNTIME_TOO_OLD;
    AwareError::Validation(if count == 1 {
        format!(
            "[{code}] agent {key:?} requires AWARE CLI {floor} or newer, but the running CLI is {current}; upgrade AWARE before installing or running this agent"
        )
    } else {
        format!(
            "[{code}] no release of agent {key:?} runs on AWARE CLI {current}: the lowest any of its {count} releases needs is AWARE CLI {floor} or newer ({key}@{}); upgrade AWARE before installing this agent",
            lowest.version
        )
    })
}

/// The verification every registry payload gets before it is stored or
/// installed — one implementation, shared by `agent install` and `agent install
/// --store-only` (#645), so the two can never disagree about what a release is.
pub(crate) struct ReleaseCheck<'a> {
    pub(crate) trust: RegistryTrust,
    pub(crate) key: &'a str,
    pub(crate) registry_version: &'a str,
    pub(crate) index_entry: &'a crate::registry::IndexEntry,
    pub(crate) release: &'a crate::registry::VersionEntry,
}

impl ReleaseCheck<'_> {
    /// Load the payload's manifest and check it against the release binding
    /// (`manifest-agent` / `manifest-version`) and the full on-disk validation.
    pub(crate) fn validated_manifest(
        &self,
        src: &Path,
    ) -> Result<crate::manifest::Agent, AwareError> {
        let agent = load_agent(&src.join("manifest.yaml"))?;
        crate::registry::index::validate_release_payload(
            self.key,
            self.registry_version,
            self.index_entry,
            self.release,
            &agent.agent,
            &agent.version,
        )
        .map_err(AwareError::Validation)?;
        crate::registry::index::validate_release_floor(
            self.key,
            self.registry_version,
            self.release,
            agent.minimum_cli_version.as_deref(),
        )
        .map_err(AwareError::Validation)?;
        let issues = validate_agent_on_disk(&agent, src);
        if let Some(summary) = error_summary(&issues) {
            return Err(AwareError::Validation(summary));
        }
        Ok(agent)
    }

    /// Copy the payload into the fresh directory `staging`, hash it, require
    /// the official registry's `bundle-digest` when the index is fresh from the
    /// official endpoint, and write the install receipt. Returns the digest.
    pub(crate) fn stage_receipted(
        &self,
        src: &Path,
        agent: &crate::manifest::Agent,
        staging: &Path,
    ) -> Result<String, AwareError> {
        let (key, registry_version) = (self.key, self.registry_version);
        let expected_digest = self.release.bundle_digest.as_deref();
        copy_dir_recursive(src, staging)?;
        let digest = crate::install::integrity::tree_digest(staging)?;
        let official = self.trust == RegistryTrust::FreshOfficial;
        if official {
            let expected = expected_digest.ok_or_else(|| {
                AwareError::Validation(format!(
                    "official registry entry {key}@{registry_version} has no bundle-digest"
                ))
            })?;
            if digest != expected {
                return Err(AwareError::Validation(format!(
                    "official registry bundle digest mismatch for {key}@{registry_version}: expected {expected}, got {digest}"
                )));
            }
        }
        let receipt = crate::install::provenance::InstallSource::Registry {
            key: key.into(),
            version: registry_version.into(),
            manifest_agent: Some(agent.agent.clone()),
            manifest_version: Some(agent.version.clone()),
            entry_digest: expected_digest.map(str::to_owned),
            installed_digest: Some(digest.clone()),
            official_source: official,
        };
        crate::install::provenance::write_required(staging, &receipt)?;
        Ok(digest)
    }
}

fn stage_registry_tree(
    src: &Path,
    paths: &Paths,
    check: &ReleaseCheck<'_>,
) -> Result<(swap::Staged, String, String), AwareError> {
    let agent = check.validated_manifest(src)?;
    let dst = paths.agents_dir().join(&agent.agent);
    if dst.exists() {
        return Err(registry_already_installed(&agent.agent));
    }
    let staged = swap::Staged::new(paths)?;
    let digest = check.stage_receipted(src, &agent, &staged.incoming())?;
    Ok((staged, digest, agent.agent))
}

/// Resolve `<key>[@version]`, fetch the tarball (cache → `file://` → network),
/// extract it and return the agent's source subdir (containing `manifest.yaml`).
///
/// Pure fetch + extract into a scratch dir — it never touches the install
/// directory, so a failure here (network timeout, missing tarball, bad subdir)
/// is side-effect-free. The returned `TempDir` owns the scratch space; callers
/// must keep it alive until they have copied the agent out of `subdir`.
pub(crate) fn stage_agent_from_registry(
    key: &str,
    version_pin: Option<&str>,
    paths: &Paths,
    index: &Index,
) -> Result<(tempfile::TempDir, PathBuf), AwareError> {
    let (resolved_version, entry) = index.resolve(key, version_pin)?;

    let scratch = tempfile::tempdir()?;
    let tarball_path = scratch.path().join("agent.tar.gz");

    let cache_dir = paths.cache_dir().join("agents");
    std::fs::create_dir_all(&cache_dir)?;
    // Cache the downloaded tarball by its URL + the index's snapshot fingerprint,
    // NOT the agent id: every agent in a substrate registry shares ONE tarball (the
    // repo archive), so a per-agent key made each new agent re-download the same
    // (often hundreds-of-MB) archive (#243). With this key all agents in one index
    // snapshot share a single cached download — only the first install pays for it —
    // and any change to the index (an agent added / removed / repinned, or a bumped
    // `updated-at`) rotates the key so the cache can't go stale. The fingerprint
    // replaces keying on `updated-at` ALONE here (#254): that field is hand-maintained
    // and went stale, so a newly-added agent's subdir stayed absent from the cached
    // archive forever — hashing the content too busts the cache regardless.
    //
    // The fingerprint busts the cache the instant `registry-index.json` changes, but a
    // manifest edit made INSIDE the rolling `main.tar.gz` (a `status:` flip, a keyword
    // fix) that leaves the index byte-identical never rotates it — so the cache also
    // carries the same 1h TTL the index/catalog use (`fetch::CACHE_TTL`), bounding that
    // residual staleness to one self-healing re-download per snapshot (#270).
    let cache_file = cache_dir.join(tarball_cache_name(
        &entry.tarball,
        &index.snapshot_fingerprint(),
    ));

    // Obtain the archive into `tarball_path`. Track whether it came from a live (re)download
    // (vs the warm/stale cache) so we only commit a download to the shared cache AFTER it has
    // served this agent — never before extraction.
    let mut downloaded = false;
    if cache_file.is_file() && cache_is_fresh(&cache_file) {
        std::fs::copy(&cache_file, &tarball_path)?;
    } else {
        match download_tarball(&entry.tarball, &tarball_path) {
            Ok(()) => downloaded = true,
            // Refresh failed (offline, timeout, a vanished `file://` source). A TTL means
            // "prefer fresh", not "refuse stale when fresh is unreachable": a stale-but-present
            // cache still satisfies the install, so fall back to it rather than failing — as
            // `fetch_index` falls back to a stale index on a network error. We do NOT re-arm
            // the TTL here, so the next install retries the source. A COLD cache propagates.
            Err(refresh_err) if cache_file.is_file() => {
                eprintln!("warning: tarball refresh failed, using stale cache: {refresh_err}");
                std::fs::copy(&cache_file, &tarball_path)?;
            }
            Err(refresh_err) => return Err(refresh_err),
        }
    }

    // Extract the agent's subtree and confirm it landed. A refreshed archive can be unusable
    // two ways: truncated/corrupt (a transient bad body, or a local archive caught mid-write)
    // so extraction ERRORS, or advanced PAST our cached (1h-TTL) index to a snapshot where the
    // subdir MOVED so it is absent. Both are handled identically — a prior cache was consistent
    // with the cached index, so fall back to it rather than failing the install (#270 / Codex
    // review). A cold cache (nothing to fall back to) propagates the error.
    let extract_root = scratch.path().join("extract");
    let mut subdir = match extract_agent_subdir(
        &tarball_path,
        &extract_root,
        &entry.subdir,
        key,
        resolved_version,
    ) {
        Ok(dir) => dir,
        Err(_) if downloaded && cache_file.is_file() => {
            eprintln!(
                "warning: refreshed archive unusable for {}; using prior cache",
                entry.subdir
            );
            downloaded = false;
            std::fs::copy(&cache_file, &tarball_path)?;
            let retry_root = scratch.path().join("extract-cached");
            extract_agent_subdir(
                &tarball_path,
                &retry_root,
                &entry.subdir,
                key,
                resolved_version,
            )?
        }
        Err(err) => return Err(err),
    };

    // A successful extraction and matching manifest identity are not enough to make a shared
    // cache entry trustworthy. Validate the complete agent bundle, including every referenced
    // file and (for the official registry) its signed tree digest, before committing it;
    // otherwise an identity-preserving but modified archive poisons every retry for this snapshot.
    match validate_staged_release_for_cache(&subdir, key, resolved_version, index, entry) {
        Ok(()) => {}
        Err(_) if downloaded && cache_file.is_file() => {
            eprintln!(
                "warning: refreshed archive fails release validation for {key}@{resolved_version}; using prior cache"
            );
            downloaded = false;
            std::fs::copy(&cache_file, &tarball_path)?;
            let retry_root = scratch.path().join("extract-identity-cached");
            subdir = extract_agent_subdir(
                &tarball_path,
                &retry_root,
                &entry.subdir,
                key,
                resolved_version,
            )?;
            validate_staged_release_for_cache(&subdir, key, resolved_version, index, entry)?;
        }
        Err(error) => return Err(error),
    }

    // Commit a freshly-downloaded archive to the shared cache ONLY now that it has served this
    // agent and passed its full release validation (re-arming the TTL). Caching post-validation
    // means a corrupt, raced, incomplete, or digest-mismatched download cannot poison the cache.
    if downloaded {
        publish_cache_file(&tarball_path, &cache_file);
    }
    Ok((scratch, subdir))
}

/// Put a validated archive into the shared cache in one step: a copy to a
/// private temp name beside it, then a rename over the cache name. A
/// concurrent fetch reading the fresh cache (#645 review: overlapping
/// store-only fetches of one release) therefore sees the old file or the
/// whole new one, never a half-written copy. Best effort, like before: a
/// failure leaves the cache as it was and costs only a later re-download.
fn publish_cache_file(tarball_path: &Path, cache_file: &Path) {
    let temp = cache_file.with_file_name(format!(
        ".tmp-{}-{}",
        uuid::Uuid::new_v4().simple(),
        cache_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    let published = std::fs::copy(tarball_path, &temp)
        .and_then(|_| cache_publish_fault())
        .and_then(|()| std::fs::rename(&temp, cache_file));
    if published.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

#[cfg(test)]
thread_local! {
    /// Fail [`publish_cache_file`] after its copy, before its rename.
    static CACHE_PUBLISH_FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn cache_publish_fault() -> std::io::Result<()> {
    if CACHE_PUBLISH_FAULT.with(std::cell::Cell::get) {
        return Err(std::io::Error::other("injected cache publish fault"));
    }
    Ok(())
}

#[cfg(not(test))]
fn cache_publish_fault() -> std::io::Result<()> {
    Ok(())
}

fn validate_staged_release_for_cache(
    subdir: &Path,
    key: &str,
    resolved_version: &str,
    index: &Index,
    entry: &crate::registry::VersionEntry,
) -> Result<(), AwareError> {
    let index_entry = index
        .agents
        .get(key)
        .ok_or_else(|| AwareError::NotFound(format!("agent {key} not in registry")))?;
    let manifest_path = subdir.join("manifest.yaml");
    if !manifest_path.is_file() {
        return Err(AwareError::Validation(format!(
            "registry entry {key}@{resolved_version}: no manifest.yaml in payload"
        )));
    }
    // #845: a release made for a newer AWARE may use manifest syntax this CLI cannot parse.
    // When its raw floor says it needs a newer CLI, its archive is still judged by the official
    // digest and may be cached; a version-less install then passes it over, and anything that
    // would promote it loads the manifest again and refuses. Any other unparseable manifest is
    // the error it always was.
    let agent = match load_agent(&manifest_path) {
        Ok(agent) => agent,
        Err(error) => {
            let Some(floor) = raw_floor_above(&manifest_path, CURRENT_CLI_VERSION) else {
                return Err(error);
            };
            // The fields this CLI can still read are bound as a parsed manifest's are, so a
            // wrong identity or a drifted recorded floor stops the install instead of being
            // passed over as merely too new.
            let (agent, version) = raw_identity(&manifest_path);
            crate::registry::index::validate_release_payload(
                key,
                resolved_version,
                index_entry,
                entry,
                &agent,
                &version,
            )
            .map_err(AwareError::Validation)?;
            crate::registry::index::validate_release_floor(
                key,
                resolved_version,
                entry,
                Some(&floor),
            )
            .map_err(AwareError::Validation)?;
            return check_official_digest(subdir, key, resolved_version, index, entry);
        }
    };
    crate::registry::index::validate_release_payload(
        key,
        resolved_version,
        index_entry,
        entry,
        &agent.agent,
        &agent.version,
    )
    .map_err(AwareError::Validation)?;
    crate::registry::index::validate_release_floor(
        key,
        resolved_version,
        entry,
        agent.minimum_cli_version.as_deref(),
    )
    .map_err(AwareError::Validation)?;
    // #845: a release too new for THIS CLI is still a sound release, so the runtime floor is
    // the one check left out here — every caller applies it in its own full validation before
    // promoting anything, and a version-less install reads it to pass the release over. Any
    // other problem, and the official digest below, still keeps the archive out of the cache.
    let issues: Vec<_> = validate_agent_on_disk(&agent, subdir)
        .into_iter()
        .filter(|issue| issue.code != crate::validate::RUNTIME_TOO_OLD)
        .collect();
    if let Some(summary) = error_summary(&issues) {
        return Err(AwareError::Validation(summary));
    }
    check_official_digest(subdir, key, resolved_version, index, entry)
}

/// For a fresh official index, the staged tree must hash to the release's `bundle-digest`.
fn check_official_digest(
    subdir: &Path,
    key: &str,
    resolved_version: &str,
    index: &Index,
    entry: &crate::registry::VersionEntry,
) -> Result<(), AwareError> {
    if index.trust == RegistryTrust::FreshOfficial {
        let expected = entry.bundle_digest.as_deref().ok_or_else(|| {
            AwareError::Validation(format!(
                "official registry entry {key}@{resolved_version} has no bundle-digest"
            ))
        })?;
        let digest = crate::install::integrity::tree_digest(subdir)?;
        if digest != expected {
            return Err(AwareError::Validation(format!(
                "official registry bundle digest mismatch for {key}@{resolved_version}: expected {expected}, got {digest}"
            )));
        }
    }
    Ok(())
}

/// Cache filename for a registry tarball, keyed by its URL + the index's snapshot
/// fingerprint (`Index::snapshot_fingerprint`). Agents sharing one tarball in one index
/// snapshot share one cache file (#243); any change to the index rotates the key (#254).
/// Hashed so any URL maps to a fixed-length, filesystem-safe name (SHA-256 is already a
/// dependency and is stable across runs/platforms).
fn tarball_cache_name(tarball: &str, snapshot: &str) -> String {
    let mut h = Sha256::new();
    h.update(tarball.as_bytes());
    h.update([0]); // domain-separate URL from snapshot so a+b can't collide with a'+b'
    h.update(snapshot.as_bytes());
    format!("tarball-{:x}.tar.gz", h.finalize())
}

/// The cached tarball is fresh if it was (re)written within `CACHE_TTL`. The snapshot
/// fingerprint busts the cache the instant `registry-index.json` changes, but a manifest
/// edit made INSIDE the rolling `main.tar.gz` that leaves the index byte-identical never
/// rotates the fingerprint — so without a TTL that change would be served stale forever
/// (#270). This mirrors the index/catalog 1h TTL (`fetch::CACHE_TTL`): a warm cache
/// self-refreshes within an hour, bounded to one re-download per snapshot (not per agent).
/// Any failure to read the mtime falls to `false` (re-download) — prefer fresh over stale.
fn cache_is_fresh(cache_file: &Path) -> bool {
    std::fs::metadata(cache_file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < CACHE_TTL)
}

/// (Re)download the registry tarball into `dest`. `tarball` is a `file://` path or an
/// HTTP(S) URL. Any failure (offline, timeout, a missing `file://` source) is returned so
/// the caller can fall back to a stale cache rather than failing the install (#270). The
/// caller commits `dest` to the shared cache only after a successful extraction, so a
/// download that raced past the cached index can't poison the snapshot's cache file.
fn download_tarball(tarball: &str, dest: &Path) -> Result<(), AwareError> {
    if let Some(path) = tarball.strip_prefix("file://") {
        std::fs::copy(path, dest)?;
    } else {
        let resp = ureq::get(tarball)
            .timeout(std::time::Duration::from_secs(60))
            .call()
            .map_err(|e| AwareError::Network(format!("GET {tarball}: {e}")))?;
        let mut reader = resp.into_reader();
        let mut file = std::fs::File::create(dest)?;
        std::io::copy(&mut reader, &mut file)?;
    }
    Ok(())
}

/// Atomically update an installed agent to the latest registry version.
///
/// `id` is the agent as it is installed (its `manifest.agent` / folder name) or
/// any spec that resolves to the same registry entry. Fixes #174:
///
/// 1. **Base-name resolution** — the registry key is resolved from `id` first
///    (installed `allplan-2024.0` → key `allplan-2024`), so `update` no longer
///    looks the installed id up verbatim and fails with "not in registry".
/// 2. **Atomic / non-destructive** — the new copy is fetched, extracted and
///    validated in a scratch dir; the on-disk install is only replaced once all
///    of that fallible work has succeeded. A failed re-pull (network timeout,
///    agent dropped from the registry, invalid payload) leaves the existing
///    install untouched instead of deleting it.
/// 3. **Replace in place** — the previous folder and any stale folder already
///    sitting at the new name are removed before the new copy is moved in, so an
///    agent is never left installed under two names.
pub fn update_agent_from_registry(
    id: &str,
    version_pin: Option<&str>,
    force: bool,
    paths: &Paths,
    index: &Index,
    guard: &RefGuard,
) -> Result<RegistryOutcome, AwareError> {
    // 0. WOULD THIS DESTROY SOMETHING? (#370) Step 3 below deletes whatever sits at
    //    `agents/<id>/` and moves the registry's copy in. That is right for an agent
    //    installed FROM the registry and unrecoverable for one installed from a
    //    folder — the staging dir holds the registry payload, not theirs.
    //
    //    The #174 hijack guard covers only the SUFFIX case (local `tekla.dev`
    //    resolving to key `tekla`). An exact id collision — a local fork of a
    //    registry agent, which is the commonest kind — walks past it, because
    //    `index.agents.contains_key(id)` is true.
    check_update_is_not_destructive(id, force, paths, index)?;

    // 1. Resolve the registry key BEFORE touching disk. A spec that maps to no
    //    registry entry fails here, leaving the install intact.
    let key = index
        .resolve_key(id)
        .ok_or_else(|| AwareError::NotFound(format!("agent {id} not in registry")))?
        .to_string();

    // 2. Fetch + extract into scratch (the network-fallible work). `version_pin`
    //    is what makes `update` able to reach a version that is not the newest
    //    (#363) — the resolve happens inside `stage_agent_from_registry`, before
    //    any of the fs work below, so naming a version the registry does not have
    //    fails with the install untouched. That is the whole reason a version
    //    argument belongs on `update` rather than on `install --force`: the
    //    atomic resolve-fetch-validate-then-swap already exists here (#174).
    //    With no version, the newest release this CLI can run (#845).
    let index_entry = index
        .agents
        .get(&key)
        .ok_or_else(|| AwareError::NotFound(format!("agent {key} not in registry")))?;
    let fetched = stage_release(&key, version_pin, paths, index)?;
    let resolved_registry_version = fetched.version.to_owned();
    let release = fetched.release;
    let subdir = fetched.subdir.as_path();
    let expected_digest = release.bundle_digest.clone();

    // 3. Validate the freshly fetched copy before it can replace a good install.
    let manifest_path = subdir.join("manifest.yaml");
    if !manifest_path.is_file() {
        return Err(AwareError::Validation(format!(
            "registry entry {key}: no manifest.yaml in payload"
        )));
    }
    let agent = load_agent(&manifest_path)?;
    crate::registry::index::validate_release_payload(
        &key,
        &resolved_registry_version,
        index_entry,
        release,
        &agent.agent,
        &agent.version,
    )
    .map_err(AwareError::Validation)?;
    crate::registry::index::validate_release_floor(
        &key,
        &resolved_registry_version,
        release,
        agent.minimum_cli_version.as_deref(),
    )
    .map_err(AwareError::Validation)?;
    let issues = validate_agent_on_disk(&agent, subdir);
    if let Some(summary) = error_summary(&issues) {
        return Err(AwareError::Validation(summary));
    }
    let new_name = agent.agent.clone();

    // 4. Guard the suffix fallback. When `id` is not itself a registry key, the
    //    key was inferred from a dotted suffix (`allplan-2024.0` → `allplan-2024`).
    //    That inference only holds if the registry entry actually produces THIS
    //    install id; otherwise `id` is an unrelated agent that merely looks like
    //    `<key>.<suffix>` (e.g. a local `tekla.dev`), and replacing it would
    //    hijack/delete it. Fail non-destructively instead — nothing on disk has
    //    been touched yet (#174).
    if !index.agents.contains_key(id) && new_name != id {
        return Err(AwareError::NotFound(format!("agent {id} not in registry")));
    }

    // ── past this point only local fs work remains ──────────────────────────
    // #627: the new copy is staged inside the swap area — the same volume as
    // `agents/`, a fresh directory per update, so concurrent updates never
    // delete each other's staging and a `cache/` junction to another volume can
    // no longer make the final move cross volumes. Staged, digest-checked,
    // receipted and snapshotted before any lock is taken.
    let staged = swap::Staged::new(paths)?;
    let staging = staged.incoming();
    copy_dir_recursive(subdir, &staging)?;
    // The staged copy came from the registry, whatever the one it replaces came from — record it
    // BEFORE the swap, so the marker lands atomically with the agent it describes (#370).
    let staged_digest = crate::install::integrity::tree_digest(&staging)?;
    let official = index.trust == RegistryTrust::FreshOfficial;
    if official {
        let expected = expected_digest.as_deref().ok_or_else(|| {
            AwareError::Validation(format!(
                "official registry entry {key}@{resolved_registry_version} has no bundle-digest"
            ))
        })?;
        if staged_digest != expected {
            return Err(AwareError::Validation(format!(
                "official registry bundle digest mismatch for {key}@{resolved_registry_version}: expected {expected}, got {staged_digest}"
            )));
        }
    }
    crate::install::provenance::write_required(
        &staging,
        &crate::install::provenance::InstallSource::Registry {
            key: key.clone(),
            version: resolved_registry_version.clone(),
            manifest_agent: Some(agent.agent.clone()),
            manifest_version: Some(agent.version.clone()),
            entry_digest: expected_digest,
            installed_digest: Some(staged_digest.clone()),
            official_source: official,
        },
    )?;
    // #626: the incoming copy is snapshotted before it can replace anything.
    crate::agent_store::snapshot(paths, &staging, guard)?;

    // #627: from here on the swap holds the swap locks of BOTH directories it
    // may replace — `agents/<id>` and, for a suffixed or renamed payload,
    // `agents/<new_name>` — exclusive, sorted, after the store lock. Every check
    // that judges what is about to be replaced runs (again) under those locks.
    let txn = swap::begin(paths, guard, &[id, new_name.as_str()], Some(staged))?;
    check_update_is_not_destructive(id, force, paths, index)?;

    // #370, second route: this replaces TWO directories, and step 0 only judged the
    // first. `new_name` is the PAYLOAD's id, which differs from the spec you typed in
    // two supported shapes — a key that installs under a suffixed id (`allplan-2024`
    // -> `allplan-2024.0`), and an `alias-of` rename. So `update <key>` could delete a
    // local install sitting at `<new_name>` without the guard ever looking at it.
    // Verified before fixing: `update probe` replaced a local fork at
    // `agents/probe-agent/`, exit 0, with the first guard in place.
    //
    // Judged here rather than at step 0 because `new_name` is not known until the payload
    // has been fetched and validated. A refusal drops the transaction, which removes the
    // staging and changes nothing under `agents/`.
    if new_name != id {
        check_update_is_not_destructive(&new_name, force, paths, index)?;
    }
    // The directories the swap will actually move — as the filesystem resolves
    // `agents/<id>` and `agents/<new_name>`, under their on-disk spelling — are
    // each judged too, so no directory is ever replaced unless this check has
    // looked at it under the name it really has (Codex round 3).
    let outgoing_dirs = swap::existing_dirs(paths, &[id, new_name.as_str()])?;
    for dir in &outgoing_dirs {
        if dir != id && *dir != new_name {
            check_update_is_not_destructive(dir, force, paths, index)?;
        }
    }
    // #845, also under the locks: a version-less update that held a newer release back took
    // the newest release this CLI can run, which may be OLDER than the copy it would replace
    // (one installed while it still ran here). `update` never moves an agent backwards on its
    // own; the refusal drops the transaction and names the pinned route that does.
    if let Some(held) = &fetched.held_back {
        check_not_a_step_back(
            paths,
            &outgoing_dirs,
            &agent,
            &key,
            &resolved_registry_version,
            held,
        )?;
    }

    // #626: before anything is moved, every copy the swap will replace —
    // `agents/<id>` and `agents/<new_name>` — is snapshotted into the immutable
    // store and verified. An app approved against the outgoing bytes then keeps
    // running on them after this update. Any failure refuses the update with
    // `agents/` untouched.
    let outgoing = snapshot_outgoing(paths, guard, &outgoing_dirs)?;

    // One journaled swap: each outgoing copy is moved aside whole, the new copy
    // moved in, then the old copies deleted. A crash at any point leaves a
    // complete old or a complete new `agents/<id>`, and the next command that
    // touches the agent finishes or rolls back the swap.
    txn.execute(
        swap::Op::Update,
        Some(&new_name),
        Some(staged_digest),
        outgoing,
    )?;
    Ok(RegistryOutcome {
        agent: new_name,
        registry_version: resolved_registry_version,
        held_back: fetched.held_back,
    })
}

/// #845: refuse a version-less update that would replace a copy of the same agent with an
/// OLDER manifest version, which only happens when a newer release was held back. Judged
/// against every directory the swap would replace, under its locks. Only the same agent's
/// copies are compared: versions of two different agents (a rename's old id) say nothing
/// about each other.
///
/// A copy whose manifest this CLI cannot parse is the likeliest one to be newer — a newer
/// AWARE installed it, in syntax this one does not know — so it is judged by the manifest
/// identity its install receipt recorded, and when there is none the update refuses rather
/// than guess. A directory with no manifest at all holds no agent and is left to the other
/// checks.
fn check_not_a_step_back(
    paths: &Paths,
    outgoing_dirs: &[String],
    incoming: &crate::manifest::Agent,
    key: &str,
    registry_version: &str,
    held: &HeldBack,
) -> Result<(), AwareError> {
    let current = CURRENT_CLI_VERSION;
    let incoming_version = &incoming.version;
    for dir in outgoing_dirs {
        // The physical home copy, through the fenced by-id path like every manifest read (#365).
        let manifest =
            crate::manifest::loader::physical_agent_manifest_path(&paths.agents_dir(), dir)?;
        let root = paths.agents_dir().join(dir);
        let (agent, installed_version) = match load_agent(&manifest) {
            Ok(installed) => (installed.agent, installed.version),
            Err(_) if !manifest.is_file() => continue,
            Err(_) => match crate::install::provenance::read(&root) {
                Some(crate::install::provenance::InstallSource::Registry {
                    manifest_agent: Some(agent),
                    manifest_version: Some(version),
                    ..
                }) => (agent, version),
                _ => {
                    return Err(AwareError::Validation(format!(
                        "[E_AGENT_UPDATE_WOULD_DOWNGRADE] agents/{dir} has a manifest AWARE CLI \
                         {current} cannot read and no install receipt naming its version, so \
                         `aware agent update {key}` cannot tell whether {incoming_version}, the \
                         newest release this CLI can run ({key}@{registry_version}), would move \
                         it backwards; {held}. Upgrade AWARE, or run `aware agent update \
                         {key}@{registry_version}` to replace it deliberately"
                    )));
                }
            },
        };
        if agent != incoming.agent
            || !crate::validate::compare_version_keys(&installed_version, incoming_version).is_gt()
        {
            continue;
        }
        return Err(AwareError::Validation(format!(
            "[E_AGENT_UPDATE_WOULD_DOWNGRADE] {agent} {installed_version} is installed, which is \
             newer than {incoming_version}, the newest release AWARE CLI {current} can run \
             ({key}@{registry_version}); {held}. `aware agent update {key}` leaves {agent} as it \
             is: upgrade AWARE, or run `aware agent update {key}@{registry_version}` to move to \
             {incoming_version} deliberately"
        )));
    }
    Ok(())
}

/// Snapshot every directory an update is about to replace (#626) and return
/// them as the swap's outgoing set (#627), stopping at the first failure. An
/// absent directory is not outgoing. A directory whose manifest reads but does
/// not parse is moved out without a snapshot, with a warning: no lock can
/// resolve to it (the resolver loads the manifest), and
/// `check_update_is_not_destructive` already made the person pass `--force` to
/// replace it. A manifest that cannot be READ is not skipped — it may be the
/// only copy a lock resolves to — and refuses the update before any move.
fn snapshot_outgoing(
    paths: &Paths,
    guard: &RefGuard,
    outgoing_ids: &[String],
) -> Result<Vec<swap::Outgoing>, AwareError> {
    let agents = paths.agents_dir();
    // `outgoing_ids`: the directories as the filesystem resolves them, each
    // once, from `swap::existing_dirs` — an installed `Alpha` updated by a
    // payload `alpha` is ONE directory on a case-insensitive volume, and an
    // unrelated `Alpha` is never one on a case-sensitive volume.
    let mut outgoing = Vec::new();
    for outgoing_id in outgoing_ids.iter().map(String::as_str) {
        // Fenced by-id lookups (#365): a path-shaped id names no agent here.
        let manifest = crate::manifest::loader::physical_agent_manifest_path(&agents, outgoing_id)?;
        let Some(root) = manifest.parent() else {
            continue;
        };
        if crate::agent_store::probe(root)?.is_none() {
            continue; // nothing there: nothing to keep, nothing to move
        }
        let unsnapshotted = || swap::Outgoing {
            id: outgoing_id.to_string(),
            digest: None,
        };
        match crate::manifest::loader::physical_agent_manifest_path(&agents, outgoing_id)
            .and_then(|p| crate::manifest::loader::load_agent(&p))
        {
            Ok(_) => {}
            // A directory with no manifest at all: no lock can pin it.
            Err(AwareError::NotFound(_)) => {
                outgoing.push(unsnapshotted());
                continue;
            }
            Err(AwareError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                outgoing.push(unsnapshotted());
                continue;
            }
            // Present but not an agent manifest: no lock can pin it, and
            // `--force` was required to get here. Say so, then proceed.
            Err(error @ (AwareError::Validation(_) | AwareError::Yaml(_))) => {
                eprintln!(
                    "\u{26a0} agents/{outgoing_id} has no readable agent manifest ({error}); it is replaced without a snapshot"
                );
                outgoing.push(unsnapshotted());
                continue;
            }
            // Could not READ it (a sharing violation, a permission fault): it may
            // be the only copy a lock resolves to, so refuse before moving it.
            Err(error) => {
                return Err(AwareError::Validation(format!(
                    "[E_AGENT_STORE_SNAPSHOT_FAILED] cannot read agents/{outgoing_id} to keep a copy of it before the update replaces it ({error}); nothing was changed — retry once whatever holds it has let go"
                )));
            }
        }
        let package = crate::agent_store::snapshot(paths, root, guard)?;
        outgoing.push(swap::Outgoing {
            id: outgoing_id.to_string(),
            digest: Some(package.digest),
        });
    }
    Ok(outgoing)
}

/// Refuse an `update` that would replace something the registry did not put there (#370).
///
/// Three answers, because there are three states and conflating them is what caused the bug:
///
/// - **Known local** — refuse. The operator installed this from a folder; replacing it with the
///   registry's copy loses work that exists nowhere else.
/// - **Known registry** — proceed. This is what `update` is for.
/// - **Unknown** (installed before the marker existed, or it was lost) — ask the registry a
///   different question: does it publish the version that is installed? A registry install always
///   matches a published key; a local fork almost never does (`0.0.1-my-fork` against `1.3.0`). A
///   mismatch is not proof, so the message says it is inferring — but refusing a maybe beats
///   deleting a maybe, and `--force` is one flag away.
///
/// `--force` overrides all of it, which is what keeps this from being a wall: an operator who
/// genuinely wants the registry's copy over their own says so once.
fn check_update_is_not_destructive(
    id: &str,
    force: bool,
    paths: &Paths,
    index: &Index,
) -> Result<(), AwareError> {
    if force {
        return Ok(());
    }
    // Fenced like every other agent-id join (#365) — and REFUSING, not abstaining.
    //
    // The direction matters at the second call site. `new_name` comes from the PAYLOAD's
    // manifest. `validate_agent` now applies the same portable id grammar before this
    // helper is reached, and this guard remains an independent fence at the destructive
    // path join. Returning Ok for an unsafe id would make the guard abstain on the one
    // input it is least able to trust.
    if !crate::manifest::loader::is_safe_segment(id) {
        return Err(AwareError::NotFound(format!("agent {id} is not installed")));
    }
    let agent_dir = paths.agents_dir().join(id);
    match crate::install::provenance::read(&agent_dir) {
        Some(crate::install::provenance::InstallSource::Local { path }) => {
            Err(AwareError::Conflict(format!(
                "agent {id} was installed from a local folder ({path}), so `update` would replace it with the registry's copy and your local one would be gone. Re-install from that folder to refresh it, or pass --force to take the registry's version instead"
            )))
        }
        Some(crate::install::provenance::InstallSource::Registry { .. }) => Ok(()),
        None => {
            // No marker. Infer from the version, and say that is what we are doing.
            let installed =
                crate::manifest::loader::physical_agent_manifest_path(&paths.agents_dir(), id)
                    .and_then(|p| crate::manifest::loader::load_agent(&p))
                    .ok()
                    .map(|m| m.version);
            let Some(installed) = installed else {
                // NOTHING there is fine — `update` then behaves as an install. A directory
                // that exists but whose manifest will not parse is NOT fine: that is a
                // likelier sign of a hand-edited fork than of a registry install, and
                // deleting it would contradict the rule this function exists to enforce.
                if !agent_dir.exists() {
                    return Ok(());
                }
                return Err(AwareError::Conflict(format!(
                    "there is a directory at agents/{id} whose manifest cannot be read, so `update` cannot tell whether it came from the registry — and replacing it would be unrecoverable if it did not. Fix or remove it, or pass --force to take the registry's version"
                )));
            };
            let published = index
                .resolve_key(id)
                .and_then(|k| index.agents.get(k))
                .is_some_and(|e| e.versions.contains_key(&installed));
            if published {
                return Ok(());
            }
            Err(AwareError::Conflict(format!(
                "agent {id} has version {installed} installed, which the registry does not publish — this looks like a local build, and `update` would replace it with the registry's copy. (This install predates provenance tracking, so that is an inference, not a record.) Re-install from its folder to refresh it, or pass --force to take the registry's version"
            )))
        }
    }
}

/// Extract `subdir` from `tarball` into a fresh dir under `extract_root` and return the
/// agent's source dir. Fails if the archive can't be read (truncated / corrupt gzip or tar)
/// OR does not carry `subdir`. Callers treat both failures identically: a refreshed archive
/// that is corrupt or has advanced past the cached index is replaced by a prior,
/// index-consistent cache when one exists (#270).
fn extract_agent_subdir(
    tarball: &Path,
    extract_root: &Path,
    subdir: &str,
    key: &str,
    version: &str,
) -> Result<PathBuf, AwareError> {
    extract_subdir(tarball, extract_root, subdir)?;
    let dir = extract_root.join(subdir);
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(AwareError::Validation(format!(
            "registry entry {key}@{version}: subdir {subdir} not in tarball"
        )))
    }
}

/// Extract only the entries under `subdir` (the agent's own subtree) from the tarball
/// into `dest`, preserving their archive-relative paths. The substrate tarball is the
/// whole monorepo, so unpacking everything to reach one agent was the dominant install
/// cost (#243); this writes just the agent's files. The gzip stream is read in full
/// (gzip isn't seekable), but that decompress is cheap next to the avoided disk writes.
fn extract_subdir(tarball: &Path, dest: &Path, subdir: &str) -> Result<(), AwareError> {
    std::fs::create_dir_all(dest)?;
    let file = std::fs::File::open(tarball)?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    let want = subdir.trim_end_matches('/');
    let prefix = format!("{want}/");
    // A `fn` (not a closure) so it can be reused across the `map_err` calls below.
    fn map(e: std::io::Error) -> AwareError {
        AwareError::Validation(format!("tarball extract: {e}"))
    }
    for entry in archive.entries().map_err(map)? {
        let mut entry = entry.map_err(map)?;
        let path = entry.path().map_err(map)?.into_owned();
        let raw = path.to_string_lossy();
        // Normalize a leading "./" (some archivers prefix entries with it) before
        // matching; tar paths are '/'-delimited on every platform.
        let p = raw.strip_prefix("./").unwrap_or(&raw);
        // The agent dir itself or anything beneath it.
        if p.trim_end_matches('/') == want || p.starts_with(&prefix) {
            // unpack_in is path-traversal-safe (it refuses to escape `dest`).
            entry.unpack_in(dest).map_err(map)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{IndexEntry, VersionEntry};
    use std::collections::BTreeMap;
    use std::io::Write;

    #[test]
    fn staged_registry_install_validates_before_promotion() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("extracted/probe");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("manifest.yaml"),
            "agent: probe\nversion: 1.0.0\ndescription: Missing skill fixture.\nstateful: false\nlicense: MIT\ntransport:\n  cli:\n    binary: probe\ncommands:\n  ping:\n    lifecycle: single\n    description: Ping.\nskills:\n  - absent.md\n",
        )
        .unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let entry = IndexEntry::default();
        let release = VersionEntry {
            minimum_cli_version: None,
            tarball: "unused".into(),
            subdir: "unused".into(),
            manifest_agent: Some("probe".into()),
            manifest_version: Some("1.0.0".into()),
            bundle_digest: None,
        };

        let error = stage_registry_tree(
            &src,
            &paths,
            &ReleaseCheck {
                trust: RegistryTrust::Unverified,
                key: "probe",
                registry_version: "1.0.0",
                index_entry: &entry,
                release: &release,
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("absent.md"), "{error}");
        assert!(!paths.agents_dir().join("probe").exists());
        assert!(crate::install::swap::leftover_txn_dirs(&paths).is_empty());
    }

    #[test]
    fn registry_install_rejects_agent_requiring_a_newer_cli_before_promotion() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("extracted/future-agent");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(
            src.join("manifest.yaml"),
            "agent: future-agent\nversion: 1.0.0\ndescription: future\nstateful: false\n\
             status: requires-runtime\nminimum-cli-version: 999.0.0\nlicense: MIT\n\
             transport: { builtin: {} }\ncommands: { run: { lifecycle: single, description: x } }\n",
        )
        .unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let entry = IndexEntry::default();
        let release = VersionEntry {
            minimum_cli_version: None,
            tarball: "unused".into(),
            subdir: "unused".into(),
            manifest_agent: Some("future-agent".into()),
            manifest_version: Some("1.0.0".into()),
            bundle_digest: None,
        };

        let error = stage_registry_tree(
            &src,
            &paths,
            &ReleaseCheck {
                trust: RegistryTrust::Unverified,
                key: "future-agent",
                registry_version: "1.0.0",
                index_entry: &entry,
                release: &release,
            },
        )
        .unwrap_err();

        assert!(
            error.to_string().contains("E_AGENT_RUNTIME_TOO_OLD"),
            "{error}"
        );
        assert!(!paths.agents_dir().join("future-agent").exists());
        assert!(crate::install::swap::leftover_txn_dirs(&paths).is_empty());
    }

    #[test]
    fn the_shared_cache_is_published_whole_with_no_temp_left_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("download.tar.gz");
        let cache = tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let cache_file = cache.join("tarball-x.tar.gz");
        std::fs::write(&cache_file, b"old archive").unwrap();
        std::fs::write(&source, b"new archive").unwrap();

        publish_cache_file(&source, &cache_file);

        assert_eq!(std::fs::read(&cache_file).unwrap(), b"new archive");
        let names: Vec<String> = std::fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["tarball-x.tar.gz".to_string()]);

        // Interrupted between its copy and its rename (the window a plain copy
        // onto the cache name would expose half-written): the cache still holds
        // the whole old archive, and the temp copy is gone.
        std::fs::write(&source, b"newer archive").unwrap();
        CACHE_PUBLISH_FAULT.with(|fault| fault.set(true));
        publish_cache_file(&source, &cache_file);
        CACHE_PUBLISH_FAULT.with(|fault| fault.set(false));
        assert_eq!(std::fs::read(&cache_file).unwrap(), b"new archive");
        let names: Vec<String> = std::fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["tarball-x.tar.gz".to_string()]);
    }

    #[test]
    fn tarball_cache_name_shares_one_file_per_url_and_snapshot() {
        let url = "https://github.com/aware-aeco/aware/archive/refs/heads/main.tar.gz";
        // Two different agents in the SAME registry snapshot share one cache file (#243).
        assert_eq!(
            tarball_cache_name(url, "2026-06-16T00:00:00Z"),
            tarball_cache_name(url, "2026-06-16T00:00:00Z"),
        );
        // A new index snapshot (different content fingerprint) rotates the key → fresh download.
        assert_ne!(
            tarball_cache_name(url, "fingerprint-a"),
            tarball_cache_name(url, "fingerprint-b"),
        );
        // A different tarball URL → a different cache file.
        assert_ne!(
            tarball_cache_name(url, "snap"),
            tarball_cache_name("file:///tmp/other.tar.gz", "snap"),
        );
        // Domain separation: (url+"\0"+ts) can't collide across a boundary shift.
        assert_ne!(tarball_cache_name("ab", "c"), tarball_cache_name("a", "bc"));
        let name = tarball_cache_name(url, "snap");
        assert!(name.starts_with("tarball-") && name.ends_with(".tar.gz"));
    }

    #[test]
    fn extract_subdir_extracts_only_the_requested_subtree() {
        // Build a tarball with two sibling agent dirs (plus a prefix-lookalike that must
        // NOT match) and confirm extract_subdir writes only the requested one — the whole
        // point of #243's fix (don't unpack the rest of the monorepo).
        let tmp = tempfile::tempdir().unwrap();
        let tarball = tmp.path().join("multi.tar.gz");
        {
            let enc = flate2::write::GzEncoder::new(
                std::fs::File::create(&tarball).unwrap(),
                flate2::Compression::default(),
            );
            let mut tar = tar::Builder::new(enc);
            for path in [
                "root/20-agents/alpha/manifest.yaml",
                "root/20-agents/alpha/skills/a.md",
                "root/20-agents/beta/manifest.yaml",
                "root/20-agents/alpha-extra/manifest.yaml", // prefix lookalike — must NOT match
            ] {
                let body = b"x";
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o644);
                h.set_cksum();
                tar.append_data(&mut h, path, &body[..]).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }

        let dest = tmp.path().join("out");
        extract_subdir(&tarball, &dest, "root/20-agents/alpha").unwrap();

        assert!(dest.join("root/20-agents/alpha/manifest.yaml").is_file());
        assert!(dest.join("root/20-agents/alpha/skills/a.md").is_file());
        // The sibling and the prefix-lookalike must be absent.
        assert!(!dest.join("root/20-agents/beta").exists());
        assert!(!dest.join("root/20-agents/alpha-extra").exists());
    }

    /// The `version:` of the Tekla manifest every fixture tarball here packs. A registry entry
    /// that should match the packed payload takes its `manifest-version` from this, so bumping
    /// the real agent never needs these tests edited; an entry meant to MISmatch must still say
    /// so with a literal of its own.
    fn packed_tekla_version() -> String {
        let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let text =
            std::fs::read_to_string(repo.join("20-agents/aeco/engineering/tekla/manifest.yaml"))
                .unwrap();
        let agent: crate::manifest::Agent = serde_yaml::from_str(&text).unwrap();
        agent.version
    }

    fn make_test_tarball(path: &Path) {
        let tar_gz = std::fs::File::create(path).unwrap();
        let enc = flate2::write::GzEncoder::new(tar_gz, flate2::Compression::default());
        let mut tar = tar::Builder::new(enc);

        let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let manifest_text =
            std::fs::read_to_string(repo.join("20-agents/aeco/engineering/tekla/manifest.yaml"))
                .unwrap();

        let mut h = tar::Header::new_gnu();
        h.set_size(manifest_text.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(
            &mut h,
            "aware-main/20-agents/tekla/manifest.yaml",
            manifest_text.as_bytes(),
        )
        .unwrap();

        let agent: crate::manifest::Agent = serde_yaml::from_str(&manifest_text).unwrap();
        let skills_src = repo.join("20-agents/aeco/engineering/tekla/skills");
        for skill in &agent.skills {
            let body = std::fs::read_to_string(skills_src.join(skill)).unwrap();
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(
                &mut h,
                format!("aware-main/20-agents/tekla/skills/{skill}"),
                body.as_bytes(),
            )
            .unwrap();
        }

        let gz_writer = tar.into_inner().unwrap();
        let mut file = gz_writer.finish().unwrap();
        file.flush().unwrap();
    }

    #[test]
    fn installs_from_local_tarball() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball = tmp.path().join("tekla.tar.gz");
        make_test_tarball(&tarball);

        let mut versions = BTreeMap::new();
        versions.insert(
            "2025.0.1".into(),
            VersionEntry {
                minimum_cli_version: None,
                bundle_digest: None,
                tarball: format!("file://{}", tarball.display()),
                subdir: "aware-main/20-agents/tekla".into(),
                manifest_agent: Some("tekla".into()),
                manifest_version: Some(packed_tekla_version()),
            },
        );
        let mut agents = BTreeMap::new();
        agents.insert(
            "tekla".into(),
            IndexEntry {
                versions,
                ..Default::default()
            },
        );
        let index = Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "x".into(),
            agents,
            bundles: BTreeMap::new(),
        };

        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let installed = install_agent_from_registry(
            "tekla",
            None,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        assert_eq!(installed.agent, "tekla");
        assert!(aware.join("agents/tekla/manifest.yaml").is_file());
    }

    fn tekla_index(
        tarball: &Path,
        manifest_agent: Option<&str>,
        manifest_version: Option<&str>,
    ) -> Index {
        let mut release = serde_json::json!({
            "tarball": format!("file://{}", tarball.display()),
            "subdir": "aware-main/20-agents/tekla"
        });
        if let Some(agent) = manifest_agent {
            release["manifest-agent"] = agent.into();
        }
        if let Some(version) = manifest_version {
            release["manifest-version"] = version.into();
        }
        let raw = serde_json::to_vec(&serde_json::json!({
            "version": "1.0",
            "updated-at": "x",
            "agents": { "tekla": { "versions": { "2025.0.1": release } } },
            "bundles": {}
        }))
        .unwrap();
        Index::parse(raw.as_slice()).unwrap()
    }

    #[test]
    fn install_refuses_a_payload_with_the_wrong_declared_manifest_version() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball = tmp.path().join("tekla.tar.gz");
        make_test_tarball(&tarball);
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let index = tekla_index(&tarball, Some("tekla"), Some("999.0.0"));

        let error = install_agent_from_registry(
            "tekla",
            Some("2025.0.1"),
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap_err();

        let message = error.to_string();
        assert!(message.contains("tekla@2025.0.1"), "{message}");
        assert!(message.contains("999.0.0"), "{message}");
        assert!(message.contains("payload declares"), "{message}");
        assert!(!paths.agents_dir().join("tekla").exists());
    }

    #[test]
    fn update_refuses_a_payload_with_the_wrong_declared_manifest_agent_before_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let tarball = tmp.path().join("tekla.tar.gz");
        make_test_tarball(&tarball);
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let initial = tekla_index(
            &tarball,
            Some("tekla"),
            Some(packed_tekla_version().as_str()),
        );
        install_agent_from_registry(
            "tekla",
            None,
            &paths,
            &initial,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        let sentinel = paths.agents_dir().join("tekla/keep-me.txt");
        std::fs::write(&sentinel, "original install").unwrap();

        let mismatched = tekla_index(
            &tarball,
            Some("different-agent"),
            Some(packed_tekla_version().as_str()),
        );
        let error = update_agent_from_registry(
            "tekla",
            None,
            false,
            &paths,
            &mismatched,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap_err();

        let message = error.to_string();
        assert!(message.contains("tekla@2025.0.1"), "{message}");
        assert!(message.contains("different-agent"), "{message}");
        assert!(message.contains("unrelated manifest-agent"), "{message}");
        assert_eq!(
            std::fs::read_to_string(sentinel).unwrap(),
            "original install"
        );
    }

    /// Build a `main`-archive-shaped tarball holding the named agents, each a copy of
    /// the real tekla agent renamed and placed at `aware-main/20-agents/<name>` — close
    /// enough to the substrate's monorepo archive to drive a real install + validation.
    fn write_repo_tarball(path: &Path, agent_names: &[&str]) {
        let enc = flate2::write::GzEncoder::new(
            std::fs::File::create(path).unwrap(),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(enc);

        let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let tekla_manifest =
            std::fs::read_to_string(repo.join("20-agents/aeco/engineering/tekla/manifest.yaml"))
                .unwrap();
        let agent: crate::manifest::Agent = serde_yaml::from_str(&tekla_manifest).unwrap();
        let skills_src = repo.join("20-agents/aeco/engineering/tekla/skills");

        let header = |len: usize| {
            let mut h = tar::Header::new_gnu();
            h.set_size(len as u64);
            h.set_mode(0o644);
            h.set_cksum();
            h
        };

        for &name in agent_names {
            // Rename the `agent:` value (line 1) so each subdir is a distinct, valid agent.
            let mut lines: Vec<String> = tekla_manifest.lines().map(str::to_string).collect();
            lines[0] = format!("agent: {name}");
            let manifest = lines.join("\n") + "\n";
            tar.append_data(
                &mut header(manifest.len()),
                format!("aware-main/20-agents/{name}/manifest.yaml"),
                manifest.as_bytes(),
            )
            .unwrap();
            for skill in &agent.skills {
                let body = std::fs::read_to_string(skills_src.join(skill)).unwrap();
                tar.append_data(
                    &mut header(body.len()),
                    format!("aware-main/20-agents/{name}/skills/{skill}"),
                    body.as_bytes(),
                )
                .unwrap();
            }
        }
        let mut file = tar.into_inner().unwrap().finish().unwrap();
        file.flush().unwrap();
    }

    #[test]
    fn update_migrates_an_aliased_rename_to_the_new_id() {
        // #256, end to end through the real update path. An agent installed under its
        // OLD id is renamed in the registry by keeping the old key as an `alias-of` the
        // new id, with its subdir pointed at the new agent's payload. `aware agent
        // update <old>` must then MIGRATE the install to the new id (old folder gone,
        // new folder present) — exactly the option-2 behavior the issue relies on.
        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());

        let entry = |subdir: &str| {
            let mut versions = BTreeMap::new();
            versions.insert(
                "0.1.0".to_string(),
                VersionEntry {
                    minimum_cli_version: None,
                    bundle_digest: None,
                    tarball: url.clone(),
                    subdir: subdir.to_string(),
                    manifest_agent: subdir.rsplit('/').next().map(str::to_owned),
                    manifest_version: Some(packed_tekla_version()),
                },
            );
            versions
        };

        // 1. Before the rename: install the agent under its OLD id.
        write_repo_tarball(&archive, &["steel-detailer-aisc"]);
        let mut before_agents = BTreeMap::new();
        before_agents.insert(
            "steel-detailer-aisc".to_string(),
            IndexEntry {
                versions: entry("aware-main/20-agents/steel-detailer-aisc"),
                ..Default::default()
            },
        );
        let before = Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "2026-06-18T00:00:00Z".into(),
            agents: before_agents,
            bundles: BTreeMap::new(),
        };
        assert_eq!(
            install_agent_from_registry(
                "steel-detailer-aisc",
                None,
                &paths,
                &before,
                &crate::agent_store::open(&paths).unwrap()
            )
            .unwrap()
            .agent,
            "steel-detailer-aisc"
        );
        assert!(
            aware
                .join("agents/steel-detailer-aisc/manifest.yaml")
                .is_file()
        );

        // 2. The rename ships: the archive now carries the NEW agent, and the index
        //    keeps the old key as an alias whose subdir points at the new payload.
        write_repo_tarball(&archive, &["steel-detailer-us"]);
        let mut after_agents = BTreeMap::new();
        after_agents.insert(
            "steel-detailer-us".to_string(),
            IndexEntry {
                versions: entry("aware-main/20-agents/steel-detailer-us"),
                ..Default::default()
            },
        );
        after_agents.insert(
            "steel-detailer-aisc".to_string(),
            IndexEntry {
                versions: entry("aware-main/20-agents/steel-detailer-us"),
                alias_of: Some("steel-detailer-us".to_string()),
                deprecated: false,
            },
        );
        let after = Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "2026-06-20T00:00:00Z".into(),
            agents: after_agents,
            bundles: BTreeMap::new(),
        };

        // 3. Updating the OLD install migrates it to the new id.
        let migrated = update_agent_from_registry(
            "steel-detailer-aisc",
            None,
            false,
            &paths,
            &after,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        assert_eq!(migrated.agent, "steel-detailer-us");
        assert!(
            aware
                .join("agents/steel-detailer-us/manifest.yaml")
                .is_file(),
            "the install now lives under the new id"
        );
        assert!(
            !aware.join("agents/steel-detailer-aisc").exists(),
            "the old id folder is gone — no duplicate install"
        );
    }

    /// Like `write_repo_tarball` but for a single `alpha` agent whose `display-name`
    /// carries a caller-chosen marker, so a test can tell one archive *state* from
    /// another while the registry index stays byte-identical (same fingerprint).
    fn write_alpha_archive(path: &Path, display_marker: &str) {
        write_alpha_archive_as(path, "alpha", display_marker);
    }

    fn write_alpha_archive_as(path: &Path, manifest_agent: &str, display_marker: &str) {
        let enc = flate2::write::GzEncoder::new(
            std::fs::File::create(path).unwrap(),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(enc);

        let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let tekla_manifest =
            std::fs::read_to_string(repo.join("20-agents/aeco/engineering/tekla/manifest.yaml"))
                .unwrap();
        let agent: crate::manifest::Agent = serde_yaml::from_str(&tekla_manifest).unwrap();
        let skills_src = repo.join("20-agents/aeco/engineering/tekla/skills");

        let header = |len: usize| {
            let mut h = tar::Header::new_gnu();
            h.set_size(len as u64);
            h.set_mode(0o644);
            h.set_cksum();
            h
        };

        // Rename `agent:` → alpha and stamp `display-name:` with the marker (both single lines).
        let manifest = tekla_manifest
            .lines()
            .map(|l| {
                if l.starts_with("agent:") {
                    format!("agent: {manifest_agent}")
                } else if l.starts_with("display-name:") {
                    format!("display-name: {display_marker}")
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        tar.append_data(
            &mut header(manifest.len()),
            "aware-main/20-agents/alpha/manifest.yaml",
            manifest.as_bytes(),
        )
        .unwrap();
        for skill in &agent.skills {
            let body = std::fs::read_to_string(skills_src.join(skill)).unwrap();
            tar.append_data(
                &mut header(body.len()),
                format!("aware-main/20-agents/alpha/skills/{skill}"),
                body.as_bytes(),
            )
            .unwrap();
        }
        let mut file = tar.into_inner().unwrap().finish().unwrap();
        file.flush().unwrap();
    }

    /// A registry index carrying a single `alpha` agent backed by `url`. Used to prove
    /// cache behavior across archive states that leave the index byte-identical (#270).
    fn single_alpha_index(url: &str) -> Index {
        let mut versions = BTreeMap::new();
        versions.insert(
            "1".to_string(),
            VersionEntry {
                minimum_cli_version: None,
                bundle_digest: None,
                tarball: url.to_string(),
                subdir: "aware-main/20-agents/alpha".to_string(),
                manifest_agent: Some("alpha".into()),
                manifest_version: Some(packed_tekla_version()),
            },
        );
        let mut agents = BTreeMap::new();
        agents.insert(
            "alpha".to_string(),
            IndexEntry {
                versions,
                ..Default::default()
            },
        );
        Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "2026-06-25T00:00:00Z".into(),
            agents,
            bundles: BTreeMap::new(),
        }
    }

    /// Codex round 3 (P1): on a case-SENSITIVE filesystem, `update alpha` with
    /// no `agents/alpha` but an unrelated LOCAL `agents/Alpha` behaves as an
    /// install of `alpha` and never moves, judges as its own, or deletes
    /// `Alpha`.
    #[test]
    fn an_update_never_replaces_a_differently_cased_agent_on_a_case_sensitive_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let agents = paths.agents_dir();
        std::fs::create_dir_all(&agents).unwrap();
        if cfg!(windows)
            && !std::process::Command::new("fsutil.exe")
                .args(["file", "setCaseSensitiveInfo"])
                .arg(&agents)
                .arg("enable")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            eprintln!("[skip] no case-sensitive directory available here");
            return;
        }
        std::fs::create_dir(agents.join("Probe")).unwrap();
        let sensitive = !agents.join("probe").exists();
        std::fs::remove_dir(agents.join("Probe")).unwrap();
        if !sensitive {
            eprintln!("[skip] this filesystem folds case");
            return;
        }
        // A local install that happens to be called `Alpha`.
        let local = agents.join("Alpha");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(
            local.join("manifest.yaml"),
            "agent: Alpha\nversion: 0.0.1-mine\ndescription: x\nstateful: false\nlicense: MIT\n\
             transport:\n  cli:\n    binary: aware-alpha\ncommands: {}\n",
        )
        .unwrap();
        std::fs::write(local.join("my-work.txt"), "exists nowhere else").unwrap();
        crate::install::provenance::write_required(
            &local,
            &crate::install::provenance::InstallSource::Local {
                path: "C:/my/alpha".into(),
            },
        )
        .unwrap();
        let before = tree_bytes(&local);

        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        write_alpha_archive(&archive, "REGISTRY");
        let index = single_alpha_index(&url);
        let updated = update_agent_from_registry(
            "alpha",
            None,
            false,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        );
        assert_eq!(
            updated
                .map(|outcome| outcome.agent)
                .map_err(|e| e.to_string()),
            Ok("alpha".to_string()),
            "`update alpha` installs alpha"
        );
        assert_eq!(tree_bytes(&local), before, "agents/Alpha is untouched");
        assert!(agents.join("alpha/manifest.yaml").is_file());
    }

    #[test]
    fn identity_mismatch_is_rejected_before_the_download_enters_shared_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        write_alpha_archive_as(&archive, "other-agent", "MISMATCH");

        let mut index = single_alpha_index(&url);
        let release = index
            .agents
            .get_mut("alpha")
            .unwrap()
            .versions
            .get_mut("1")
            .unwrap();
        release.manifest_agent = Some("alpha".into());
        release.manifest_version = Some(packed_tekla_version());

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));
        let error = stage_agent_from_registry("alpha", None, &paths, &index).unwrap_err();
        assert!(
            error.to_string().contains("expects manifest-agent alpha"),
            "{error}"
        );
        assert!(
            !cache_file.exists(),
            "a semantically mismatched payload must never enter the shared cache"
        );
    }

    #[test]
    fn official_digest_mismatch_is_rejected_before_the_download_enters_shared_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        write_alpha_archive(&archive, "IDENTITY-MATCHES-BUT-CONTENT-DOES-NOT");

        let mut index = single_alpha_index(&url);
        index.trust = RegistryTrust::FreshOfficial;
        index
            .agents
            .get_mut("alpha")
            .unwrap()
            .versions
            .get_mut("1")
            .unwrap()
            .bundle_digest = Some(format!("sha256:{}", "a".repeat(64)));

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));
        let error = stage_agent_from_registry("alpha", None, &paths, &index).unwrap_err();
        assert!(
            error.to_string().contains("bundle digest mismatch"),
            "{error}"
        );
        assert!(
            !cache_file.exists(),
            "an identity-matching payload with the wrong official digest must never enter the shared cache"
        );
    }

    #[test]
    fn official_digest_mismatch_in_fresh_shared_cache_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        write_alpha_archive(&archive, "SOURCE-WOULD-BE-VALIDATED-IF-FETCHED");

        let mut index = single_alpha_index(&url);
        index.trust = RegistryTrust::FreshOfficial;
        index
            .agents
            .get_mut("alpha")
            .unwrap()
            .versions
            .get_mut("1")
            .unwrap()
            .bundle_digest = Some(format!("sha256:{}", "a".repeat(64)));

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));
        std::fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        write_alpha_archive(&cache_file, "IDENTITY-MATCHES-BUT-CACHE-WAS-MODIFIED");

        let error = stage_agent_from_registry("alpha", None, &paths, &index).unwrap_err();
        assert!(
            error.to_string().contains("bundle digest mismatch"),
            "a fresh shared cache must receive the same full release validation as a download: {error}"
        );
    }

    #[test]
    fn invalid_fallback_cache_is_rejected_after_refresh_extraction_fails() {
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());

        let mut index = single_alpha_index(&url);
        index.trust = RegistryTrust::FreshOfficial;
        index
            .agents
            .get_mut("alpha")
            .unwrap()
            .versions
            .get_mut("1")
            .unwrap()
            .bundle_digest = Some(format!("sha256:{}", "a".repeat(64)));

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));
        std::fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        write_alpha_archive(&cache_file, "IDENTITY-MATCHES-BUT-FALLBACK-WAS-MODIFIED");
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();

        std::fs::write(&archive, b"not a gzip stream").unwrap();
        let error = stage_agent_from_registry("alpha", None, &paths, &index).unwrap_err();
        assert!(
            error.to_string().contains("bundle digest mismatch"),
            "a cache selected after a failed refresh must still receive full release validation: {error}"
        );
    }

    #[test]
    fn identity_mismatch_refresh_falls_back_to_the_known_good_cache() {
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("aware"),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        let mut index = single_alpha_index(&url);
        let release = index
            .agents
            .get_mut("alpha")
            .unwrap()
            .versions
            .get_mut("1")
            .unwrap();
        release.manifest_agent = Some("alpha".into());
        release.manifest_version = Some(packed_tekla_version());

        write_alpha_archive(&archive, "KNOWN-GOOD");
        let (_first_guard, first) =
            stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(first.join("manifest.yaml"))
                .unwrap()
                .contains("KNOWN-GOOD")
        );

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();
        write_alpha_archive_as(&archive, "other-agent", "MISMATCH");

        let (_second_guard, second) =
            stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(second.join("manifest.yaml"))
                .unwrap()
                .contains("KNOWN-GOOD"),
            "a semantically raced refresh must fall back to the release-bound cache"
        );
    }

    #[test]
    fn stale_tarball_cache_self_refreshes_after_ttl_even_when_index_unchanged() {
        // #270: a manifest change made INSIDE the rolling `main.tar.gz` that leaves
        // `registry-index.json` byte-identical does not rotate the snapshot fingerprint,
        // so the fingerprint key alone can never bust the tarball cache. The cache has no
        // per-agent re-download budget (that is the #243 optimization), so without a TTL
        // the stale archive is served forever. This proves the tarball cache self-refreshes
        // once it ages past CACHE_TTL — the same 1h lever the index/catalog already pull.
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };

        // One archive file = the single mutable `main` archive URL over time.
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());

        // An index that does NOT change between the two archive states → identical fingerprint.
        let index = single_alpha_index(&url);

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));

        // v1 of the archive: alpha carries marker DISPLAY-V1. Stage it → caches v1.
        write_alpha_archive(&archive, "DISPLAY-V1");
        let (_g1, sub1) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(sub1.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1")
        );
        assert!(cache_file.is_file(), "the tarball was cached");

        // The manifest inside the SAME archive flips, but the index is byte-identical.
        write_alpha_archive(&archive, "DISPLAY-V2");

        // Within TTL the warm cache is still served (bounded staleness, by design — the
        // fingerprint key cannot see a change that lives inside the archive).
        let (_g2, sub2) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(sub2.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1"),
            "a fresh cache is reused — the fingerprint key cannot bust an in-archive change"
        );

        // Age the cache past the TTL → the next stage must re-pull the now-current archive.
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();

        let (_g3, sub3) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(sub3.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V2"),
            "#270: once the tarball cache ages past CACHE_TTL it self-refreshes despite an unchanged index"
        );
    }

    #[test]
    fn stale_tarball_cache_is_reused_when_refresh_fails_offline() {
        // Codex review of #270: a TTL that SKIPS a present cache must not turn a
        // transient-network / offline install into a hard failure. When the tarball is
        // stale AND the source is unreachable, fall back to the stale cache (as
        // `fetch_index` does for the index) rather than erroring — a stale install beats
        // no install.
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        let index = single_alpha_index(&url);

        // Warm the cache from the live source.
        write_alpha_archive(&archive, "DISPLAY-V1");
        let (_g1, _s1) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));

        // Age the cache past the TTL AND make the source unreachable (offline).
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();
        std::fs::remove_file(&archive).unwrap();

        // The install still succeeds, served from the stale-but-present cache.
        let (_g2, s2) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(s2.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1"),
            "offline + stale cache: fall back to the cache instead of failing the install"
        );
    }

    #[test]
    fn ttl_refresh_falls_back_to_prior_cache_when_archive_outran_the_index() {
        // Codex review of #270: installs resolve against a CACHED index (1h TTL). A TTL
        // tarball refresh can pull the rolling `main.tar.gz` at a snapshot that advanced PAST
        // that cached index — to one where this agent's subdir moved — so the fresh archive no
        // longer carries `entry.subdir`. That must NOT fail the install (the prior cache was
        // consistent with the cached index) and must NOT poison the snapshot's cache file.
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        // The cached index keeps alpha at its original subdir (fingerprint frozen).
        let index = single_alpha_index(&url);

        // Warm the cache from an archive that carries alpha.
        write_alpha_archive(&archive, "DISPLAY-V1");
        let (_g1, _s1) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));

        // The rolling archive advances PAST the cached index: alpha's subdir is gone (only an
        // unrelated `beta` remains). Age the tarball cache so a refresh is triggered.
        write_repo_tarball(&archive, &["beta"]);
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();

        // The install still succeeds, served from the prior (index-consistent) cache.
        let (_g2, s2) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(s2.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1"),
            "archive outran the index: fall back to the prior cache, don't fail the install"
        );

        // The cache was NOT poisoned with the alpha-less archive — alpha is still installable.
        let (_g3, s3) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(s3.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1"),
            "the raced archive must not overwrite the snapshot's good cache file"
        );
    }

    #[test]
    fn ttl_refresh_falls_back_to_prior_cache_when_refresh_is_corrupt() {
        // Codex review of #270: a TTL refresh whose source returns a truncated/garbage body
        // (a transient bad response, or a local archive caught mid-write) must not fail an
        // install a prior cache could satisfy — an extraction error falls back to the cache
        // just like a moved subdir does.
        use crate::registry::fetch::CACHE_TTL;
        use std::time::{Duration, SystemTime};

        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        let index = single_alpha_index(&url);

        // Warm the cache from a good archive.
        write_alpha_archive(&archive, "DISPLAY-V1");
        let (_g1, _s1) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();

        let cache_file = paths
            .cache_dir()
            .join("agents")
            .join(tarball_cache_name(&url, &index.snapshot_fingerprint()));

        // The source is now garbage (not a valid gzip stream); age the cache to force a refresh.
        std::fs::write(&archive, b"not a gzip stream").unwrap();
        let stale = SystemTime::now()
            .checked_sub(CACHE_TTL + Duration::from_secs(60))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&cache_file)
            .unwrap()
            .set_modified(stale)
            .unwrap();

        // The install still succeeds, served from the prior cache instead of erroring.
        let (_g2, s2) = stage_agent_from_registry("alpha", None, &paths, &index).unwrap();
        assert!(
            std::fs::read_to_string(s2.join("manifest.yaml"))
                .unwrap()
                .contains("DISPLAY-V1"),
            "corrupt refresh: fall back to the prior cache, don't fail the install"
        );
    }

    #[test]
    fn install_busts_cache_when_index_grows_even_with_frozen_updated_at() {
        // The #254 end-to-end regression. The shared `main` archive is a MUTABLE ref:
        // its content changes when an agent merges, but the URL is constant. The old
        // cache key was sha256(url + index.updated_at); once `updated-at` froze, a
        // newly-added agent's subdir stayed absent from the cached archive forever →
        // `subdir not in tarball`, no self-recovery. Keying on the index's content
        // fingerprint busts the cache the instant the installable set grows.
        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };

        // One shared tarball file = the single `main` archive URL over time.
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());

        let index_with = |names: &[&str], updated_at: &str| {
            let mut agents = BTreeMap::new();
            for n in names {
                let mut versions = BTreeMap::new();
                versions.insert(
                    "1".to_string(),
                    VersionEntry {
                        minimum_cli_version: None,
                        bundle_digest: None,
                        tarball: url.clone(),
                        subdir: format!("aware-main/20-agents/{n}"),
                        manifest_agent: Some((*n).to_string()),
                        manifest_version: Some(packed_tekla_version()),
                    },
                );
                agents.insert(
                    (*n).to_string(),
                    IndexEntry {
                        versions,
                        ..Default::default()
                    },
                );
            }
            Index {
                trust: Default::default(),
                version: "1.0".into(),
                updated_at: updated_at.into(),
                agents,
                bundles: BTreeMap::new(),
            }
        };

        // v1: only `alpha` exists on main. Install it → caches the v1 archive.
        write_repo_tarball(&archive, &["alpha"]);
        let v1 = index_with(&["alpha"], "2026-06-10T00:00:00Z");
        assert_eq!(
            install_agent_from_registry(
                "alpha",
                None,
                &paths,
                &v1,
                &crate::agent_store::open(&paths).unwrap()
            )
            .unwrap()
            .agent,
            "alpha"
        );

        // main advances: `beta` merges. The archive content changes; the URL does not;
        // and (the bug) `updated-at` is left FROZEN at the v1 value.
        write_repo_tarball(&archive, &["alpha", "beta"]);
        let v2 = index_with(&["alpha", "beta"], "2026-06-10T00:00:00Z");

        // The OLD key (updated_at) would NOT rotate — same value → stale cache reused.
        assert_eq!(
            tarball_cache_name(&url, &v1.updated_at),
            tarball_cache_name(&url, &v2.updated_at),
            "frozen updated-at: the old key could not bust the cache (the bug)"
        );
        // The NEW key (snapshot fingerprint) rotates the moment the set grows.
        assert_ne!(
            tarball_cache_name(&url, &v1.snapshot_fingerprint()),
            tarball_cache_name(&url, &v2.snapshot_fingerprint()),
            "the snapshot fingerprint busts the cache when an agent is added (the fix)"
        );

        // End to end: installing the newly-added agent now succeeds against the fresh
        // archive instead of failing with `subdir not in tarball`.
        assert_eq!(
            install_agent_from_registry(
                "beta",
                None,
                &paths,
                &v2,
                &crate::agent_store::open(&paths).unwrap()
            )
            .unwrap()
            .agent,
            "beta"
        );
        assert!(aware.join("agents/beta/manifest.yaml").is_file());
    }

    // ── #626: snapshots before promotion and before removal ──────────────────

    /// Every file under `dir`, by relative path → bytes. Byte-identity of
    /// `agents/*` is the property a refused update must keep.
    fn tree_bytes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        crate::fs::plain_files_under(dir, "test tree")
            .unwrap()
            .into_iter()
            .map(|(relative, path)| (relative, std::fs::read(path).unwrap()))
            .collect()
    }

    fn installed_tekla(tmp: &Path) -> (Paths, Index) {
        let tarball = tmp.join("tekla.tar.gz");
        make_test_tarball(&tarball);
        let paths = Paths {
            aware_home: tmp.join("aware"),
        };
        let index = tekla_index(
            &tarball,
            Some("tekla"),
            Some(packed_tekla_version().as_str()),
        );
        install_agent_from_registry(
            "tekla",
            None,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        (paths, index)
    }

    #[test]
    fn install_snapshots_the_staged_tree_before_promotion() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, _) = installed_tekla(tmp.path());
        let installed = paths.agents_dir().join("tekla");
        let digest = crate::install::integrity::tree_digest(&installed).unwrap();
        let key = crate::agent_store::receipt_key(&installed).unwrap();
        let package = crate::agent_store::digest_container(&paths, "tekla", &digest)
            .unwrap()
            .join(&key);
        assert!(
            crate::agent_store::verify_package(&package, "tekla", &digest, &key).is_ok(),
            "the installed bytes, receipt included, are in the store"
        );
    }

    #[test]
    fn a_staged_snapshot_failure_installs_nothing() {
        for step in [
            crate::agent_store::FaultStep::Copy,
            crate::agent_store::FaultStep::Recheck,
            crate::agent_store::FaultStep::Rename,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let tarball = tmp.path().join("tekla.tar.gz");
            make_test_tarball(&tarball);
            let paths = Paths {
                aware_home: tmp.path().join("aware"),
            };
            let index = tekla_index(
                &tarball,
                Some("tekla"),
                Some(packed_tekla_version().as_str()),
            );
            crate::agent_store::inject_fault(0, step);
            let error = install_agent_from_registry(
                "tekla",
                None,
                &paths,
                &index,
                &crate::agent_store::open(&paths).unwrap(),
            );
            crate::agent_store::clear_fault();
            assert!(error.is_err(), "{step:?}");
            assert!(!paths.agents_dir().join("tekla").exists(), "{step:?}");
            assert!(
                crate::install::swap::leftover_txn_dirs(&paths).is_empty(),
                "{step:?}: staging cleaned"
            );
        }
    }

    #[test]
    fn update_snapshots_the_staged_and_the_outgoing_copy_before_removing_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, index) = installed_tekla(tmp.path());
        let installed = paths.agents_dir().join("tekla");
        // The outgoing copy differs from what the update brings in.
        std::fs::write(installed.join("local-note.md"), "outgoing bytes").unwrap();
        let outgoing = crate::install::integrity::tree_digest(&installed).unwrap();

        update_agent_from_registry(
            "tekla",
            None,
            false,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        let incoming = crate::install::integrity::tree_digest(&installed).unwrap();
        assert_ne!(incoming, outgoing);
        for digest in [&outgoing, &incoming] {
            assert_eq!(
                crate::agent_store::package_candidates(&paths, "tekla", digest)
                    .unwrap()
                    .len(),
                1,
                "{digest} must be in the store"
            );
        }
    }

    #[test]
    fn a_snapshot_failure_at_any_step_refuses_the_update_with_agents_untouched() {
        use crate::agent_store::FaultStep;
        // Call 0 = the staged copy, call 1 = the outgoing `agents/tekla`.
        for call in [0, 1] {
            for step in [FaultStep::Copy, FaultStep::Recheck, FaultStep::Rename] {
                let tmp = tempfile::tempdir().unwrap();
                let (paths, index) = installed_tekla(tmp.path());
                // The install already stored the bytes the update brings in (same
                // payload, same receipt), which would let call 0 return the existing
                // package before reaching any fault point. Start from an empty store.
                std::fs::remove_dir_all(paths.agent_store_dir()).unwrap();
                let installed = paths.agents_dir().join("tekla");
                std::fs::write(installed.join("local-note.md"), "outgoing bytes").unwrap();
                let before = tree_bytes(&paths.agents_dir());

                crate::agent_store::inject_fault(call, step);
                let result = update_agent_from_registry(
                    "tekla",
                    None,
                    false,
                    &paths,
                    &index,
                    &crate::agent_store::open(&paths).unwrap(),
                );
                crate::agent_store::clear_fault();

                assert!(
                    result.is_err(),
                    "call {call} {step:?} must refuse the update"
                );
                assert_eq!(
                    tree_bytes(&paths.agents_dir()),
                    before,
                    "call {call} {step:?}: agents/ must be byte-identical"
                );
                assert!(
                    crate::install::swap::leftover_txn_dirs(&paths).is_empty(),
                    "call {call} {step:?}: staging cleaned"
                );
            }
        }
    }

    /// An outgoing manifest that cannot be READ (a sharing violation, a
    /// permission fault — here a directory where the file should be) is not
    /// "nothing to snapshot": skipping it would remove the only copy an
    /// `agent-bundle-pins` lock could still resolve. The update refuses with
    /// `agents/` untouched (review #626-5).
    #[test]
    fn an_io_error_reading_an_outgoing_manifest_refuses_the_update() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, index) = installed_tekla(tmp.path());
        let installed = paths.agents_dir().join("tekla");
        let manifest = installed.join("manifest.yaml");
        let text = std::fs::read(&manifest).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::fs::create_dir(&manifest).unwrap();
        std::fs::write(manifest.join("held-open"), &text).unwrap();
        let before = tree_bytes(&paths.agents_dir());

        let result = update_agent_from_registry(
            "tekla",
            None,
            false,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        );

        assert!(result.is_err(), "an unreadable outgoing copy must refuse");
        assert_eq!(tree_bytes(&paths.agents_dir()), before, "agents/ untouched");
    }

    /// A manifest that reads but does not parse is genuinely not an agent a
    /// lock could pin: the update proceeds (warning on stderr), as `--force`
    /// on such a directory always intended.
    #[test]
    fn an_unparseable_outgoing_manifest_is_skipped_and_the_update_proceeds() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, index) = installed_tekla(tmp.path());
        let manifest = paths.agents_dir().join("tekla").join("manifest.yaml");
        std::fs::write(&manifest, "agent: [not yaml").unwrap();
        update_agent_from_registry(
            "tekla",
            None,
            true,
            &paths,
            &index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        assert!(
            crate::manifest::loader::load_agent(&manifest).is_ok(),
            "the registry copy replaced the broken one"
        );
    }

    #[test]
    fn a_renaming_update_snapshots_both_outgoing_directories_first() {
        // The dotted-id / alias route removes TWO directories: the one updated
        // from and a stale one already at the payload's id. Both are snapshotted
        // before either is removed, and a failure on the second leaves both.
        let tmp = tempfile::tempdir().unwrap();
        let aware = tmp.path().join("aware");
        let paths = Paths {
            aware_home: aware.clone(),
        };
        let archive = tmp.path().join("main.tar.gz");
        let url = format!("file://{}", archive.display());
        let entry = |subdir: &str| {
            let mut versions = BTreeMap::new();
            versions.insert(
                "0.1.0".to_string(),
                VersionEntry {
                    minimum_cli_version: None,
                    bundle_digest: None,
                    tarball: url.clone(),
                    subdir: subdir.to_string(),
                    manifest_agent: subdir.rsplit('/').next().map(str::to_owned),
                    manifest_version: Some(packed_tekla_version()),
                },
            );
            versions
        };
        write_repo_tarball(&archive, &["old-id", "new-id"]);
        let mut agents = BTreeMap::new();
        for name in ["old-id", "new-id"] {
            agents.insert(
                name.to_string(),
                IndexEntry {
                    versions: entry(&format!("aware-main/20-agents/{name}")),
                    ..Default::default()
                },
            );
        }
        let before_index = Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "a".into(),
            agents,
            bundles: BTreeMap::new(),
        };
        install_agent_from_registry(
            "old-id",
            None,
            &paths,
            &before_index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        install_agent_from_registry(
            "new-id",
            None,
            &paths,
            &before_index,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        std::fs::write(aware.join("agents/new-id/stale.md"), "stale second dir").unwrap();
        let stale_digest =
            crate::install::integrity::tree_digest(&aware.join("agents/new-id")).unwrap();

        let mut after_agents = BTreeMap::new();
        after_agents.insert(
            "new-id".to_string(),
            IndexEntry {
                versions: entry("aware-main/20-agents/new-id"),
                ..Default::default()
            },
        );
        after_agents.insert(
            "old-id".to_string(),
            IndexEntry {
                versions: entry("aware-main/20-agents/new-id"),
                alias_of: Some("new-id".to_string()),
                deprecated: false,
            },
        );
        let after = Index {
            trust: Default::default(),
            version: "1.0".into(),
            updated_at: "b".into(),
            agents: after_agents,
            bundles: BTreeMap::new(),
        };

        // Call 2 = the second outgoing directory (`agents/new-id`).
        let before = tree_bytes(&paths.agents_dir());
        crate::agent_store::inject_fault(2, crate::agent_store::FaultStep::Rename);
        let refused = update_agent_from_registry(
            "old-id",
            None,
            false,
            &paths,
            &after,
            &crate::agent_store::open(&paths).unwrap(),
        );
        crate::agent_store::clear_fault();
        assert!(refused.is_err());
        assert_eq!(tree_bytes(&paths.agents_dir()), before, "both dirs survive");

        assert_eq!(
            update_agent_from_registry(
                "old-id",
                None,
                false,
                &paths,
                &after,
                &crate::agent_store::open(&paths).unwrap()
            )
            .unwrap()
            .agent,
            "new-id"
        );
        assert!(!aware.join("agents/old-id").exists());
        assert_eq!(
            crate::agent_store::package_candidates(&paths, "new-id", &stale_digest)
                .unwrap()
                .len(),
            1,
            "the stale second directory was snapshotted before it was removed"
        );
    }
}

#[cfg(test)]
#[path = "registry_floor_tests.rs"]
mod floor_tests;
