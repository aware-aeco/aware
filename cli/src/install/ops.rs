//! Durable operation receipts and generation counters. Commands take the store
//! guard, then the op lock, then swap locks. Recovery needs only swap locks:
//! it can finish an intent while the command reconciling its op id waits.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::agent_store::RefGuard;
use crate::error::AwareError;
use crate::paths::Paths;

use super::provenance::InstallSource;
use super::swap;

const SCHEMA: &str = "aware.agent-op/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Committed,
    Refused,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    schema: String,
    pub op_id: String,
    pub op: swap::Op,
    pub agent: String,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_digest: Option<String>,
    pub generation: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_source: Option<InstallSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repaired: Option<crate::agent_store::repair::Repair>,
    args: String,
    at: String,
}

impl Receipt {
    pub fn new(op_id: &str, request: &Request<'_>, agent: &str) -> Result<Self, AwareError> {
        Ok(Self {
            schema: SCHEMA.into(),
            op_id: op_id.into(),
            op: request.op,
            agent: agent.into(),
            outcome: Outcome::Committed,
            code: None,
            message: None,
            exit_code: None,
            version: None,
            digest: None,
            previous_digest: None,
            generation: 0,
            receipt_key: None,
            effective_source: None,
            replaced_source: None,
            repaired: None,
            args: fingerprint(request)?,
            at: crate::time::now_iso(),
        })
    }

    pub fn record_error(&mut self, error: &AwareError, fallback: &str) {
        self.exit_code = Some(error.exit_code());
        self.outcome = match error {
            AwareError::Validation(_)
            | AwareError::Conflict(_)
            | AwareError::NotFound(_)
            | AwareError::StoreInvalid(_) => Outcome::Refused,
            _ => Outcome::Failed,
        };
        self.code = Some(crate::envelope::code_in(error).unwrap_or(fallback).into());
        self.message = Some(error.to_string());
    }

    pub fn rolled_back(&mut self) {
        self.record_error(
            &AwareError::Internal("the interrupted agent swap was rolled back".into()),
            "E_AGENT_SWAP_ROLLED_BACK",
        );
    }

    pub fn result(&self) -> Result<(), AwareError> {
        if self.outcome == Outcome::Committed {
            return Ok(());
        }
        Err(AwareError::Recorded {
            code: self
                .code
                .clone()
                .unwrap_or_else(|| "E_AGENT_OP_FAILED".into()),
            message: self
                .message
                .clone()
                .unwrap_or_else(|| "agent operation failed".into()),
            exit_code: self.exit_code.unwrap_or(1),
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request<'a> {
    pub op: swap::Op,
    pub target: &'a str,
    pub expect_agent: Option<&'a str>,
    pub expect_digest: Option<&'a str>,
    pub expect_generation: Option<u64>,
    pub expect_previous: Option<&'a str>,
    pub store_only: bool,
}

fn fingerprint(request: &Request<'_>) -> Result<String, AwareError> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(request)?)
    ))
}

fn id_key(id: &str) -> Result<String, AwareError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(AwareError::Validation(
            "[E_AGENT_OP_ID_INVALID] operation id must contain 1–128 ASCII letters, digits, dots, underscores or hyphens".into(),
        ));
    }
    // Hash the exact spelling. Even `..`, `CON` and case variants work on Windows.
    Ok(format!("{:x}", Sha256::digest(id.as_bytes())))
}

const ROOT: &str = "agent-ops";

fn root(paths: &Paths) -> PathBuf {
    paths.aware_home.join(ROOT)
}

pub(crate) struct Locked<'g> {
    _file: std::fs::File,
    _guard: &'g RefGuard,
}

pub(crate) fn lock<'g>(
    paths: &Paths,
    guard: &'g RefGuard,
    id: &str,
) -> Result<Locked<'g>, AwareError> {
    let key = id_key(id)?;
    crate::agent_store::guard::require_home(guard, paths)?;
    let dir = root(paths).join(".locks");
    create_dirs(&dir)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!("{key}.flock")))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(Locked {
        _file: file,
        _guard: guard,
    })
}

fn receipt_path(paths: &Paths, id: &str) -> Result<PathBuf, AwareError> {
    Ok(root(paths).join(format!("{}.json", id_key(id)?)))
}

