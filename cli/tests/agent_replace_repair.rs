//! Local replacement and quarantine through the real CLI (#920).

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const ID: &str = "replace-test";
const WRONG: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

struct Fixture {
    tmp: tempfile::TempDir,
    home: PathBuf,
    sources: [PathBuf; 2],
}

impl Fixture {
    fn new(runnable: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let sources = [tmp.path().join("v1"), tmp.path().join("v2")];
        let program = tmp
            .path()
            .join(if cfg!(windows) { "echo.exe" } else { "echo" });
        if runnable {
            let code = tmp.path().join("echo.rs");
            fs::write(
                &code,
                r#"
                fn main() {
                    // Drain the request first: exiting before the CLI has
                    // written stdin is a broken pipe on Linux.
                    let _ = std::io::read_to_string(std::io::stdin());
                    let executable = std::env::current_exe().unwrap();
                    let version = executable.file_stem().unwrap().to_string_lossy();
                    let home = executable.parent().unwrap().join("home");
                    std::fs::write(home.join("run-started"), "").unwrap();
                    let go = home.join("go");
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    while !go.exists() {
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    println!("{{\"version\":\"printed-by-{version}\"}}");
                }
            "#,
            )
            .unwrap();
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            let output = Command::new(rustc)
                .arg(code)
                .arg("-o")
                .arg(&program)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        for (index, folder) in sources.iter().enumerate() {
            let version = format!("{}.0.0", index + 1);
            let name = if cfg!(windows) {
                format!("{version}.exe")
            } else {
                format!("{version}.bridge")
            };
            let executable = tmp.path().join(name);
            if runnable {
                fs::copy(&program, &executable).unwrap();
            }
            let binary = executable.display().to_string().replace('\\', "/");
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("manifest.yaml"), format!(
                "agent: {ID}\nversion: {version}\ndescription: Reports its version\nstateful: false\nlicense: MIT\n\
                 transport: {{ cli: {{ binary: '{binary}' }} }}\n\
                 commands:\n  say:\n    lifecycle: single\n    mode: read\n    description: Report version\n    outputs:\n      type: single\n      schema:\n        version: {{ type: string }}\n"
            )).unwrap();
            fs::write(folder.join("version.txt"), &version).unwrap();
        }
        Self { tmp, home, sources }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("aware"));
        cmd.env("AWARE_HOME", &self.home)
            .env("AWARE_DISABLE_KEYRING", "1")
            .env_remove("AWARE_AGENTS_OVERLAY")
            .env_remove("AWARE_REGISTRY")
            .args(args);
        cmd
    }

    fn json(&self, args: &[&str]) -> Value {
        data(self.cmd(&["--json"]).args(args).output().unwrap())
    }

    fn install(&self, index: usize) -> Value {
        data(
            self.cmd(&["--json", "agent", "install"])
                .arg(&self.sources[index])
                .output()
                .unwrap(),
        )
    }

    fn replace(&self, previous: &str, digest: &str, op: &str) -> Command {
        let mut cmd = self.cmd(&["--json", "agent", "install"]);
        cmd.arg(&self.sources[1]).args([
            "--replace",
            "--expect-previous",
            previous,
            "--expect-digest",
            digest,
            "--expect-agent",
            ID,
            "--op-id",
            op,
        ]);
        cmd
    }

    fn store(&self, index: usize, digest: &str, op: &str) -> Command {
        let mut cmd = self.cmd(&["--json", "agent", "install"]);
        cmd.arg(&self.sources[index]).args([
            "--store-only",
            "--expect-agent",
            ID,
            "--expect-digest",
            digest,
            "--op-id",
            op,
        ]);
        cmd
    }

    fn digest(&self, root: &Path) -> String {
        data(
            self.cmd(&["--json", "agent", "validate"])
                .arg(root)
                .output()
                .unwrap(),
        )["treeDigest"]
            .as_str()
            .unwrap()
            .into()
    }

    fn working(&self) -> PathBuf {
        self.home.join("agents").join(ID)
    }

