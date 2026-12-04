//! Uninstall — remove an agent or app folder.

use crate::agent_store::RefGuard;
use crate::error::AwareError;
use crate::paths::Paths;

use super::{ops, swap};

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UninstallOutcome {
    pub agent: String,
    pub previous_digest: Option<String>,
    pub generation: u64,
    pub op_id: Option<String>,
    pub replayed: bool,
}

impl UninstallOutcome {
    pub fn replay(receipt: &ops::Receipt) -> Self {
        Self {
            agent: receipt.agent.clone(),
            previous_digest: receipt.previous_digest.clone(),
            generation: receipt.generation,
            op_id: Some(receipt.op_id.clone()),
            replayed: true,
        }
    }
}

/// Whether `agents/` lists a folder under `id` itself (case-folded), rather
/// than `id` reaching it only as a filesystem alias.
pub(super) fn names_installed_folder(paths: &Paths, id: &str) -> Result<bool, AwareError> {
    let key = swap::lock_key(id);
    let entries = match std::fs::read_dir(paths.agents_dir()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        if entry?
            .file_name()
            .to_str()
            .is_some_and(|name| swap::lock_key(name) == key)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove `agents/<id>/`. The immutable agent store (`agent-store/<id>/`) is
/// deliberately left alone (#626): its packages are unreachable once the
/// working copy is gone (a run then refuses with the missing-agent error), and
/// removing them is GC's job (#629), which needs run leases (#627).
///
/// #627: the working copy is moved aside whole by one journaled swap under the
/// agent's swap lock, then deleted — a reader never sees a partially deleted
/// agent, and an interrupted uninstall is finished or rolled back by the next
/// command that touches the agent.
pub(crate) fn uninstall_agent(
    id: &str,
    paths: &Paths,
    guard: &RefGuard,
    expect_digest: Option<&str>,
    expect_generation: Option<u64>,
    mut receipt: Option<&mut ops::Receipt>,
) -> Result<UninstallOutcome, AwareError> {
    let missing = || {
        AwareError::NotFound(format!(
            "[E_AGENT_NOT_INSTALLED] agent {id} is not installed"
        ))
    };
    // Fenced like every other agent-id join (#365): `id` is typed by a person
    // and must never name a directory outside `agents/` — nor the swap area.
    if !crate::manifest::loader::is_safe_segment(id) || crate::install::swap::is_swap_area(id) {
        return Err(missing());
    }
    let mut txn = swap::begin(paths, guard, &[id], None)?;
    let generation = ops::generation(paths, id)?;
    if let Some(receipt) = receipt.as_deref_mut() {
        receipt.generation = generation;
    }
    let dir = paths.agents_dir().join(id);
    match crate::agent_store::probe(&dir)? {
        None => return Err(missing()),
        // Only an installed agent is a directory; a stray file (or a link) at
        // that name is not ours to delete, so leave it and say what is there.
        Some(meta) if !meta.is_dir() => {
            return Err(AwareError::Validation(format!(
                "agents/{id} is not an installed agent (it is not a folder), so nothing was removed; move or delete it by hand if it should not be there"
            )));
        }
        Some(_) => {}
    }
    // The swap lock and the generation counter are keyed by the name typed.
    // A filesystem alias of the installed folder (a Windows 8.3 short name)
    // reaches the same directory under a different key, so it would check a
    // counter that never moved. Only the folder's own name (any case) counts.
    if !names_installed_folder(paths, id)? {
        return Err(missing());
    }
    let digest = crate::install::integrity::tree_digest(&dir);
    let digest = if let Some(expected) = expect_digest {
        let actual = digest?;
        if actual != expected {
            return Err(AwareError::Conflict(format!(
                "[E_AGENT_DIGEST_MISMATCH] expected {expected}, working copy hashes to {actual}"
            )));
        }
        Some(actual)
    } else {
        digest.ok()
    };
    if let Some(expected) = expect_generation
        && expected != generation
    {
        return Err(AwareError::Conflict(format!(
            "[E_AGENT_GENERATION_MISMATCH] expected generation {expected}, working copy is at {generation}"
        )));
    }
    if let Some(receipt) = receipt.as_deref_mut() {
        receipt.previous_digest = digest.clone();
    }
    let op_id = receipt.as_ref().map(|r| r.op_id.clone());
    txn.set_receipt(receipt.cloned());
    let settled = txn.execute(
        swap::Op::Uninstall,
        None,
        None,
        vec![swap::Outgoing {
            id: id.to_string(),
            digest: digest.clone(),
        }],
    )?;
    Ok(UninstallOutcome {
        agent: id.into(),
        previous_digest: digest,
        generation: settled.generation(id)?,
        op_id,
        replayed: false,
    })
}

pub fn uninstall_app(id: &str, paths: &Paths, guard: &RefGuard) -> Result<(), AwareError> {
    let dir = paths.apps_dir().join(id);
    if !dir.exists() {
        return Err(AwareError::NotFound(format!("app {id} is not installed")));
    }
    // #627-b: the app's approval needed its pinned packages until now (a
    // stamp is availability only; it never fails the uninstall).
    if let Some(source) = crate::manifest::loader::find_app_manifest(&dir)
        && let Ok((app, _)) = crate::app_lock::read_app_source(&source)
    {
        crate::agent_store::stamps::stamp_lock_file(
            paths,
            &crate::fs::containing_dir(&source).join(format!("{}.lock", app.app)),
        );
    }
    // Remove the synthesized agent an `exposes-as-agent` install registered —
    // but only if it is still app-backed by THIS app (never a real agent that
    // happens to share the name).
    crate::install::local::remove_synthesized_agent(id, paths, guard)?;
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstalls_existing_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let dir = paths.agents_dir().join("tekla");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.yaml"), "agent: tekla\n").unwrap();
        uninstall_agent(
            "tekla",
            &paths,
            &crate::agent_store::open(&paths).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!dir.exists());
    }

    /// A stray FILE at `agents/<id>` is not an installed agent: uninstall must
    /// leave it untouched (the pre-swap `remove_dir_all` failed on it; the swap
    /// would otherwise move it aside and delete it).
    #[test]
    fn uninstall_never_deletes_a_file_standing_where_an_agent_would_be() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        std::fs::create_dir_all(paths.agents_dir()).unwrap();
        let file = paths.agents_dir().join("tekla");
        std::fs::write(&file, "not an agent").unwrap();
        let err = uninstall_agent(
            "tekla",
            &paths,
            &crate::agent_store::open(&paths).unwrap(),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not a folder"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not an agent");
    }

    #[test]
    fn uninstall_leaves_the_agent_store_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let dir = paths.agents_dir().join("tekla");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            "agent: tekla\nversion: 1.0.0\ndescription: x\nstateful: false\nlicense: MIT\n\
             transport:\n  cli:\n    binary: aware-tekla\ncommands: {}\n",
        )
        .unwrap();
        let package =
            crate::agent_store::snapshot(&paths, &dir, &crate::agent_store::open(&paths).unwrap())
                .unwrap();
        uninstall_agent(
            "tekla",
            &paths,
            &crate::agent_store::open(&paths).unwrap(),
            None,
            None,
            None,
        )
        .unwrap();
        assert!(!dir.exists());
        assert!(
            package.root.join("manifest.yaml").is_file(),
            "uninstall must not touch the store"
        );
    }

    #[test]
    fn a_path_shaped_id_is_refused_before_any_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().join("home"),
        };
        // A directory OUTSIDE agents/ that `agents/../victim` would name.
        let victim = paths.aware_home.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::create_dir_all(paths.agents_dir()).unwrap();
        for id in ["../victim", "..", "a/b", ""] {
            let err = uninstall_agent(
                id,
                &paths,
                &crate::agent_store::open(&paths).unwrap(),
                None,
                None,
                None,
            )
            .unwrap_err();
            assert!(matches!(err, AwareError::NotFound(_)), "{id:?}: {err:?}");
        }
        assert!(
            victim.is_dir(),
            "the fence must refuse before remove_dir_all"
        );
    }

    #[test]
    fn missing_agent_returns_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let err = uninstall_agent(
            "nope",
            &paths,
            &crate::agent_store::open(&paths).unwrap(),
            None,
            None,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, AwareError::NotFound(_)));
    }

    #[test]
    fn uninstalls_existing_app() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let dir = paths.apps_dir().join("welded-to-tc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("welded-to-tc.app"), "app: welded-to-tc\n").unwrap();
        uninstall_app(
            "welded-to-tc",
            &paths,
            &crate::agent_store::open(&paths).unwrap(),
        )
        .unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn uninstall_app_removes_its_synthesized_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let app_dir = paths.apps_dir().join("inner");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(app_dir.join("inner.flo"), "app: inner\n").unwrap();
        // An app-backed synth agent (declares an `app` transport).
        let agent_dir = paths.agents_dir().join("inner");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            "agent: inner\nversion: 1.0\ndescription: x\nstateful: false\nlicense: app-exposed\n\
             transport:\n  app:\n    backed-by: inner\ncommands: { run: { lifecycle: single, description: x } }\n",
        )
        .unwrap();

        uninstall_app("inner", &paths, &crate::agent_store::open(&paths).unwrap()).unwrap();
        assert!(!app_dir.exists(), "app dir must be removed");
        assert!(!agent_dir.exists(), "synth agent dir must be removed");
    }

    #[test]
    fn uninstall_app_keeps_a_real_agent_of_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_path_buf(),
        };
        let app_dir = paths.apps_dir().join("inner");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(app_dir.join("inner.flo"), "app: inner\n").unwrap();
        // A REAL (cli) agent that merely shares the name must NOT be removed.
        let agent_dir = paths.agents_dir().join("inner");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            "agent: inner\nversion: 1.0\ndescription: x\nstateful: false\nlicense: MIT\n\
             transport: { cli: { binary: aware-inner } }\ncommands: { go: { lifecycle: single, description: x } }\n",
        )
        .unwrap();

        uninstall_app("inner", &paths, &crate::agent_store::open(&paths).unwrap()).unwrap();
        assert!(!app_dir.exists());
        assert!(
            agent_dir.exists(),
            "a real same-named agent must be preserved"
        );
    }

    #[test]
    fn only_the_folders_own_name_identifies_an_installed_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths {
            aware_home: tmp.path().to_owned(),
        };
        std::fs::create_dir_all(paths.agents_dir().join("real-agent")).unwrap();
        assert!(names_installed_folder(&paths, "real-agent").unwrap());
        assert!(names_installed_folder(&paths, "REAL-AGENT").unwrap());
        // An alias (an 8.3 short name) is not listed by read_dir.
        assert!(!names_installed_folder(&paths, "REAL-A~1").unwrap());
    }
}