pub(crate) fn read(paths: &Paths, id: &str) -> Result<Option<Receipt>, AwareError> {
    let path = receipt_path(paths, id)?;
    let Some(receipt) = read_json::<Receipt>(&path)? else {
        return Ok(None);
    };
    if receipt.op_id != id {
        return Err(conflict(id));
    }
    if receipt.schema != SCHEMA {
        return Err(state_error(&path, "unknown receipt schema"));
    }
    Ok(Some(receipt))
}

impl Receipt {
    /// Whether this receipt records the same request (CLI arguments).
    pub fn same_request(&self, other: &Receipt) -> bool {
        self.op_id == other.op_id && self.args == other.args
    }
}

pub(crate) fn replay(paths: &Paths, draft: &Receipt) -> Result<Option<Receipt>, AwareError> {
    let receipt = read(paths, &draft.op_id)?;
    if receipt.as_ref().is_some_and(|r| r.args != draft.args) {
        return Err(conflict(&draft.op_id));
    }
    Ok(receipt)
}

fn conflict(id: &str) -> AwareError {
    AwareError::Conflict(format!(
        "[E_AGENT_OP_CONFLICT] operation id {id} already identifies a different request"
    ))
}

pub(crate) fn write(paths: &Paths, receipt: &Receipt) -> Result<(), AwareError> {
    write_json(&receipt_path(paths, &receipt.op_id)?, receipt)
}

impl Receipt {
    pub fn repair_owner(&self) -> String {
        format!("{}:{}", self.op_id, self.args)
    }
}

#[derive(Serialize, Deserialize)]
struct StoreIntent {
    receipt: Receipt,
    stage: String,
}

fn store_intent_path(paths: &Paths, id: &str) -> Result<PathBuf, AwareError> {
    Ok(root(paths)
        .join(".store-only")
        .join(format!("{}.json", id_key(id)?)))
}

const STORE_STAGE_PREFIX: &str = ".stage-";

fn is_store_stage(name: &str) -> bool {
    name.strip_prefix(STORE_STAGE_PREFIX).is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub(crate) struct StoreStage {
    temp: tempfile::TempDir,
    // Keep the shared staging lock through cleanup or intent publication,
    // including the interval between store guard attempts.
    _lock: std::fs::File,
}

impl StoreStage {
    pub(crate) fn path(&self) -> &Path {
        self.temp.path()
    }
}

pub(crate) fn store_stage(paths: &Paths) -> Result<StoreStage, AwareError> {
    let dir = root(paths).join(".store-only");
    create_dirs(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("staging.flock"))?;
    match fs2::FileExt::try_lock_exclusive(&lock) {
        Ok(()) => {
            if let Err(error) = clean_abandoned_store_stages(&dir) {
                eprintln!("could not clean up abandoned store-only stages: {error}");
            }
            fs2::FileExt::unlock(&lock)?;
        }
        Err(error) if crate::agent_store::guard::lock_is_contended(&error) => {}
        Err(error) => return Err(error.into()),
    }
    fs2::FileExt::lock_shared(&lock)?;
    let temp = tempfile::Builder::new()
        .prefix(STORE_STAGE_PREFIX)
        .tempdir_in(dir)?;
    Ok(StoreStage { temp, _lock: lock })
}

fn clean_abandoned_store_stages(dir: &Path) -> Result<(), AwareError> {
    let mut retained = std::collections::HashSet::new();
    let mut stages = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.ends_with(".json") {
            if let Some(intent) = read_json::<StoreIntent>(&entry.path())? {
                retained.insert(intent.stage.to_ascii_lowercase());
            }
        } else if is_store_stage(name) {
            stages.push((name.to_owned(), entry.path()));
        }
    }
    for (name, path) in stages {
        if !retained.contains(&name.to_ascii_lowercase())
            && crate::agent_store::probe(&path)?.is_some_and(|meta| crate::fs::is_plain_dir(&meta))
        {
            std::fs::remove_dir_all(path)?;
        }
    }
    Ok(())
}

/// Start a store-only publication under the op lock and reference guard.
pub(crate) fn commit_store_only(
    paths: &Paths,
    guard: &RefGuard,
    stage: StoreStage,
    receipt: &Receipt,
) -> Result<(), AwareError> {
    let journal = store_intent_path(paths, &receipt.op_id)?;
    let stage_path = stage.path();
    let name = stage_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| state_error(stage_path, "invalid staged directory name"))?;
    crate::fs::sync_dir(stage_path)?;
    let intent = StoreIntent {
        receipt: receipt.clone(),
        stage: name.into(),
    };
    if let Err(error) = write_json(&journal, &intent) {
        if matches!(crate::agent_store::probe(&journal), Ok(None)) {
            return Err(error);
        }
        let _ = stage.temp.keep();
        return Err(store_only_unsettled(&receipt.op_id, error));
    }
    let _ = stage.temp.keep();
    settle_store_only(paths, guard, &journal, &intent)
}