    fn package(&self, receipt: &Value) -> PathBuf {
        self.home
            .join("agent-store-v2")
            .join(ID)
            .join(
                receipt["digest"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("sha256:")
                    .unwrap(),
            )
            .join(receipt["receiptKey"].as_str().unwrap())
    }

    fn compile(&self, app: &str) -> PathBuf {
        let folder = self.home.join("apps").join(app);
        fs::create_dir_all(&folder).unwrap();
        let source = folder.join(format!("{app}.flo"));
        fs::write(&source, format!(
            "app: {app}\nversion: 0.1.0\ndescription: Reports its version\nnodes:\n  - id: say\n    agent: {ID}\n    command: say\nconnections: []\nrequires: []\n"
        )).unwrap();
        success(&self.cmd(&["app", "compile"]).arg(source).output().unwrap());
        folder.join(format!("{app}.lock"))
    }

    fn release_run(&self) {
        fs::write(self.home.join("go"), "").unwrap();
    }

    fn run(&self, app: &str) -> Child {
        self.cmd(&["app", "run", app])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn assert_run(&self, app: &str, run: Child, version: &str) {
        fn contains(dir: &Path, needle: &str) -> bool {
            fs::read_dir(dir).unwrap().any(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    contains(&path, needle)
                } else {
                    path.extension().is_some_and(|ext| ext == "jsonl")
                        && fs::read_to_string(path).is_ok_and(|text| text.contains(needle))
                }
            })
        }
        success(&run.wait_with_output().unwrap());
        assert!(contains(
            &self.home.join("logs").join(app),
            &format!("printed-by-{version}")
        ));
    }

    fn wait_for_lease(&self) -> Value {
        until(|| {
            self.json(&["agent", "leases"])["leases"]
                .as_array()
                .unwrap()
                .first()
                .cloned()
        })
    }
}

fn until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for fixture");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn data(output: Output) -> Value {
    success(&output);
    json(&output)["data"].clone()
}

fn error(output: Output, code: &str) -> Value {
    assert!(!output.status.success(), "{output:?}");
    let result = json(&output);
    assert_eq!(result["error"]["code"], code, "{result}");
    result["error"]["details"].clone()
}

fn digest(receipt: &Value) -> &str {
    receipt["digest"].as_str().unwrap()
}

fn assert_receipt(fx: &Fixture, mut receipt: Value, op: &str) {
    assert_eq!(receipt["schema"], "aware.agent-op/v1");
    assert_eq!(receipt["replayed"], false);
    receipt["replayed"] = true.into();
    assert_eq!(fx.json(&["agent", "op", op]), receipt);
}

#[test]
fn replace_preserves_approved_bytes_and_fresh_compile_uses_v2() {
    let fx = Fixture::new(true);
    let old = fx.install(0);
    fs::write(
        fx.working().join(".aware-install.yaml"),
        format!("source: registry\nkey: {ID}\nversion: 1.0.0\n"),
    )
    .unwrap();
    fx.compile("old");
    let new = fx.digest(&fx.sources[1]);
    let result = data(
        fx.replace(digest(&old), &new, "swap")
            .args(["--expect-generation", "1"])
            .output()
            .unwrap(),
    );
    assert_eq!(result["op"], "replace");
    assert_eq!(result["replacedSource"], "registry");
    assert_eq!(result["previousDigest"], digest(&old));
    assert_eq!(result["generation"], 2);
    assert_eq!(result["effectiveSource"]["source"], "local");
    assert_eq!(fx.digest(&fx.working()), new);
    assert!(fx.package(&old).is_dir());
    let check = fx.json(&["app", "check", "old"]);
    assert_eq!(check["agents"][0]["resolution"], "stored", "{check}");
    let fresh: serde_yaml::Value =
        serde_yaml::from_slice(&fs::read(fx.compile("new")).unwrap()).unwrap();
    assert_eq!(fresh["agent-digests"][ID].as_str(), Some(new.as_str()));
    fx.release_run();
    fx.assert_run("old", fx.run("old"), "1.0.0");
    fx.assert_run("new", fx.run("new"), "2.0.0");
    assert_receipt(&fx, result, "swap");
}

