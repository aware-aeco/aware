use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{InvalidPackage, RefGuard, Verification};
use crate::error::AwareError;
use crate::paths::Paths;

const ROOT: &str = ".quarantine";
const INTENT_SUFFIX: &str = ".intent.json";
const STAGE_PREFIX: &str = ".tmp-repair-";

pub(crate) fn is_reserved(id: &str) -> bool {
    id.trim_end_matches(['.', ' ']).eq_ignore_ascii_case(ROOT)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Repair {
    pub quarantined_to: PathBuf,
    pub reason: String,
}

impl Repair {
    pub fn warn(&self) {
        eprintln!(
            "\u{26a0} a corrupt agent store package was quarantined at {} ({}); a fresh copy was stored",
            self.quarantined_to.display(),
            self.reason
        );
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Intent {
    agent: String,
    digest: String,
    receipt_key: String,
    source_identity: (u64, u64, u64),
    event: String,
    reason: String,
    quarantined_at: String,
    by: String,
    operation: Option<String>,
}

fn invalid(path: &Path, reason: impl std::fmt::Display) -> AwareError {
    AwareError::Validation(format!(
        "[E_AGENT_STORE_INVALID] {}: {reason}",
        path.display()
    ))
}

fn busy(reason: impl std::fmt::Display) -> AwareError {
    AwareError::Conflict(format!("[E_AGENT_STORE_BUSY] {reason}"))
}

pub(crate) fn exclusive(paths: &Paths) -> Result<RefGuard, AwareError> {
    RefGuard::exclusive_within(paths, Duration::from_secs(2))?
        .ok_or_else(|| busy("the agent store reference lock is held"))
}

/// Retry an install after dropping all locks. The operation must revalidate
/// its inputs under the new guard before it asks to move a package.
pub(crate) fn with_install_guard<T>(
    paths: &Paths,
    run: impl FnMut(&RefGuard) -> Result<T, AwareError>,
) -> Result<T, AwareError> {
    recover_pending(paths)?;
    with_repair_retry(paths, run)
}

pub(crate) fn with_repair_retry<T>(
    paths: &Paths,
    mut run: impl FnMut(&RefGuard) -> Result<T, AwareError>,
) -> Result<T, AwareError> {
    let mut needs_exclusive = false;
    loop {
        let guard = if needs_exclusive {
            let guard = exclusive(paths)?;
            recover(paths, &guard)?;
            guard
        } else {
            crate::agent_store::open(paths)?
        };
        let result = run(&guard);
        drop(guard);
        match result {
            Err(AwareError::StoreInvalid(_)) if !needs_exclusive => needs_exclusive = true,
            Err(AwareError::StoreRepairRestart) => needs_exclusive = false,
            result => return result,
        }
    }
}

fn require_exclusive(paths: &Paths, guard: &RefGuard) -> Result<(), AwareError> {
    super::guard::require_home(guard, paths)?;
    if !guard.is_exclusive() {
        return Err(AwareError::Internal(
            "store repair requires an exclusive reference guard".into(),
        ));
    }
    Ok(())
}

fn ensure_unleased(paths: &Paths, target: &InvalidPackage) -> Result<(), AwareError> {
    let dir = super::lease::leases_dir(paths);
    if super::probe(&dir)?.is_some_and(|meta| !crate::fs::is_plain_dir(&meta)) {
        return Err(busy(format!("cannot inspect leases at {}", dir.display())));
    }
    let leases = super::lease::list(paths)
        .map_err(|error| busy(format!("cannot inspect all run leases: {error}")))?;
    if let Some(lease) = leases
        .unreadable
        .iter()
        .find(|lease| lease.live != Some(false))
    {
        return Err(busy(format!(
            "cannot rule out a live run lease at {} ({})",
            lease.path, lease.problem
        )));
    }
    let identity = crate::fs::entry_identity(&target.root)?;
    for lease in leases.leases {
        for package in lease.packages {
            if !package.agent.eq_ignore_ascii_case(&target.agent)
                || package.digest != target.digest
                || package.receipt_key != target.receipt_key
            {
                continue;
            }
            let root = Path::new(&package.root);
            let held = crate::fs::entry_identity(root).map_err(|error| {
                busy(format!(
                    "cannot resolve the package leased by run {}: {error}",
                    lease.run_id
                ))
            })?;
            if held == identity {
                return Err(busy(format!(
                    "run {} is using {}",
                    lease.run_id,
                    target.root.display()
                )));
            }
        }
    }
    Ok(())
}

fn event_dir(paths: &Paths, intent: &Intent) -> Result<PathBuf, AwareError> {
    let hex = super::digest_hex(&intent.digest);
    let valid_event = intent
        .event
        .strip_prefix(&format!("{}-", intent.receipt_key))
        .and_then(|tail| tail.rsplit_once('-'))
        .is_some_and(|(time, uuid)| {
            !time.is_empty()
                && time.bytes().all(|b| b.is_ascii_digit())
                && uuid.len() == 8
                && uuid.bytes().all(|b| b.is_ascii_hexdigit())
        });
    let Some(hex) = hex.filter(|_| {
        valid_event
            && super::is_receipt_key(&intent.receipt_key)
            && super::is_store_agent_id(&intent.agent)
    }) else {
        return Err(invalid(
            &paths.agent_store_dir(),
            "invalid repair intent identity",
        ));
    };
    let dir = paths
        .agent_store_dir()
        .join(ROOT)
        .join(&intent.agent)
        .join(hex)
        .join(&intent.event);
    super::import::no_link_below_v2(paths, &dir)?;
    Ok(dir)
}

fn intent_path(event: &Path, intent: &Intent) -> PathBuf {
    crate::fs::containing_dir(event).join(format!("{}{INTENT_SUFFIX}", intent.event))
}

fn validate_journal_path(event: &Path, intent: &Intent, journal: &Path) -> Result<(), AwareError> {
    let expected = intent_path(event, intent);
    // The leaf name is generated from the event. Compare its containing
    // directory physically so case aliases work without accepting hard links
    // to the journal under a different name or directory.
    if expected.file_name() != journal.file_name()
        || crate::fs::entry_identity_if_exists(crate::fs::containing_dir(&expected))?
            != Some(crate::fs::entry_identity(crate::fs::containing_dir(
                journal,
            ))?)
    {
        return Err(invalid(
            journal,
            "repair intent is filed under a different identity",
        ));
    }
    Ok(())
}

fn write_record(path: &Path, intent: &Intent) -> Result<(), AwareError> {
    match crate::app_lock::replace_atomically(path, &serde_json::to_vec_pretty(intent)?)? {
        crate::fs::Replaced::Durable => Ok(()),
        crate::fs::Replaced::NotDurable(error) => Err(error.into()),
    }
}

fn verify(target: &InvalidPackage) -> Result<super::StoredPackage, Verification> {
    super::verify_package_with(
        &target.root,
        &target.agent,
        &target.digest,
        &target.receipt_key,
        crate::install::integrity::tree_digest,
    )
}

fn stage_name(event: &str) -> String {
    format!("{STAGE_PREFIX}{event}")
}

pub(crate) fn repair_package(
    paths: &Paths,
    guard: &RefGuard,
    source: &Path,
    target: &InvalidPackage,
    operation: Option<&str>,
) -> Result<Option<Repair>, AwareError> {
    require_exclusive(paths, guard)?;
    let container = super::digest_container(paths, &target.agent, &target.digest)?;
    if !super::is_receipt_key(&target.receipt_key)
        || container.join(&target.receipt_key) != target.root
    {
        return Err(invalid(&target.root, "invalid repair target"));
    }
    if super::probe(&target.root)?.is_none() {
        return Ok(None);
    }
    let reason = match verify(target) {
        Ok(_) => return Ok(None),
        Err(error) if error.corruption => error.reason,
        Err(error) => return Err(invalid(&target.root, error.reason)),
    };
    ensure_unleased(paths, target)?;
    let time = chrono::Utc::now();
    let uuid = uuid::Uuid::new_v4().simple().to_string();
    let event = format!(
        "{}-{}-{}",
        target.receipt_key,
        time.timestamp_millis(),
        uuid.chars().take(8).collect::<String>()
    );
    let intent = Intent {
        agent: target.agent.clone(),
        digest: target.digest.clone(),
        receipt_key: target.receipt_key.clone(),
        source_identity: crate::fs::entry_identity(&target.root)?,
        event,
        reason,
        quarantined_at: time.to_rfc3339(),
        by: format!("aware {} agent install", env!("CARGO_PKG_VERSION")),
        operation: operation.map(str::to_owned),
    };
    let event = event_dir(paths, &intent)?;
    let parent = crate::fs::containing_dir(&event);
    std::fs::create_dir_all(parent)?;
    super::sync_to_store(paths, parent)?;
    let stage = container.join(stage_name(&intent.event));
    let journal = intent_path(&event, &intent);
    if super::probe(&event)?.is_some()
        || super::probe(&journal)?.is_some()
        || super::probe(&stage)?.is_some()
    {
        return Err(invalid(&event, "repair event name already exists"));
    }
    let prepare = (|| {
        super::stage_package(
            source,
            &stage,
            &intent.agent,
            &intent.digest,
            &intent.receipt_key,
            super::next_call(),
        )?
        .map_err(|reason| invalid(source, reason))?;
        super::verify_existing(&stage, &intent.agent, &intent.digest, &intent.receipt_key)?;
        crate::fs::sync_tree(&stage)?;
        super::sync_to_store(paths, &container)?;
        write_record(&journal, &intent)
    })();
    if let Err(error) = prepare {
        // An atomic write can fail after publication. Keep the stage if the
        // journal may already exist so recovery can still finish.
        if matches!(super::probe(&journal), Ok(None)) {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(error);
        }
        return Err(unsettled(&journal, error));
    }
    checkpoint("intent")?;
    finish(paths, &journal, &intent).map_err(|error| {
        if crate::envelope::code_in(&error) == Some("E_AGENT_STORE_BUSY") {
            error
        } else {
            unsettled(&journal, error)
        }
    })
}

fn unsettled(journal: &Path, error: AwareError) -> AwareError {
    AwareError::Internal(format!(
        "[E_AGENT_OP_UNSETTLED] store repair at {} still needs recovery: {error}",
        journal.display()
    ))
}

#[cfg(test)]
thread_local! {
    static INTERRUPT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

fn checkpoint(step: &str) -> Result<(), AwareError> {
    #[cfg(test)]
    if INTERRUPT.with(|at| at.get() == Some(step)) {
        return Err(AwareError::Internal(format!(
            "interrupted repair after {step}"
        )));
    }
    let _ = step;
    Ok(())
}

fn finish(paths: &Paths, journal: &Path, intent: &Intent) -> Result<Option<Repair>, AwareError> {
    let event = event_dir(paths, intent)?;
    validate_journal_path(&event, intent, journal)?;
    let container = super::digest_container(paths, &intent.agent, &intent.digest)?;
    let canonical = container.join(&intent.receipt_key);
    let stage = container.join(stage_name(&intent.event));
    let quarantine = event.join("package");
    let target = InvalidPackage {
        root: canonical.clone(),
        agent: intent.agent.clone(),
        digest: intent.digest.clone(),
        receipt_key: intent.receipt_key.clone(),
        reason: intent.reason.clone(),
    };
    if super::probe(&quarantine)?.is_none() {
        if crate::fs::entry_identity(&canonical)? != intent.source_identity {
            return Err(invalid(
                &canonical,
                "repair source changed after journaling",
            ));
        }
        match verify(&target) {
            Ok(_) => return Err(invalid(&canonical, "repair source now verifies")),
            Err(error) if !error.corruption => return Err(invalid(&canonical, error.reason)),
            Err(_) => {}
        }
        if crate::fs::entry_identity(&canonical)? != intent.source_identity {
            return Err(invalid(
                &canonical,
                "repair source changed after journaling",
            ));
        }
        ensure_unleased(paths, &target)?;
        super::verify_existing(&stage, &intent.agent, &intent.digest, &intent.receipt_key)?;
        std::fs::create_dir_all(&event)?;
        super::sync_to_store(paths, &event)?;
        crate::fs::rename_dir_no_replace(&canonical, &quarantine)?;
        checkpoint("quarantine rename")?;
    }
    if crate::fs::entry_identity(&quarantine)? != intent.source_identity {
        return Err(invalid(
            &quarantine,
            "quarantine entry differs from the repair source",
        ));
    }
    crate::fs::sync_dir(&event)?;
    crate::fs::sync_dir(&container)?;
    write_record(&event.join("quarantine.json"), intent)?;
    if super::probe(&canonical)?.is_none() {
        super::verify_existing(&stage, &intent.agent, &intent.digest, &intent.receipt_key)?;
        crate::fs::rename_dir_no_replace(&stage, &canonical)?;
        checkpoint("publication")?;
    }
    super::verify_existing(
        &canonical,
        &intent.agent,
        &intent.digest,
        &intent.receipt_key,
    )?;
    super::sync_to_store(paths, &canonical)?;
    clean_intent(&stage, journal)?;
    Ok(Some(Repair {
        quarantined_to: quarantine,
        reason: intent.reason.clone(),
    }))
}

fn clean_intent(stage: &Path, journal: &Path) -> Result<(), AwareError> {
    if super::probe(stage)?.is_some() {
        std::fs::remove_dir_all(stage)?;
        crate::fs::sync_dir(crate::fs::containing_dir(stage))?;
    }
    std::fs::remove_file(journal)?;
    crate::fs::sync_dir(crate::fs::containing_dir(journal))?;
    Ok(())
}

fn entries(path: &Path) -> Result<Vec<PathBuf>, AwareError> {
    match super::probe(path)? {
        None => Ok(Vec::new()),
        Some(meta) if crate::fs::is_plain_dir(&meta) => {
            std::fs::read_dir(path)?.map(|e| Ok(e?.path())).collect()
        }
        Some(_) => Err(invalid(path, "expected a plain directory")),
    }
}

fn candidates(paths: &Paths) -> Result<Vec<PathBuf>, AwareError> {
    let root = paths.agent_store_dir().join(ROOT);
    let mut found = Vec::new();
    for agent in entries(&root)? {
        for digest in entries(&agent)? {
            found.extend(entries(&digest)?);
        }
    }
    found.sort();
    Ok(found)
}

fn pending(paths: &Paths) -> Result<Vec<PathBuf>, AwareError> {
    Ok(candidates(paths)?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(INTENT_SUFFIX))
        })
        .collect())
}

/// Existing entries a GC apply must retain until interrupted repairs finish.
pub(crate) fn pending_identities(paths: &Paths) -> Result<HashSet<(u64, u64, u64)>, AwareError> {
    let mut protected = HashSet::new();
    for journal in pending(paths)? {
        let intent = read_record(&journal)?;
        validate_journal_path(&event_dir(paths, &intent)?, &intent, &journal)?;
        let container = super::digest_container(paths, &intent.agent, &intent.digest)?;
        for path in [
            container.join(&intent.receipt_key),
            container.join(stage_name(&intent.event)),
        ] {
            protected.extend(crate::fs::entry_identity_if_exists(&path)?);
        }
    }
    Ok(protected)
}

pub(crate) fn pending_for(
    paths: &Paths,
    id: &str,
    digest: &str,
    key: &str,
) -> Result<bool, AwareError> {
    let Some(hex) = super::digest_hex(digest) else {
        return Err(invalid(
            &paths.agent_store_dir(),
            "invalid digest for repair lookup",
        ));
    };
    let dir = paths.agent_store_dir().join(ROOT).join(id).join(hex);
    super::import::no_link_below_v2(paths, &dir)?;
    let prefix = format!("{key}-");
    Ok(entries(&dir)?.iter().any(|entry| {
        entry
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(INTENT_SUFFIX))
    }))
}