pub(crate) fn pending_store_only(paths: &Paths, id: &str) -> Result<bool, AwareError> {
    Ok(crate::agent_store::probe(&store_intent_path(paths, id)?)?.is_some())
}

pub(crate) fn recover_store_only(
    paths: &Paths,
    guard: &RefGuard,
    id: &str,
) -> Result<(), AwareError> {
    let journal = store_intent_path(paths, id)?;
    let Some(intent) = read_json::<StoreIntent>(&journal)? else {
        return Ok(());
    };
    if intent.receipt.op_id != id {
        return Err(state_error(&journal, "intent names a different operation"));
    }
    settle_store_only(paths, guard, &journal, &intent)
}

fn settle_store_only(
    paths: &Paths,
    guard: &RefGuard,
    journal: &Path,
    intent: &StoreIntent,
) -> Result<(), AwareError> {
    match finish_store_only(paths, guard, journal, intent) {
        Err(error)
            if matches!(
                error,
                AwareError::StoreInvalid(_) | AwareError::StoreRepairRestart
            ) =>
        {
            Err(error)
        }
        // A pre-move refusal ends this request. A later fresh request can
        // supply the same bytes with a new operation ID.
        Err(error)
            if matches!(
                crate::envelope::code_in(&error),
                Some("E_AGENT_STORE_BUSY" | "E_AGENT_STORE_INVALID")
            ) =>
        {
            let mut receipt = intent.receipt.clone();
            receipt.record_error(&error, "E_AGENT_INSTALL_FAILED");
            write(paths, &receipt)?;
            clean_store_intent(journal, &intent.stage)?;
            Err(error)
        }
        Err(error) => Err(store_only_unsettled(&intent.receipt.op_id, error)),
        Ok(()) => Ok(()),
    }
}

pub(crate) fn store_only_unsettled(id: &str, error: AwareError) -> AwareError {
    AwareError::Internal(format!(
        "[E_AGENT_OP_UNSETTLED] store-only operation {id} still needs recovery: {error}"
    ))
}

fn finish_store_only(
    paths: &Paths,
    guard: &RefGuard,
    journal: &Path,
    intent: &StoreIntent,
) -> Result<(), AwareError> {
    let receipt = &intent.receipt;
    if receipt.schema != SCHEMA
        || receipt.op != swap::Op::StoreOnly
        || !is_store_stage(&intent.stage)
    {
        return Err(state_error(journal, "invalid store-only intent"));
    }
    let dir = crate::fs::containing_dir(journal);
    let stage = dir.join(&intent.stage);
    if read(paths, &receipt.op_id)?.is_none() {
        let working = stage.join("package");
        if !crate::agent_store::probe(&stage)?.is_some_and(|meta| crate::fs::is_plain_dir(&meta)) {
            return Err(state_error(&stage, "missing or invalid store-only stage"));
        }
        let agent = crate::agent_store::package_manifest(&working)?;
        let digest = super::integrity::tree_digest(&working)?;
        let key = crate::agent_store::receipt_key(&working)?;
        if agent.agent != receipt.agent
            || receipt.version.as_deref() != Some(&agent.version)
            || receipt.digest.as_deref() != Some(&digest)
            || receipt.receipt_key.as_deref() != Some(&key)
        {
            return Err(state_error(
                &stage,
                "staged package no longer matches the intent",
            ));
        }
        let owner = receipt.repair_owner();
        let mut receipt = receipt.clone();
        if let Some(report) = crate::agent_store::repair::list(paths, Some(&owner))?.pop() {
            receipt.repaired = Some(report);
        }
        let publication = crate::agent_store::repair::snapshot_for_install(
            paths,
            guard,
            &working,
            Some(&owner),
            &mut receipt.repaired,
        )?;
        let package = publication.package;
        if package.agent != receipt.agent || package.digest != digest || package.receipt_key != key
        {
            return Err(state_error(
                &stage,
                "published package differs from the intent",
            ));
        }
        // A previous attempt may have renamed the package before its
        // directory sync completed. Keep the intent and stage on failure.
        if !publication.published {
            crate::agent_store::sync_to_store(paths, &package.root)?;
        }
        crate::agent_store::stamps::stamp(paths, &package.agent, &package.digest, None)?;
        write(paths, &receipt)?;
    }
    clean_store_intent(journal, &intent.stage)
}