#[test]
fn replace_refuses_stale_digest_without_touching_the_store() {
    let fx = Fixture::new(false);
    let old = fx.install(0);
    let new = fx.digest(&fx.sources[1]);
    let incoming = data(fx.store(1, &new, "seed").output().unwrap());
    let damaged = fx.package(&incoming).join("version.txt");
    fs::write(&damaged, "corrupt").unwrap();
    let refusal = error(
        fx.replace(WRONG, &new, "stale").output().unwrap(),
        "E_AGENT_PREVIOUS_CHANGED",
    );
    assert_eq!(refusal["outcome"], "refused");
    assert_eq!(refusal["generation"], 1);
    assert_eq!(fx.digest(&fx.working()), digest(&old));
    assert_eq!(fs::read_to_string(&damaged).unwrap(), "corrupt");
    assert!(!fx.home.join("agent-store-v2/.quarantine").exists());
    let replay = error(
        fx.cmd(&["--json", "agent", "op", "stale"])
            .output()
            .unwrap(),
        "E_AGENT_PREVIOUS_CHANGED",
    );
    let mut expected = refusal;
    expected["replayed"] = true.into();
    assert_eq!(replay, expected);
    error(
        fx.replace(digest(&old), &new, "generation")
            .args(["--expect-generation", "0"])
            .output()
            .unwrap(),
        "E_AGENT_GENERATION_MISMATCH",
    );
    assert_eq!(fs::read_to_string(damaged).unwrap(), "corrupt");
}

#[test]
fn interrupted_replace_rolls_back_or_commits_before_a_locked_reader_returns() {
    for (step, committed) in [
        ("done out replace-test", false),
        ("renamed in replace-test", true),
    ] {
        let fx = Fixture::new(false);
        let old = fx.install(0);
        fx.compile("old");
        let new = fx.digest(&fx.sources[1]);
        let marker = fx.tmp.path().join("paused");
        let mut swap = fx
            .replace(digest(&old), &new, "crash")
            .env("AWARE_TEST_SWAP_PAUSE_AFTER", step)
            .env("AWARE_TEST_SWAP_PAUSE_MARKER", &marker)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        until(|| {
            assert!(
                swap.try_wait().unwrap().is_none(),
                "replace exited before {step}"
            );
            marker.exists().then_some(())
        });
        let mut reader = fx
            .cmd(&["--json", "app", "check", "old"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(350));
        assert!(
            reader.try_wait().unwrap().is_none(),
            "check escaped the held swap lock"
        );
        swap.kill().unwrap();
        swap.wait().unwrap();
        let check = data(reader.wait_with_output().unwrap());
        assert_eq!(
            check["agents"][0]["resolution"],
            if committed { "stored" } else { "current" },
            "{check}"
        );
        assert_eq!(
            fx.digest(&fx.working()),
            if committed { &new } else { digest(&old) }
        );
        let receipt = fx
            .cmd(&["--json", "agent", "op", "crash"])
            .output()
            .unwrap();
        if committed {
            assert_eq!(data(receipt)["generation"], 2);
        } else {
            assert_eq!(error(receipt, "E_AGENT_SWAP_ROLLED_BACK")["generation"], 1);
        }
    }
}

#[test]
fn run_leasing_v1_finishes_on_v1_after_replace() {
    let fx = Fixture::new(true);
    let old = fx.install(0);
    fx.compile("held");
    let run = fx.run("held");
    let lease = fx.wait_for_lease();
    assert_eq!(lease["packages"][0]["digest"], digest(&old));
    let new = fx.digest(&fx.sources[1]);
    data(fx.replace(digest(&old), &new, "swap").output().unwrap());
    fx.release_run();
    fx.assert_run("held", run, "1.0.0");
}

#[test]
fn gc_keeps_v1_until_registered_root_unpins_it_and_window_expires() {
    let fx = Fixture::new(false);
    let old = fx.install(0);
    let lock = fx.compile("external");
    let workspace = fx.tmp.path().join("registered");
    fs::rename(lock.parent().unwrap(), &workspace).unwrap();
    success(
        &fx.cmd(&["agent", "refs", "roots", "add"])
            .arg(&workspace)
            .output()
            .unwrap(),
    );
    let new = fx.digest(&fx.sources[1]);
    data(fx.replace(digest(&old), &new, "swap").output().unwrap());
    fx.json(&["agent", "gc", "--apply", "--recovery-window", "0s"]);
    let old_package = fx.package(&old);
    assert!(old_package.is_dir());
    fs::remove_file(workspace.join("external.lock")).unwrap();
    fx.json(&["agent", "gc", "--apply", "--recovery-window", "365d"]);
    assert!(old_package.is_dir());
    fx.json(&["agent", "gc", "--apply", "--recovery-window", "0s"]);
    assert!(!old_package.exists());
}

#[test]
fn replace_refuses_an_agent_that_is_not_installed() {
    let fx = Fixture::new(false);
    let new = fx.digest(&fx.sources[1]);
    let details = error(
        fx.replace(WRONG, &new, "missing").output().unwrap(),
        "E_AGENT_NOT_INSTALLED",
    );
    assert_eq!(details["outcome"], "refused");
    assert!(!fx.working().exists());
    assert!(!fx.home.join("agent-store-v2").join(ID).exists());
}

#[test]
fn install_quarantines_proven_corruption_only_after_the_run_lease_ends() {
    let fx = Fixture::new(true);
    let old = fx.install(0);
    fx.compile("held");
    let run = fx.run("held");
    let lease = fx.wait_for_lease();
    until(|| fx.home.join("run-started").exists().then_some(()));
    let damaged = fx.package(&old).join("version.txt");
    fs::write(&damaged, "corrupt").unwrap();
    fx.json(&["agent", "uninstall", ID]);
    let refused = fx
        .cmd(&["--json", "agent", "install"])
        .arg(&fx.sources[0])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&refused.stderr).contains(lease["run-id"].as_str().unwrap()));
    error(refused, "E_AGENT_STORE_BUSY");
    assert_eq!(fs::read_to_string(&damaged).unwrap(), "corrupt");
    assert!(!fx.home.join("agent-store-v2/.quarantine").exists());
    fx.release_run();
    fx.assert_run("held", run, "1.0.0");
    let output = fx
        .cmd(&["--json", "agent", "install"])
        .arg(&fx.sources[0])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("quarantined"));
    let repaired = data(output);
    let quarantine = Path::new(repaired["repaired"]["quarantinedTo"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(quarantine.join("version.txt")).unwrap(),
        "corrupt"
    );
    assert!(
        quarantine
            .parent()
            .unwrap()
            .join("quarantine.json")
            .is_file()
    );
    assert_eq!(fs::read_to_string(damaged).unwrap(), "1.0.0");
    let doctor = fx.cmd(&["--json", "doctor"]).output().unwrap();
    success(&doctor);
    assert_eq!(json(&doctor)["agent_store_quarantine"]["count"], 1);
    fx.json(&["agent", "gc", "--apply", "--recovery-window", "0s"]);
    assert!(quarantine.is_dir());
}

