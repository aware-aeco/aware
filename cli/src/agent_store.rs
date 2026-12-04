//! The immutable, content-addressed agent store (#626).
//!
//! `agents/<id>/` is the *current, mutable* working copy — install, update,
//! build and the skill builder all rewrite it. An approved app must not run on
//! whatever happens to sit there after an update, so every lock-bound run
//! dispatches from a **snapshot** instead:
//!
//! ```text
//! <AWARE_HOME>/agent-store-v2/<id>/<tree-hex>/<receipt-key>/
//!     manifest.yaml, …, .aware-install.yaml   # the copied tree, receipt included
//!     .aware-package.yaml                     # { agent, version, digest, receipt-key, snapshotted-at }
//! <AWARE_HOME>/agent-store-v2/<id>/<tree-hex>/.tmp-<random>/   # in-progress; ignored by every reader
//! ```
//!
//! * `<tree-hex>` is the 64-hex body of the bundle's `tree_digest`, which
//!   excludes both the receipt and `.aware-package.yaml`, so a snapshot's digest
//!   equals the working copy it came from.
//! * `<receipt-key>` is the sha256 hex of the receipt bytes, or the literal
//!   `no-receipt`. The same bytes installed from an official registry and from a
//!   local folder are two snapshots with two provenances, never one directory
//!   whose receipt depends on install order.
//! * [`snapshot`] publishes new packages. It copies into a temp directory **inside
//!   the digest container**, re-checks the digest and receipt key, and publishes
//!   with one same-directory rename. Installs can quarantine proven corruption
//!   under the exclusive store lock when no run leases the package (#920).
//!   GC removes eligible canonical packages (#629).
//!
//! Threat model: the store protects approved bytes from AWARE's *own* writers.
//! A person hand-editing files under `agent-store/` is out of scope, exactly as
//! hand-editing `bridges/` is — and is caught by the next run's digest check.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::AwareError;
use crate::paths::Paths;

pub mod gc;
pub mod guard;
pub mod import;
pub mod lease;
pub mod refs;
pub(crate) mod repair;
pub mod stamps;
pub use guard::RefGuard;

/// Open the agent store for an operation that creates or relies on a store
/// reference: returns the store reference lock held **shared** (#627). This is
/// the only door to a shared [`RefGuard`]. Take it BEFORE reading anything the
/// reference depends on (an app source, its `<app>.lock`, an agent working
/// copy) and hold it until the reference is durable or no longer needed.
///
/// First, while this thread holds no guard, any legacy package not yet in
/// `agent-store-v2/` is imported under the store lock held exclusive (#627-b,
/// [`import`]) — never an upgrade of a held guard (plan §12 R5-1).
pub fn open(paths: &Paths) -> Result<RefGuard, AwareError> {
    prepare(paths)?;
    if guard::shared_held_on_this_thread() == 0 {
        // Best effort: an import that cannot complete now is retried by the
        // next command and never refuses this one (a run verifies every byte
        // it dispatches whatever the store holds).
        let imported = import::needed(paths).and_then(|needed| {
            if !needed {
                return Ok(());
            }
            let exclusive = RefGuard::exclusive_blocking(paths)?;
            import_if_needed(paths)?;
            drop(exclusive);
            Ok(())
        });
        warn_import(imported);
    }
    RefGuard::shared(paths)
}

/// The store lock held shared for a REPORT that must not change anything or
/// wait for a run: no legacy import, no store directory created (`aware agent
/// gc` without `--apply`, review round 2). The aliasing check still runs when
/// the store exists. Packages still waiting in the legacy store are simply not
/// in the report yet; nothing that writes may use this door.
pub(crate) fn open_for_report(paths: &Paths) -> Result<RefGuard, AwareError> {
    if probe(&paths.agent_store_dir())?.is_some() {
        import::check_distinct(paths)?;
    }
    RefGuard::shared(paths)
}

/// Make sure `agent-store-v2/` exists as a plain directory and is physically
/// distinct from the legacy store: everything [`open`] checks before it
/// imports. GC (#629-b) calls this, then imports under its own exclusive
/// lock, which `--wait` bounds, rather than `open`'s blocking one.
pub(crate) fn prepare(paths: &Paths) -> Result<(), AwareError> {
    // v2 exists as a plain directory before it is compared with where the
    // legacy store resolves: a legacy link aimed at the spot v2 would take is
    // then refused here, before any package is written (review round 3).
    if probe(&paths.agent_store_dir())?.is_none() {
        std::fs::create_dir_all(paths.agent_store_dir()).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("{}: {e}", paths.agent_store_dir().display()),
            )
        })?;
    }
    import::check_distinct(paths)
}

/// Import the legacy packages not yet carried over. The caller holds the
/// store lock exclusive.
pub(crate) fn import_if_needed(paths: &Paths) -> Result<(), AwareError> {
    if import::needed(paths)? {
        import::import(paths)?;
    }
    Ok(())
}

/// An import failure never refuses the command: warn, and the next one retries.
pub(crate) fn warn_import(result: Result<(), AwareError>) {
    if let Err(error) = result {
        eprintln!(
            "\u{26a0} the older agent store (agent-store/) could not be carried over now ({error}); the next command tries again"
        );
    }
}

/// The per-package record, dot-prefixed so it reads as metadata. Excluded from
/// `tree_digest` (see [`crate::install::integrity::is_install_metadata`]).
pub const PACKAGE_FILE: &str = ".aware-package.yaml";