fn clean_store_intent(journal: &Path, stage: &str) -> Result<(), AwareError> {
    let dir = crate::fs::containing_dir(journal);
    match std::fs::remove_dir_all(dir.join(stage)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    std::fs::remove_file(journal)?;
    crate::fs::sync_dir(dir)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Generation {
    agent: String,
    generation: u64,
}

fn generation_path(paths: &Paths, id: &str) -> PathBuf {
    root(paths)
        .join(".generations")
        .join(format!("{}.json", swap::lock_key(id)))
}

pub(crate) fn generation(paths: &Paths, id: &str) -> Result<u64, AwareError> {
    let path = generation_path(paths, id);
    match read_json::<Generation>(&path)? {
        None => {
            // Windows can report a missing child when a parent is a file.
            // That is an obstructed counter, not a never-installed agent.
            for dir in [root(paths).as_path(), crate::fs::containing_dir(&path)] {
                match std::fs::metadata(dir) {
                    Ok(metadata) if metadata.is_dir() => {}
                    Ok(_) => return Err(state_error(dir, "expected a directory")),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(state_error(dir, error)),
                }
            }
            Ok(0)
        }
        Some(entry) if swap::lock_key(&entry.agent) == swap::lock_key(id) => Ok(entry.generation),
        Some(_) => Err(state_error(&path, "counter names another agent")),
    }
}

pub(crate) fn advance(paths: &Paths, id: &str, to: u64) -> Result<(), AwareError> {
    // Write again even when the value is already present: a previous rename
    // may have succeeded but failed its directory sync before recovery.
    let generation = generation(paths, id)?.max(to);
    write_json(
        &generation_path(paths, id),
        &Generation {
            agent: id.into(),
            generation,
        },
    )
}

fn state_error(path: &Path, error: impl std::fmt::Display) -> AwareError {
    AwareError::Internal(format!(
        "[E_AGENT_OP_STATE_UNREADABLE] {}: {error}",
        path.display()
    ))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, AwareError> {
    match crate::fs::retry_transient(|| std::fs::read(path)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| state_error(path, e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(state_error(path, e)),
    }
}

fn create_dirs(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    // Sync each new link from `dir` up to and including the one that names
    // `agent-ops` inside AWARE_HOME, also on retry after creation succeeded
    // but a sync did not. Never open AWARE_HOME's own parent: it may be
    // traversable but not readable.
    let mut link = dir;
    loop {
        let parent = crate::fs::containing_dir(link);
        crate::fs::sync_dir(parent)?;
        if link.file_name() == Some(std::ffi::OsStr::new(ROOT)) || parent == link {
            return Ok(());
        }
        link = parent;
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), AwareError> {
    let dir = crate::fs::containing_dir(path);
    create_dirs(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    let temp = temp.into_temp_path();
    match crate::fs::replace_file(&temp, path)? {
        crate::fs::Replaced::Durable => Ok(crate::fs::sync_dir(dir)?),
        crate::fs::Replaced::NotDurable(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage_alpha(paths: &Paths) -> (StoreStage, Receipt) {
        let stage = store_stage(paths).unwrap();
        let source = stage.path().join("package");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(
            source.join("manifest.yaml"),
            "agent: alpha\nversion: 1.0.0\ndescription: x\nstateful: false\nlicense: MIT\ntransport: { cli: { binary: alpha } }\ncommands: {}\n",
        )
        .unwrap();
        let digest = crate::install::integrity::tree_digest(&source).unwrap();
        let mut receipt = Receipt::new(
            "store-alpha",
            &Request {
                op: swap::Op::StoreOnly,
                target: "source",
                store_only: true,
                expect_agent: Some("alpha"),
                expect_digest: Some(&digest),
                expect_generation: None,
                expect_previous: None,
            },
            "alpha",
        )
        .unwrap();
        receipt.digest = Some(digest);
        receipt.receipt_key = Some(crate::agent_store::NO_RECEIPT.into());
        receipt.version = Some("1.0.0".into());
        (stage, receipt)
    }

    #[test]
    fn a_published_intent_with_a_failed_sync_reports_unsettled() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: temp.path().join("home"),
        };
        let guard = crate::agent_store::open(&paths).unwrap();
        let _op_lock = lock(&paths, &guard, "store-alpha").unwrap();
        let (stage, receipt) = stage_alpha(&paths);
        let staged_path = stage.path().to_path_buf();

        crate::fs::inject_post_replace_sync_failure();
        let error = commit_store_only(&paths, &guard, stage, &receipt).unwrap_err();
        assert_eq!(
            crate::envelope::code_in(&error),
            Some("E_AGENT_OP_UNSETTLED")
        );
        assert!(pending_store_only(&paths, &receipt.op_id).unwrap());
        assert!(staged_path.is_dir());
        assert!(read(&paths, &receipt.op_id).unwrap().is_none());
        recover_store_only(&paths, &guard, &receipt.op_id).unwrap();
        assert_eq!(
            read(&paths, &receipt.op_id).unwrap().unwrap().outcome,
            Outcome::Committed
        );
        assert!(!staged_path.exists());
    }

    #[test]
    fn later_staging_cleans_orphans_but_preserves_live_and_journaled_copies() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: temp.path().join("home"),
        };
        let live = store_stage(&paths).unwrap();
        let dir = live.path().parent().unwrap();
        let orphan = dir.join(".stage-orphan");
        std::fs::create_dir_all(orphan.join("package")).unwrap();
        std::fs::write(orphan.join("package/partial.txt"), "partial copy").unwrap();
        let concurrent = store_stage(&paths).unwrap();
        assert!(live.path().is_dir());
        assert!(orphan.is_dir());
        drop(concurrent);
        drop(live);

        let guard = crate::agent_store::open(&paths).unwrap();
        let _op_lock = lock(&paths, &guard, "store-alpha").unwrap();
        let (stage, receipt) = stage_alpha(&paths);
        assert!(!orphan.exists());
        let staged_path = stage.path().to_path_buf();
        crate::fs::inject_post_replace_sync_failure();
        commit_store_only(&paths, &guard, stage, &receipt).unwrap_err();
        let _next = store_stage(&paths).unwrap();
        assert!(staged_path.is_dir());
        recover_store_only(&paths, &guard, &receipt.op_id).unwrap();
        assert!(!staged_path.exists());
    }

    #[test]
    fn store_only_intent_recovers_with_or_without_a_published_snapshot() {
        for published in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let paths = Paths {
                aware_home: temp.path().join("home"),
            };
            let guard = crate::agent_store::open(&paths).unwrap();
            let _op_lock = lock(&paths, &guard, "store-alpha").unwrap();
            let (stage, mut receipt) = stage_alpha(&paths);
            let source = stage.path().join("package");
            let digest = receipt.digest.clone().unwrap();
            receipt.generation = 4;
            advance(&paths, "alpha", 4).unwrap();
            let stage = stage.temp.keep();
            let journal = store_intent_path(&paths, &receipt.op_id).unwrap();
            write_json(
                &journal,
                &StoreIntent {
                    receipt,
                    stage: stage.file_name().unwrap().to_str().unwrap().into(),
                },
            )
            .unwrap();
            if published {
                crate::agent_store::snapshot(&paths, &source, &guard).unwrap();
            }
            recover_store_only(&paths, &guard, "store-alpha").unwrap();
            recover_store_only(&paths, &guard, "store-alpha").unwrap();
            let receipt = read(&paths, "store-alpha").unwrap().unwrap();
            assert_eq!(receipt.outcome, Outcome::Committed);
            assert_eq!(receipt.generation, 4);
            assert_eq!(generation(&paths, "alpha").unwrap(), 4);
            assert!(crate::agent_store::stamps::last_needed(&paths, "alpha", &digest).is_some());
            assert!(!paths.agents_dir().exists());
            assert!(!journal.exists());
        }
    }

    #[test]
    fn store_only_recovery_retries_publication_sync_before_committing() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: temp.path().join("home"),
        };
        let guard = crate::agent_store::open(&paths).unwrap();
        let (stage, receipt) = stage_alpha(&paths);
        let _op_lock = lock(&paths, &guard, &receipt.op_id).unwrap();
        let staged_path = stage.path().to_path_buf();
        let container = crate::agent_store::digest_container(
            &paths,
            "alpha",
            receipt.digest.as_deref().unwrap(),
        )
        .unwrap();
        let package = container.join(crate::agent_store::NO_RECEIPT);

        crate::fs::inject_dir_sync_failure(&package);
        let error = commit_store_only(&paths, &guard, stage, &receipt).unwrap_err();
        assert_eq!(
            crate::envelope::code_in(&error),
            Some("E_AGENT_OP_UNSETTLED")
        );
        assert!(package.is_dir());

        for dir in [&package, &container, &paths.agent_store_dir()] {
            crate::fs::inject_dir_sync_failure(dir);
            let error = recover_store_only(&paths, &guard, &receipt.op_id).unwrap_err();
            assert_eq!(
                crate::envelope::code_in(&error),
                Some("E_AGENT_OP_UNSETTLED")
            );
            assert!(pending_store_only(&paths, &receipt.op_id).unwrap());
            assert!(staged_path.is_dir());
            assert!(read(&paths, &receipt.op_id).unwrap().is_none());
        }

        recover_store_only(&paths, &guard, &receipt.op_id).unwrap();
        assert_eq!(
            read(&paths, &receipt.op_id).unwrap().unwrap().outcome,
            Outcome::Committed
        );
        assert!(!pending_store_only(&paths, &receipt.op_id).unwrap());
        assert!(!staged_path.exists());
    }

    #[test]
    fn op_id_filename_preserves_full_grammar_and_case() {
        for id in [".", "..", "_x", "-x", "CON", "a.B-c_3", &"a".repeat(128)] {
            let key = id_key(id).unwrap();
            assert_eq!(key.len(), 64);
            assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_ne!(id_key("ID").unwrap(), id_key("id").unwrap());
        for id in ["", "/", "a b", "a\\b", "é", &"a".repeat(129)] {
            assert_eq!(
                crate::envelope::code_in(&id_key(id).unwrap_err()),
                Some("E_AGENT_OP_ID_INVALID")
            );
        }
    }

    #[test]
    fn fingerprints_bind_arguments_and_all_terminal_receipts_replay_as_written() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_owned(),
        };
        let mut request = Request {
            op: swap::Op::Uninstall,
            target: "test",
            expect_agent: None,
            expect_digest: None,
            expect_generation: Some(3),
            expect_previous: None,
            store_only: false,
        };
        let draft = Receipt::new("one", &request, "test").unwrap();
        assert!(replay(&paths, &draft).unwrap().is_none());
        request.expect_generation = Some(4);
        let different = Receipt::new("one", &request, "test").unwrap();
        for (outcome, error) in [
            (Outcome::Committed, None),
            (
                Outcome::Refused,
                Some(AwareError::Conflict("[E_TEST] refused".into())),
            ),
            (Outcome::Failed, Some(AwareError::Internal("failed".into()))),
        ] {
            let mut receipt = draft.clone();
            if let Some(error) = &error {
                receipt.record_error(error, "E_TEST_FAILED");
            }
            write(&paths, &receipt).unwrap();
            let replayed = replay(&paths, &draft).unwrap().unwrap();
            assert_eq!(replayed.outcome, outcome);
            assert_eq!(
                serde_json::to_value(&replayed).unwrap(),
                serde_json::to_value(&receipt).unwrap()
            );
            assert_eq!(
                replayed.result().err().map(|e| e.exit_code()),
                error.map(|e| e.exit_code())
            );
            let conflict = replay(&paths, &different).unwrap_err();
            assert_eq!(
                crate::envelope::code_in(&conflict),
                Some("E_AGENT_OP_CONFLICT")
            );
        }
    }

    #[test]
    fn generation_is_case_folded_monotonic_and_missing_is_distinct_from_corrupt() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_owned(),
        };
        assert_eq!(generation(&paths, "Alpha").unwrap(), 0);
        advance(&paths, "Alpha", 2).unwrap();
        advance(&paths, "alpha", 1).unwrap();
        assert_eq!(generation(&paths, "ALPHA").unwrap(), 2);
        std::fs::write(generation_path(&paths, "Alpha"), b"broken counter").unwrap();
        let error = generation(&paths, "Alpha").unwrap_err();
        assert_eq!(
            crate::envelope::code_in(&error),
            Some("E_AGENT_OP_STATE_UNREADABLE")
        );
    }
}