#[test]
fn folder_store_only_repairs_a_pinned_version_without_changing_the_working_copy() {
    let fx = Fixture::new(true);
    let old = fx.install(0);
    fx.compile("old");
    let new = fx.digest(&fx.sources[1]);
    data(fx.replace(digest(&old), &new, "swap").output().unwrap());
    fs::write(fx.package(&old).join("version.txt"), "corrupt").unwrap();
    let check = fx.json(&["app", "check", "old"]);
    assert_ne!(check["agents"][0]["resolution"], "stored", "{check}");
    assert!(!fx.home.join("agent-store-v2/.quarantine").exists());
    let result = data(fx.store(0, digest(&old), "recover").output().unwrap());
    assert_eq!(result["op"], "store-only");
    assert_eq!(result["generation"], 2);
    assert!(result["repaired"]["quarantinedTo"].is_string());
    assert_eq!(fx.digest(&fx.working()), new);
    fx.release_run();
    fx.assert_run("old", fx.run("old"), "1.0.0");
    assert_receipt(&fx, result.clone(), "recover");
    fs::remove_dir_all(&fx.sources[0]).unwrap();
    let replay = data(fx.store(0, digest(&old), "recover").output().unwrap());
    assert_eq!(replay["repaired"], result["repaired"]);
    assert_eq!(replay["replayed"], true);
}