fn read_record(path: &Path) -> Result<Intent, AwareError> {
    if !super::probe(path)?.is_some_and(|meta| crate::fs::is_plain_file(&meta)) {
        return Err(invalid(path, "expected a plain repair record"));
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// Proactive recovery for installs. Commands that inspect package references
/// use the canonical namespace even if an interrupted repair left a gap.
pub(crate) fn recover_pending(paths: &Paths) -> Result<(), AwareError> {
    super::prepare(paths)?;
    let shared = super::open_for_report(paths)?;
    let needed = !pending(paths)?.is_empty();
    drop(shared);
    if needed {
        let guard = exclusive(paths)?;
        recover(paths, &guard)?;
    }
    Ok(())
}

pub(crate) fn recover(paths: &Paths, guard: &RefGuard) -> Result<(), AwareError> {
    require_exclusive(paths, guard)?;
    for journal in pending(paths)? {
        if let Some(repair) = finish(paths, &journal, &read_record(&journal)?)? {
            repair.warn();
        }
    }
    Ok(())
}

pub(crate) fn list(paths: &Paths, operation: Option<&str>) -> Result<Vec<Repair>, AwareError> {
    let mut repairs = Vec::new();
    for entry in candidates(paths)? {
        if !super::probe(&entry)?.is_some_and(|meta| crate::fs::is_plain_dir(&meta)) {
            continue;
        }
        let record = entry.join("quarantine.json");
        if super::probe(&record)?.is_none() {
            continue;
        }
        let intent = read_record(&record)?;
        if crate::fs::entry_identity_if_exists(&event_dir(paths, &intent)?)?
            != Some(crate::fs::entry_identity(&entry)?)
        {
            return Err(invalid(
                &entry,
                "quarantine record is filed under a different identity",
            ));
        }
        if operation.is_none() || intent.operation.as_deref() == operation {
            repairs.push(Repair {
                quarantined_to: entry.join("package"),
                reason: intent.reason,
            });
        }
    }
    Ok(repairs)
}

/// Verify before a durable publication intent is written, or repair on the
/// exclusive retry. A repair restarts the caller under its normal shared lock.
pub(crate) fn check_for_install(
    paths: &Paths,
    guard: &RefGuard,
    source: &Path,
    identity: (&str, &str, &str),
    operation: Option<&str>,
    repaired: &mut Option<Repair>,
) -> Result<(), AwareError> {
    let (id, digest, key) = identity;
    let path = super::digest_container(paths, id, digest)?.join(key);
    if super::probe(&path)?.is_none() {
        return Ok(());
    }
    match super::verify_existing(&path, id, digest, key) {
        Ok(_) => Ok(()),
        Err(AwareError::StoreInvalid(target)) if guard.is_exclusive() => {
            repair_and_restart(paths, guard, source, &target, operation, repaired)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn snapshot_for_install(
    paths: &Paths,
    guard: &RefGuard,
    source: &Path,
    operation: Option<&str>,
    repaired: &mut Option<Repair>,
) -> Result<super::SnapshotPublication, AwareError> {
    match super::snapshot_publication(paths, source, guard) {
        Err(AwareError::StoreInvalid(target)) if guard.is_exclusive() => {
            repair_and_restart(paths, guard, source, &target, operation, repaired)?;
            super::snapshot_publication(paths, source, guard)
        }
        result => result,
    }
}

fn repair_and_restart(
    paths: &Paths,
    guard: &RefGuard,
    source: &Path,
    target: &InvalidPackage,
    operation: Option<&str>,
    repaired: &mut Option<Repair>,
) -> Result<(), AwareError> {
    if let Some(repair) = repair_package(paths, guard, source, target, operation)? {
        repair.warn();
        *repaired = Some(repair);
        return Err(AwareError::StoreRepairRestart);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn case_aliased_quarantine_paths_support_recovery_and_reporting() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("home"),
        };
        for id in ["sample", "Sample"] {
            let source = tmp.path().join("source");
            super::super::tests::write_agent(&source, id, "1.0.0");
            let shared = super::super::open(&paths).unwrap();
            let package = super::super::snapshot(&paths, &source, &shared).unwrap();
            std::fs::write(package.root.join("skills/a.md"), "corrupt").unwrap();
            let AwareError::StoreInvalid(target) =
                super::super::snapshot(&paths, &source, &shared).unwrap_err()
            else {
                panic!("expected typed invalid package");
            };
            drop(shared);

            let guard = exclusive(&paths).unwrap();
            if id == "sample" {
                repair_package(&paths, &guard, &source, &target, Some(id))
                    .unwrap()
                    .unwrap();
            } else {
                INTERRUPT.with(|at| at.set(Some("intent")));
                let result = repair_package(&paths, &guard, &source, &target, Some(id));
                INTERRUPT.with(|at| at.set(None));
                assert!(result.unwrap_err().to_string().contains("after intent"));
                let journals = pending(&paths).unwrap();
                assert_eq!(journals.len(), 1);
                assert!(journals[0].starts_with(paths.agent_store_dir().join(ROOT).join("sample")));
                let protected = pending_identities(&paths).unwrap();
                let enumerated_package = paths
                    .agent_store_dir()
                    .join("sample")
                    .join(super::super::digest_hex(&package.digest).unwrap())
                    .join(&package.receipt_key);
                assert!(
                    protected.contains(&crate::fs::entry_identity(&enumerated_package).unwrap())
                );
                recover(&paths, &guard).unwrap();
                assert!(pending(&paths).unwrap().is_empty());
                assert!(verify(&target).is_ok());
            }
        }
        assert_eq!(list(&paths, None).unwrap().len(), 2);
        assert_eq!(list(&paths, Some("Sample")).unwrap().len(), 1);
    }

    #[test]
    fn repair_intent_recovers_before_move_after_move_and_after_publish() {
        for step in ["intent", "quarantine rename", "publication"] {
            let tmp = tempfile::tempdir().unwrap();
            let paths = Paths {
                aware_home: tmp.path().join("home"),
            };
            let current = tmp.path().join("source");
            super::super::tests::write_agent(&current, "alpha", "1.0.0");
            let shared = super::super::open(&paths).unwrap();
            let package = super::super::snapshot(&paths, &current, &shared).unwrap();
            std::fs::write(package.root.join("skills/a.md"), "corrupt").unwrap();
            let AwareError::StoreInvalid(target) =
                super::super::snapshot(&paths, &current, &shared).unwrap_err()
            else {
                panic!("expected typed invalid package");
            };
            drop(shared);

            let guard = exclusive(&paths).unwrap();
            INTERRUPT.with(|at| at.set(Some(step)));
            let failed = repair_package(&paths, &guard, &current, &target, Some("op:args"));
            INTERRUPT.with(|at| at.set(None));
            assert!(failed.unwrap_err().to_string().contains(step));
            assert_eq!(pending(&paths).unwrap().len(), 1);
            drop(guard);

            recover_pending(&paths).unwrap();
            recover_pending(&paths).unwrap();
            assert!(pending(&paths).unwrap().is_empty());
            let recordings = list(&paths, Some("op:args")).unwrap();
            assert_eq!(recordings.len(), 1);
            let restored =
                super::verify(&target).unwrap_or_else(|error| panic!("{}", error.reason));
            assert_eq!(restored, package);
            let quarantine = &recordings[0].quarantined_to;
            assert_eq!(
                std::fs::read_to_string(quarantine.join("skills/a.md")).unwrap(),
                "corrupt"
            );
            assert!(
                quarantine
                    .parent()
                    .unwrap()
                    .join("quarantine.json")
                    .is_file()
            );
        }
    }

    #[test]
    fn a_malformed_but_locked_lease_refuses_repair() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("home"),
        };
        let source = tmp.path().join("source");
        super::super::tests::write_agent(&source, "alpha", "1.0.0");
        let shared = super::super::open(&paths).unwrap();
        let package = super::super::snapshot(&paths, &source, &shared).unwrap();
        std::fs::write(package.root.join("skills/a.md"), "corrupt").unwrap();
        let AwareError::StoreInvalid(target) =
            super::super::snapshot(&paths, &source, &shared).unwrap_err()
        else {
            panic!("expected typed invalid package");
        };
        let dir = super::super::lease::leases_dir(&paths);
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::File::create(dir.join("unreadable.lease")).unwrap();
        fs2::FileExt::lock_exclusive(&file).unwrap();
        drop(shared);
        let guard = exclusive(&paths).unwrap();
        let error = repair_package(&paths, &guard, &source, &target, None).unwrap_err();
        assert_eq!(crate::envelope::code_in(&error), Some("E_AGENT_STORE_BUSY"));
        assert!(list(&paths, None).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(package.root.join("skills/a.md")).unwrap(),
            "corrupt"
        );
    }
}
