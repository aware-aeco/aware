//! Exact-byte installation and removal, durable operation receipts and leased
//! probes, exercised across CLI processes (#919).

mod common;

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

const WRONG: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
const MANIFEST: &str = "agent: exact-test\nversion: 1.0.0\ndescription: exact test\nstateful: false\nlicense: MIT\n\
    transport: { cli: { binary: ./probe-program } }\n\
    commands: { inspect: { lifecycle: single, mode: read, description: Reads an input. } }\n\
    probe: { command: inspect, describe: Reads an input., kind: host }\n";

struct Fixture {
    tmp: tempfile::TempDir,
    home: PathBuf,
    source: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let home = tmp.path().join("home");
        let source = tmp.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let manifest = if cfg!(windows) {
            MANIFEST.replace("./probe-program", "./probe-program.exe")
        } else {
            MANIFEST.to_owned()
        };
        std::fs::write(source.join("manifest.yaml"), manifest).unwrap();
        std::fs::write(source.join("probe-script.txt"), "old").unwrap();
        Self { tmp, home, source }
    }

    fn command(&self, verb: &str) -> Command {
        let mut cmd = Command::from_std(self.process(verb));
        cmd.timeout(std::time::Duration::from_secs(30));
        cmd
    }

    fn process(&self, verb: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new(assert_cmd::cargo::cargo_bin!("aware"));
        cmd.env("AWARE_HOME", &self.home)
            .env("AWARE_DISABLE_KEYRING", "1")
            .env_remove("AWARE_AGENTS_OVERLAY")
            .env_remove("AWARE_REGISTRY")
            .args(["--json", "agent", verb]);
        cmd
    }

    fn validate(&self, path: &Path) -> Value {
        ok(self.command("validate").arg(path))
    }

    fn install(&self, id: &str, digest: &str) -> Value {
        ok(self.command("install").arg(&self.source).args([
            "--expect-agent",
            "exact-test",
            "--expect-digest",
            digest,
            "--op-id",
            id,
        ]))
    }

    // `agent op` answers as a retry would: a committed receipt as `data`, a
    // refused or failed one as the recorded error with the receipt as
    // `details`. Either way the object is the receipt plus `replayed`.
    fn receipt(&self, id: &str) -> Value {
        let output = self.command("op").arg(id).output().unwrap();
        let result = json(&output.stdout);
        let receipt = if result["ok"] == true {
            assert!(output.status.success());
            result["data"].clone()
        } else {
            assert!(!output.status.success());
            assert_eq!(result["error"]["code"], result["error"]["details"]["code"]);
            result["error"]["details"].clone()
        };
        assert_eq!(receipt["schema"], "aware.agent-op/v1", "{result}");
        assert_eq!(receipt["replayed"], true);
        receipt
    }

    fn working(&self) -> PathBuf {
        self.home.join("agents/exact-test")
    }

    fn digest(&self) -> String {
        self.validate(&self.source)["treeDigest"]
            .as_str()
            .unwrap()
            .into()
    }

    // A real process distinguishes which bytes it read by writing one of two
    // markers. The packaged executable reads its input relative to its cwd.
    fn build_probe(&self) {
        let src = self.tmp.path().join("probe.rs");
        std::fs::write(&src, r#"
            fn main() {
                let marker = std::fs::read_to_string("probe-script.txt").unwrap();
                let root = std::path::PathBuf::from(std::env::var_os("EXACT_PROBE_MARKERS").unwrap());
                std::fs::write(root.join(marker), b"ran").unwrap();
                println!("{{}}");
            }
        "#).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let exe = self.source.join(if cfg!(windows) {
            "probe-program.exe"
        } else {
            "probe-program"
        });
        let output = std::process::Command::new(rustc)
            .arg(src)
            .arg("-o")
            .arg(exe)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "rustc: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(bytes)))
}

fn ok(cmd: &mut Command) -> Value {
    let assert = cmd.assert().success();
    let result = json(&assert.get_output().stdout);
    assert_eq!(result["ok"], true);
    result["data"].clone()
}

fn refused(cmd: &mut Command, exit: i32, code: &str) -> Value {
    let assert = cmd.assert().code(exit);
    let result = json(&assert.get_output().stdout);
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["code"], code, "{result}");
    result["error"].clone()
}