#[test]
fn op_query_repairs_a_corrupt_store_only_publication_from_its_intent() {
    let fx = Fixture::new(false);
    let op_id = "interrupted-store";
    let digest = fx.digest(&fx.sources[0]);
    let mut receipt = data(fx.store(0, &digest, op_id).output().unwrap());
    receipt.as_object_mut().unwrap().remove("replayed");
    let package = fx.package(&receipt);
    fs::write(package.join("version.txt"), "corrupt").unwrap();

    // Reconstruct the on-disk boundary after the intent was published and
    // before quarantine started. Only the durable stage has the original bytes.
    let ops = fx.home.join("agent-ops");
    let filename = format!("{:x}.json", Sha256::digest(op_id.as_bytes()));
    let store_ops = ops.join(".store-only");
    let stage_name = ".stage-interrupted";
    let stage = store_ops.join(stage_name);
    fs::create_dir(&stage).unwrap();
    fs::rename(&fx.sources[0], stage.join("package")).unwrap();
    fs::copy(
        package.join(".aware-install.yaml"),
        stage.join("package/.aware-install.yaml"),
    )
    .unwrap();
    let journal = store_ops.join(&filename);
    fs::write(
        &journal,
        serde_json::to_vec(&serde_json::json!({ "receipt": receipt, "stage": stage_name }))
            .unwrap(),
    )
    .unwrap();
    fs::remove_file(ops.join(filename)).unwrap();

    let result = fx.json(&["agent", "op", op_id]);
    assert_eq!(result["schema"], "aware.agent-op/v1");
    assert_eq!(result["outcome"], "committed");
    assert_eq!(result["replayed"], true);
    assert_eq!(result["digest"], digest);
    assert_eq!(result["generation"], 0);
    let quarantine = result["repaired"]["quarantinedTo"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(quarantine).join("version.txt")).unwrap(),
        "corrupt"
    );
    assert_eq!(
        fs::read_to_string(package.join("version.txt")).unwrap(),
        "1.0.0"
    );
    assert!(!stage.exists());
    assert!(!journal.exists());
    assert!(!fx.working().exists());
    assert_eq!(fx.json(&["agent", "op", op_id]), result);
}

#[test]
fn store_only_quarantines_a_directory_in_place_of_package_metadata() {
    let fx = Fixture::new(false);
    let digest = fx.digest(&fx.sources[0]);
    let seed = data(fx.store(0, &digest, "seed").output().unwrap());
    let package = fx.package(&seed);
    let metadata = package.join(".aware-package.yaml");
    fs::remove_file(&metadata).unwrap();
    fs::create_dir(&metadata).unwrap();
    assert_eq!(fx.digest(&package), digest);

    let repaired = data(fx.store(0, &digest, "repair-metadata").output().unwrap());
    assert_eq!(repaired["outcome"], "committed");
    assert_eq!(fx.package(&repaired), package);
    let quarantine = Path::new(repaired["repaired"]["quarantinedTo"].as_str().unwrap());
    assert!(quarantine.join(".aware-package.yaml").is_dir());
    assert!(metadata.is_file());
    assert_receipt(&fx, repaired, "repair-metadata");
}

#[cfg(windows)]
#[test]
fn app_check_reads_a_stored_approval_without_write_access_to_agents() {
    let fx = Fixture::new(false);
    fx.install(0);
    fx.compile("old");
    let digest = fx.digest(&fx.sources[1]);
    let previous = fx.digest(&fx.working());
    data(fx.replace(&previous, &digest, "replace").output().unwrap());
    let agents = fx.home.join("agents");
    let swap = agents.join(".aware-swap");
    fs::remove_dir_all(&swap).unwrap();

    let user = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    success(&user);
    let user = String::from_utf8_lossy(&user.stdout);
    let sid = user.trim().rsplit(',').next().unwrap().trim_matches('"');
    let principal = format!("*{sid}");
    success(
        &Command::new("icacls")
            .arg(&agents)
            .arg("/deny")
            .arg(format!("{principal}:(WD,AD)"))
            .output()
            .unwrap(),
    );
    let mkdir = fs::create_dir(&swap);
    let check = fx.cmd(&["--json", "app", "check", "old"]).output().unwrap();
    success(
        &Command::new("icacls")
            .arg(&agents)
            .args(["/remove:d", &principal])
            .output()
            .unwrap(),
    );
    assert_eq!(
        mkdir.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let check = data(check);
    assert_eq!(check["agents"][0]["resolution"], "stored", "{check}");
    assert!(!swap.exists());
}

#[test]
fn quarantine_is_allowed_as_a_loose_app_id() {
    let fx = Fixture::new(false);
    fx.install(0);
    let lock = fx.compile("old");
    let loose = fx.tmp.path().join("loose.flo");
    let app = fs::read_to_string(lock.with_extension("flo")).unwrap();
    fs::write(&loose, app.replace("app: old", "app: .quarantine")).unwrap();
    success(&fx.cmd(&["app", "compile"]).arg(&loose).output().unwrap());
    assert!(loose.with_file_name(".quarantine.lock").is_file());
}