/// The receipt key of a tree that carries no `.aware-install.yaml`.
pub const NO_RECEIPT: &str = "no-receipt";

/// Prefix of an in-progress snapshot directory inside a digest container.
const TEMP_PREFIX: &str = ".tmp-";

/// What `.aware-package.yaml` says about the package it sits in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub struct PackageMetadata {
    pub agent: String,
    pub version: String,
    pub digest: String,
    pub receipt_key: String,
    pub snapshotted_at: String,
}

/// A verified store package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPackage {
    pub root: PathBuf,
    pub agent: String,
    pub version: String,
    pub digest: String,
    pub receipt_key: String,
}

/// The 64 lowercase-hex body of a `sha256:<hex>` digest, or `None` when the
/// string is not exactly that shape. Every store join goes through this, so a
/// lock-supplied digest can never form a path segment other than 64 hex.
pub fn digest_hex(digest: &str) -> Option<&str> {
    let hex = digest.strip_prefix("sha256:")?;
    (hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(hex)
}

/// Whether `key` is a receipt-key directory name: 64 lowercase hex or `no-receipt`.
pub fn is_receipt_key(key: &str) -> bool {
    key == NO_RECEIPT
        || (key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// The receipt key of a tree: sha256 hex of its `.aware-install.yaml` bytes, or
/// [`NO_RECEIPT`] when it has none.
pub fn receipt_key(root: &Path) -> Result<String, AwareError> {
    if crate::manifest::loader::is_overlay_root(root) {
        return Ok(NO_RECEIPT.to_string());
    }
    let path = root.join(crate::install::provenance::FILE);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(NO_RECEIPT.to_string());
        }
        Err(error) => {
            return Err(
                std::io::Error::new(error.kind(), format!("{}: {error}", path.display())).into(),
            );
        }
        Ok(metadata) if !crate::fs::is_plain_file(&metadata) => {
            return Err(AwareError::Validation(format!(
                "[E_AGENT_STORE_INVALID] install receipt {} is not a plain file",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

pub(crate) fn is_store_agent_id(id: &str) -> bool {
    crate::manifest::loader::is_safe_segment(id) && !repair::is_reserved(id)
}

/// `agent-store/<id>/<tree-hex>/` — a container of receipt-key packages, never
/// itself a package. Refuses an id that is not a plain segment or a digest that
/// is not `sha256:` + 64 lowercase hex, before any path is formed.
pub fn digest_container(paths: &Paths, id: &str, digest: &str) -> Result<PathBuf, AwareError> {
    if !is_store_agent_id(id) {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_STORE_INVALID] agent id {id:?} is not a plain, unreserved store name"
        )));
    }
    let hex = digest_hex(digest).ok_or_else(|| {
        AwareError::Validation(format!(
            "[E_AGENT_STORE_INVALID] {digest:?} is not a sha256 bundle digest"
        ))
    })?;
    let container = paths.agent_store_dir().join(id).join(hex);
    // No link or junction between the store root and the container: every
    // reader and writer of a package — snapshot, resolution, the legacy
    // import, GC — forms its path here, so none can reach outside the store
    // through one (#627-b review round 3).
    import::no_link_below_v2(paths, &container)?;
    Ok(container)
}

/// The canonical package a snapshot could not verify.
#[derive(Debug)]
pub struct InvalidPackage {
    pub root: PathBuf,
    pub agent: String,
    pub digest: String,
    pub receipt_key: String,
    pub reason: String,
}

struct Verification {
    reason: String,
    corruption: bool,
}

impl Verification {
    fn inconclusive(reason: String) -> Self {
        Self {
            reason,
            corruption: false,
        }
    }

    fn corrupt(reason: String) -> Self {
        Self {
            reason,
            corruption: true,
        }
    }
}

/// Whether `path` exists, WITHOUT turning a failed look into "absent":
/// `Ok(Some)` when it exists, `Ok(None)` only on `NotFound`, and any other error
/// (permission denied, a sharing violation) as the real error naming the path.
/// `Path::exists()` / `symlink_metadata(..).is_ok()` collapse that third case
/// into "absent", which let `app check` call an unreadable approved package
/// "not stored yet" while the run refused (review #626 round 4).
pub fn probe(path: &Path) -> Result<Option<std::fs::Metadata>, AwareError> {
    #[cfg(test)]
    if let Some(kind) = injected_stat_error(path) {
        return Err(
            std::io::Error::new(kind, format!("{}: injected stat error", path.display())).into(),
        );
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(std::io::Error::new(error.kind(), format!("{}: {error}", path.display())).into())
        }
    }
}

#[cfg(test)]
thread_local! {
    /// `(path, kind)`: [`probe`] of exactly `path` on this thread fails with `kind`.
    static STAT_FAULT: std::cell::RefCell<Option<(PathBuf, std::io::ErrorKind)>> =
        const { std::cell::RefCell::new(None) };
}

/// Make [`probe`] of exactly `path` fail with `kind` on this thread.
#[cfg(test)]
pub(crate) fn inject_stat_error(path: &Path, kind: std::io::ErrorKind) {
    STAT_FAULT.with(|fault| *fault.borrow_mut() = Some((path.to_path_buf(), kind)));
}

#[cfg(test)]
pub(crate) fn clear_stat_error() {
    STAT_FAULT.with(|fault| *fault.borrow_mut() = None);
}

#[cfg(test)]
fn injected_stat_error(path: &Path) -> Option<std::io::ErrorKind> {
    STAT_FAULT.with(|fault| {
        fault
            .borrow()
            .as_ref()
            .filter(|(target, _)| target == path)
            .map(|(_, kind)| *kind)
    })
}

/// Load the manifest of a store package (or a staged tree) by its directory.
pub fn package_manifest(package: &Path) -> Result<crate::manifest::Agent, AwareError> {
    crate::manifest::loader::load_agent(&package.join("manifest.yaml"))
}

/// Verify the package at `dir` against the identity it must have. Returns the
/// reason it fails as a sentence, so callers can report it or skip it.
///
/// Checks, all fresh from disk: the directory is a plain directory; its tree
/// digest is `digest`; its receipt hashes to `key`; its `manifest.yaml` loads and
/// names `id`; its `.aware-package.yaml` agrees with the manifest's agent and
/// version and with `digest` and `key`.
pub fn verify_package(
    dir: &Path,
    id: &str,
    digest: &str,
    key: &str,
) -> Result<StoredPackage, String> {
    verify_package_with(dir, id, digest, key, crate::install::integrity::tree_digest)
        .map_err(|error| error.reason)
}

/// [`verify_package`] for the reporting passes (`agent refs`, and GC planning
/// through it): the bytes are measured with [`crate::install::integrity::tree_digest_cached`],
/// so an untouched snapshot is not re-read in full on every report. Whatever
/// decides to run or restore a package keeps the full [`verify_package`].
pub fn verify_package_cached(
    paths: &Paths,
    dir: &Path,
    id: &str,
    digest: &str,
    key: &str,
) -> Result<StoredPackage, String> {
    verify_package_with(dir, id, digest, key, |d| {
        crate::install::integrity::tree_digest_cached(paths, d)
    })
    .map_err(|error| error.reason)
}

fn verify_package_with(
    dir: &Path,
    id: &str,
    digest: &str,
    key: &str,
    measure: impl FnOnce(&Path) -> Result<String, crate::error::AwareError>,
) -> Result<StoredPackage, Verification> {
    let metadata = std::fs::symlink_metadata(dir)
        .map_err(|e| Verification::inconclusive(format!("cannot read {}: {e}", dir.display())))?;
    if !crate::fs::is_plain_dir(&metadata) {
        return Err(Verification::inconclusive(format!(
            "{} is not a plain directory",
            dir.display()
        )));
    }
    let actual = measure(dir)
        .map_err(|e| Verification::inconclusive(format!("cannot hash {}: {e}", dir.display())))?;
    if actual != digest {
        return Err(Verification::corrupt(format!(
            "its files hash to {actual}, not {digest} — they were changed after the snapshot"
        )));
    }
    let actual_key = receipt_key(dir).map_err(|e| Verification::inconclusive(e.to_string()))?;
    if actual_key != key {
        return Err(Verification::corrupt(format!(
            "its install receipt hashes to {actual_key}, not {key}"
        )));
    }
    let manifest = crate::manifest::loader::load_agent(&dir.join("manifest.yaml"))
        .map_err(|e| Verification::inconclusive(format!("its manifest does not load: {e}")))?;
    if manifest.agent != id {
        return Err(Verification::corrupt(format!(
            "its manifest names agent {:?}, not {id:?}",
            manifest.agent
        )));
    }
    let record_path = dir.join(PACKAGE_FILE);
    match probe(&record_path).map_err(|error| Verification::inconclusive(error.to_string()))? {
        Some(meta) if crate::fs::is_plain_file(&meta) => {}
        Some(_) => {
            return Err(Verification::corrupt(format!(
                "{} is not a plain file",
                record_path.display()
            )));
        }
        None => {
            return Err(Verification::corrupt(format!(
                "{} is missing",
                record_path.display()
            )));
        }
    }
    let record_bytes = std::fs::read(&record_path).map_err(|e| {
        let reason = format!("cannot read {}: {e}", record_path.display());
        if e.kind() == std::io::ErrorKind::NotFound {
            Verification::corrupt(reason)
        } else {
            Verification::inconclusive(reason)
        }
    })?;
    let record: PackageMetadata = serde_yaml::from_slice(&record_bytes).map_err(|e| {
        Verification::corrupt(format!("{} is malformed: {e}", record_path.display()))
    })?;
    if record.agent != manifest.agent
        || record.version != manifest.version
        || record.digest != digest
        || record.receipt_key != key
    {
        return Err(Verification::corrupt(format!(
            "its {PACKAGE_FILE} ({} {} {} {}) disagrees with the package ({} {} {digest} {key})",
            record.agent,
            record.version,
            record.digest,
            record.receipt_key,
            manifest.agent,
            manifest.version
        )));
    }
    Ok(StoredPackage {
        root: dir.to_path_buf(),
        agent: manifest.agent,
        version: manifest.version,
        digest: digest.to_string(),
        receipt_key: key.to_string(),
    })
}

/// The receipt-key package directories under `agent-store/<id>/<digest-hex>/`,
/// sorted by receipt key. `.tmp-*` and anything that is not a receipt-key name
/// are ignored. A missing container is an empty list. Nothing is verified here.
pub fn package_candidates(
    paths: &Paths,
    id: &str,
    digest: &str,
) -> Result<Vec<(String, PathBuf)>, AwareError> {
    let container = digest_container(paths, id, digest)?;
    let entries = match std::fs::read_dir(&container) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(std::io::Error::new(
                error.kind(),
                format!("{}: {error}", container.display()),
            )
            .into());
        }
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with(TEMP_PREFIX) || !is_receipt_key(&name) {
            continue;
        }
        out.push((name, entry.path()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The receipt-choice rank of a package (lower wins): an official registry
/// receipt, then any other registry receipt, then a local one, then none (or
/// one that does not parse). Reads the stored receipt only — never the index.
pub fn receipt_rank(package: &Path) -> u8 {
    use crate::install::provenance::InstallSource;
    match crate::install::provenance::read(package) {
        Some(InstallSource::Registry {
            official_source: true,
            ..
        }) => 0,
        Some(InstallSource::Registry { .. }) => 1,
        Some(InstallSource::Local { .. }) => 2,
        None => 3,
    }
}

/// One stored `(version, digest)`, for display in `agent list --json`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct StoredVersion {
    pub version: String,
    pub digest: String,
}

/// What the store holds for one agent, for `agent list --json`.
#[derive(Debug, Default)]
pub struct StoredListing {
    pub stored: Vec<StoredVersion>,
    /// Packages (or store directories) whose record could not be read or does
    /// not describe this agent — listed, never silently dropped.
    pub unreadable: Vec<crate::agent_resolution::InvalidCandidate>,
}

/// Every `(version, digest)` the store holds for `id`, read from the package
/// records without verifying the bytes — display only; decisions belong to the
/// resolver (`aware app check`). Anything that cannot be read is reported in
/// `unreadable` rather than skipped.
pub fn stored_versions(paths: &Paths, id: &str) -> StoredListing {
    use crate::agent_resolution::InvalidCandidate;
    let mut listing = StoredListing::default();
    if !is_store_agent_id(id) {
        return listing;
    }
    let unreadable = |path: &Path, reason: String| InvalidCandidate {
        path: path.display().to_string(),
        reason,
    };
    let mut stored = std::collections::BTreeSet::new();
    let root = paths.agent_store_dir().join(id);
    let digests = match std::fs::read_dir(&root) {
        Ok(digests) => digests,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return listing,
        Err(error) => {
            listing
                .unreadable
                .push(unreadable(&root, error.to_string()));
            return listing;
        }
    };
    for digest_dir in digests {
        let digest_dir = match digest_dir {
            Ok(entry) => entry.path(),
            Err(error) => {
                listing
                    .unreadable
                    .push(unreadable(&root, error.to_string()));
                continue;
            }
        };
        let packages = match std::fs::read_dir(&digest_dir) {
            Ok(packages) => packages,
            Err(error) => {
                listing
                    .unreadable
                    .push(unreadable(&digest_dir, error.to_string()));
                continue;
            }
        };
        for package in packages {
            let package = match package {
                Ok(entry) => entry,
                Err(error) => {
                    listing
                        .unreadable
                        .push(unreadable(&digest_dir, error.to_string()));
                    continue;
                }
            };
            let name = package.file_name();
            if name.to_str().is_none_or(|n| !is_receipt_key(n)) {
                continue; // `.tmp-*` and anything else that is not a package
            }
            let path = package.path();
            let record = std::fs::read_to_string(path.join(PACKAGE_FILE))
                .map_err(|e| format!("cannot read {PACKAGE_FILE}: {e}"))
                .and_then(|text| {
                    serde_yaml::from_str::<PackageMetadata>(&text)
                        .map_err(|e| format!("{PACKAGE_FILE} is malformed: {e}"))
                });
            match record {
                Ok(record) if record.agent == id && digest_hex(&record.digest).is_some() => {
                    stored.insert(StoredVersion {
                        version: record.version,
                        digest: record.digest,
                    });
                }
                Ok(record) => listing.unreadable.push(unreadable(
                    &path,
                    format!(
                        "its record describes agent {:?} digest {:?}",
                        record.agent, record.digest
                    ),
                )),
                Err(reason) => listing.unreadable.push(unreadable(&path, reason)),
            }
        }
    }
    listing.stored = stored.into_iter().collect();
    listing
}

/// The step a test can make [`snapshot`] fail at.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FaultStep {
    Copy,
    Recheck,
    Rename,
}

#[cfg(test)]
thread_local! {
    /// `(n, step)`: the `n`th snapshot call (0-based) on this thread fails at `step`.
    static FAULT: std::cell::Cell<Option<(u32, FaultStep)>> = const { std::cell::Cell::new(None) };
    static CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Runs after the digest is computed and before the copy — where a
    /// concurrent writer would have to strike to be caught by the recheck.
    #[allow(clippy::type_complexity)]
    static BEFORE_COPY: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// Arrange for the `nth` snapshot call on this thread to fail at `step`.
#[cfg(test)]
pub(crate) fn inject_fault(nth: u32, step: FaultStep) {
    CALLS.with(|c| c.set(0));
    FAULT.with(|f| f.set(Some((nth, step))));
}

#[cfg(test)]
pub(crate) fn clear_fault() {
    FAULT.with(|f| f.set(None));
    CALLS.with(|c| c.set(0));
    BEFORE_COPY.with(|h| *h.borrow_mut() = None);
}

#[cfg(test)]
pub(crate) fn set_before_copy(hook: Box<dyn FnMut()>) {
    BEFORE_COPY.with(|h| *h.borrow_mut() = Some(hook));
}

#[cfg(test)]
fn before_copy() {
    BEFORE_COPY.with(|h| {
        if let Some(hook) = h.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn before_copy() {}

#[cfg(test)]
fn fault_at(call: u32, step: FaultStep) -> Result<(), AwareError> {
    if FAULT.with(|f| f.get()) == Some((call, step)) {
        return Err(AwareError::Internal(format!(
            "injected snapshot fault at {step:?}"
        )));
    }
    Ok(())
}

#[cfg(not(test))]
fn fault_at(_call: u32, _step: FaultStep) -> Result<(), AwareError> {
    Ok(())
}

#[cfg(test)]
fn next_call() -> u32 {
    CALLS.with(|c| {
        let n = c.get();
        c.set(n + 1);
        n
    })
}

#[cfg(not(test))]
fn next_call() -> u32 {
    0
}

/// Snapshot the agent tree at `current_root` into the store and return the
/// verified package. Idempotent: an existing valid package is returned as is.
///
/// The algorithm (plan §Snapshot):
/// 0. the manifest's id must be a plain segment;
/// 1. D = `tree_digest(current_root)`, K = its receipt key;
/// 2. an existing `<id>/<D-hex>/<K>/` is verified and returned — or, if it does
///    not verify, the snapshot **refuses**, naming it (nothing is ever repaired
///    or replaced here);
/// 3. otherwise the tree is copied into `<id>/<D-hex>/.tmp-<random>/` (same
///    directory as the final name), every file fsynced, and the package record
///    written from the *copied* manifest;
/// 4. the copy is re-hashed: its digest must be D and its receipt key K, or the
///    working copy changed during the copy — retry once, then refuse;
/// 5. one rename publishes it; if the name appeared concurrently, that package
///    is verified and used instead, and only our temp dir is removed;
/// 6. durability: Unix fsyncs the package and its parents through the store
///    root; Windows renames with `MoveFileExW(MOVEFILE_WRITE_THROUGH)`.
///
/// Requires the store reference lock (`guard`, #627): a snapshot creates the
/// store reference a lock or a run is about to rely on.
pub fn snapshot(
    paths: &Paths,
    current_root: &Path,
    guard: &RefGuard,
) -> Result<StoredPackage, AwareError> {
    snapshot_publication(paths, current_root, guard).map(|result| result.package)
}

pub(crate) struct SnapshotPublication {
    pub package: StoredPackage,
    pub published: bool,
}

pub(crate) fn snapshot_publication(
    paths: &Paths,
    current_root: &Path,
    guard: &RefGuard,
) -> Result<SnapshotPublication, AwareError> {
    guard::require_home(guard, paths)?;
    let call = next_call();
    let mut last_change = String::new();
    for _ in 0..2 {
        match snapshot_once(paths, current_root, call)? {
            Attempt::Done(package) => return Ok(package),
            Attempt::Changed(reason) => last_change = reason,
        }
    }
    Err(AwareError::Validation(format!(
        "[E_AGENT_STORE_CHANGED] the agent at {} kept changing while it was being snapshotted ({last_change}); \
         wait for whatever is writing it to finish and try again",
        current_root.display()
    )))
}

enum Attempt {
    Done(SnapshotPublication),
    Changed(String),
}

fn snapshot_once(paths: &Paths, current_root: &Path, call: u32) -> Result<Attempt, AwareError> {
    let manifest = crate::manifest::loader::load_agent(&current_root.join("manifest.yaml"))?;
    let id = manifest.agent.clone();
    let digest = crate::install::integrity::tree_digest(current_root)?;
    let key = receipt_key(current_root)?;
    let container = digest_container(paths, &id, &digest)?;
    let package = container.join(&key);

    // Absent only on NotFound: a package that cannot be LOOKED AT is an error,
    // never a reason to snapshot over it (review #626 round 4).
    if probe(&package)?.is_some() {
        return verify_existing(&package, &id, &digest, &key).map(|package| {
            Attempt::Done(SnapshotPublication {
                package,
                published: false,
            })
        });
    }

    if repair::pending_for(paths, &id, &digest, &key)? {
        return Err(AwareError::StoreInvalid(Box::new(InvalidPackage {
            root: package,
            agent: id,
            digest,
            receipt_key: key,
            reason: "a quarantined replacement is pending recovery".into(),
        })));
    }

    std::fs::create_dir_all(&container)?;
    let temp = container.join(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let record = match stage_package(current_root, &temp, &id, &digest, &key, call) {
        Ok(Ok(record)) => record,
        Ok(Err(reason)) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Ok(Attempt::Changed(reason));
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(error);
        }
    };

    let renamed = fault_at(call, FaultStep::Rename)
        .and_then(|()| Ok(crate::fs::rename_dir_no_replace(&temp, &package)?));
    if let Err(error) = renamed {
        let _ = std::fs::remove_dir_all(&temp);
        // Lost a race to an identical snapshot: use theirs, verified. If the
        // name cannot even be looked at, that error is the one to report.
        if probe(&package)?.is_some() {
            return verify_existing(&package, &id, &digest, &key).map(|package| {
                Attempt::Done(SnapshotPublication {
                    package,
                    published: false,
                })
            });
        }
        return Err(error);
    }
    sync_to_store(paths, &package)?;
    Ok(Attempt::Done(SnapshotPublication {
        package: StoredPackage {
            root: package,
            agent: record.agent,
            version: record.version,
            digest,
            receipt_key: key,
        },
        published: true,
    }))
}

fn stage_package(
    source: &Path,
    temp: &Path,
    id: &str,
    digest: &str,
    key: &str,
    call: u32,
) -> Result<Result<PackageMetadata, String>, AwareError> {
    before_copy();
    copy_tree(source, temp)?;
    fault_at(call, FaultStep::Copy)?;
    // Step 4, before the record is written: the copy must be exactly the
    // bytes D and receipt K were computed from.
    let copied_digest = crate::install::integrity::tree_digest(temp)?;
    let copied_key = receipt_key(temp)?;
    fault_at(call, FaultStep::Recheck)?;
    if copied_digest != digest || copied_key != key {
        return Ok(Err(format!(
            "digest {digest} / receipt {key} became {copied_digest} / {copied_key}"
        )));
    }
    let copied = crate::manifest::loader::load_agent(&temp.join("manifest.yaml"))?;
    if copied.agent != id {
        return Ok(Err(format!(
            "its manifest id changed from {id:?} to {:?}",
            copied.agent
        )));
    }
    let record = PackageMetadata {
        agent: copied.agent,
        version: copied.version,
        digest: digest.to_owned(),
        receipt_key: key.to_owned(),
        snapshotted_at: chrono::Utc::now().to_rfc3339(),
    };
    write_synced(
        &temp.join(PACKAGE_FILE),
        serde_yaml::to_string(&record)?.as_bytes(),
    )?;
    Ok(Ok(record))
}

pub(crate) fn verify_existing(
    package: &Path,
    id: &str,
    digest: &str,
    key: &str,
) -> Result<StoredPackage, AwareError> {
    verify_package(package, id, digest, key).map_err(|reason| {
        AwareError::StoreInvalid(Box::new(InvalidPackage {
            root: package.to_owned(),
            agent: id.to_owned(),
            digest: digest.to_owned(),
            receipt_key: key.to_owned(),
            reason,
        }))
    })
}

/// Copy every plain file of `src` (minus any `.aware-package.yaml`, which is
/// rewritten for the copy) into a fresh `dst`, fsyncing each file. A symlink or
/// reparse point refuses, exactly as `tree_digest` does.
fn copy_tree(src: &Path, dst: &Path) -> Result<(), AwareError> {
    std::fs::create_dir(dst)?;
    for (relative, from) in crate::fs::plain_files_under(src, "agent bundle")? {
        if relative == PACKAGE_FILE
            || (crate::manifest::loader::is_overlay_root(src)
                && relative == crate::install::provenance::FILE)
        {
            continue;
        }
        let to = relative
            .split('/')
            .fold(dst.to_path_buf(), |path, part| path.join(part));
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Bytes only, into a file we create writable — not `fs::copy`, which
        // carries the source's read-only attribute along, after which the
        // destination cannot be opened for the fsync below. A read-only file in
        // a working copy (a Perforce checkout) is ordinary and must not make a
        // snapshot refuse. Permissions are not part of the tree digest.
        let mut source = std::fs::File::open(&from)?;
        let mut destination = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&to)?;
        std::io::copy(&mut source, &mut destination)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // A package can carry an executable addressed relative to its
            // root. Keep its execute bits without copying read-only modes or
            // privileged bits into the store.
            let executable = source.metadata()?.permissions().mode() & 0o111;
            if executable != 0 {
                let mut permissions = destination.metadata()?.permissions();
                permissions.set_mode(permissions.mode() | executable);
                destination.set_permissions(permissions)?;
            }
        }
        destination.sync_all()?;
    }
    Ok(())
}

/// Packages stored before snapshots kept execute bits (#919) hold the right
/// bytes without them, so a package-relative executable cannot start. Copy
/// the execute bits of a digest-identical working copy onto `package` — a
/// private copy of the stored package, never the store itself.
#[cfg(unix)]
pub(crate) fn restore_execute_bits(working: &Path, package: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for entry in std::fs::read_dir(working)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let to = package.join(entry.file_name());
        if kind.is_dir() {
            restore_execute_bits(&entry.path(), &to)?;
        } else if kind.is_file() {
            let executable = entry.metadata()?.permissions().mode() & 0o111;
            if executable == 0 {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&to) else {
                continue;
            };
            let mut permissions = metadata.permissions();
            if metadata.is_file() && permissions.mode() & executable != executable {
                permissions.set_mode(permissions.mode() | executable);
                std::fs::set_permissions(&to, permissions)?;
            }
        }
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), AwareError> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Flush a publication and its directory entries up through the store root.
/// On Windows, the write-through rename provides the durability instead.
pub(crate) fn sync_to_store(paths: &Paths, dir: &Path) -> Result<(), AwareError> {
    let root = paths.agent_store_dir();
    for parent in dir.ancestors() {
        crate::fs::sync_dir(parent)?;
        if parent == root {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        (tmp, paths)
    }

    pub(crate) fn write_agent(dir: &Path, id: &str, version: &str) {
        std::fs::create_dir_all(dir.join("skills")).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!(
                "agent: {id}\nversion: {version}\ndescription: x\nstateful: false\nlicense: MIT\n\
                 transport:\n  cli:\n    binary: aware-{id}\ncommands:\n  go:\n    lifecycle: single\n    description: x\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("skills").join("a.md"), format!("skill {version}")).unwrap();
    }

    #[test]
    fn digest_and_key_validation_refuse_path_shaped_input() {
        assert!(digest_hex(&format!("sha256:{}", "a".repeat(64))).is_some());
        assert!(digest_hex(&format!("sha256:{}", "A".repeat(64))).is_none());
        assert!(digest_hex(&format!("sha256:{}", "a".repeat(63))).is_none());
        assert!(digest_hex("sha256:../../etc").is_none());
        assert!(digest_hex(&"a".repeat(64)).is_none());
        assert!(is_receipt_key(NO_RECEIPT));
        assert!(is_receipt_key(&"0".repeat(64)));
        assert!(!is_receipt_key(".tmp-x"));
        assert!(!is_receipt_key(".."));

        let (_tmp, paths) = home();
        let good = format!("sha256:{}", "b".repeat(64));
        assert!(digest_container(&paths, "../evil", &good).is_err());
        assert!(digest_container(&paths, "ok", "sha256:../../x").is_err());
        assert!(digest_container(&paths, "ok", &good).is_ok());
    }

    #[test]
    fn quarantine_names_cannot_address_agent_store_packages() {
        let (_temp, paths) = home();
        let digest = format!("sha256:{}", "a".repeat(64));
        for id in [".quarantine", ".QuArAnTiNe", ".quarantine. "] {
            assert!(crate::manifest::loader::is_safe_segment(id));
            let error = digest_container(&paths, id, &digest).unwrap_err();
            assert_eq!(
                crate::envelope::code_in(&error),
                Some("E_AGENT_STORE_INVALID")
            );
        }
    }

    #[test]
    fn snapshot_creates_a_verified_package_with_its_record_and_is_idempotent() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let digest = crate::install::integrity::tree_digest(&current).unwrap();

        let first = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        assert_eq!(first.digest, digest);
        assert_eq!(first.receipt_key, NO_RECEIPT);
        assert_eq!(first.version, "1.0.0");
        assert_eq!(
            first.root,
            paths
                .agent_store_dir()
                .join("alpha")
                .join(digest_hex(&digest).unwrap())
                .join(NO_RECEIPT)
        );
        let record: PackageMetadata =
            serde_yaml::from_str(&std::fs::read_to_string(first.root.join(PACKAGE_FILE)).unwrap())
                .unwrap();
        assert_eq!(record.agent, "alpha");
        assert_eq!(record.digest, digest);
        // The snapshot's own digest equals the working copy's.
        assert_eq!(
            crate::install::integrity::tree_digest(&first.root).unwrap(),
            digest
        );
        let second = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        assert_eq!(first, second);
        // No temp directory left behind.
        let container = first.root.parent().unwrap();
        assert_eq!(std::fs::read_dir(container).unwrap().count(), 1);
    }

    #[test]
    fn receipt_identity_keys_separate_packages_for_the_same_bytes() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let local = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        crate::install::provenance::write_required(
            &current,
            &crate::install::provenance::InstallSource::Local { path: "x".into() },
        )
        .unwrap();
        let receipted = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        assert_eq!(local.digest, receipted.digest);
        assert_ne!(local.root, receipted.root);
        assert_ne!(receipted.receipt_key, NO_RECEIPT);
        assert_eq!(receipt_rank(&receipted.root), 2);
        assert_eq!(receipt_rank(&local.root), 3);
    }

    #[test]
    fn denied_package_metadata_inspection_is_inconclusive() {
        let (_tmp, paths) = home();
        let source = paths.agents_dir().join("alpha");
        write_agent(&source, "alpha", "1.0.0");
        let store = open(&paths).unwrap();
        let package = snapshot(&paths, &source, &store).unwrap();

        inject_stat_error(
            &package.root.join(PACKAGE_FILE),
            std::io::ErrorKind::PermissionDenied,
        );
        let result = verify_package_with(
            &package.root,
            &package.agent,
            &package.digest,
            &package.receipt_key,
            crate::install::integrity::tree_digest,
        );
        clear_stat_error();
        let error = result.expect_err("metadata inspection must fail");
        assert!(!error.corruption);
        assert!(error.reason.contains(PACKAGE_FILE));
    }

    #[test]
    fn a_corrupt_existing_package_refuses_a_snapshot_but_install_can_quarantine_it() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let store = open(&paths).unwrap();
        let package = snapshot(&paths, &current, &store).unwrap();
        let damaged = package.root.join("skills/a.md");
        std::fs::write(&damaged, "tampered").unwrap();

        let AwareError::StoreInvalid(target) = snapshot(&paths, &current, &store).unwrap_err()
        else {
            panic!("expected typed store corruption");
        };
        assert_eq!(std::fs::read_to_string(&damaged).unwrap(), "tampered");
        drop(store);
        let exclusive = repair::exclusive(&paths).unwrap();
        let repaired = repair::repair_package(&paths, &exclusive, &current, &target, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repaired.quarantined_to.join("skills/a.md")).unwrap(),
            "tampered"
        );
        assert!(
            repaired
                .quarantined_to
                .parent()
                .unwrap()
                .join("quarantine.json")
                .is_file()
        );
        assert_eq!(
            verify_existing(
                &package.root,
                "alpha",
                &package.digest,
                &package.receipt_key
            )
            .unwrap(),
            package
        );
        assert!(
            repair::repair_package(&paths, &exclusive, &current, &target, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_working_copy_that_changes_mid_copy_is_detected_by_the_recheck() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let before = crate::install::integrity::tree_digest(&current).unwrap();

        // Once: the first attempt copies bytes that no longer hash to the digest
        // it computed, so it must discard that copy and retry on the new bytes.
        let skill = current.join("skills").join("a.md");
        let mut fired = false;
        let target = skill.clone();
        set_before_copy(Box::new(move || {
            if !fired {
                fired = true;
                std::fs::write(&target, "changed mid-copy").unwrap();
            }
        }));
        let package = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        clear_fault();
        let after = crate::install::integrity::tree_digest(&current).unwrap();
        assert_ne!(before, after);
        assert_eq!(
            package.digest, after,
            "the retry must snapshot the new bytes"
        );
        assert_eq!(
            std::fs::read_to_string(package.root.join("skills").join("a.md")).unwrap(),
            "changed mid-copy"
        );
        // The discarded attempt left nothing under the old digest.
        assert!(
            package_candidates(&paths, "alpha", &before)
                .unwrap()
                .is_empty()
        );
        let old_container = digest_container(&paths, "alpha", &before).unwrap();
        assert_eq!(std::fs::read_dir(&old_container).unwrap().count(), 0);

        // Always: the snapshot gives up with a named error rather than looping.
        // (Fresh bytes first, so no existing package short-circuits the copy.)
        std::fs::write(&skill, "fresh bytes").unwrap();
        let target = skill.clone();
        let mut n = 0u32;
        set_before_copy(Box::new(move || {
            n += 1;
            std::fs::write(&target, format!("churn {n}")).unwrap();
        }));
        let error = snapshot(&paths, &current, &open(&paths).unwrap())
            .unwrap_err()
            .to_string();
        clear_fault();
        assert!(error.contains("E_AGENT_STORE_CHANGED"), "{error}");
    }

    #[test]
    fn a_leftover_temp_dir_is_ignored_by_readers_and_by_the_next_snapshot() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let digest = crate::install::integrity::tree_digest(&current).unwrap();
        let container = digest_container(&paths, "alpha", &digest).unwrap();
        std::fs::create_dir_all(container.join(".tmp-crashed")).unwrap();
        std::fs::write(container.join(".tmp-crashed").join("manifest.yaml"), "junk").unwrap();
        assert!(
            package_candidates(&paths, "alpha", &digest)
                .unwrap()
                .is_empty()
        );
        let package = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        assert_eq!(
            package_candidates(&paths, "alpha", &digest).unwrap(),
            vec![(NO_RECEIPT.to_string(), package.root.clone())]
        );
    }

    #[test]
    fn an_injected_failure_at_any_step_leaves_no_package_and_no_temp_dir() {
        for step in [FaultStep::Copy, FaultStep::Recheck, FaultStep::Rename] {
            let (_tmp, paths) = home();
            let current = paths.agents_dir().join("alpha");
            write_agent(&current, "alpha", "1.0.0");
            let digest = crate::install::integrity::tree_digest(&current).unwrap();
            inject_fault(0, step);
            let error = snapshot(&paths, &current, &open(&paths).unwrap())
                .unwrap_err()
                .to_string();
            clear_fault();
            assert!(error.contains("injected"), "{step:?}: {error}");
            let container = digest_container(&paths, "alpha", &digest).unwrap();
            assert_eq!(
                std::fs::read_dir(&container).unwrap().count(),
                0,
                "{step:?} left something behind"
            );
            // And the next attempt succeeds.
            snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        }
    }

    #[test]
    fn verify_package_checks_identity_and_record_not_only_bytes() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let package = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        assert!(verify_package(&package.root, "beta", &package.digest, NO_RECEIPT).is_err());
        assert!(verify_package(&package.root, "alpha", &package.digest, &"0".repeat(64)).is_err());
        // A record that lies about the version refuses even though the bytes hash right.
        let record_path = package.root.join(PACKAGE_FILE);
        let text = std::fs::read_to_string(&record_path).unwrap();
        std::fs::write(
            &record_path,
            text.replace("version: 1.0.0", "version: 9.9.9"),
        )
        .unwrap();
        let reason =
            verify_package(&package.root, "alpha", &package.digest, NO_RECEIPT).unwrap_err();
        assert!(reason.contains("disagrees"), "{reason}");
    }

    /// A read-only file in the working copy (a Perforce checkout, a file
    /// unpacked read-only) must not make the snapshot — and so install,
    /// update, compile and run — refuse (review #626-1).
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn a_read_only_source_file_snapshots() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let skill = current.join("skills").join("a.md");
        let mut permissions = std::fs::metadata(&skill).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&skill, permissions).unwrap();

        let result = snapshot(&paths, &current, &open(&paths).unwrap());

        let mut permissions = std::fs::metadata(&skill).unwrap().permissions();
        permissions.set_readonly(false);
        std::fs::set_permissions(&skill, permissions).unwrap();
        let package = result.unwrap();
        assert_eq!(
            std::fs::read_to_string(package.root.join("skills").join("a.md")).unwrap(),
            "skill 1.0.0"
        );
        assert!(verify_package(&package.root, "alpha", &package.digest, NO_RECEIPT).is_ok());
    }

    #[test]
    fn stored_versions_lists_every_package_once() {
        let (_tmp, paths) = home();
        let current = paths.agents_dir().join("alpha");
        write_agent(&current, "alpha", "1.0.0");
        let one = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        crate::install::provenance::write(
            &current,
            &crate::install::provenance::InstallSource::Local { path: "x".into() },
        );
        snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        write_agent(&current, "alpha", "1.1.0");
        let two = snapshot(&paths, &current, &open(&paths).unwrap()).unwrap();
        let listed = stored_versions(&paths, "alpha").stored;
        assert_eq!(
            listed,
            vec![
                StoredVersion {
                    version: "1.0.0".into(),
                    digest: one.digest
                },
                StoredVersion {
                    version: "1.1.0".into(),
                    digest: two.digest
                },
            ]
        );
        assert!(stored_versions(&paths, "../alpha").stored.is_empty());
    }
}