#[test]
fn exact_install_returns_committed_identity_and_receipt() {
    let fixture = Fixture::new();
    let digest = fixture.digest();
    // A reserved Win32 device name is valid as a logical operation id.
    let installed = fixture.install("CON", &digest);
    assert_eq!(installed["agent"], "exact-test");
    assert_eq!(installed["version"], "1.0.0");
    assert_eq!(installed["digest"], digest);
    assert_eq!(installed["effectiveSource"]["source"], "local");
    assert_eq!(installed["generation"], 1);
    assert_eq!(installed["opId"], "CON");
    assert_eq!(installed["replayed"], false);
    let receipt = fixture.receipt("CON");
    let mut same = installed.clone();
    same["replayed"] = Value::Bool(true);
    assert_eq!(same, receipt, "install --json data is the op receipt");
    assert_eq!(receipt["schema"], "aware.agent-op/v1");
    assert_eq!(receipt["op"], "install");
    assert_eq!(receipt["outcome"], "committed");
    for key in [
        "agent",
        "version",
        "digest",
        "receiptKey",
        "effectiveSource",
        "generation",
        "opId",
    ] {
        assert_eq!(installed[key], receipt[key], "{key}");
    }
    let described = ok(fixture.command("describe").arg("exact-test"));
    assert_eq!(described["treeDigest"], digest);
    assert_eq!(described["installGeneration"], 1);
    let refs = ok(&mut fixture.command("refs"));
    let package = refs["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["agent"] == "exact-test" && row["digest"] == digest)
        .unwrap();
    assert!(
        package["references"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reference| reference["kind"] == "current" && reference["installGeneration"] == 1)
    );
    refused(fixture.command("op").arg("con"), 7, "E_AGENT_OP_NOT_FOUND");
}

#[cfg(debug_assertions)]
fn wait_for_marker(child: &mut std::process::Child, marker: &Path) {
    let started = std::time::Instant::now();
    while !marker.is_file() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "process exited before reaching {marker:?}"
        );
        if started.elapsed() > std::time::Duration::from_secs(20) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("process never reached {marker:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(debug_assertions)]
fn swap_child(fixture: &Fixture, step: &str, marker: &Path, digest: &str) -> std::process::Child {
    use std::process::Stdio;
    let mut child = fixture
        .process("install")
        .env("AWARE_TEST_SWAP_PAUSE_AFTER", step)
        .env("AWARE_TEST_SWAP_PAUSE_MARKER", marker)
        .arg(&fixture.source)
        .args(["--expect-digest", digest, "--op-id", "interrupted"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_marker(&mut child, marker);
    child
}

#[cfg(debug_assertions)]
#[test]
fn changed_source_is_refused_against_the_staged_digest() {
    let fixture = Fixture::new();
    let digest = fixture.digest();
    let marker = fixture.tmp.path().join("before-copy");
    let child = swap_child(&fixture, "local before copy", &marker, &digest);
    std::fs::write(fixture.source.join("probe-script.txt"), "changed").unwrap();
    std::fs::remove_file(marker).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(8));
    assert_eq!(
        json(&output.stdout)["error"]["code"],
        "E_AGENT_DIGEST_MISMATCH"
    );
    let receipt = fixture.receipt("interrupted");
    assert_eq!(receipt["outcome"], "refused");
    assert_eq!(receipt["code"], "E_AGENT_DIGEST_MISMATCH");
    assert!(!fixture.working().exists());
    let refs = ok(&mut fixture.command("refs"));
    assert!(!refs.to_string().contains(r#""kind":"current""#));
}

#[test]
fn wrong_expected_agent_is_refused_before_publication() {
    let fixture = Fixture::new();
    refused(
        fixture.command("install").arg(&fixture.source).args([
            "--expect-agent",
            "another-agent",
            "--op-id",
            "wrong-id",
        ]),
        8,
        "E_AGENT_ID_MISMATCH",
    );
    assert!(!fixture.working().exists());
    assert!(!fixture.home.join("agents/another-agent").exists());
    assert_eq!(fixture.receipt("wrong-id")["outcome"], "refused");
}

#[cfg(debug_assertions)]
#[test]
fn op_recovers_a_killed_install_on_both_sides_of_commit() {
    for (step, committed) in [("intent", false), ("commit", true)] {
        let fixture = Fixture::new();
        let digest = fixture.digest();
        let marker = fixture.tmp.path().join("swap-pause");
        let mut child = swap_child(&fixture, step, &marker, &digest);
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.stdout.is_empty(),
            "the command never returned its result"
        );
        let receipt = fixture.receipt("interrupted");
        assert_eq!(fixture.working().exists(), committed, "{step}");
        if committed {
            assert_eq!(receipt["outcome"], "committed");
            assert_eq!(receipt["digest"], digest);
            assert_eq!(receipt["generation"], 1);
        } else {
            assert_eq!(receipt["outcome"], "failed");
            assert_eq!(receipt["generation"], 0);
            let retried = refused(
                fixture.command("install").arg(&fixture.source).args([
                    "--expect-digest",
                    &digest,
                    "--op-id",
                    "interrupted",
                ]),
                1,
                "E_AGENT_SWAP_ROLLED_BACK",
            );
            // One parser: the retry's error details are the receipt `agent op` returns.
            assert_eq!(retried["details"], receipt);
            assert!(!fixture.working().exists());
            assert_eq!(receipt, fixture.receipt("interrupted"));
        }
    }
}

#[test]
fn retry_replays_without_source_and_conflicting_arguments_leave_receipt_intact() {
    let fixture = Fixture::new();
    let digest = fixture.digest();
    let installed = fixture.install("..", &digest);
    let receipt = fixture.receipt("..");
    std::fs::rename(&fixture.source, fixture.tmp.path().join("moved")).unwrap();
    let replayed = fixture.install("..", &digest);
    assert_eq!(replayed["generation"], installed["generation"]);
    assert_eq!(replayed["replayed"], true);
    let conflict = refused(
        fixture.command("install").arg(&fixture.source).args([
            "--expect-agent",
            "exact-test",
            "--expect-digest",
            WRONG,
            "--op-id",
            "..",
        ]),
        8,
        "E_AGENT_OP_CONFLICT",
    );
    // The other request's committed receipt is not this attempt's outcome.
    assert_eq!(conflict["details"], Value::Null);
    refused(
        fixture
            .command("uninstall")
            .args(["exact-test", "--op-id", ".."]),
        8,
        "E_AGENT_OP_CONFLICT",
    );
    assert_eq!(receipt, fixture.receipt(".."));
    assert_eq!(
        ok(fixture.command("describe").arg("exact-test"))["installGeneration"],
        1
    );
}

#[test]
fn identical_reinstall_changes_generation_and_stale_remove_is_refused() {
    let fixture = Fixture::new();
    let digest = fixture.digest();
    let installed = ok(fixture.command("install").arg(&fixture.source));
    let removed = ok(fixture.command("uninstall").arg("exact-test"));
    let reinstalled = fixture.install("reinstall", &digest);
    assert_eq!(removed["generation"], 2);
    assert_eq!(reinstalled["generation"], 3);
    let old = installed["generation"].as_u64().unwrap().to_string();
    refused(
        fixture.command("uninstall").args([
            "exact-test",
            "--expect-digest",
            &digest,
            "--expect-generation",
            &old,
            "--op-id",
            "stale",
        ]),
        8,
        "E_AGENT_GENERATION_MISMATCH",
    );
    assert!(fixture.working().is_dir());
    assert_eq!(fixture.receipt("stale")["generation"], 3);
}

#[test]
fn uninstall_compares_digest_and_records_the_removed_copy() {
    let fixture = Fixture::new();
    let digest = fixture.digest();
    fixture.install("install", &digest);
    for _ in 0..2 {
        refused(
            fixture.command("uninstall").args([
                "exact-test",
                "--expect-digest",
                WRONG,
                "--op-id",
                "stale",
            ]),
            8,
            "E_AGENT_DIGEST_MISMATCH",
        );
        assert!(fixture.working().is_dir());
        assert_eq!(fixture.receipt("stale")["outcome"], "refused");
    }
    let remove = || {
        ok(fixture.command("uninstall").args([
            "exact-test",
            "--expect-digest",
            &digest,
            "--op-id",
            "remove",
        ]))
    };
    let removed = remove();
    assert_eq!(removed["previousDigest"], digest);
    assert!(!fixture.working().exists());
    let receipt = fixture.receipt("remove");
    assert_eq!(receipt["outcome"], "committed");
    assert_eq!(receipt["previousDigest"], digest);
    assert!(receipt["digest"].is_null());
    let replay = remove();
    assert_eq!(receipt["generation"], replay["generation"]);
    assert_eq!(replay["replayed"], true);
}

#[test]
fn exact_probe_refuses_changed_tree_before_spawning_and_manifest_only_still_runs() {
    let fixture = Fixture::new();
    fixture.build_probe();
    let digest = fixture.digest();
    fixture.install("install", &digest);
    let signature = ok(fixture.command("describe").arg("exact-test"))["manifestSha256"].clone();
    let signature = signature.as_str().unwrap();
    let probe = || {
        let mut command = fixture.command("probe");
        command
            .args(["exact-test", "--expect-manifest", signature])
            .current_dir(fixture.working())
            .env("EXACT_PROBE_MARKERS", fixture.tmp.path());
        command
    };
    assert_eq!(
        ok(probe().args(["--expect-digest", &digest]))["digest"],
        digest
    );
    assert!(fixture.tmp.path().join("old").is_file());
    std::fs::remove_file(fixture.tmp.path().join("old")).unwrap();
    std::fs::write(fixture.working().join("probe-script.txt"), "changed").unwrap();
    let error = refused(
        probe().args(["--expect-digest", &digest]),
        3,
        "E_PROBE_CHANGED",
    );
    assert_eq!(error["details"]["reason"], "tree-changed");
    assert!(!fixture.tmp.path().join("old").exists());
    assert!(!fixture.tmp.path().join("changed").exists());
    let actual = ok(&mut probe());
    assert_eq!(actual["manifestSha256"], signature);
    assert!(actual.get("digest").is_none());
    assert!(fixture.tmp.path().join("changed").is_file());
}

#[cfg(debug_assertions)]
#[test]
fn exact_probe_lease_blocks_targeted_gc_after_uninstall() {
    use std::process::Stdio;
    let fixture = Fixture::new();
    fixture.build_probe();
    let digest = fixture.digest();
    fixture.install("install", &digest);
    let marker = fixture.tmp.path().join("after-lease");
    let mut child = fixture
        .process("probe")
        .args([
            "exact-test",
            "--expect-digest",
            &digest,
            "--timeout-ms",
            "60000",
        ])
        .env("AWARE_TEST_PROBE_PAUSE_AFTER_LEASE", &marker)
        .env("EXACT_PROBE_MARKERS", fixture.tmp.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_marker(&mut child, &marker);
    ok(fixture.command("uninstall").arg("exact-test"));
    assert!(!fixture.working().exists());
    let target = format!("exact-test@{digest}");
    let gc = fixture
        .command("gc")
        .args(["--apply", "--recovery-window", "0s", "--only", &target])
        .assert();
    let had_run = fixture.tmp.path().join("old").exists();
    std::fs::remove_file(marker).unwrap();
    let output = child.wait_with_output().unwrap();
    // GC's existing refusal is on stderr even when --json is supplied.
    gc.code(8)
        .stderr(predicates::str::contains("E_AGENT_GC_REFERENCED"))
        .stderr(predicates::str::contains("run probe-"));
    assert!(
        !had_run,
        "GC inspected the lease before the transport started"
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(json(&output.stdout)["data"]["digest"], digest);
    assert!(
        fixture.tmp.path().join("old").is_file(),
        "the leased package supplied the probe input"
    );
}

#[test]
fn validate_and_install_report_the_same_tree_digest() {
    let fixture = Fixture::new();
    let source = common::aware_home().join("agents/tekla");
    let validated = fixture.validate(&source);
    assert_eq!(validated["valid"], true);
    assert_eq!(validated["agent"], "tekla");
    let digest = validated["treeDigest"].as_str().unwrap();
    let installed = ok(fixture
        .command("install")
        .arg(source)
        .args(["--expect-digest", digest]));
    assert_eq!(installed["digest"], digest);
}

#[test]
fn json_validate_reports_a_structured_unreadable_manifest() {
    let fixture = Fixture::new();
    let error = refused(
        fixture.command("validate").arg(fixture.tmp.path()),
        1,
        "E_AGENT_INVALID",
    );
    assert_eq!(error["details"]["valid"], false);
    assert!(error["details"]["treeDigest"].is_null());
    assert_eq!(
        error["details"]["issues"][0]["code"],
        "E_AGENT_MANIFEST_UNREADABLE"
    );
}

#[test]
fn store_only_refuses_an_operation_id_before_fetching() {
    let fixture = Fixture::new();
    refused(
        fixture
            .command("install")
            .args(["example@1.0.0", "--store-only", "--op-id", "-recover"]),
        3,
        "E_AGENT_EXPECT_LOCAL_ONLY",
    );
    assert_eq!(fixture.receipt("-recover")["outcome"], "refused");
}
