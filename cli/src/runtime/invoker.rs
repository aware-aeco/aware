//! Agent invocation abstraction.
//!
//! `AgentInvoker` trait + `MockInvoker` (test-only) here. `CliInvoker`
//! (subprocess + JSON envelope) added in Task 6.

use std::path::PathBuf;
use std::sync::Arc;
// `MockInvoker`'s pre-baked output maps are the only users of these.
#[cfg(test)]
use std::{collections::HashMap, sync::Mutex};

use async_trait::async_trait;

pub use crate::agent_resolution::AgentCatalogue;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::error::AwareError;
use crate::manifest::App;
use crate::which::find_on_path;

/// Map key: (agent-name, command-name). Only [`MockInvoker`] keys by this.
#[cfg(test)]
type CmdKey = (String, String);

/// Handle returned by `invoke_stream`. Drop the handle (or call `stop`) to
/// signal cancellation; outputs arrive on `rx` until the stream ends.
#[derive(Debug)]
pub struct StreamingHandle {
    pub rx: mpsc::Receiver<Result<Value, AwareError>>,
    pub stop: oneshot::Sender<()>,
}

#[async_trait]
pub trait AgentInvoker: Send + Sync {
    /// Run a single-lifecycle command (request → response).
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, AwareError>;
    /// Run a start-lifecycle command (request → stream of outputs).
    async fn invoke_stream(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<StreamingHandle, AwareError>;

    /// Invoke a single-lifecycle command while carrying the separately rendered
    /// value that is safe to persist. Ordinary transports never record their
    /// arguments, so the default ignores `record_args`. App-backed transports
    /// override this and pass both channels into the nested orchestrator.
    async fn invoke_single_record_safe(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
    ) -> Result<Value, AwareError> {
        let _ = record_args;
        self.invoke_single(agent, command, args).await
    }

    /// Streaming counterpart of [`Self::invoke_single_record_safe`].
    async fn invoke_stream_record_safe(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        let _ = record_args;
        self.invoke_stream(agent, command, args).await
    }

    /// [`Self::invoke_single`], plus a sink for the progress records the command publishes WHILE it
    /// runs (#405). Records arrive on `progress` in the order the producer wrote them; the caller
    /// mirrors them into the trace so a consumer can act on them before the single output exists.
    ///
    /// Defaulted to plain `invoke_single` because progress is a property of the TRANSPORT, not of
    /// the contract: a REST call and a built-in have no second channel to publish on, and giving
    /// each an empty override would say they might. Only [`CliInvoker`] overrides it.
    async fn invoke_single_progress(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        let _ = progress;
        self.invoke_single(agent, command, args).await
    }

    /// Progress-reporting counterpart of [`Self::invoke_single_record_safe`].
    /// Default transports preserve their existing progress behavior and ignore
    /// the record-only channel; [`DispatchInvoker`] overrides this for app-backed
    /// agents so nested provenance receives it.
    async fn invoke_single_progress_record_safe(
        &self,
        node_id: &str,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        let _ = (node_id, record_args);
        self.invoke_single_progress(agent, command, args, progress)
            .await
    }
}

/// Test-only invoker: pre-baked outputs per (agent, command).
#[cfg(test)]
#[derive(Default, Clone)]
pub struct MockInvoker {
    /// (agent, command) -> single output
    single: Arc<Mutex<HashMap<CmdKey, Value>>>,
    /// (agent, command) -> ordered stream of outputs (delay between each is ~5ms)
    streams: Arc<Mutex<HashMap<CmdKey, Vec<Value>>>>,
}

#[cfg(test)]
impl MockInvoker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_single(self, agent: &str, command: &str, output: Value) -> Self {
        self.single
            .lock()
            .unwrap()
            .insert((agent.into(), command.into()), output);
        self
    }

    pub fn with_stream(self, agent: &str, command: &str, outputs: Vec<Value>) -> Self {
        self.streams
            .lock()
            .unwrap()
            .insert((agent.into(), command.into()), outputs);
        self
    }
}

#[cfg(test)]
#[async_trait]
impl AgentInvoker for MockInvoker {
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        _args: Value,
    ) -> Result<Value, AwareError> {
        let key = (agent.to_string(), command.to_string());
        self.single
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| {
                AwareError::NotFound(format!(
                    "mock invoker has no canned output for {agent}/{command}"
                ))
            })
    }

    async fn invoke_stream(
        &self,
        agent: &str,
        command: &str,
        _args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        let key = (agent.to_string(), command.to_string());
        let outputs = self
            .streams
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or_else(|| {
                AwareError::NotFound(format!(
                    "mock invoker has no canned stream for {agent}/{command}"
                ))
            })?;
        let (tx, rx) = mpsc::channel(16);
        let (stop_tx, mut stop_rx) = oneshot::channel();
        tokio::spawn(async move {
            for o in outputs {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    res = tx.send(Ok(o)) => {
                        if res.is_err() { break; }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        });
        Ok(StreamingHandle { rx, stop: stop_tx })
    }
}

/// Resolve an agent's `transport.cli.binary` to the path to spawn.
///
/// Order: known host bridge in `~/.aware/bridges/` → a transport bundled beside the
/// running `aware` → bare name for the OS to resolve via PATH.
///
/// Bridges live in `~/.aware/bridges/`, a persistent directory that is NOT on PATH
/// (#148), so they must be resolved to an absolute path.
///
/// The sibling step covers transports that ship INSIDE the release archive next to
/// `aware` (the steel-detailer lookups). Bare-name/PATH alone is not enough for
/// those: the npm package runs the real binary out of its own `binaries/` directory
/// with only the npm shim dir on PATH, so a bundled sibling would never be found.
/// This mirrors how `aware-sidecar` and `aware-roslyn` are already discovered
/// (see `sidecar::discover_named`).
pub(crate) fn resolve_cli_binary(
    binary: &str,
    bridges_dir: &std::path::Path,
) -> std::path::PathBuf {
    if let Some(bridge) = crate::commands::sidecar::find_bridge_by_binary(binary, bridges_dir) {
        return bridge;
    }
    if let Some(sibling) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
        .and_then(|dir| sibling_binary(&dir, binary))
    {
        return sibling;
    }
    std::path::PathBuf::from(binary)
}

/// Transports that ship INSIDE the release archive next to `aware`.
///
/// An explicit allowlist, not "any bare name": `aware` is often installed into a shared
/// directory (`~/.local/bin`, `/usr/local/bin`), and probing every transport name there
/// would let an unrelated same-named file shadow whatever PATH order would have chosen.
/// Only names we actually ship get sibling treatment; everything else keeps its previous
/// PATH semantics.
///
/// Kept in step with the release staging (`.github/workflows/release.yml`), the npm
/// payload contract (`cli-npm/scripts/payload.js`), and both install scripts.
const BUNDLED_TRANSPORTS: &[&str] = &[
    "aware-steel-detailer-us",
    "aware-steel-detailer-uk",
    "aware-steel-detailer-eu",
];

/// A bundled transport sitting in `dir` (the directory holding the running `aware`).
///
/// Bare names only, and only names in [`BUNDLED_TRANSPORTS`]: a manifest that declares a
/// path or a real PATH command must keep its existing meaning, so anything containing a
/// separator or not on the list is left alone. Pure over an explicit `dir` so it is
/// testable without touching the process's own exe path.
fn sibling_binary(dir: &std::path::Path, binary: &str) -> Option<std::path::PathBuf> {
    if binary.contains('/') || binary.contains('\\') {
        return None;
    }
    let stem = binary.strip_suffix(".exe").unwrap_or(binary);
    if !BUNDLED_TRANSPORTS.contains(&stem) {
        return None;
    }
    let name = if cfg!(windows) && !binary.to_ascii_lowercase().ends_with(".exe") {
        format!("{binary}.exe")
    } else {
        binary.to_string()
    };
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

/// The program `spawn_cli` hands to `Command::new` for a CLI agent's
/// `transport.cli.binary` — the ONE place dispatch decides it, also read by the
/// migration contract's executor identity (#628). Host bridges live in
/// `<AWARE_HOME>/bridges` (off PATH) and resolve to an absolute path; bundled
/// transports resolve to the sibling of `aware`; anything else is passed on as
/// written, for the operating system to resolve when `Command::new` spawns it.
pub(crate) fn cli_program(binary: &str) -> std::path::PathBuf {
    resolve_cli_binary(binary, &bridges_dir())
}

/// The persistent bridges directory (`<AWARE_HOME>/bridges`), derived from the
/// same env-driven source the rest of the CLI uses.
pub(crate) fn bridges_dir() -> std::path::PathBuf {
    crate::paths::Paths::from_env()
        .map(|p| p.aware_home.join("bridges"))
        .unwrap_or_default()
}

/// A bake receipt is only trustworthy when the CLI and its managed Tekla bridge
/// ship the same scene/materialization contract. Other CLI transports, including
/// Tekla `model-info` (a connection probe callers run before every send), retain the
/// historical warn-and-try posture; `tekla.bake-scene` is deliberately stricter.
fn current_bridge_is_required(agent: &str, binary: &str, command: &str, current: bool) -> bool {
    let binary = binary.strip_suffix(".exe").unwrap_or(binary);
    !current
        && ((binary == "aware-tekla" && command == "bake-scene")
            || (agent == "model-reference-reader" && binary == "aware-connection-reader"))
}

// The reader's signed v2 envelope permits up to 16 GiB of conservative canonicalization work. The
// packaged bridge is a Node SEA, whose unconfigured V8 old-space limit is materially smaller on
// 64-bit Windows. Set the heap ceiling on the exact reader process so an admitted model reaches the
// reader's checked `reference-output-too-large` guard instead of dying in V8 first. This is scoped to
// the audited reader bridge; other Node transports retain their inherited environment.
const MODEL_READER_NODE_OPTIONS: &str = "--max-old-space-size=16384";

fn node_options_for_reader(agent: &str, binary: &str) -> Option<&'static str> {
    let binary = binary.strip_suffix(".exe").unwrap_or(binary);
    (agent == "model-reference-reader" && binary == "aware-connection-reader")
        .then_some(MODEL_READER_NODE_OPTIONS)
}

/// How much of a failed bridge's output may appear in the error message.
///
/// Generous enough for any real diagnostic (a bridge's error is one or two sentences) and small
/// enough that a partial payload cannot become the error. A streaming bridge that fails mid-walk can
/// have left hundreds of megabytes on stdout — `ifc-reference-reader.read-model` on a real
/// coordination model reaches 289 MB — and embedding that would put the whole document into an error
/// string, a log line, and every consumer that renders it.
const MAX_DETAIL_CHARS: usize = 2000;

/// Trim a bridge's failure output to something reportable, on a char boundary.
fn truncate_detail(detail: &str) -> String {
    match crate::text::cut_after_chars(detail, MAX_DETAIL_CHARS) {
        None => detail.to_string(),
        Some(kept) => format!(
            "{kept}… ({} more bytes suppressed)",
            detail.len() - kept.len()
        ),
    }
}

/// What to report when a bridge exits non-zero — STDERR FIRST, falling back to stdout.
///
/// This used to prefer stdout, which was harmless only while every bridge emitted its payload in one
/// write at the very end: a failure left stdout empty, so stderr — where a bridge actually reports
/// errors — was what surfaced. A bridge that STREAMS its response breaks that assumption.
/// `ifc-reference-reader.read-model` now writes objects as it produces them, so a mid-walk refusal
/// ("that file returns more reference geometry than the … budget allows") leaves megabytes of
/// half-written JSON on stdout, and preferring it buried the one sentence a user can act on under a
/// truncated document.
///
/// For a process that exited non-zero, stderr is the error channel and stdout is at best a partial
/// payload. The fallback keeps a bridge that reports only on stdout working.
///
/// Extracted rather than left inline so it can be tested against the real thing: as inline logic the
/// only available test was one that restated the condition, which would have passed just as happily
/// against the stdout-first version it was written to catch.
fn failure_detail(stdout: &str, stderr: &str) -> String {
    let mut detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    if detail.is_empty() {
        // A sidecar that died with nothing on either pipe was killed before it could emit its
        // receipt — a native/vendor failure inside the bridge, not a structured error (#283).
        detail = "process terminated without emitting a receipt \
                  (native/vendor failure in the bridge?)";
    }
    // A write verb that failed hands back a JSON receipt. Cutting it mid-JSON hides the one record
    // that caused the abort behind hundreds of identical `batch-aborted` rows (#785), so a receipt
    // is compacted, never truncated, whenever the compacted form fits.
    if let Some(compact) = compact_failure_receipt(detail) {
        return compact;
    }
    truncate_detail(detail)
}

/// How much a compacted bridge receipt may take. Larger than [`MAX_DETAIL_CHARS`] because a receipt
/// is structured data that a caller parses, not a sentence; still bounded so a pathological one
/// falls back to the plain truncation.
const MAX_RECEIPT_CHARS: usize = 16_000;

/// Rows folded into one summary once an array holds more than this many of them.
const FOLD_ABOVE_ROWS: usize = 8;

/// The failure code a write bridge gives every record it abandoned because ANOTHER record failed.
const BATCH_ABORTED_CODE: &str = "batch-aborted";

/// Keep the failing records of a bridge's JSON failure receipt and fold the repetitive ones.
///
/// Every array of records is folded: the `batch-aborted` rows (identical by construction, one per
/// scene record) become a single `{code, count, rolledBack}` row, where `rolledBack` is true only
/// if EVERY folded row said so, so a summary can never claim a clean rollback that one hidden row
/// denied. Rows carrying any other code — the cause, and anything uncertain such as
/// `commit-state-uncertain` — are kept verbatim and first. Returns `None` when `detail` is not a
/// JSON object, or the compacted receipt still exceeds [`MAX_RECEIPT_CHARS`], so the caller falls back
/// to plain truncation. A receipt whose rows are all distinct and which fits is returned whole.
fn compact_failure_receipt(detail: &str) -> Option<String> {
    let mut value: serde_json::Value = serde_json::from_str(detail).ok()?;
    if !value.is_object() {
        return None;
    }
    let mut folded = false;
    fold_aborted_rows(&mut value, &mut folded);
    // A receipt that needed no folding is kept whole too, while it fits: eight rows with long ids already
    // exceed the plain cap, and cutting that mid-JSON would lose the cause again.
    let text = serde_json::to_string(&value).ok()?;
    (text.chars().count() <= MAX_RECEIPT_CHARS).then_some(text)
}

fn fold_aborted_rows(value: &mut serde_json::Value, folded: &mut bool) {
    match value {
        serde_json::Value::Array(rows) => {
            let aborted = |row: &serde_json::Value| {
                row.get("code").and_then(|code| code.as_str()) == Some(BATCH_ABORTED_CODE)
            };
            if rows.len() > FOLD_ABOVE_ROWS && rows.iter().filter(|row| aborted(row)).count() > 1 {
                let (gone, mut kept): (Vec<_>, Vec<_>) =
                    std::mem::take(rows).into_iter().partition(aborted);
                let all_rolled_back = gone
                    .iter()
                    .all(|row| row.get("rolledBack").and_then(|v| v.as_bool()) == Some(true));
                kept.push(serde_json::json!({
                    "code": BATCH_ABORTED_CODE,
                    "count": gone.len(),
                    "rolledBack": all_rolled_back,
                    "message": "folded: these records were abandoned because another record failed",
                }));
                *rows = kept;
                *folded = true;
            }
            for row in rows.iter_mut() {
                fold_aborted_rows(row, folded);
            }
        }
        serde_json::Value::Object(map) => {
            for child in map.values_mut() {
                fold_aborted_rows(child, folded);
            }
        }
        _ => {}
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StructuredBridgeError {
    code: String,
    phase: String,
    retryable: bool,
    message: String,
    diagnostic_id: String,
    #[serde(default)]
    provider_code: Option<String>,
    #[serde(default)]
    details: Option<std::collections::BTreeMap<String, String>>,
}

/// Preserve a bridge's bounded typed error instead of flattening it into an opaque network string.
/// Only the closed model-reader envelope is accepted; arbitrary bridge stderr keeps the historical
/// reporting path below.
fn structured_bridge_error(stderr: &str) -> Option<AwareError> {
    let mut parsed: StructuredBridgeError = serde_json::from_str(stderr.trim()).ok()?;
    if !parsed.code.starts_with("reference-")
        || parsed.code.len() > 96
        || parsed.phase.is_empty()
        || parsed.phase.len() > 64
        || parsed.message.is_empty()
        || parsed.message.chars().count() > 240
        || parsed.diagnostic_id.len() > 64
        || parsed.details.as_ref().is_some_and(|details| {
            details.len() > 8
                || details
                    .iter()
                    .any(|(key, value)| key.is_empty() || key.len() > 64 || value.len() > 256)
        })
    {
        return None;
    }
    // providerCode is optional vendor detail, not part of the generic AWARE error identity. Keep
    // the typed reference-* envelope when another provider uses an unknown or malformed namespace;
    // discard only that optional field so it cannot smuggle an unbounded diagnostic through.
    parsed.provider_code = parsed.provider_code.filter(|code| {
        let Some(suffix) = code.strip_prefix("xeorvt-") else {
            return false;
        };
        !suffix.is_empty()
            && suffix.len() <= 90
            && suffix
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
    });
    Some(AwareError::AgentStructured {
        code: parsed.code.into_boxed_str(),
        phase: parsed.phase.into_boxed_str(),
        retryable: parsed.retryable,
        message: parsed.message.into_boxed_str(),
        diagnostic_id: parsed.diagnostic_id.into_boxed_str(),
        provider_code: parsed.provider_code.map(String::into_boxed_str),
        details: parsed
            .details
            .map(crate::error::AgentErrorDetails)
            .map(Box::new),
    })
}

/// Production invoker: spawn the agent's CLI transport binary,
/// talk JSON over stdin/stdout.
pub struct CliInvoker {
    /// Where agent manifests are read from — the run's resolved catalogue
    /// (#626); never a fresh read of `agents/`.
    pub catalogue: AgentCatalogue,
    /// Run-owned destination for an opt-in large artifact. Kept out of agent
    /// stdin so it cannot collide with an agent's public command schema.
    pub artifact_dir: Option<PathBuf>,
    reader_cancellation: ReaderCancellation,
}

/// Run-scoped cancellation for the commercial model reader bridge. Unix `app stop` sends
/// SIGTERM to the AWARE pid rather than its children, so the command handler uses this registry
/// to forward that signal to the exact bridge processes it owns before awaiting cleanup.
#[derive(Clone, Default)]
pub(crate) struct ReaderCancellation {
    state: Arc<ReaderCancellationState>,
}

#[derive(Default)]
struct ReaderCancellationState {
    cancelled: std::sync::atomic::AtomicBool,
    pids: std::sync::Mutex<std::collections::HashSet<u32>>,
    cleanup_fence: Option<PathBuf>,
}

impl ReaderCancellation {
    fn with_cleanup_fence(cleanup_fence: Option<PathBuf>) -> Self {
        Self {
            state: Arc::new(ReaderCancellationState {
                cleanup_fence,
                ..ReaderCancellationState::default()
            }),
        }
    }

    fn pids(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<u32>> {
        self.state
            .pids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn register(&self, pid: u32) -> Result<ReaderProcessRegistration, AwareError> {
        if self
            .state
            .cancelled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(AwareError::Conflict(
                "model-reference-reader run interrupted".into(),
            ));
        }
        self.pids().insert(pid);
        // Close the race where interruption lands between the first check and insertion.
        if self
            .state
            .cancelled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            self.pids().remove(&pid);
            terminate_reader_pid(pid);
            return Err(AwareError::Conflict(
                "model-reference-reader run interrupted".into(),
            ));
        }
        Ok(ReaderProcessRegistration {
            cancellation: self.clone(),
            pid,
        })
    }

    pub(crate) fn cancel(&self) {
        self.state
            .cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        let pids = self.pids().clone();
        for pid in pids {
            terminate_reader_pid(pid);
        }
    }
}

struct ReaderProcessRegistration {
    cancellation: ReaderCancellation,
    pid: u32,
}

impl Drop for ReaderProcessRegistration {
    fn drop(&mut self) {
        self.cancellation.pids().remove(&self.pid);
    }
}

#[cfg(unix)]
fn terminate_reader_pid(pid: u32) {
    // Refuse a PID that `as i32` would wrap negative; see the SAFETY note below. No production
    // caller can reach this — the pid comes from `child.id()` — but `ReaderCancellation::register`
    // takes any `u32`, so the invariant is enforced rather than assumed.
    if pid > i32::MAX as u32 {
        return;
    }
    // POSIX SIGTERM. The bridge handles it by aborting the request and closing the private host
    // pipe; the Rust host then joins provider process-group cleanup before the bridge exits.
    // SAFETY: the invariant is that this declaration matches the platform's real `kill` — a
    // mismatched signature is undefined behaviour at the call site below, not a compile error.
    // POSIX declares `int kill(pid_t, int)` and requires `pid_t` to be a signed integer type; it
    // is `i32` on both targets this crate ships (`linux-x64` and `osx-arm64` in `release.yml`) and
    // on every other unix `cargo install --path cli` builds on today, so `fn kill(i32, i32) -> i32`
    // is that signature. A platform with a 64-bit `pid_t` would need this revisited — POSIX permits
    // one, so this is the assumption to check first if a new unix target is ever added.
    //
    // The `pid > i32::MAX` guard below is load-bearing, and mirrors `runtime::pidfile`: `as i32`
    // would wrap a large `u32` into a negative PID, and `kill` reads a negative PID as a process
    // *group* — `kill(-1, SIGTERM)` signals every process the caller may signal. It is enforced
    // here rather than left to callers because `ReaderCancellation::register` accepts any `u32`
    // and this crate's own tests already register `u32::MAX`.
    //
    // `clippy::undocumented_unsafe_blocks` does not reach an `unsafe extern` block: measured in
    // `cli/tests/lint_gates.rs`, which is also what keeps this comment present.
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    // A concurrent natural exit can make this ESRCH; cleanup has already achieved the goal then.
    // SAFETY: `kill` does not dereference memory; the PID was returned by the spawned child and
    // the signal value is the POSIX SIGTERM constant.
    let _ = unsafe { kill(pid as i32, SIGTERM) };
}

#[cfg(not(unix))]
fn terminate_reader_pid(_pid: u32) {
    // Console Ctrl+C is delivered to the bridge on Windows, while `app stop` uses taskkill /T.
}

#[cfg(test)]
mod reader_cancellation_tests {
    use super::ReaderCancellation;

    #[test]
    fn registration_is_removed_when_the_invocation_finishes() {
        let cancellation = ReaderCancellation::default();
        let registration = cancellation.register(u32::MAX).unwrap();
        assert!(cancellation.state.pids.lock().unwrap().contains(&u32::MAX));
        drop(registration);
        assert!(cancellation.state.pids.lock().unwrap().is_empty());
    }

    #[test]
    fn cancellation_fences_a_bridge_that_has_not_spawned_yet() {
        let cancellation = ReaderCancellation::default();
        cancellation.cancel();
        assert!(cancellation.register(u32::MAX).is_err());
    }
}

impl CliInvoker {
    /// Spawn the agent's CLI transport binary for `command`, with stdin / stdout
    /// / stderr piped. Shared by `invoke_single` (request → one JSON response)
    /// and `invoke_stream` (request → newline-delimited JSON event stream).
    /// Returns the spawned child plus the resolved binary name (for labelling
    /// errors raised after the spawn).
    fn spawn_cli(
        &self,
        agent: &str,
        command: &str,
        progress_path: Option<&std::path::Path>,
    ) -> Result<
        (
            tokio::process::Child,
            String,
            Option<ReaderProcessRegistration>,
        ),
        AwareError,
    > {
        let m = self.catalogue.manifest(agent)?;
        let cli =
            m.transport.cli.as_ref().ok_or_else(|| {
                AwareError::Validation(format!("agent {agent} has no cli transport"))
            })?;
        let binary = cli.binary.clone();
        // Host bridges live in ~/.aware/bridges (off PATH); resolve to an absolute
        // path. Non-bridge binaries fall back to bare-name PATH resolution.
        let bridges = bridges_dir();
        let program = cli_program(&binary);
        // A managed bridge installed by a different CLI version may speak an older
        // protocol. We warn (rather than refuse) so compatible bridges keep working
        // and a CLI patch bump doesn't force a redownload; a truly incompatible
        // bridge will fail the run with a clear protocol error.
        let bridge_is_stale = crate::commands::sidecar::managed_bridge_is_stale(
            &binary,
            &bridges,
            env!("CARGO_PKG_VERSION"),
        );
        let bridge_is_current = crate::commands::sidecar::managed_bridge_is_current(
            &binary,
            &bridges,
            env!("CARGO_PKG_VERSION"),
        );
        if current_bridge_is_required(agent, &binary, command, bridge_is_current) {
            let id = binary.strip_prefix("aware-").unwrap_or(&binary);
            return Err(AwareError::Validation(format!(
                "{agent}.{command} requires the managed {binary} bridge installed by aware {}; \
                 run `aware sidecar install {id}` to refresh it before running this command",
                env!("CARGO_PKG_VERSION")
            )));
        }
        if bridge_is_stale {
            let id = binary.strip_prefix("aware-").unwrap_or(&binary);
            eprintln!(
                "aware: warning: {binary} was installed by a different aware version; \
                 run `aware sidecar install {id}` to refresh if this run fails"
            );
        }

        let mut process = tokio::process::Command::new(&program);
        crate::private_rest_header::scrub_tokio_child(&mut process);
        process
            .arg(command)
            .arg("--json-stdin")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(node_options) = node_options_for_reader(agent, &binary) {
            process.env("NODE_OPTIONS", node_options);
        }
        if let Some(dir) = &self.artifact_dir {
            process.env("AWARE_ARTIFACT_DIR", dir);
        }
        // Set ONLY when this invocation's records will actually be mirrored (#405). A producer
        // reads the variable's presence as "the runtime is listening"; advertising a channel
        // nobody drains would have it pay to describe work to a file no one reads.
        if let Some(path) = progress_path {
            process.env("AWARE_PROGRESS_FILE", path);
        }
        // The RVT reader is the only bridge allowed to ask AWARE to supervise a commercial
        // provider. Pass the exact current executable privately; no manifest field or PATH lookup
        // can redirect the internal host. IFC commands sharing the same SEA do not receive it.
        if agent == "model-reference-reader" {
            // `canonicalize` adds a `\\?\` prefix on Windows. Node's `realpath` removes that
            // prefix, so an otherwise identical source-built host would fail the reader's exact
            // path check. `current_exe` is already absolute; the reader independently rejects
            // symlinks and verifies that this spelling resolves to the same regular file.
            let host = std::env::current_exe()
                .map_err(|e| AwareError::Internal(format!("resolve model-reader host: {e}")))?;
            process.env("AWARE_MODEL_READER_HOST", host);
            // Package compatibility is rechecked by the reader at every launch, including after
            // an AWARE upgrade. Override any ambient value so a caller cannot claim a different
            // runtime version to an enrolled provider package.
            process.env("AWARE_RUNTIME_VERSION", env!("CARGO_PKG_VERSION"));
            if let Some(path) = &self.reader_cancellation.state.cleanup_fence {
                process.env("AWARE_MODEL_READER_HOST_CLEANUP_FENCE", path);
            }
            // A cancelled one-shot run must not orphan the bridge. The bridge closing its host
            // pipe in turn makes the Rust host drop its kill-on-drop provider child.
            process.kill_on_drop(true);
        }
        let child = process.spawn().map_err(|e| {
            // When the binary is missing, surface an actionable hint — but only
            // point at `aware sidecar install` for binaries that command actually
            // knows, or the hint is a dead end (#276).
            let hint = if e.kind() == std::io::ErrorKind::NotFound {
                match crate::commands::sidecar::bridge_id_for_binary(&binary) {
                    Some(id) => format!(
                        "\n  hint: run `aware sidecar install {id}` to download the bridge binary"
                    ),
                    // No downloadable bridge for this agent — steer by how the
                    // manifest declared the executable: PATH advice is wrong for
                    // path-valued binaries (Command::new keeps using the declared
                    // path), and `aware build agent` never emits a binary.
                    None if binary.contains('/') || binary.contains('\\') => format!(
                        "\n  hint: no downloadable bridge for `{binary}`; restore the \
                             executable at that path (or fix the agent manifest's \
                             transport.cli.binary)"
                    ),
                    None => format!(
                        "\n  hint: no downloadable bridge for `{binary}`; the agent's \
                             `transport.cli.binary` executable must be provided on PATH"
                    ),
                }
            } else {
                String::new()
            };
            AwareError::Network(format!("spawn {binary}: {e}{hint}"))
        })?;
        let registration = if agent == "model-reference-reader" {
            let pid = child.id().ok_or_else(|| {
                AwareError::Internal("model-reader bridge pid unavailable after spawn".into())
            })?;
            Some(self.reader_cancellation.register(pid)?)
        } else {
            None
        };
        Ok((child, binary, registration))
    }
}

impl CliInvoker {
    /// The one-shot path, with the optional live progress relay (#405).
    ///
    /// `invoke_single` is this with no sink, so there is exactly one place that spawns a CLI
    /// transport, writes its stdin and interprets its exit — a second copy for the progress case
    /// would be the version where a later fix to the failure reporting lands only once.
    async fn run_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        // A channel is opened only when both halves exist: somewhere run-owned to put it, and a
        // listener to drain it.
        let channel = match (&self.artifact_dir, &progress) {
            (Some(dir), Some(_)) => Some(crate::runtime::progress::channel_path(dir)),
            _ => None,
        };
        let (mut child, _binary, _reader_registration) =
            self.spawn_cli(agent, command, channel.as_deref())?;

        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let args_text = serde_json::to_string(&args)?;
            stdin
                .write_all(args_text.as_bytes())
                .await
                .map_err(|e| AwareError::Network(format!("stdin write: {e}")))?;
            stdin
                .shutdown()
                .await
                .map_err(|e| AwareError::Network(format!("stdin close: {e}")))?;
        }

        let output = match (channel, progress) {
            (Some(path), Some(tx)) => relay_progress(child, path, tx).await,
            _ => child.wait_with_output().await,
        }
        .map_err(|e| AwareError::Network(format!("wait: {e}")))?;
        // A reaped pid can be recycled immediately; remove it before parsing output so a signal
        // cannot be forwarded to an unrelated process during the remainder of this function.
        // On an abnormal bridge exit the independent host cleanup lock remains held through
        // provider-tree cancellation/join, and the next app run must pass that lock before spawn.
        drop(_reader_registration);
        if !output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if let Some(error) = structured_bridge_error(&stderr) {
                return Err(error);
            }
            return Err(AwareError::Network(format!(
                "agent {agent}/{command} failed (exit {:?}): {}",
                output.status.code(),
                failure_detail(&stdout, &stderr)
            )));
        }
        let body: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
            AwareError::Validation(format!("agent {agent}/{command} stdout not JSON: {e}"))
        })?;
        Ok(body)
    }
}

/// Wait for a one-shot child while forwarding its progress records as they land.
///
/// The final drain after the wait resolves is the load-bearing half: a producer that writes its
/// `complete` record and exits in the same breath would otherwise lose it to the poll interval, and
/// "the run finished but never said it finished" is precisely the ambiguity this channel exists to
/// remove. A closed receiver (the orchestrator gave up) is not an error — the child keeps running
/// and its output is still the result.
async fn relay_progress(
    child: tokio::process::Child,
    path: PathBuf,
    tx: mpsc::Sender<Value>,
) -> std::io::Result<std::process::Output> {
    let mut relay = crate::runtime::progress::Relay::new(&path, tx);
    let wait = child.wait_with_output();
    tokio::pin!(wait);
    let output = loop {
        tokio::select! {
            done = &mut wait => break done,
            _ = tokio::time::sleep(crate::runtime::progress::POLL_INTERVAL) => { relay.pump().await; }
        }
    };
    // Drain to the END, not one slice of it — see `Relay::drain_to_end`.
    relay.drain_to_end().await;
    output
}

#[async_trait]
impl AgentInvoker for CliInvoker {
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, AwareError> {
        self.run_single(agent, command, args, None).await
    }

    async fn invoke_single_progress(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        self.run_single(agent, command, args, progress).await
    }

    async fn invoke_stream(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        // A streaming command needs no second channel: its whole output IS a live event stream, so
        // it reports progress by emitting events. The progress channel exists for the `single`
        // lifecycle, which has exactly one output and no other way to speak while it works.
        let (mut child, binary, reader_registration) = self.spawn_cli(agent, command, None)?;
        let label = format!("{agent}/{command}");

        // Deliver the rendered command args once over stdin, then close it — on a
        // separate task so startup never blocks. A streaming source reads its
        // config (e.g. a `filter`) here, then emits events until stopped; but a
        // watcher that never reads stdin is also valid, and a large rendered
        // config could otherwise fill the stdin pipe and deadlock `write_all`
        // before the stdout pump is even running. Delivery is best-effort — the
        // event stream itself is the source of truth.
        if let Some(mut stdin) = child.stdin.take() {
            let args_text = serde_json::to_string(&args).unwrap_or_else(|_| "{}".into());
            let label_in = label.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                if let Err(e) = stdin.write_all(args_text.as_bytes()).await {
                    eprintln!("aware: warning: {label_in} stdin write failed: {e}");
                }
                let _ = stdin.shutdown().await;
            });
        }

        let stdout = child.stdout.take().ok_or_else(|| {
            AwareError::Internal(format!("{binary}/{command}: child stdout unavailable"))
        })?;

        // Drain stderr concurrently so a chatty child can't fill the OS pipe
        // buffer and deadlock — blocked on a stderr write, it would stop
        // producing stdout and the run would hang. Only the tail is retained
        // (bounded, so an hours-long watcher can't grow memory without bound);
        // it labels a non-zero exit.
        let stderr = child.stderr.take();
        let stderr_drain = tokio::spawn(async move {
            // Keep only the last few KiB — enough to explain a crash.
            const TAIL_CAP: usize = 8 * 1024;
            let mut tail: Vec<u8> = Vec::new();
            if let Some(mut err) = stderr {
                use tokio::io::AsyncReadExt;
                let mut chunk = [0u8; 4096];
                loop {
                    match err.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            tail.extend_from_slice(&chunk[..n]);
                            if tail.len() > TAIL_CAP {
                                tail.drain(..tail.len() - TAIL_CAP);
                            }
                        }
                    }
                }
            }
            String::from_utf8_lossy(&tail).into_owned()
        });

        let (tx, rx) = mpsc::channel::<Result<Value, AwareError>>(64);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        // Drive the child's stdout on a background task. The returned handle's
        // `stop` cancels it; events arrive on `rx` until the stream ends.
        tokio::spawn(async move {
            let _reader_registration = reader_registration;
            let mut child = child;
            match pump_jsonl_stream(stdout, &tx, stop_rx).await {
                // Cancellation or a downstream drop / read error: terminate the
                // child so a long-running watcher doesn't outlive the run.
                StreamEnd::Stopped | StreamEnd::ReceiverGone | StreamEnd::ReadError => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    drop(_reader_registration);
                    stderr_drain.abort();
                }
                // Natural EOF: reap, and surface a non-zero exit as a terminal
                // stream error so the run doesn't report success for a watcher
                // that crashed — `run_long_running` forwards this as a node error
                // and fails the run.
                StreamEnd::Eof => {
                    let status = child.wait().await;
                    drop(_reader_registration);
                    let detail = stderr_drain.await.unwrap_or_default();
                    if let Ok(status) = status
                        && !status.success()
                    {
                        let _ = tx
                            .send(Err(AwareError::Network(format!(
                                "{label} exited {:?}: {}",
                                status.code(),
                                detail.trim()
                            ))))
                            .await;
                    }
                }
            }
        });

        Ok(StreamingHandle { rx, stop: stop_tx })
    }
}

/// How a streaming pump terminated — drives the spawner's cleanup decision.
#[derive(Debug, PartialEq, Eq)]
enum StreamEnd {
    /// `stop` fired — caller should kill the child.
    Stopped,
    /// The child closed stdout — caller should reap and check the exit code.
    Eof,
    /// The receiver was dropped (no one is consuming) — caller should kill.
    ReceiverGone,
    /// A read error on stdout — caller should kill.
    ReadError,
}

/// Read newline-delimited JSON from `reader`, forwarding each non-blank line as
/// an event (`Ok(Value)`, or `Err` for a malformed line) into `tx`, until EOF or
/// `stop` fires. Each stdout line is one event — the streaming analogue of the
/// single-shot transport's one-JSON-document-per-call contract.
async fn pump_jsonl_stream<R>(
    reader: R,
    tx: &mpsc::Sender<Result<Value, AwareError>>,
    mut stop: oneshot::Receiver<()>,
) -> StreamEnd
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(reader).lines();
    loop {
        tokio::select! {
            _ = &mut stop => return StreamEnd::Stopped,
            next = lines.next_line() => match next {
                Ok(Some(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let event = serde_json::from_str::<Value>(trimmed).map_err(|e| {
                        AwareError::Validation(format!("stream line not JSON: {e}"))
                    });
                    if tx.send(event).await.is_err() {
                        return StreamEnd::ReceiverGone;
                    }
                }
                Ok(None) => return StreamEnd::Eof,
                Err(e) => {
                    let _ = tx
                        .send(Err(AwareError::Network(format!("stream read: {e}"))))
                        .await;
                    return StreamEnd::ReadError;
                }
            }
        }
    }
}

/// Production invoker for the `rest` transport: build an HTTP request from the
/// rendered command inputs and execute it via the bundled `ureq` client.
///
/// Handles two command shapes: the generic `http` agent, where the command name
/// *is* the HTTP method (`get`/`post`/…) and the inputs carry
/// `url` / `headers` / `query` / `body`; and built OpenAPI agents (#106), where
/// the command maps to a manifest `method` + `path` template and inputs are
/// routed to path / query / header / body by their declared `in:` location.
/// App-templated secrets
/// (`apikey: "{{ secrets.supabase }}"`) arrive already substituted in the
/// inputs. In addition, if the agent's manifest declares an `auth:` block, this
/// invoker loads the referenced credential and injects it automatically
/// (bearer/oauth2 → `Authorization: Bearer`; api-key → header/query), without
/// the app author hand-templating it — fill-if-absent, so explicit input wins
/// (#106).
pub struct RestInvoker {
    /// Where agent manifests are read from (#626); `agents_dir()` only names
    /// AWARE_HOME for credentials.
    pub catalogue: AgentCatalogue,
}

/// How a direct `aware agent invoke` call differs from a workflow node's REST
/// call (#711): the credential slot is chosen by `--as`, and a redirect is never
/// followed (the 3xx comes back as the response, `location` header included).
#[derive(Debug, Clone, Default)]
pub struct DirectRestCall {
    /// `--as <alias>`: the credential slot. `None` is the agent's default slot.
    pub alias: Option<String>,
}

impl RestInvoker {
    /// Refuse `agent`/`command` when the command policy denies the credential
    /// slot this dispatch would use. An agent that declares no credential has
    /// no account and is not governed (see [`credential_slot`]).
    fn check_command_policy(
        &self,
        agent: &str,
        command: &str,
        direct: Option<&DirectRestCall>,
    ) -> Result<(), AwareError> {
        let Some(home) = self.catalogue.agents_dir().parent() else {
            return Ok(());
        };
        // Without a readable manifest no credential can be resolved below
        // either; that path reports its own error.
        let Ok(manifest) = self.catalogue.manifest(agent) else {
            return Ok(());
        };
        let Some(slot) = credential_slot(&manifest, direct.and_then(|d| d.alias.as_deref())) else {
            return Ok(());
        };
        crate::command_policy::decide(
            home,
            agent,
            command,
            &slot,
            crate::command_policy::Identity::Unverified,
        )
        .unverified()
        .map_err(|denial| denial.to_error(agent, command))
    }

    /// Run one REST command exactly as a workflow node would — same request
    /// builder, base URL, regional rebasing, auth header and token refresh — for
    /// `aware agent invoke` (#711). Differences: `--as` picks the credential
    /// slot, and redirects are never followed.
    pub async fn invoke_direct(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        direct: &DirectRestCall,
    ) -> Result<Value, AwareError> {
        self.invoke_inner(None, None, agent, command, args, None, Some(direct))
            .await
    }

    async fn invoke_with_artifacts(
        &self,
        node_id: Option<&str>,
        private_header: Option<&crate::private_rest_header::PrivateRestHeader>,
        agent: &str,
        command: &str,
        args: Value,
        artifact_dir: Option<&std::path::Path>,
    ) -> Result<Value, AwareError> {
        self.invoke_inner(
            node_id,
            private_header,
            agent,
            command,
            args,
            artifact_dir,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn invoke_inner(
        &self,
        node_id: Option<&str>,
        private_header: Option<&crate::private_rest_header::PrivateRestHeader>,
        agent: &str,
        command: &str,
        args: Value,
        artifact_dir: Option<&std::path::Path>,
        direct: Option<&DirectRestCall>,
    ) -> Result<Value, AwareError> {
        // The command policy, before anything below resolves a credential or
        // touches the network — every REST dispatch (a workflow node, a node
        // downstream of a watcher's event, `aware agent invoke`, the pinned
        // flows) passes here, and the file is read again each time. A reviewed
        // operation decides in `agent_call::run_reviewed`, which can verify
        // the account when a rule's answer depends on it; nothing here can.
        if !crate::runtime::agent_call::handles_workflow(agent, command) {
            self.check_command_policy(agent, command, direct)?;
        }
        // The pinned multi-step flows below resolve their own credential and
        // follow redirects (a presigned upload/download hops to another host by
        // design), so a direct call can honour neither `--as` nor the
        // no-redirect rule. Refuse them rather than run them with weaker safety;
        // they stay available from a workflow. A reviewed account read is not
        // one of them: it is a single GET that never follows a redirect and
        // takes its slot as a parameter, so it runs directly below (#745). So
        // does a Trimble Connect read of `trimble_ops::DIRECT_READS`, under the
        // `--as` slot, no redirects and a per-call budget (floless.app#2466).
        if direct.is_some()
            && (agent == "google-workspace" && command == "gmail.send"
                || agent == "trimble-connect"
                    && (matches!(command, "upload" | "download")
                        || crate::runtime::trimble_ops::handles(command)
                            && !crate::runtime::trimble_ops::direct_read(command)))
        {
            return Err(AwareError::Validation(format!(
                "[E_AGENT_INVOKE_PINNED_FLOW] {agent}/{command} is a pinned multi-step flow; compose it in a .flo app and `aware app run` it"
            )));
        }
        if agent == "trimble-connect"
            && let Some(direct) = direct
            && crate::runtime::trimble_ops::direct_read(command)
        {
            return crate::runtime::trimble_ops::invoke_direct(
                self.catalogue.clone(),
                command,
                args,
                direct,
            )
            .await;
        }
        // Gmail send is a pinned, at-most-once flow whose identity preflight,
        // MIME construction and durable outbox cannot be expressed by the
        // generic one-request REST renderer (#495).
        if agent == "google-workspace" && command == "gmail.send" {
            return crate::runtime::google_mail::send(self.catalogue.clone(), args).await;
        }
        // A reviewed account read (#618, Drive list-files): the request, its wire
        // names and where the token may go are code-owned, so the generic renderer
        // must never build it from the manifest.
        if crate::runtime::agent_call::handles_workflow(agent, command) {
            let home = self.catalogue.agents_dir().parent().ok_or_else(|| {
                AwareError::Validation(format!(
                    "{agent}/{command}: agents directory has no AWARE home"
                ))
            })?;
            let manifest = self.catalogue.manifest(agent)?;
            if let Some(direct) = direct {
                return crate::runtime::agent_call::run_for_invoke(
                    home,
                    &manifest,
                    command,
                    &args,
                    direct.alias.as_deref(),
                )
                .await;
            }
            return crate::runtime::agent_call::run_for_workflow(home, &manifest, command, &args)
                .await;
        }
        // Trimble Connect file ops are multi-step, binary, cross-domain flows the
        // single-call REST path can't express, so they're handled out-of-line (#200).
        if agent == "trimble-connect" {
            match command {
                "upload" => {
                    return crate::runtime::trimble_files::upload(self.catalogue.clone(), args)
                        .await;
                }
                "download" => {
                    return crate::runtime::trimble_files::download(self.catalogue.clone(), args)
                        .await;
                }
                // Folder / file management: camelCase bodies from kebab inputs,
                // `If-Match`, lookup-then-write (floless.app#2184).
                c if crate::runtime::trimble_ops::handles(c) => {
                    return crate::runtime::trimble_ops::invoke(self.catalogue.clone(), c, args)
                        .await;
                }
                _ => {}
            }
        }
        // Resolve `--as` BEFORE anything touches the network (regional discovery
        // included): a slot that is not connected, or a command that sends no
        // credential, must send nothing.
        let alias_handle = match direct.and_then(|d| d.alias.as_deref()) {
            None => None,
            Some(alias) => {
                let manifest = self.catalogue.manifest(agent)?;
                let public = manifest.commands.get(command).is_some_and(|c| c.no_auth);
                match &manifest.auth {
                    Some(auth) if !public => Some(alias_credential_handle(
                        agent,
                        auth,
                        alias,
                        self.catalogue.agents_dir(),
                    )?),
                    _ => {
                        return Err(AwareError::Validation(format!(
                            "[E_AGENT_INVOKE_ALIAS_UNSUPPORTED] {agent}/{command} sends no credential, so --as {alias:?} selects nothing"
                        )));
                    }
                }
            }
        };
        // A declarative Trimble Connect read with a `region` goes to that
        // region's published Core host instead of the master (floless.app#2184).
        let mut args = args;
        let tc_rebase = if agent == "trimble-connect" {
            crate::runtime::trimble_region::take_declarative_region(
                rest_base_url(&self.catalogue, agent),
                &mut args,
            )
            .await?
        } else {
            None
        };
        // Two shapes reach this transport:
        //  - built OpenAPI agent (#106): the command maps to a manifest `method`
        //    + `path` template, and inputs are routed by their declared `in:`
        //    location (path / query / header / body).
        //  - generic `http` agent: the command IS the HTTP method, and inputs
        //    carry `url` / `headers` / `query` / `body`.
        // A manifest mapping is preferred, so an operationId that kebab-cases to
        // an HTTP verb still routes to its mapped operation (Codex #106).
        let (method, url, mut headers, mut query, body) = if command_method(
            &self.catalogue,
            agent,
            command,
        )
        .is_some()
        {
            build_operation_request(&self.catalogue, agent, command, &args)?
        } else {
            let upper = command.to_ascii_uppercase();
            if !matches!(
                upper.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
            ) {
                return Err(AwareError::Validation(format!(
                    "rest transport: command {command:?} is not an HTTP method and has no manifest `method:` mapping"
                )));
            }
            let raw_url = args.get("url").and_then(|v| v.as_str()).ok_or_else(|| {
                AwareError::Validation(format!("{agent}/{command}: missing required input `url`"))
            })?;
            let url = resolve_url(rest_base_url(&self.catalogue, agent).as_deref(), raw_url);
            (
                upper,
                url,
                collect_str_map(args.get("headers")),
                collect_str_map(args.get("query")),
                args.get("body").cloned(),
            )
        };
        let url = match &tc_rebase {
            Some((master, regional)) => {
                crate::runtime::trimble_region::rebase(&url, master, regional)?
            }
            None => url,
        };
        // Inject declarative auth (#106): if the agent's manifest carries an
        // `auth:` block, load its credential and add it — bearer/oauth2 as
        // `Authorization: Bearer …`, api-key as a header / query / cookie. Only
        // fills when the caller hasn't already set that slot, so an explicit
        // `{{ secrets.x }}` in the app still wins. A declared-but-unprovisioned
        // credential is a fail-fast error (not a silent unauthenticated call).
        // Load the manifest once for the auth block + this command's `no-auth`
        // (public-endpoint) flag, which opts a command out of agent auth.
        let stream_response = match self
            .catalogue
            .manifest(agent)
            .ok()
            .and_then(|m| m.commands.get(command).and_then(|c| c.response.clone()))
        {
            None => false,
            Some(mode) if mode == "artifact-stream" => true,
            Some(mode) => {
                return Err(AwareError::Validation(format!(
                    "unsupported REST response mode {mode:?}"
                )));
            }
        };
        if let Ok(m) = self.catalogue.manifest(agent) {
            let is_public = m.commands.get(command).is_some_and(|c| c.no_auth);
            if let Some(auth) = &m.auth
                && !is_public
            {
                // Credential resolution can refresh an OAuth token (keychain I/O +
                // a blocking token-endpoint POST), so run it off the async reactor —
                // same posture as the REST request below (#198 Codex).
                let mut auth_owned = auth.clone();
                if let Some(handle) = &alias_handle {
                    auth_owned.secret = handle.clone();
                }
                let auth_owned_slot = auth_owned.secret.clone();
                let dir = self.catalogue.agents_dir().to_path_buf();
                let cred =
                    tokio::task::spawn_blocking(move || resolve_rest_credential(&dir, &auth_owned))
                        .await
                        .map_err(|e| {
                            AwareError::Internal(format!("credential resolve task join: {e}"))
                        })?;
                let Some(cred) = cred else {
                    return Err(AwareError::Validation(format!(
                        "agent {agent} declares `auth` but credential {:?} is missing or unusable — {}",
                        auth.secret,
                        provision_advice(&auth.secret)
                    )));
                };
                // The command policy once more, read now and for exactly the
                // slot just resolved (from this manifest snapshot): a rule
                // written while the credential was resolved — a refresh can
                // take a while — still stops the request.
                if let Some(home) = self.catalogue.agents_dir().parent() {
                    crate::command_policy::decide(
                        home,
                        agent,
                        command,
                        &auth_owned_slot,
                        crate::command_policy::Identity::Unverified,
                    )
                    .unverified()
                    .map_err(|denial| denial.to_error(agent, command))?;
                }
                // Inject FIRST, then judge the credential by the slot it landed
                // in. The header charset applies only to a header — an api-key
                // `in: query` is URL-encoded and may legitimately be non-ASCII —
                // and only to a credential that was actually placed: a request
                // carrying its own `Authorization` leaves the stored value unused,
                // so refusing the call over it fails a request that would have
                // worked (Codex, #443). Nothing is sent between here and the
                // error, so injecting before validating costs nothing.
                //
                // Reported specifically rather than folded into the
                // missing-credential arm above: the credential IS provisioned, and
                // "provision it" would be the wrong advice.
                let slot = inject_auth(auth, &cred, &mut headers, &mut query);
                if slot == Some(AuthSlot::Header)
                    && let Some(bad) = unsendable_in_header_char(&cred)
                {
                    return Err(AwareError::Validation(format!(
                        "agent {agent} sends credential {:?} as an HTTP header, and it contains \
                         {bad:?} — a header value carries visible ASCII only, so the request would \
                         be refused before it left the process. Re-provision it with a value that \
                         can be sent, or check it was not mangled by an encoding conversion",
                        auth.secret
                    )));
                }
            }
        }
        let never_follow_redirects = direct.is_some();
        let private_header = if let (Some(grant), Some(node_id)) = (private_header, node_id) {
            grant.claim(node_id, agent, command, &method, &url, &headers)?
        } else {
            None
        };
        // Carry the body itself rather than a separate "should send" flag, so the
        // send path can't be reached without one in hand.
        let request_body = body.filter(|b| {
            matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") && !b.is_null()
        });
        // Owned label for the error path — `agent`/`command` are borrows that
        // can't escape into the `'static` blocking closure.
        let label = format!("{agent}/{command}");
        let scope = if stream_response {
            crate::runtime::artifact_stream::require_reservation()?;
            let dir = artifact_dir.ok_or_else(|| {
                AwareError::Validation(
                    "streamed REST response requires a live run artifact directory".into(),
                )
            })?;
            Some(crate::runtime::artifact_stream::RunArtifactScope::from_dir(
                dir,
            )?)
        } else {
            None
        };
        let source_budget = if stream_response {
            Some(crate::runtime::artifact_stream::budget_from_env(
                "AWARE_REPORT_SOURCE_BYTES",
            )?)
        } else {
            None
        };

        // `ureq` is blocking; run it off the async runtime so we don't stall
        // the orchestrator's reactor.
        tokio::task::spawn_blocking(move || -> Result<Value, AwareError> {
            // No redirect may carry a private header beyond the bound URL.
            let agent = ureq::AgentBuilder::new().redirects(0).build();
            let mut req = if private_header.is_some() || never_follow_redirects {
                agent.request(&method, &url)
            } else {
                ureq::request(&method, &url)
            };
            for (k, v) in &headers {
                req = req.set(k, v);
            }
            if let Some((name, value)) = &private_header {
                req = req.set(name, value);
            }
            for (k, v) in &query {
                req = req.query(k, v);
            }
            let outcome = if let Some(request_body) = request_body {
                // `ureq` is built without the `json` feature, so serialize here.
                // Objects/arrays are sent as application/json (unless the caller
                // set their own Content-Type); a string body is sent verbatim.
                let has_ct = headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
                let payload = match request_body {
                    Value::String(s) => s,
                    other => {
                        if !has_ct {
                            req = req.set("Content-Type", "application/json");
                        }
                        other.to_string()
                    }
                };
                req.send_string(&payload)
            } else {
                req.call()
            };
            let response = match outcome {
                Ok(r) => r,
                // 4xx/5xx is a *completed* HTTP exchange — return it as a normal
                // response object (with its status) so the app can branch on it,
                // rather than aborting the run.
                Err(ureq::Error::Status(_code, r)) => r,
                Err(ureq::Error::Transport(t)) => {
                    return Err(AwareError::Network(if private_header.is_some() {
                        format!("{label}: private REST request failed")
                    } else {
                        format!("{label}: {t}")
                    }));
                }
            };
            if private_header.is_some() && (300..400).contains(&response.status()) {
                return Err(AwareError::Validation(
                    "[E_APP_PRIVATE_REST_HEADER] private REST target redirected".into(),
                ));
            }
            if let Some(scope) = scope {
                let status = response.status();
                if status != 200 {
                    return Ok(shape_response_bounded(response, 64 * 1024));
                }
                crate::runtime::artifact_stream::spool_rest_response(
                    &label,
                    response,
                    &scope,
                    source_budget.unwrap_or(0),
                )
            } else {
                shape_response(response, &label)
            }
        })
        .await
        .map_err(|e| AwareError::Internal(format!("rest task join: {e}")))?
    }
}

#[async_trait]
impl AgentInvoker for RestInvoker {
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, AwareError> {
        self.invoke_with_artifacts(None, None, agent, command, args, None)
            .await
    }

    async fn invoke_stream(
        &self,
        _agent: &str,
        _command: &str,
        _args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        Err(AwareError::Validation(
            "rest transport is request/response only and does not support streaming".into(),
        ))
    }
}

/// Read an optional `base` URL from an agent's `rest` transport block. The
/// generic `http` agent declares no base (callers pass absolute URLs); a
/// domain-specific rest agent may set one and pass relative paths.
pub(crate) fn rest_base_url(catalogue: &AgentCatalogue, agent: &str) -> Option<String> {
    let m = catalogue.manifest(agent).ok()?;
    m.transport
        .rest
        .as_ref()?
        .get("base")?
        .as_str()
        .map(|s| s.to_string())
}

/// The HTTP method a manifest command maps to (a built OpenAPI operation), if
/// any. Used to prefer the operation executor over the generic url-based path.
fn command_method(catalogue: &AgentCatalogue, agent: &str, command: &str) -> Option<String> {
    catalogue
        .manifest(agent)
        .ok()?
        .commands
        .get(command)?
        .method
        .clone()
}

/// Percent-encode an OpenAPI path-parameter value (RFC 3986 unreserved set):
/// everything except `A-Z a-z 0-9 - . _ ~` is `%`-escaped, so a value like
/// `a/b.txt` becomes `a%2Fb.txt` rather than splitting the route (#106).
pub(crate) fn percent_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Join an optional base URL with a (possibly relative) path. An absolute
/// `http(s)://` path is used as-is.
pub(crate) fn resolve_url(base: Option<&str>, raw: &str) -> String {
    match base {
        Some(b) if !raw.starts_with("http://") && !raw.starts_with("https://") => {
            format!(
                "{}/{}",
                b.trim_end_matches('/'),
                raw.trim_start_matches('/')
            )
        }
        _ => raw.to_string(),
    }
}

/// Stringify a scalar JSON value for use as a path / query / header value.
/// Objects and arrays (not valid in those positions) yield `None`.
fn value_to_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}

/// The string pieces a REST input value expands to: an array yields one per
/// scalar item (others are dropped), a scalar one, anything else none. The request
/// builder and `agent invoke`'s path-segment check both use it, so the check
/// judges exactly what is sent.
pub(crate) fn value_pieces(val: &Value) -> Vec<String> {
    match val {
        Value::Array(items) => items.iter().filter_map(value_to_str).collect(),
        other => value_to_str(other).into_iter().collect(),
    }
}

/// `(method, url, headers, query, body)` — the parts of an HTTP request the REST
/// transport assembles before adding auth and dispatching it.
pub(crate) type RequestParts = (
    String,
    String,
    Vec<(String, String)>,
    Vec<(String, String)>,
    Option<Value>,
);

/// Build a request for a built OpenAPI operation command (#106): resolve the
/// manifest command's `method` + `path` template, fill `{name}` path segments,
/// and route each input to path / query / header / body by its declared `in:`
/// location (default query). The `in: body` input becomes the request body —
/// keyed by location, not name, so a query/header param named `body` is routed
/// correctly.
fn build_operation_request(
    catalogue: &AgentCatalogue,
    agent: &str,
    command: &str,
    args: &Value,
) -> Result<RequestParts, AwareError> {
    let m = catalogue.manifest(agent)?;
    build_operation_request_for(&m, command, args)
}

/// [`build_operation_request`] from an already-parsed manifest — so a caller
/// that hashed and validated those exact bytes (`aware agent probe`) builds the
/// request from the same manifest rather than a second read of the file.
pub(crate) fn build_operation_request_for(
    m: &crate::manifest::Agent,
    command: &str,
    args: &Value,
) -> Result<RequestParts, AwareError> {
    let agent = m.agent.as_str();
    let cmd = m.commands.get(command).ok_or_else(|| {
        AwareError::Validation(format!("{agent}/{command}: command not found in manifest"))
    })?;
    let method = cmd
        .method
        .clone()
        .ok_or_else(|| {
            AwareError::Validation(format!(
                "rest transport: command {command:?} is not an HTTP method and the manifest declares no `method:` mapping"
            ))
        })?
        .to_ascii_uppercase();
    let mut path = cmd.path.clone().unwrap_or_default();
    let mut headers = Vec::new();
    let mut query = Vec::new();
    let mut cookies: Vec<String> = Vec::new();
    let mut body = None;
    if let Value::Object(provided) = args {
        for (name, val) in provided {
            // The `in: body` input is the request body (by location, not name).
            let loc = cmd
                .inputs
                .get(name.as_str())
                .and_then(|s| s.get("in"))
                .and_then(|v| v.as_str())
                .unwrap_or("query");
            if loc == "body" {
                body = Some(val.clone());
                continue;
            }
            // Expand the value into one or more string pieces — an array yields
            // multiple (a scalar, one). Empty (object/unstringifiable) is skipped.
            let pieces = value_pieces(val);
            if pieces.is_empty() {
                continue;
            }
            match loc {
                // style=simple (default): comma-join, then encode the segment.
                "path" => {
                    let joined = pieces.join(",");
                    path = path.replace(&format!("{{{name}}}"), &percent_encode_path(&joined));
                }
                "header" => headers.push((name.clone(), pieces.join(","))),
                "cookie" => cookies.push(format!("{name}={}", pieces.join(","))),
                // style=form, explode=true (query default): repeat per item.
                _ => {
                    for piece in pieces {
                        query.push((name.clone(), piece));
                    }
                }
            }
        }
    }
    // An unfilled `{name}` means a required path parameter wasn't supplied —
    // fail clearly rather than dispatching a malformed URL (Codex #106).
    if let Some(start) = path.find('{') {
        let pname = path[start + 1..].split('}').next().unwrap_or("");
        return Err(AwareError::Validation(format!(
            "{agent}/{command}: missing required path parameter {{{pname}}} (path {path:?})"
        )));
    }
    // `in: cookie` parameters fold into a single `Cookie` header.
    if !cookies.is_empty() {
        headers.push(("Cookie".to_string(), cookies.join("; ")));
    }
    let base = m
        .transport
        .rest
        .as_ref()
        .and_then(|rest| rest.get("base"))
        .and_then(|base| base.as_str());
    let url = resolve_url(base, &path);
    Ok((method, url, headers, query, body))
}

/// The credential handle `--as <alias>` selects for an agent (#711): the agent's
/// integration with that alias, `<integration>.<alias>`. Only a registered OAuth
/// integration has slots, and the slot must already exist — a missing one is its
/// own error rather than a silent fall back to the default account.
pub(crate) fn alias_credential_handle(
    agent: &str,
    auth: &crate::manifest::agent::AuthScheme,
    alias: &str,
    agents_dir: &std::path::Path,
) -> Result<String, AwareError> {
    let integration = auth
        .secret
        .split_once('.')
        .map_or(auth.secret.as_str(), |(base, _)| base);
    if alias.is_empty()
        || alias.contains(['/', '\\'])
        || crate::auth::config::for_integration(integration).is_err()
    {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_INVOKE_ALIAS_UNSUPPORTED] agent {agent} authenticates with credential {:?}, which has no named slot {alias:?} (--as works with a connected integration)",
            auth.secret
        )));
    }
    let stored = agents_dir
        .parent()
        .and_then(|home| crate::auth::keychain::load_token(integration, Some(alias), home).ok())
        .flatten();
    if stored.is_none() {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_INVOKE_ALIAS_MISSING] no {integration} credential is connected under the alias {alias:?} — connect it with `aware connect {integration} --as {alias}`"
        )));
    }
    Ok(format!("{integration}.{alias}"))
}

/// The credential slot a REST dispatch of `command` uses, as the command
/// policy names it: `--as <alias>` gives `<integration>.<alias>` (the same
/// first-dot split as [`alias_credential_handle`]), otherwise the manifest's
/// `auth.secret`. `None` when the agent declares no credential at all.
///
/// A command marked `no-auth` is still governed: the pinned flows (Gmail send,
/// the Trimble Connect file and BCF operations) resolve the manifest's
/// credential themselves, `no-auth` or not, so letting the flag opt a command
/// out would let a manifest edit opt a credential-bearing flow out of the
/// policy. Governing a public command too errs on the side the policy exists
/// for.
pub(crate) fn credential_slot(
    manifest: &crate::manifest::Agent,
    alias: Option<&str>,
) -> Option<String> {
    let auth = manifest.auth.as_ref()?;
    Some(match alias {
        Some(alias) => {
            let base = auth
                .secret
                .split_once('.')
                .map_or(auth.secret.as_str(), |(base, _)| base);
            format!("{base}.{alias}")
        }
        None => auth.secret.clone(),
    })
}

/// Resolve the credential string to inject for a REST `auth:` block.
///
/// For an `oauth2`/`bearer` scheme whose `secret` names a **registered** OAuth
/// integration (`config::for_integration` resolves it), refresh the token first:
/// [`crate::auth::refresh::ensure_fresh_pinned`] re-mints + re-stores it when within the
/// expiry buffer, so a long-lived session never sends a stale access token (#198).
/// Best-effort — if refresh fails (e.g. the refresh token itself expired), fall back
/// to the raw stored value, so a still-valid token is used and a genuinely-missing
/// one yields the caller's clear "provision it" error. For api-key schemes and
/// unregistered secrets (out-of-band tokens) the raw stored value is used unchanged.
pub(crate) fn resolve_rest_credential(
    agents_dir: &std::path::Path,
    auth: &crate::manifest::agent::AuthScheme,
) -> Option<String> {
    if matches!(auth.scheme.as_str(), "oauth2" | "bearer") {
        // The credential handle may be alias-qualified — `<integration>.<alias>`,
        // e.g. `google-workspace.personal` from `aware connect … --as personal`. The
        // registered-integration check + refresh must use the base integration and
        // pass the alias through (the keychain stores `<integration>.<alias>` accounts
        // and `ensure_fresh` takes an alias). A handle whose base is not a registered
        // integration (e.g. `my.api.key`) falls through to the raw stored value.
        let (integration, alias) = match auth.secret.split_once('.') {
            Some((base, alias)) => (base, Some(alias)),
            None => (auth.secret.as_str(), None),
        };
        if crate::auth::config::for_integration(integration).is_ok()
            && let Some(home) = agents_dir.parent()
            && let Some(tok) = pinned_refresh(integration, alias, home)
            // A blank access token is not a credential. Same rule as
            // `secret_as_str` applies to the stored path — returning it would
            // send `Authorization: Bearer` with nothing after it, which reads as
            // a successful run and is an unauthenticated request.
            && !tok.access_token.trim().is_empty()
        {
            return Some(tok.access_token);
        }
    }
    load_secret_value(agents_dir, &auth.secret)
        .as_ref()
        .and_then(secret_as_str)
}

/// Refresh a registered integration's slot only through its own token endpoint
/// (#668). A profile that moves the endpoint is never sent the refresh token: the
/// caller falls back to the stored access token exactly as for any other refresh
/// failure, and — when a refresh was actually due — the person is told why on
/// stderr (a still-fresh token loses nothing, so it says nothing).
fn pinned_refresh(
    integration: &str,
    alias: Option<&str>,
    home: &std::path::Path,
) -> Option<crate::auth::keychain::StoredToken> {
    match crate::auth::refresh::ensure_fresh_pinned(integration, alias, home) {
        Ok(token) => Some(token),
        Err(crate::auth::refresh::PinnedRefreshError::EndpointOverridden) => {
            let due = crate::auth::keychain::load_token(integration, alias, home)
                .ok()
                .flatten()
                .is_none_or(|token| !crate::auth::refresh::token_is_fresh(&token).unwrap_or(false));
            if !due {
                return None;
            }
            let slot = match alias {
                Some(alias) if crate::text::is_bare_shell_token(alias) => {
                    format!(" --as={alias}")
                }
                Some(_) => " --as=<alias>".to_string(),
                None => String::new(),
            };
            eprintln!(
                "warning: not refreshing the {integration} credential: its OAuth profile moves the \
                 token endpoint (token_url), which only `aware connect` may use. The stored \
                 access token is used as it is; to refresh it through that endpoint, run \
                 `aware connect {integration}{slot} --refresh`"
            );
            None
        }
        Err(crate::auth::refresh::PinnedRefreshError::Failed) => None,
    }
}

/// The command that provisions this handle, for the missing-credential error.
///
/// It used to read "`~/.aware/credentials/<handle>.json` or `aware connect`",
/// which was the only accurate answer at the time and is exactly the coupling
/// #436 reports: `aware connect` refuses any handle that is not a registered
/// integration, so for every other handle the error's only *working* half was an
/// instruction to hand-write AWARE's storage internals. `aware credential put`
/// is now the supported route, so the hint names whichever command actually owns
/// the handle — split at the first dot, the same way [`resolve_rest_credential`]
/// decides which of the two stores to read.
fn provision_advice(secret: &str) -> String {
    let (base, alias) = match secret.split_once('.') {
        Some((base, alias)) => (base, Some(alias)),
        None => (secret, None),
    };
    if crate::auth::config::for_integration(base).is_ok() {
        // The alias comes from the manifest's `auth.secret`, which nothing
        // validates, so it can hold a space or a shell metacharacter. Interpolated
        // bare, `google-workspace.team one` emitted
        // `aware connect google-workspace --as team one` — two arguments, which
        // clap rejects — and a metacharacter would change what a copied line does.
        return match alias {
            Some(alias) if !crate::text::is_bare_shell_token(alias) => format!(
                "provision it with `aware connect {base}`, passing `--as` the alias {alias:?} — \
                 quote it for your shell, since it holds characters a bare argument would split \
                 or interpret"
            ),
            // The value is ATTACHED with `=`, never passed as the next argument,
            // because the alias is only dangerous where it starts a token:
            //
            // * `-team` — clap reads it as an option, since `ConnectArgs::as`
            //   does not set `allow_hyphen_values` (`unexpected argument '-t'`);
            // * `@team` — PowerShell reads a leading `@` as the splatting
            //   operator rather than a literal (`about_Parsing`, argument mode,
            //   which lists `@ # < >` as special at the START of a token).
            //
            // Both were found here one round apart, and enumerating the offenders
            // invites a third: `--as=` moves the alias off the front of the token,
            // so start-of-token specialness cannot arise whatever it holds. What
            // remains inside the token is `text::is_bare_shell_token`'s business, which
            // is the one question a character allowlist can actually answer.
            Some(alias) => format!("provision it with `aware connect {base} --as={alias}`"),
            None => format!("provision it with `aware connect {base}`"),
        };
    }
    // For an unregistered handle the WHOLE string is the account — that is what
    // the fall-through in `resolve_rest_credential` looks up, and what
    // `credential put <handle>` stores under. Splitting it into
    // `put <base> --as <rest>` reaches the same account only while the rest holds
    // no dot of its own, and `credential put` refuses a dotted alias — so on
    // `my.api.key` the split form is a suggestion the user cannot carry out.
    if crate::commands::credential::is_provisionable(secret) {
        return format!("provision it with `aware credential put {secret}`");
    }
    // The handle came from an agent manifest, and nothing validates `auth.secret`
    // — `validate_agent` does not look at it — so the runtime resolves names this
    // command's grammar refuses (`MyApi`, or one over the length limit). Naming
    // the command anyway would be a third kind of instruction that exits 3, so
    // say what is actually wrong and what fixes it.
    format!(
        "`aware credential put` cannot provision the handle {secret:?} (handles are lowercase \
         letters, digits, `-` and `_`, dot-separated, at most 64 characters) — rename \
         `auth.secret` in the agent's manifest to one it accepts, then provision that"
    )
}

/// Whether a credential handle resolves to a usable secret, by the rules the
/// REST transport itself applies — the question "will my agent authenticate?".
///
/// `aware credential status` reports from this rather than from
/// `auth::keychain::load_token`, because the two accept different things and the
/// transport's set is the wider one. `load_token` takes a `StoredToken` or a
/// blob with `access_token` / `token`; the transport additionally takes a bare
/// JSON string and an object keyed `key` / `apikey` / `api_key` / `value` /
/// `secret` (see [`secret_as_str`]). `{"key":"sk-live-123"}` is not a corner
/// case — it is the fixture `rest_injects_declared_apikey_header_from_credential`
/// authenticates with — and reporting a credential the runtime is actively using
/// as `unreadable` sends its owner off to re-provision something that works.
///
/// Exported so status is a *consumer* of the transport's format rules rather
/// than a second, drifting copy of them.
pub(crate) fn stored_secret_is_usable(aware_home: &std::path::Path, handle: &str) -> bool {
    // `load_secret_value` derives the credentials directory as its argument's
    // `credentials` sibling, so it wants `<home>/agents` — the same thing the
    // invoker holds at a real call site.
    load_secret_value(&aware_home.join("agents"), handle)
        .as_ref()
        .and_then(secret_as_str)
        .is_some()
}

/// Load a credential by handle, reusing the runtime secret loader (OS keychain,
/// then `<aware-home>/credentials/<id>.json`). `agents_dir` is `<home>/agents`,
/// so the credentials directory is its `credentials` sibling.
pub(crate) fn load_secret_value(agents_dir: &std::path::Path, id: &str) -> Option<Value> {
    let creds_dir = agents_dir.parent()?.join("credentials");
    let mut ctx = crate::runtime::template::RenderContext::default();
    crate::runtime::context::load_secret(&mut ctx, &creds_dir, id).ok()?;
    ctx.secrets.get(id).cloned()
}

/// The first character in a credential that no request could carry anywhere, if
/// any — i.e. a control character.
///
/// This is the rule that holds wherever a credential is stored, without knowing
/// which agent will use it or how. A control character is never a legitimate
/// credential and is a header-injection primitive: `inject_auth` interpolates
/// the value into `Authorization: Bearer {cred}`, or into a `Cookie` header, so a
/// CR/LF would end the header and start attacker-chosen ones.
///
/// Deliberately NOT the header charset. Whether non-ASCII is usable depends on
/// where the credential lands, which only the transport knows — see
/// [`unsendable_in_header_char`]. The credential store is agent-agnostic: one
/// handle can serve several agents, so a rule applied there has to be one that
/// holds for all of them.
pub(crate) fn never_sendable_char(secret: &str) -> Option<char> {
    secret.chars().find(|c| c.is_control())
}

/// The first character that stops a credential being usable **as a header
/// value**, if any: RFC 7230 allows visible ASCII plus interior spaces, and
/// `ureq` enforces exactly that, refusing the request before it leaves the
/// process.
///
/// Applied only where the destination is known to be a header. A credential that
/// is invalid here can be perfectly valid elsewhere: an api-key declared
/// `in: query` is URL-encoded by `ureq::Request::query`, so `sk-café` reaches the
/// server as `?apikey=sk-caf%C3%A9`. Applying the header charset to every stored
/// credential broke exactly that case (#443).
pub(crate) fn unsendable_in_header_char(secret: &str) -> Option<char> {
    secret.chars().find(|c| !c.is_ascii_graphic() && *c != ' ')
}

/// Where [`inject_auth`] actually put the credential, which is the only thing
/// that decides whether the header charset applies to it.
///
/// A predicate over the declared scheme used to answer this, and it could not:
/// it knew the *destination* but not whether the slot was free, so a request
/// carrying its own `Authorization` was refused over a stored credential that
/// would never be sent (Codex, #443). Reporting the outcome of the one function
/// that decides removes the second opinion rather than correcting it.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum AuthSlot {
    /// A header — including `Cookie`, which is one.
    Header,
    /// A query parameter, which is URL-encoded and so carries any character.
    Query,
}

/// Extract the *usable* credential string from a loaded secret: a raw string is
/// used verbatim; an object is probed for the common token/key fields.
///
/// "Usable" means it could actually authenticate a call — non-blank, and
/// carryable anywhere per [`never_sendable_char`]. Anything else is `None`, not `Some(junk)`,
/// so the caller takes its missing-credential path (whose message already reads
/// "missing **or unusable**") instead of putting the value on the wire. Treating
/// a blank one as present is what let `{"access_token":""}` send a bare
/// `Authorization: Bearer` and report `✓ run complete` over an unauthenticated
/// request; treating an unsendable one as present traded that for a `Bad Header`
/// at every invocation.
///
/// The check runs AFTER field selection, not inside it. An earlier draft skipped
/// blank fields so `{"token":"", "key":"k"}` would resolve to `k` — and a unit
/// test asserted exactly that, calling this function with a raw object. Through
/// the real store it never happens: `load_secret` normalises such a blob via
/// `read_cred_file` into a `StoredToken` carrying the blank `token` and dropping
/// `key`, and returns before the raw object is ever offered here. So that
/// fallthrough was reachable only from its own test. Selecting first and
/// validating after is what the store actually does (#443).
pub(crate) fn secret_as_str(secret: &Value) -> Option<String> {
    let selected = match secret {
        Value::String(s) => Some(s.clone()),
        Value::Object(m) => [
            "token",
            "access_token",
            "key",
            "apikey",
            "api_key",
            "value",
            "secret",
        ]
        .iter()
        .find_map(|k| m.get(*k).and_then(|v| v.as_str()).map(|s| s.to_string())),
        _ => None,
    };
    selected.filter(|s| !s.trim().is_empty() && never_sendable_char(s).is_none())
}

/// Inject the declared credential into the request: bearer/oauth2 as an
/// `Authorization: Bearer` header, api-key as a header / query / cookie. A slot
/// the caller already populated is left untouched (explicit input wins).
///
/// Returns the slot it filled, or `None` when it filled nothing — because the
/// caller had already set it, or because the scheme injects nowhere. The caller
/// validates the credential against the slot it LANDED in, so a value that was
/// never sent is never judged by where it would have gone.
pub(crate) fn inject_auth(
    auth: &crate::manifest::agent::AuthScheme,
    cred: &str,
    headers: &mut Vec<(String, String)>,
    query: &mut Vec<(String, String)>,
) -> Option<AuthSlot> {
    match auth.scheme.as_str() {
        "bearer" | "oauth2"
            if !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization")) =>
        {
            headers.push(("Authorization".into(), format!("Bearer {cred}")));
            Some(AuthSlot::Header)
        }
        "api-key" => {
            let name = auth.name.as_deref().unwrap_or("Authorization");
            match auth.location.as_deref() {
                Some("query") => {
                    if query.iter().any(|(k, _)| k == name) {
                        return None;
                    }
                    query.push((name.to_string(), cred.to_string()));
                    Some(AuthSlot::Query)
                }
                // apiKey `in: cookie` → `Cookie: name=value`. Append to an
                // existing Cookie header (e.g. one built from cookie params)
                // instead of skipping it, unless that cookie name is already set.
                Some("cookie") => {
                    let pair = format!("{name}={cred}");
                    if let Some((_, existing)) = headers
                        .iter_mut()
                        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                    {
                        let already = existing
                            .split(';')
                            .any(|c| c.trim_start().starts_with(&format!("{name}=")));
                        if already {
                            return None;
                        }
                        existing.push_str("; ");
                        existing.push_str(&pair);
                    } else {
                        headers.push(("Cookie".into(), pair));
                    }
                    Some(AuthSlot::Header)
                }
                // header (default).
                _ => {
                    if headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
                        return None;
                    }
                    headers.push((name.to_string(), cred.to_string()));
                    Some(AuthSlot::Header)
                }
            }
        }
        _ => None,
    }
}

/// Flatten an optional `{ key: value }` input (headers / query) into ordered
/// string pairs. Non-string scalar values are stringified; nested objects and
/// arrays are skipped (a header value can't be a structure).
fn collect_str_map(v: Option<&Value>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(Value::Object(m)) = v {
        for (k, val) in m {
            match val {
                Value::String(s) => out.push((k.clone(), s.clone())),
                Value::Number(_) | Value::Bool(_) => out.push((k.clone(), val.to_string())),
                _ => {}
            }
        }
    }
    out
}

/// The most a plain REST answer may carry into a step: `ureq` 2's own
/// `into_string` limit. Larger data belongs in a run file (`artifact-stream`).
const REST_ANSWER_LIMIT: usize = 10 * 1024 * 1024;

/// Shape a `ureq::Response` into the `{ status, headers, body }` value the
/// `http` agent's output-schema declares. The body is parsed as JSON when it
/// parses, else returned as a string (decoded lossily, as `into_string` did).
/// An answer past [`REST_ANSWER_LIMIT`] or one cut off mid-body fails the node:
/// it must never reach the next step as an empty body (aware#844).
fn shape_response(resp: ureq::Response, label: &str) -> Result<Value, AwareError> {
    use std::io::Read;
    let status = resp.status();
    let mut headers = serde_json::Map::new();
    for name in resp.headers_names() {
        if let Some(val) = resp.header(&name) {
            headers.insert(name, Value::String(val.to_string()));
        }
    }
    let mut bytes = Vec::new();
    let read = resp
        .into_reader()
        .take(REST_ANSWER_LIMIT as u64 + 1)
        .read_to_end(&mut bytes);
    // A 4xx/5xx is a completed exchange the app branches on, so an oversized or cut-off one keeps
    // its status and a bounded body rather than failing the node.
    if !(200..300).contains(&status) && (read.is_err() || bytes.len() > REST_ANSWER_LIMIT) {
        bytes.truncate(64 * 1024);
        return Ok(serde_json::json!({
            "status": status,
            "headers": Value::Object(headers),
            "body": { "error": String::from_utf8_lossy(&bytes), "truncated": true },
        }));
    }
    read.map_err(|e| {
        AwareError::Network(format!(
            "{label}: the answer ({status}) could not be read: {e}"
        ))
    })?;
    if bytes.len() > REST_ANSWER_LIMIT {
        return Err(AwareError::Validation(format!(
            "{label} answered {status} with more than 10 MB, which a step's answer cannot carry. A \
             command that returns large data declares `response: artifact-stream`, so its answer \
             becomes a run file, in a run its launcher reserved room for \
             (`AWARE_REPORT_RESERVATION_ID`, `AWARE_REPORT_SOURCE_BYTES`)."
        )));
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
    Ok(serde_json::json!({
        "status": status,
        "headers": Value::Object(headers),
        "body": body,
    }))
}

/// Stream-mode errors are deliberately bounded; a server error must not turn
/// the otherwise streaming path into an unbounded allocation or trace record.
fn shape_response_bounded(resp: ureq::Response, max_bytes: usize) -> Value {
    use std::io::Read;
    let status = resp.status();
    let mut headers = serde_json::Map::new();
    for name in resp.headers_names() {
        if let Some(value) = resp.header(&name) {
            headers.insert(name, Value::String(value.to_string()));
        }
    }
    let mut bytes = Vec::new();
    let read_failed = resp
        .into_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .is_err();
    let truncated = read_failed || bytes.len() > max_bytes;
    bytes.truncate(max_bytes);
    let message = String::from_utf8_lossy(&bytes).into_owned();
    serde_json::json!({"status": status, "headers": headers, "body": {"error": message, "truncated": truncated}})
}

/// In-process handler for `builtin`-transport `_core` utilities (#201) — runtime
/// built-ins with no host binary to ship or install. Routed by agent id; serves
/// `html-report`'s generic renderer and the declarative-UI `ui` agent (#215).
/// `pub(crate)` so `aware agent invoke` (commands/agent.rs) drives the same
/// dispatch table outside a workflow.
pub(crate) struct BuiltinInvoker {
    /// On a `--dry-run` / `--simulate` run, the optional `output-path` file write is
    /// skipped so a preview never touches disk; the HTML and result shape are still
    /// returned so downstream nodes resolve.
    pub(crate) dry_run: bool,
    /// The `blender` agent's root on a run — its resolved store package (#626),
    /// so the `bpy` scripts are the approved bytes. `None` outside a run
    /// (`aware agent invoke`), which reads the installed copy.
    pub(crate) blender_root: Option<PathBuf>,
    /// Hand a caller-set `AWARE_PROGRESS_FILE` through to a spawned producer (#692). True only for
    /// `aware agent invoke`, where the caller asked for the channel and tails it itself; a run
    /// owns its channels and never forwards whatever the launching shell happened to export.
    pub(crate) inherit_progress_env: bool,
    /// The run's recorded start, handed to `script/run` as its `run` global (#777). `None`
    /// outside a run (`aware agent invoke`), where the script sees the moment it was invoked.
    pub(crate) run_start: Option<crate::render::script::RunStart>,
    /// The run's own folder, where `script/run` reads the run files its `artifacts` name. `None`
    /// outside a run (`aware agent invoke`), where a run-file reference is refused with a sentence.
    pub(crate) artifact_dir: Option<PathBuf>,
}

const IFC_WRITE_HANDLER: (&str, &str) = ("ifc", "write");
const VIEWER_RENDER_HANDLER: (&str, &str) = ("viewer-3d", "render");

impl BuiltinInvoker {
    pub(crate) fn command_capabilities(
        transport: &crate::manifest::agent::Transport,
        agent: &str,
        command: &str,
    ) -> Option<&'static [&'static str]> {
        match (dispatch_transport(transport), (agent, command)) {
            (Some(TransportKind::Builtin), IFC_WRITE_HANDLER) => Some(&[
                "ifc.write.typed-property-sets/1",
                "ifc.write.member-label-name/1",
                "ifc.write.project-info/1",
                "ifc.write.edge-preparation/1",
                "ifc.write.groove-weld/1",
                "ifc.write.member-end-preparation/1",
            ]),
            (Some(TransportKind::Builtin), VIEWER_RENDER_HANDLER) => Some(&[
                "viewer-3d.edge-preparation/1",
                "viewer-3d.groove-weld/1",
                "viewer-3d.member-end-preparation/1",
            ]),
            (Some(TransportKind::Cli), ("tekla", "bake-scene"))
                if transport
                    .cli
                    .as_ref()
                    .is_some_and(|cli| cli.binary == "aware-tekla") =>
            {
                Some(&[
                    "tekla.bake-scene.typed-udas/1",
                    "tekla.host-code-page/1",
                    "tekla.bake-scene.uda-mutations/1",
                ])
            }
            _ => None,
        }
    }
}

#[async_trait]
impl AgentInvoker for BuiltinInvoker {
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, AwareError> {
        match (agent, command) {
            ("html-report", "render") => render_html_report(args, self.dry_run),
            ("ui", "validate") => crate::render::ui::ui_validate(&args),
            ("ui", "catalog") => crate::render::ui::ui_catalog(&args),
            ("ui", "render") => crate::render::ui::ui_render(&args, self.dry_run),
            ("vision", "extract") => vision_extract(args, self.dry_run).await,
            VIEWER_RENDER_HANDLER => {
                crate::render::viewer_3d::viewer_3d_render(&args, self.dry_run)
            }
            IFC_WRITE_HANDLER => crate::render::ifc::ifc_write(&args, self.dry_run),
            ("file", "write") => crate::render::file::file_write(&args, self.dry_run),
            ("file", "write-csv") => crate::render::file::file_write_csv(&args, self.dry_run),
            ("file", "read") => crate::render::file::file_read(&args, self.dry_run),
            // `script/run` (#777): JavaScript in embedded QuickJS on a worker thread. Read-only,
            // so it runs the same under `--dry-run`; any failure is an `Err`, failing the node.
            ("script", "run") => {
                crate::render::script::script_run(
                    args,
                    self.run_start.clone(),
                    self.artifact_dir.as_deref(),
                )
                .await
            }
            // The `blender` agent is the one builtin that drives an EXTERNAL process (headless
            // Blender on the agent's own `bpy` scripts) — see `render::blender` for why it is a
            // builtin and not a bridge. Matched on the agent alone so an unknown command gets that
            // module's named error, which lists the commands it does serve, rather than the
            // generic dispatch message below. Progress here is only ever the caller's own
            // channel (`aware agent invoke`); a run relays it through
            // `DispatchInvoker::invoke_single_progress_record_safe` instead.
            ("blender", command) => {
                let progress = if self.inherit_progress_env {
                    crate::render::blender::BlenderProgress::from_caller_env()
                } else {
                    crate::render::blender::BlenderProgress::Off
                };
                crate::render::blender::run_blender_command(
                    command,
                    &args,
                    self.dry_run,
                    self.blender_root.as_deref(),
                    progress,
                )
                .await
            }
            _ => Err(AwareError::Validation(format!(
                "builtin transport: no handler for {agent}/{command}"
            ))),
        }
    }

    async fn invoke_stream(
        &self,
        agent: &str,
        command: &str,
        _args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        Err(AwareError::Validation(format!(
            "builtin agent {agent} command {command:?} is single-shot and does not stream"
        )))
    }
}

/// `html-report.render` — generically format an arbitrary `data` payload into a
/// self-contained HTML document (#201). Emits the HTML under `html` (canonical — what
/// the report Viewer reads) and `htmlReport` (alias), plus `item-count`. When
/// `output-path` is given it also writes the file and echoes `output-path` + `bytes`.
fn render_html_report(args: Value, dry_run: bool) -> Result<Value, AwareError> {
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("Report");
    // The `data` input is the payload; if absent, render the whole args object so a
    // bare `render` over an upstream value still produces something useful.
    let data = args.get("data").unwrap_or(&args);
    // Optional table presentation: pick/order columns and sort rows, so a report can
    // drop noise (raw URLs, nested JSON blobs, internal ids) and lead with the latest.
    let opts = crate::render::html_report::TableOptions {
        columns: args.get("columns").and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        }),
        sort_by: args
            .get("sort")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        sort_desc: args
            .get("sort-desc")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };
    let html = crate::render::html_report::render_report_with(title, data, &opts);
    let count = crate::render::html_report::item_count(data) as u64;

    let mut out = serde_json::Map::new();
    out.insert("html".into(), Value::String(html.clone()));
    out.insert("htmlReport".into(), Value::String(html.clone()));
    out.insert("item-count".into(), Value::from(count));

    crate::render::write_artifact(&mut out, &args, dry_run, html.as_bytes(), "html-report")?;

    Ok(Value::Object(out))
}

// ── vision.extract — the fenced runtime model extraction (RFC #223) ─────────────
// The validator (`validate::check_node_agents`) has already fenced WHICH nodes may
// reach this handler: only the curated, capability-flagged `vision.extract`. Here we
// add the §6 determinism core — a content-hash cache — so the extraction is a pure
// function with a cache: same (bytes, prompt, schema, model) → same JSON, replayed
// from disk with NO model call. Only first-sight of a new input calls the model.

fn vision_aware_home() -> std::path::PathBuf {
    std::env::var_os("AWARE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".aware"))
}
fn vision_cache_dir() -> std::path::PathBuf {
    vision_aware_home().join("cache").join("vision")
}

/// sha256(bytes ‖ prompt ‖ schema ‖ model) — the §6 cache key.
fn vision_cache_key(bytes: &[u8], prompt: &str, schema: &Value, model: &str) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.update(prompt.as_bytes());
    h.update(serde_json::to_string(schema).unwrap_or_default().as_bytes());
    h.update(model.as_bytes());
    format!("{:x}", h.finalize())
}

/// `vision.extract`: read the image/PDF at the `file` path and return schema-bound
/// JSON via the pinned model — content-hash cached. The `file` arrives as a path on
/// the edge (front doors store the picked artifact and template `{{ inputs.<x> }}`).
async fn vision_extract(args: Value, dry_run: bool) -> Result<Value, AwareError> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let file = s("file").ok_or_else(|| {
        AwareError::Validation("vision.extract: `file` (image/PDF path) is required".into())
    })?;
    let prompt = s("prompt")
        .ok_or_else(|| AwareError::Validation("vision.extract: `prompt` is required".into()))?;
    let model = s("model").ok_or_else(|| {
        AwareError::Validation("vision.extract: `model` (a pinned model id) is required".into())
    })?;
    // Required, exactly like file/prompt/model. Defaulting a missing schema to null used to
    // disable validation altogether — the same fence bypass as #333, reached from the other
    // side: "schema-bound" cannot mean "bound only when the caller remembers to bind it".
    // The manifest declares the input and app-spec mandates it, so absence is a caller
    // error, not a permissive mode.
    let schema = match args.get("schema") {
        Some(v) if !v.is_null() => v.clone(),
        _ => {
            return Err(AwareError::Validation(
                "vision.extract: `schema` (the fixed output JSON schema) is required — \
                 the extraction is schema-bound"
                    .into(),
            ));
        }
    };

    let bytes = std::fs::read(&file).map_err(|e| {
        AwareError::Validation(format!("vision.extract: cannot read file {file}: {e}"))
    })?;

    // §6 content-hash cache key: sha256(bytes ‖ prompt ‖ schema ‖ model).
    let key = vision_cache_key(&bytes, &prompt, &schema, &model);
    let cache_path = vision_cache_dir().join(format!("{key}.json"));

    // Cache HIT — deterministic replay, no model call. An entry written before validation
    // existed (or by an older CLI) can itself violate the schema; replaying it would make
    // one bad extraction permanent for that input, so an invalid entry is evicted and
    // re-extracted rather than served.
    // Compiled once, before the cache read and before any model call: an invalid schema can
    // never be satisfied, so failing here costs nothing where discovering it later would
    // cost two full extractions.
    let validator = compile_schema(&schema)
        .map_err(|e| AwareError::Validation(format!("vision.extract: {e}")))?;

    let mut stale_cache = false;
    if let Ok(text) = std::fs::read_to_string(&cache_path)
        && let Ok(result) = serde_json::from_str::<Value>(&text)
    {
        if validate_with(validator.as_ref(), &result).is_ok() {
            return Ok(serde_json::json!({ "result": result, "cached": true, "model": model }));
        }
        // Refuse to replay it — but a preview must not touch the disk, so the eviction
        // waits until after the dry-run return.
        stale_cache = true;
    }
    if dry_run {
        return Ok(
            serde_json::json!({ "result": Value::Null, "cached": false, "dry-run": true, "model": model }),
        );
    }
    if stale_cache {
        let _ = std::fs::remove_file(&cache_path);
    }

    // MISS — call the pinned model (blocking ureq → off the async reactor), and accept the
    // reply only if it conforms to the declared schema. The failure this guards is
    // intermittent (observed ~1 sheet in 20 on one corpus), so a single retry clears the
    // common case; a second failure is reported with the offending path rather than handed
    // back as `ok: true`. Only a validated result is cached — never poison the key.
    const VISION_ATTEMPTS: usize = 2;
    let mut result = Value::Null;
    let mut last_err = String::new();
    for attempt in 1..=VISION_ATTEMPTS {
        let (bytes2, prompt2, schema2, model2) =
            (bytes.clone(), prompt.clone(), schema.clone(), model.clone());
        let outcome = tokio::task::spawn_blocking(move || {
            call_vision_model(&bytes2, &prompt2, &schema2, &model2)
        })
        .await
        .map_err(|e| AwareError::Internal(format!("vision.extract: blocking task failed: {e}")))?;

        let candidate = match outcome {
            Ok(v) => v,
            // An unparseable reply is a non-conforming reply — retry it like any other.
            // A provider/transport failure is not; propagate it rather than paying twice.
            Err(e) if is_nonconforming_reply(&e) && attempt < VISION_ATTEMPTS => {
                last_err = format!("attempt {attempt}/{VISION_ATTEMPTS}: {e}");
                continue;
            }
            Err(e) => return Err(e),
        };

        match validate_with(validator.as_ref(), &candidate) {
            Ok(()) => {
                result = candidate;
                last_err.clear();
                break;
            }
            Err(e) => last_err = format!("attempt {attempt}/{VISION_ATTEMPTS}: {e}"),
        }
    }
    if !last_err.is_empty() {
        return Err(AwareError::Validation(format!(
            "vision.extract: model output violates the declared schema — {last_err}"
        )));
    }

    if let Some(dir) = cache_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        &cache_path,
        serde_json::to_string(&result).unwrap_or_default(),
    );
    Ok(serde_json::json!({ "result": result, "cached": false, "model": model }))
}

/// Which model provider a `vision.extract` cache-miss calls. The credential file
/// `~/.aware/credentials/vision-model.json` is **optional**: AWARE runs inside an AI
/// terminal that already has an authenticated, subscription-billed CLI, so the common
/// case needs no API key at all (and avoids the ~10× metered-API marginal cost).
#[derive(Debug, PartialEq)]
enum VisionProvider {
    /// The local `claude` CLI in headless print mode (the zero-config default).
    ClaudeCli,
    /// The local `codex` CLI (`codex exec`), an explicit opt-in.
    CodexCli,
    /// The Anthropic Messages API — used when an `api_key` credential is configured.
    Anthropic { api_key: String, base_url: String },
}

/// Resolve the provider from the (optional) credential JSON. Pure + injectable so it
/// is unit-tested without touching the filesystem or PATH:
/// - `provider: claude|codex|anthropic` is honored explicitly.
/// - a bare `{"api_key":"…"}` (no `provider`) → Anthropic (back-compat).
/// - no file / no provider / no key → the local `claude` CLI if present, else `codex`.
fn resolve_vision_provider_from(
    cred: Option<&Value>,
    cred_path: &std::path::Path,
    cli_available: impl Fn(&str) -> bool,
) -> Result<VisionProvider, AwareError> {
    let provider = cred
        .and_then(|c| c.get("provider"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());
    let api_key = cred
        .and_then(|c| c.get("api_key"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let base_url = cred
        .and_then(|c| c.get("base_url"))
        .and_then(|v| v.as_str())
        .unwrap_or("https://api.anthropic.com")
        .to_string();

    match provider.as_deref() {
        Some("claude" | "claude-cli" | "claude-code") => return Ok(VisionProvider::ClaudeCli),
        Some("codex" | "codex-cli") => return Ok(VisionProvider::CodexCli),
        Some("anthropic" | "api" | "anthropic-api") => {
            return match api_key {
                Some(k) => Ok(VisionProvider::Anthropic {
                    api_key: k,
                    base_url,
                }),
                None => Err(AwareError::Network(format!(
                    "vision.extract: provider `anthropic` needs an `api_key` in {}",
                    cred_path.display()
                ))),
            };
        }
        Some(other) => {
            return Err(AwareError::Validation(format!(
                "vision.extract: unknown provider `{other}` in {} — use `claude`, `codex`, or `anthropic`",
                cred_path.display()
            )));
        }
        None => {}
    }
    // No explicit provider: an api_key means "use the API" (back-compat); else the
    // local CLI the operator is already authenticated for.
    if let Some(k) = api_key {
        return Ok(VisionProvider::Anthropic {
            api_key: k,
            base_url,
        });
    }
    if cli_available("claude") {
        Ok(VisionProvider::ClaudeCli)
    } else if cli_available("codex") {
        Ok(VisionProvider::CodexCli)
    } else {
        Err(AwareError::Network(
            "vision.extract: no model provider available — install the `claude` CLI (recommended: \
             it uses your existing Claude subscription, no API key) or the `codex` CLI, or provision \
             ~/.aware/credentials/vision-model.json with {\"api_key\":\"…\"}. vision.extract calls a \
             model at run time (RFC #223)."
                .into(),
        ))
    }
}

/// Load the (optional) credential JSON. An **absent** file → `Ok(None)` (the zero-config
/// default path). A **present but unparseable** file → `Err` — a corrupt key file should
/// fail loudly, not silently switch the user to a different provider/billing.
fn load_vision_credential(path: &std::path::Path) -> Result<Option<Value>, AwareError> {
    match std::fs::read_to_string(path) {
        Ok(t) => {
            let v = serde_json::from_str(&t).map_err(|e| {
                AwareError::Network(format!(
                    "vision.extract: bad credential JSON in {}: {e}",
                    path.display()
                ))
            })?;
            Ok(Some(v))
        }
        Err(_) => Ok(None),
    }
}

/// The credential slot `vision.extract`'s API key lives in, as the command
/// policy names it (`<AWARE_HOME>/credentials/vision-model.json`).
const VISION_CREDENTIAL_SLOT: &str = "vision-model";

fn resolve_vision_provider() -> Result<VisionProvider, AwareError> {
    let cred_path = vision_aware_home()
        .join("credentials")
        .join(format!("{VISION_CREDENTIAL_SLOT}.json"));
    let cred = load_vision_credential(&cred_path)?;
    resolve_vision_provider_from(cred.as_ref(), &cred_path, |n| find_on_path(n).is_some())
}

/// Image/PDF sniff → (Anthropic media type, temp-file extension).
fn vision_media(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(b"\x89PNG") {
        ("image/png", ".png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        ("image/jpeg", ".jpg")
    } else if bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        ("image/webp", ".webp")
    } else if bytes.starts_with(b"%PDF-") {
        ("application/pdf", ".pdf")
    } else {
        ("image/png", ".png")
    }
}

/// The schema-constrained extraction instruction shared by every provider.
fn vision_instruction(prompt: &str, schema: &Value) -> String {
    format!(
        "{prompt}\n\nReturn ONLY a JSON object conforming to this schema, with no prose or \
         markdown fences:\n{}",
        serde_json::to_string(schema).unwrap_or_default()
    )
}

/// Strip optional ``` fences and parse the model's reply as JSON.
///
/// Parsing only proves the reply is JSON. Conformance to the declared schema is a separate
/// check — see [`validate_against_schema`] — so this error deliberately says "parse", not
/// "schema-conforming", which is what it used to claim while checking no such thing.
fn parse_vision_json(text: &str) -> Result<Value, AwareError> {
    let cleaned = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str::<Value>(cleaned)
        .map_err(|e| AwareError::Validation(format!("vision.extract: reply is not JSON: {e}")))
}

/// Validate a value against a caller-declared JSON Schema, naming where it failed.
///
/// A schema that is only pasted into the prompt is a suggestion, not a fence: the model
/// intermittently returns structurally wrong JSON that parses cleanly, and the substrate
/// used to hand that to callers as `ok: true` (aware-aeco#333). A declared schema is a
/// contract, so it is enforced here.
///
/// A `null` schema means none was declared — nothing to enforce, always valid.
#[cfg(test)]
fn validate_against_schema(value: &Value, schema: &Value) -> Result<(), String> {
    validate_with(compile_schema(schema)?.as_ref(), value)
}

/// Compile a declared schema once. `None` means no schema was declared.
///
/// Compiled up-front, before any model call: an invalid schema can never be satisfied, and
/// discovering that only after the extractions would burn minutes of model time to report
/// what is really a configuration error.
fn compile_schema(schema: &Value) -> Result<Option<jsonschema::Validator>, String> {
    if schema.is_null() {
        return Ok(None);
    }
    jsonschema::validator_for(schema)
        .map(Some)
        .map_err(|e| format!("the declared schema is not valid JSON Schema: {e}"))
}

/// A reply that could not be parsed is as non-conforming as one that fails validation —
/// both mean the model did not produce the declared shape — so both are retried. Provider
/// and transport failures are NOT: retrying those only doubles the cost of a real outage.
/// The message is the one [`parse_vision_json`] emits; `parse_failure_is_retryable` pins
/// that coupling so it cannot drift silently.
fn is_nonconforming_reply(e: &AwareError) -> bool {
    matches!(e, AwareError::Validation(m) if m.contains("vision.extract: reply is not JSON"))
}

/// Validate against an already-compiled schema, naming where it failed.
fn validate_with(validator: Option<&jsonschema::Validator>, value: &Value) -> Result<(), String> {
    let Some(validator) = validator else {
        return Ok(());
    };
    let mut errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| {
            let at = e.instance_path().to_string();
            let at = if at.is_empty() { "/".to_string() } else { at };
            format!("{e} (at `{at}`)")
        })
        .collect();
    if errors.is_empty() {
        return Ok(());
    }
    // Enough to diagnose without dumping a whole malformed document into the error.
    let total = errors.len();
    errors.truncate(3);
    let mut msg = errors.join("; ");
    if total > 3 {
        msg.push_str(&format!(" (+{} more)", total - 3));
    }
    Err(msg)
}

/// A unique temp path (pid + atomic seq) so concurrent extractions never collide.
fn vision_temp_path(ext: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("aware-vision-{}-{seq}{ext}", std::process::id()))
}

const VISION_CLI_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(240);

/// Kill a child and (on Windows) its whole process tree — a `codex.cmd`/`.bat` shim
/// spawns the real CLI as a grandchild, and `claude` may spawn tool subprocesses, so
/// `Child::kill` alone can orphan them on timeout. Always reaps the immediate child.
fn kill_process_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Spawn a CLI provider, draining stdout/stderr on threads (so a chatty child can't
/// deadlock on a full pipe) and killing it past `timeout`. Optionally feeds `stdin_data`
/// to the child — used to pass the prompt to `codex` out-of-band, since a multi-line
/// prompt in argv can't be escaped for a Windows `.cmd`/`.bat` shim. Returns trimmed stdout.
fn run_cli_capture(
    program: &std::path::Path,
    args: &[String],
    stdin_data: Option<&[u8]>,
    timeout: std::time::Duration,
    label: &str,
) -> Result<String, AwareError> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| AwareError::Network(format!("vision.extract: spawn {label}: {e}")))?;

    // Both were configured `Stdio::piped()` above, so this holds — but a failed
    // `take()` means the child is already half-consumed, and reporting that is
    // more useful to a caller than unwinding out of a spawned process.
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        kill_process_tree(&mut child);
        return Err(AwareError::Network(format!(
            "vision.extract: {label}: child stdout/stderr were not piped"
        )));
    };
    let h_out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let h_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    // Feed stdin from its OWN thread (after the output drains are running): a child that
    // stops reading, or a payload past the OS pipe buffer, then can't block us past the
    // watchdog — the wait loop below still governs the deadline. On kill, the broken pipe
    // ends this thread.
    let h_in = match (stdin_data, child.stdin.take()) {
        (Some(data), Some(mut si)) => {
            let owned = data.to_vec();
            Some(std::thread::spawn(move || {
                use std::io::Write;
                let _ = si.write_all(&owned);
                // drop `si` → closes stdin (EOF).
            }))
        }
        _ => None,
    };

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    kill_process_tree(&mut child);
                    return Err(AwareError::Network(format!(
                        "vision.extract: {label} timed out after {}s",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                return Err(AwareError::Network(format!(
                    "vision.extract: {label} wait failed: {e}"
                )));
            }
        }
    };
    let stdout_s = h_out.join().unwrap_or_default();
    let stderr_s = h_err.join().unwrap_or_default();
    if let Some(h) = h_in {
        let _ = h.join();
    }
    if !status.success() {
        let tail: String = stderr_s
            .chars()
            .rev()
            .take(500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(AwareError::Network(format!(
            "vision.extract: {label} failed ({status}): {}",
            tail.trim()
        )));
    }
    Ok(stdout_s.trim().to_string())
}

/// Removes its temp path on drop, so a `?` early-return still cleans up.
struct ScratchFile(PathBuf);
impl ScratchFile {
    fn new(ext: &str) -> Self {
        ScratchFile(vision_temp_path(ext))
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `claude` CLI provider: write the artifact to a temp file, have Claude read it
/// (its Read tool handles images **and** PDFs) and return schema-bound JSON. Passes
/// the pinned `model` id through `--model`, so the cache key's model matches what ran.
fn call_claude_cli(
    bytes: &[u8],
    prompt: &str,
    schema: &Value,
    model: &str,
) -> Result<Value, AwareError> {
    let program = find_on_path("claude").ok_or_else(|| {
        AwareError::Network(
            "vision.extract: provider `claude` selected but the `claude` CLI is not on PATH".into(),
        )
    })?;
    let (_, ext) = vision_media(bytes);
    let img = ScratchFile::new(ext);
    std::fs::write(img.path(), bytes)
        .map_err(|e| AwareError::Internal(format!("vision.extract: temp write: {e}")))?;
    let instruction = format!(
        "Read the file at {} using the Read tool — it is the image/PDF to extract from. {}",
        img.path().display(),
        vision_instruction(prompt, schema)
    );
    let mut args = vec![
        "-p".into(),
        instruction,
        "--allowedTools".into(),
        "Read".into(),
        "--permission-mode".into(),
        "acceptEdits".into(),
        "--output-format".into(),
        "text".into(),
    ];
    if !model.is_empty() {
        args.push("--model".into());
        args.push(model.to_string());
    }
    let out = run_cli_capture(&program, &args, None, VISION_CLI_TIMEOUT, "claude")?;
    parse_vision_json(&out)
}

/// `codex` CLI provider: attach the image with `-i`, take the final message from `-o`,
/// and constrain it via the schema embedded in the (stdin) prompt. We deliberately do
/// NOT use codex's `--output-schema`: it demands a strict JSON Schema (every object with
/// `additionalProperties:false` + all keys `required`), which arbitrary vision schemas
/// won't have — so we treat the schema as a textual constraint, exactly like the claude
/// and Anthropic paths. NOTE: `codex` runs its own configured model, so the pinned
/// (Anthropic) `model` id is informational here.
fn call_codex_cli(
    bytes: &[u8],
    prompt: &str,
    schema: &Value,
    _model: &str,
) -> Result<Value, AwareError> {
    let program = find_on_path("codex").ok_or_else(|| {
        AwareError::Network(
            "vision.extract: provider `codex` selected but the `codex` CLI is not on PATH".into(),
        )
    })?;
    let (_, ext) = vision_media(bytes);
    let img = ScratchFile::new(ext);
    let out_file = ScratchFile::new(".txt");
    std::fs::write(img.path(), bytes)
        .map_err(|e| AwareError::Internal(format!("vision.extract: temp write: {e}")))?;
    let args = vec![
        "exec".into(),
        "-i".into(),
        img.path().display().to_string(),
        "-o".into(),
        out_file.path().display().to_string(),
        "--skip-git-repo-check".into(),
        "--color".into(),
        "never".into(),
        // `-` is codex's explicit "read the prompt from stdin" form (vs relying on the
        // no-arg default). The prompt rides stdin, not argv, because codex resolves to a
        // `.cmd`/`.ps1` shim on Windows and a multi-line prompt in argv fails the `.cmd`
        // arg-escaping check.
        "-".into(),
    ];
    let instruction = vision_instruction(prompt, schema);
    run_cli_capture(
        &program,
        &args,
        Some(instruction.as_bytes()),
        VISION_CLI_TIMEOUT,
        "codex",
    )?;
    let result = std::fs::read_to_string(out_file.path()).map_err(|e| {
        AwareError::Network(format!("vision.extract: codex produced no output: {e}"))
    })?;
    parse_vision_json(&result)
}

/// Call the pinned multimodal model once (a cache miss). Dispatches to the resolved
/// provider — the local `claude`/`codex` CLI by default (no API key needed), or the
/// Anthropic Messages API when an `api_key` credential is configured. See
/// `resolve_vision_provider` + docs/superpowers/specs/2026-06-14-vision-extract-cli-provider.md.
fn call_vision_model(
    bytes: &[u8],
    prompt: &str,
    schema: &Value,
    model: &str,
) -> Result<Value, AwareError> {
    match resolve_vision_provider()? {
        VisionProvider::ClaudeCli => call_claude_cli(bytes, prompt, schema, model),
        VisionProvider::CodexCli => call_codex_cli(bytes, prompt, schema, model),
        VisionProvider::Anthropic { api_key, base_url } => {
            // The one builtin that sends an AWARE-held credential: its slot is
            // the `vision-model` credential file, governed like any other.
            crate::command_policy::decide(
                &vision_aware_home(),
                "vision",
                "extract",
                VISION_CREDENTIAL_SLOT,
                crate::command_policy::Identity::Unverified,
            )
            .unverified()
            .map_err(|denial| denial.to_error("vision", "extract"))?;
            call_anthropic_api(bytes, prompt, schema, model, &api_key, &base_url)
        }
    }
}

/// Pull a human-readable detail out of a model-API error response body.
///
/// Prefers the conventional `error.message` field (Anthropic/OpenAI shape); returns
/// `None` when the body is not JSON or carries no message, so the caller falls back to
/// the bare status code. The detail is truncated to keep surfaced errors readable.
fn vision_error_detail(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let message = value
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())?
        .trim();
    if message.is_empty() {
        return None;
    }
    Some(truncate_error_detail(message))
}

/// Cap an error detail at a readable length on a char boundary, appending an ellipsis
/// when truncated (API messages can be long; a one-liner is enough to diagnose).
fn truncate_error_detail(detail: &str) -> String {
    const MAX_CHARS: usize = 300;
    crate::text::ellipsize(detail, MAX_CHARS).into_owned()
}

/// The original Anthropic Messages API path (now one provider among several): send the
/// bytes + schema-constrained prompt to `{base}/v1/messages` and parse the JSON back.
fn call_anthropic_api(
    bytes: &[u8],
    prompt: &str,
    schema: &Value,
    model: &str,
    api_key: &str,
    base: &str,
) -> Result<Value, AwareError> {
    use base64::Engine as _;
    let (media, _) = vision_media(bytes);
    let block_type = if media == "application/pdf" {
        "document"
    } else {
        "image"
    };
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let instruction = vision_instruction(prompt, schema);
    let req = serde_json::json!({
        "model": model,
        "max_tokens": 4096,
        "messages": [{
            "role": "user",
            "content": [
                { "type": block_type, "source": { "type": "base64", "media_type": media, "data": data } },
                { "type": "text", "text": instruction }
            ]
        }]
    });
    let body_str = serde_json::to_string(&req)
        .map_err(|e| AwareError::Internal(format!("vision.extract: request encode: {e}")))?;
    let resp = match ureq::post(&format!("{base}/v1/messages"))
        .set("x-api-key", api_key)
        .set("anthropic-version", "2023-06-01")
        .set("content-type", "application/json")
        .send_string(&body_str)
    {
        Ok(r) => r,
        // A 4xx/5xx is a completed exchange whose body carries the actionable
        // detail (e.g. `error.message`: bad model id, rate limit, auth, billing).
        // Surface it instead of flattening every failure to a bare status code.
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().ok();
            let detail = detail.as_deref().and_then(vision_error_detail);
            return Err(AwareError::Network(match detail {
                Some(d) => format!("vision.extract: model returned HTTP {code} — {d}"),
                None => format!("vision.extract: model returned HTTP {code}"),
            }));
        }
        Err(e) => {
            return Err(AwareError::Network(format!(
                "vision.extract: model request failed: {e}"
            )));
        }
    };
    let text_body = resp.into_string().map_err(|e| {
        AwareError::Network(format!("vision.extract: unreadable model response: {e}"))
    })?;
    let parsed: Value = serde_json::from_str(&text_body).map_err(|e| {
        AwareError::Network(format!("vision.extract: non-JSON model response: {e}"))
    })?;
    let text = parsed
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|a| {
            a.iter()
                .find_map(|m| m.get("text").and_then(|t| t.as_str()))
        })
        .unwrap_or_default();
    parse_vision_json(text)
}

#[cfg(test)]
mod sibling_binary_tests {
    use super::*;

    /// A transport bundled next to `aware` resolves to an absolute path even when its
    /// directory is not on PATH — the npm layout, where the shim runs the real binary
    /// out of `binaries/` and only the shim dir is on PATH.
    #[test]
    fn finds_a_bundled_transport_beside_aware() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) {
            "aware-steel-detailer-us.exe"
        } else {
            "aware-steel-detailer-us"
        };
        std::fs::write(dir.path().join(name), b"").unwrap();

        // The manifest declares the bare stem; Windows still resolves to the .exe.
        let got = sibling_binary(dir.path(), "aware-steel-detailer-us").expect("resolved");
        assert_eq!(got, dir.path().join(name));
    }

    #[test]
    fn absent_binary_falls_through_to_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(sibling_binary(dir.path(), "aware-steel-detailer-us").is_none());
    }

    /// `aware` often lives in a shared bin dir. An unrelated transport that merely
    /// happens to have a same-named neighbour there must keep normal PATH resolution
    /// rather than being shadowed by the sibling.
    #[test]
    fn unbundled_transports_keep_path_semantics() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["mytool", "mytool.exe", "aware-tekla", "aware-tekla.exe"] {
            std::fs::write(dir.path().join(name), b"").unwrap();
        }
        assert!(sibling_binary(dir.path(), "mytool").is_none());
        // a real host bridge resolves via ~/.aware/bridges, not as a sibling
        assert!(sibling_binary(dir.path(), "aware-tekla").is_none());
    }

    /// A declared path must keep its meaning rather than being reinterpreted as a
    /// sibling name.
    #[test]
    fn paths_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool"), b"").unwrap();
        assert!(sibling_binary(dir.path(), "./tool").is_none());
        assert!(sibling_binary(dir.path(), "sub/tool").is_none());
    }
}

#[cfg(test)]
mod vision_provider_tests {
    use super::*;
    use serde_json::json;

    fn p() -> std::path::PathBuf {
        std::path::PathBuf::from("/x/credentials/vision-model.json")
    }

    #[test]
    fn no_credential_defaults_to_claude_cli() {
        let got = resolve_vision_provider_from(None, &p(), |n| n == "claude").unwrap();
        assert_eq!(got, VisionProvider::ClaudeCli);
    }

    #[test]
    fn no_credential_falls_back_to_codex_then_errors() {
        let codex = resolve_vision_provider_from(None, &p(), |n| n == "codex").unwrap();
        assert_eq!(codex, VisionProvider::CodexCli);
        // Neither CLI present and no api_key → a clear, actionable error (not a panic).
        assert!(resolve_vision_provider_from(None, &p(), |_| false).is_err());
    }

    #[test]
    fn bare_api_key_uses_anthropic_for_backcompat() {
        let c = json!({ "api_key": "sk-test" });
        // Even with no CLI on PATH, an explicit key keeps the original API behavior.
        let got = resolve_vision_provider_from(Some(&c), &p(), |_| false).unwrap();
        assert_eq!(
            got,
            VisionProvider::Anthropic {
                api_key: "sk-test".into(),
                base_url: "https://api.anthropic.com".into(),
            }
        );
    }

    #[test]
    fn explicit_claude_wins_over_a_present_api_key() {
        // provider:claude must NOT use the API even if a key is sitting in the file.
        let c = json!({ "provider": "claude", "api_key": "sk-test" });
        let got = resolve_vision_provider_from(Some(&c), &p(), |_| false).unwrap();
        assert_eq!(got, VisionProvider::ClaudeCli);
    }

    #[test]
    fn provider_name_is_case_and_alias_insensitive() {
        for name in ["codex", "CODEX", "codex-cli", " Codex "] {
            let c = json!({ "provider": name });
            assert_eq!(
                resolve_vision_provider_from(Some(&c), &p(), |_| false).unwrap(),
                VisionProvider::CodexCli,
                "provider {name:?}"
            );
        }
        for name in ["claude", "claude-cli", "claude-code"] {
            let c = json!({ "provider": name });
            assert_eq!(
                resolve_vision_provider_from(Some(&c), &p(), |_| false).unwrap(),
                VisionProvider::ClaudeCli,
                "provider {name:?}"
            );
        }
    }

    #[test]
    fn explicit_anthropic_requires_a_key_and_honors_base_url() {
        assert!(
            resolve_vision_provider_from(Some(&json!({ "provider": "anthropic" })), &p(), |_| true)
                .is_err()
        );
        let c =
            json!({ "provider": "anthropic", "api_key": "k", "base_url": "https://proxy.local" });
        assert_eq!(
            resolve_vision_provider_from(Some(&c), &p(), |_| false).unwrap(),
            VisionProvider::Anthropic {
                api_key: "k".into(),
                base_url: "https://proxy.local".into()
            }
        );
    }

    #[test]
    fn unknown_provider_is_a_clear_error() {
        let c = json!({ "provider": "gpt-4o" });
        assert!(resolve_vision_provider_from(Some(&c), &p(), |_| true).is_err());
    }

    #[test]
    fn vision_media_sniffs_image_and_pdf() {
        assert_eq!(vision_media(b"\x89PNG\r\n").0, "image/png");
        assert_eq!(vision_media(&[0xff, 0xd8, 0xff, 0xe0]).0, "image/jpeg");
        assert_eq!(vision_media(b"%PDF-1.7").0, "application/pdf");
        assert_eq!(vision_media(b"%PDF-1.7").1, ".pdf");
    }

    #[test]
    fn load_credential_absent_is_none_corrupt_is_error() {
        let tmp = tempfile::tempdir().unwrap();
        // Absent file → Ok(None): the zero-config default (use the local CLI).
        let missing = tmp.path().join("vision-model.json");
        assert_eq!(load_vision_credential(&missing).unwrap(), None);
        // Valid JSON → Ok(Some).
        let good = tmp.path().join("good.json");
        std::fs::write(&good, r#"{"provider":"claude"}"#).unwrap();
        assert!(load_vision_credential(&good).unwrap().is_some());
        // Present-but-corrupt → Err (a broken key file must not silently switch provider).
        let bad = tmp.path().join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        assert!(load_vision_credential(&bad).is_err());
    }

    #[test]
    fn vision_error_detail_extracts_api_message() {
        // The real Anthropic billing error from issue #229.
        let body = r#"{"type":"error","error":{"type":"invalid_request_error",
            "message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#;
        let got = vision_error_detail(body).expect("message extracted");
        assert!(got.contains("credit balance is too low"), "got: {got}");
    }

    #[test]
    fn vision_error_detail_none_without_a_message() {
        // Non-JSON body → no detail (fall back to the bare status code).
        assert!(vision_error_detail("upstream proxy error, not json").is_none());
        // JSON with no error.message → no detail.
        assert!(vision_error_detail(r#"{"error":{"type":"overloaded_error"}}"#).is_none());
        // Empty/whitespace message → treated as absent.
        assert!(vision_error_detail(r#"{"error":{"message":"   "}}"#).is_none());
    }

    #[test]
    fn vision_error_detail_truncates_long_messages() {
        let long = "x".repeat(1000);
        let body = json!({ "error": { "message": long } }).to_string();
        let got = vision_error_detail(&body).expect("message extracted");
        // 300 chars + the ellipsis marker, no more.
        assert_eq!(got.chars().count(), 301);
        assert!(got.ends_with('…'));
    }

    #[test]
    fn vision_error_detail_truncates_on_a_char_boundary() {
        // Multi-byte chars must be cut on a codepoint boundary, never mid-byte
        // (a byte-slice would panic). `€` is 3 bytes in UTF-8.
        let long = "€".repeat(400);
        let body = json!({ "error": { "message": long } }).to_string();
        let got = vision_error_detail(&body).expect("message extracted");
        assert_eq!(got.chars().count(), 301);
        assert!(got.ends_with('…'));
        // Exactly 300 intact `€` survive — no split codepoint.
        assert_eq!(got.chars().filter(|&c| c == '€').count(), 300);
    }
}

/// The invoker the orchestrator uses in production. Routes each call to the
/// right transport invoker by inspecting the agent's manifest: a `cli`
/// transport spawns a subprocess; a `rest` transport makes an HTTP call; an
/// `app` transport (a synthesized agent backed by an `exposes-as-agent` app)
/// runs that app's node chain. This lets one app graph mix host-backed (cli),
/// web-API (rest), and app-backed agents.
pub struct DispatchInvoker {
    /// Every manifest and agent root this invoker reads (#626): the run's
    /// resolved catalogue on a real run, the working copies under `--simulate`.
    pub catalogue: AgentCatalogue,
    pub artifact_dir: Option<PathBuf>,
    /// Set on the top-level invoker to enable app-backed-agent dispatch. `None`
    /// on a nested invoker — that disables app dispatch, enforcing the v0 rule
    /// that an exposed app cannot itself compose another exposes-as-agent app
    /// (app-spec § exposes-as-agent constraints).
    pub app_ctx: Option<AppTransportCtx>,
    /// `true` when this is a `--dry-run` / `--simulate` run. Carried independently
    /// of `app_ctx` (which is `None` on nested invokers) so built-ins suppress
    /// side effects (e.g. the html-report file write) even inside a nested
    /// exposes-as-agent app run.
    pub preview: bool,
    reader_cancellation: ReaderCancellation,
    private_header: Option<crate::private_rest_header::PrivateRestHeader>,
    report_in_process_only: bool,
    /// The run's recorded start, for `script/run`'s `run` global (#777). Carried into nested
    /// invokers, so a script inside an exposed app sees the start of the run that called it.
    run_start: Option<crate::render::script::RunStart>,
}

/// Filesystem + run context a `DispatchInvoker` needs to dispatch an app-backed
/// agent (run an `exposes-as-agent` app as `agent: <app>`). `dry_run`/`simulate`
/// are inherited from the calling run so a nested app honors the same safety
/// posture.
#[derive(Clone)]
pub struct AppTransportCtx {
    pub logs_dir: PathBuf,
    pub credentials_dir: PathBuf,
    pub dry_run: bool,
    pub simulate: bool,
}

impl DispatchInvoker {
    /// Mirror exposed-input coercions into the record-safe channel only when a
    /// value was unchanged by redaction. Credential-derived leaves differ from
    /// the original and stay blinded; ordinary values acquire the exact type the
    /// nested execution receives. When coercion changes a credential-derived
    /// scalar into an array or object, rebuild the blinded value with the live
    /// shape so every nested iteration still has a record-safe counterpart.
    fn align_record_args_after_coercion(original: &Value, live: &Value, record: &mut Value) {
        let (Some(original), Some(live), Some(record)) = (
            original.as_object(),
            live.as_object(),
            record.as_object_mut(),
        ) else {
            return;
        };
        for (key, live_value) in live {
            if let (Some(original_value), Some(record_value)) =
                (original.get(key), record.get_mut(key))
            {
                if record_value == original_value {
                    *record_value = live_value.clone();
                } else if std::mem::discriminant(record_value) != std::mem::discriminant(live_value)
                {
                    // Templating can leave a partially redacted structured value
                    // as JSON text. Parse that safe text before falling back to
                    // blinding the live shape, so ordinary sibling fields survive.
                    let parsed_safe = record_value.as_str().and_then(|text| {
                        serde_json::from_str::<Value>(text).ok().filter(|parsed| {
                            std::mem::discriminant(parsed) == std::mem::discriminant(live_value)
                        })
                    });
                    *record_value = parsed_safe.unwrap_or_else(|| {
                        crate::runtime::template::blinded(
                            live_value,
                            &std::collections::BTreeSet::new(),
                        )
                    });
                }
            }
        }
    }

    /// Construct the top-level dispatch invoker, wiring app-backed-agent support
    /// from the given paths + run posture.
    pub fn new(
        paths: &crate::paths::Paths,
        catalogue: AgentCatalogue,
        dry_run: bool,
        simulate: bool,
        artifact_dir: Option<PathBuf>,
        reader_cleanup_fence: Option<PathBuf>,
    ) -> Self {
        Self {
            catalogue,
            artifact_dir,
            app_ctx: Some(AppTransportCtx {
                logs_dir: paths.logs_dir(),
                credentials_dir: paths.credentials_dir(),
                dry_run,
                simulate,
            }),
            preview: dry_run || simulate,
            reader_cancellation: ReaderCancellation::with_cleanup_fence(reader_cleanup_fence),
            private_header: None,
            report_in_process_only: false,
            run_start: None,
        }
    }

    /// Record the run's start for `script/run` (#777).
    pub(crate) fn with_run_start(mut self, run_start: crate::render::script::RunStart) -> Self {
        self.run_start = Some(run_start);
        self
    }

    pub fn with_private_header(
        mut self,
        header: Option<crate::private_rest_header::PrivateRestHeader>,
    ) -> Self {
        self.private_header = header;
        self
    }

    pub fn with_report_in_process_only(mut self, value: bool) -> Self {
        self.report_in_process_only = value;
        self
    }

    pub(crate) fn reader_cancellation(&self) -> ReaderCancellation {
        self.reader_cancellation.clone()
    }

    /// The `blender` built-in reads its `bpy` scripts from the agent's root -
    /// on a resolved run, the approved store package (#626).
    ///
    /// `Ok(None)` only under the working-copy catalogue (`--simulate`), where the
    /// built-in reads the installed copy exactly as before; on a resolved run a
    /// failed lookup is an error, never a quiet fallback to `agents/blender`.
    fn builtin_blender_root(&self, agent: &str) -> Result<Option<PathBuf>, AwareError> {
        if agent != "blender" {
            return Ok(None);
        }
        self.catalogue.resolved_root(agent)
    }

    fn transport_kind(&self, agent: &str) -> Result<TransportKind, AwareError> {
        // The funnel every dispatch passes through — `invoke_single` and
        // `invoke_stream` both start here, and `CliInvoker`/`RestInvoker` are
        // only ever constructed after it returns. The node's `agent:` id reaches
        // us from the app FILE and nothing validates it as a path. On a resolved
        // run (#626) only ids the preflight resolver fenced and approved are in
        // the catalogue; under `--simulate` the working-copy lookup goes through
        // the `load_agent_by_id` fence (#349, #365).
        let m = self.catalogue.manifest(agent)?;
        if let Some((code, reason)) =
            crate::validate::runtime_requirement_error(&m, crate::validate::CURRENT_CLI_VERSION)
        {
            return Err(AwareError::Validation(format!("[{code}] {reason}")));
        }
        let kind = effective_transport(&m, agent)?;
        if self.report_in_process_only && matches!(kind, TransportKind::Cli | TransportKind::App) {
            return Err(AwareError::Validation(
                "reserved report writer changed to an external transport; refusing dispatch".into(),
            ));
        }
        Ok(kind)
    }

    fn report_transport_kind(
        &self,
        agent: &str,
        command: &str,
    ) -> Result<TransportKind, AwareError> {
        let kind = self.transport_kind(agent)?;
        if self.report_in_process_only
            && kind == TransportKind::Builtin
            && !crate::runtime::artifact_retention::in_process_builtin(agent, command)
        {
            return Err(AwareError::Validation(
                "reserved report writer changed to an unapproved built-in command; refusing dispatch".into(),
            ));
        }
        Ok(kind)
    }

    /// Resolve the backing app + validate the caller's routed inputs for an
    /// app-backed agent. Shared by the one-shot and streaming dispatch paths.
    ///
    /// The backing app is NOT read here (#626): `aware app run` approved it and
    /// resolved its agents once, at preflight (`agent_resolution::resolve_agents`),
    /// and this takes that entry - the same approved source text and the same
    /// resolved catalogue - so the provenance and model-reader fencing decided
    /// at preflight are what dispatch runs under. Returns the app and the
    /// catalogue its nested invoker and orchestrator must be built from.
    fn resolve_exposed(
        &self,
        app_ctx: &AppTransportCtx,
        agent: &str,
        command: &str,
        args: &mut Value,
    ) -> Result<(App, AgentCatalogue), AwareError> {
        let Some(nested) = self.catalogue.nested(agent) else {
            // Only a resolved run reaches app dispatch (`--simulate` stubs the
            // node before the transport), so a missing entry is a wiring fault,
            // never a reason to fall back to reading `apps/` and `agents/`.
            return Err(AwareError::Internal(format!(
                "app-backed agent {agent} was not resolved at preflight; refusing to dispatch it"
            )));
        };
        let backed_by = nested.backed_by.clone();
        let app = nested.app_owned()?;
        if !app.exposes_as_agent {
            return Err(AwareError::Validation(format!(
                "app {backed_by} is not declared exposes-as-agent"
            )));
        }
        let exposed = app.exposed_command(command).ok_or_else(|| {
            AwareError::Validation(format!(
                "app {backed_by} does not expose a command named {command:?}"
            ))
        })?;
        // #349: the backing app has its own `requires:` pins, and nothing else
        // checks them. `aware app run` pre-flights the app the operator named;
        // a nested exposed app is reached only here, so upgrading one of ITS
        // agents to an incompatible version would otherwise still dispatch.
        // Judged against the backing app's OWN resolved catalogue (#626) - the
        // bytes its lock approved - never the live `agents/`. Skipped under
        // `--simulate` for the same reason the pre-flight skips it.
        if !app_ctx.simulate {
            let agents = nested.catalogue.agents();
            // Missing agent first: without it, a nested node whose agent isn't
            // installed died at the transport with a bare `os error 3`.
            let missing =
                crate::validate::missing_agents(&app, agents, crate::validate::Severity::Error);
            let pins =
                crate::validate::unsatisfied_pins(&app, agents, crate::validate::Severity::Error);
            if let Some(err) = missing.first().or_else(|| pins.first()) {
                return Err(AwareError::Validation(format!(
                    "app-backed agent {agent}: [{}] {}",
                    err.code, err.message
                )));
            }
            // aware#694: a reasoning step in the backing app is judged against the backing
            // app's OWN catalogue and source (fence, acknowledgement, instructions, no
            // assert, not exposed) before it can dispatch - the parent's preflight never
            // looked at this app. Only the reasoning rules, so nothing else about nested
            // resolution changes.
            let reasoning = crate::validate::reasoning_issues(&app, agents);
            if let Some(err) = reasoning.first() {
                return Err(AwareError::Validation(format!(
                    "app-backed agent {agent}: [{}] {}",
                    err.code, err.message
                )));
            }
        }
        // Coerce + type-check the caller's routed inputs against the declared
        // contract (templating stringifies them; this restores declared types).
        crate::manifest::expose::validate_exposed_inputs(command, exposed, args)?;
        let catalogue = AgentCatalogue::resolved(
            self.catalogue.agents_dir().to_path_buf(),
            nested.catalogue.clone(),
        );
        Ok((app, catalogue))
    }

    /// Build a leaf invoker for a nested app run - `app_ctx: None` forbids the
    /// nested app from composing yet another exposes-as-agent app (v0 rule).
    /// `catalogue` is the BACKING app's resolved catalogue, never the parent's.
    fn nested_leaf(&self, catalogue: AgentCatalogue) -> Arc<dyn AgentInvoker> {
        Arc::new(DispatchInvoker {
            catalogue,
            artifact_dir: self.artifact_dir.clone(),
            app_ctx: None,
            // Carry the preview posture into the nested run so its built-ins still
            // suppress side effects under --dry-run / --simulate (#201 Codex).
            preview: self.preview,
            reader_cancellation: self.reader_cancellation.clone(),
            private_header: None,
            report_in_process_only: self.report_in_process_only,
            run_start: self.run_start.clone(),
        })
    }

    async fn dispatch_app_single(
        &self,
        app_ctx: &AppTransportCtx,
        agent: &str,
        command: &str,
        mut args: Value,
        mut record_args: Value,
    ) -> Result<Value, AwareError> {
        let original_args = args.clone();
        let (app, catalogue) = self.resolve_exposed(app_ctx, agent, command, &mut args)?;
        Self::align_record_args_after_coercion(&original_args, &args, &mut record_args);
        record_args = crate::runtime::orchestrator::trace_safe_app_inputs(&app, record_args);
        let backed_by = app.app.clone();
        let run_id = crate::runtime::provenance::run_id_now();
        let log_path = crate::runtime::provenance::log_path_for(
            &app_ctx.logs_dir,
            &backed_by,
            "nested",
            &run_id,
        );
        let provenance = crate::runtime::provenance::ProvenanceWriter::open(&log_path).await?;
        crate::runtime::orchestrator::run_exposed_app_one_shot(
            app,
            args,
            record_args,
            catalogue.clone(),
            self.nested_leaf(catalogue),
            provenance,
            run_id,
            "nested".to_string(),
            Some(app_ctx.credentials_dir.as_path()),
            app_ctx.dry_run,
            app_ctx.simulate,
        )
        .await
    }

    async fn dispatch_app_stream(
        &self,
        app_ctx: &AppTransportCtx,
        agent: &str,
        command: &str,
        mut args: Value,
        mut record_args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        let original_args = args.clone();
        let (app, catalogue) = self.resolve_exposed(app_ctx, agent, command, &mut args)?;
        Self::align_record_args_after_coercion(&original_args, &args, &mut record_args);
        record_args = crate::runtime::orchestrator::trace_safe_app_inputs(&app, record_args);
        let backed_by = app.app.clone();
        let run_id = crate::runtime::provenance::run_id_now();
        let log_path = crate::runtime::provenance::log_path_for(
            &app_ctx.logs_dir,
            &backed_by,
            "nested",
            &run_id,
        );
        let provenance = crate::runtime::provenance::ProvenanceWriter::open(&log_path).await?;

        let (event_tx, event_rx) = mpsc::channel::<Result<Value, AwareError>>(64);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (nested_stop_tx, nested_stop_rx) = crate::runtime::lifecycle::stop_channel();

        // Bridge the handle's stop (fired explicitly or on drop) to the nested
        // orchestrator's stop watch, so a parent `aware app stop` / Ctrl+C tears
        // the nested run down too.
        tokio::spawn(async move {
            let _ = stop_rx.await;
            let _ = nested_stop_tx.send(true);
        });

        let leaf = self.nested_leaf(catalogue.clone());
        let creds = app_ctx.credentials_dir.clone();
        let dry_run = app_ctx.dry_run;
        let simulate = app_ctx.simulate;
        tokio::spawn(async move {
            let res = crate::runtime::orchestrator::run_exposed_app_stream(
                app,
                args,
                record_args,
                catalogue,
                leaf,
                provenance,
                run_id,
                "nested".to_string(),
                Some(creds.as_path()),
                dry_run,
                simulate,
                event_tx.clone(),
                nested_stop_rx,
            )
            .await;
            if let Err(e) = res {
                let _ = event_tx.send(Err(e)).await;
            }
            // event_tx dropped here → the caller's stream closes.
        });

        Ok(StreamingHandle {
            rx: event_rx,
            stop: stop_tx,
        })
    }

    /// Error returned when an app-backed agent is reached on a nested invoker
    /// (the v0 no-recursion rule). Shared by both invoke paths.
    fn nested_recursion_error(agent: &str) -> AwareError {
        AwareError::Validation(format!(
            "agent {agent} is an exposes-as-agent app, but an exposed app cannot itself \
             compose another exposes-as-agent app (v0 constraint, app-spec § exposes-as-agent)"
        ))
    }
}

/// The EFFECTIVE transport of an agent manifest. `pub(crate)` so callers
/// outside the orchestrator (e.g. `aware agent invoke`'s builtin-only guard)
/// resolve it through [`effective_transport`] — the same priority order
/// dispatch uses — instead of probing `transport.*` fields ad hoc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportKind {
    Cli,
    Rest,
    App,
    Builtin,
}

impl TransportKind {
    /// Lowercase manifest-key name (`cli` / `rest` / `app` / `builtin`) for
    /// error messages and for the catalogue's `transport:` field.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TransportKind::Cli => "cli",
            TransportKind::Rest => "rest",
            TransportKind::App => "app",
            TransportKind::Builtin => "builtin",
        }
    }
}

/// Resolve which transport a `transport:` block ACTUALLY dispatches on, or `None`
/// when it declares nothing the runtime can run.
///
/// **This is the one source of truth for the priority order — `cli > rest > app >
/// builtin`.** A mixed-transport manifest (e.g. builtin + cli) runs as its
/// highest-priority transport, so every site that asks "is this agent builtin?" or
/// "which transport is this?" must resolve through here rather than probing
/// `transport.builtin.is_some()` — otherwise it and dispatch disagree (#215 review).
/// Three sites re-derived the order by hand and one of them (`agent catalog`) ranked
/// `app` above `rest`, so it published `app` for an agent `aware app run` dispatches
/// on `rest` (#366). Take a `&Transport` rather than a `&Agent` so a caller holding
/// only the block — the catalogue projection does — can ask without inventing an id.
///
/// `mcp` is deliberately absent: [`TransportKind`] has no `Mcp` variant because the
/// runtime cannot dispatch one, and pretending otherwise here would move the failure
/// from "declared valid, then unrunnable" to "claims to run, then panics on a missing
/// arm". `validate_agent`'s `E_AGENT_MCP_ONLY` refuses the manifest instead, and the
/// day MCP dispatch lands, the variant and this arm are added together.
pub(crate) fn dispatch_transport(t: &crate::manifest::agent::Transport) -> Option<TransportKind> {
    if t.cli.is_some() {
        Some(TransportKind::Cli)
    } else if t.rest.is_some() {
        Some(TransportKind::Rest)
    } else if t.app.is_some() {
        Some(TransportKind::App)
    } else if t.builtin.is_some() {
        Some(TransportKind::Builtin)
    } else {
        None
    }
}

/// [`dispatch_transport`] for a whole manifest, naming the agent in the error.
pub(crate) fn effective_transport(
    m: &crate::manifest::Agent,
    agent: &str,
) -> Result<TransportKind, AwareError> {
    dispatch_transport(&m.transport).ok_or_else(|| {
        AwareError::Validation(format!(
            "agent {agent} has no executable transport (need `cli`, `rest`, `app`, or `builtin`)"
        ))
    })
}

#[async_trait]
impl AgentInvoker for DispatchInvoker {
    async fn invoke_single(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, AwareError> {
        self.invoke_single_record_safe(agent, command, args.clone(), args)
            .await
    }

    async fn invoke_single_record_safe(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
    ) -> Result<Value, AwareError> {
        let catalogue = self.catalogue.clone();
        match self.report_transport_kind(agent, command)? {
            TransportKind::Cli => {
                CliInvoker {
                    catalogue,
                    artifact_dir: self.artifact_dir.clone(),
                    reader_cancellation: self.reader_cancellation.clone(),
                }
                .invoke_single(agent, command, args)
                .await
            }
            TransportKind::Rest => {
                Box::pin(RestInvoker { catalogue }.invoke_with_artifacts(
                    None,
                    None,
                    agent,
                    command,
                    args,
                    self.artifact_dir.as_deref(),
                ))
                .await
            }
            TransportKind::App => match &self.app_ctx {
                Some(app_ctx) => {
                    Box::pin(self.dispatch_app_single(app_ctx, agent, command, args, record_args))
                        .await
                }
                None => Err(Self::nested_recursion_error(agent)),
            },
            TransportKind::Builtin => {
                if agent == "html-report-stream" && command == "render-stream" {
                    return crate::render::html_report_stream::render_stream(
                        &args,
                        self.artifact_dir.as_deref(),
                        self.preview,
                    );
                }
                BuiltinInvoker {
                    dry_run: self.preview,
                    blender_root: self.builtin_blender_root(agent)?,
                    inherit_progress_env: false,
                    run_start: self.run_start.clone(),
                    artifact_dir: self.artifact_dir.clone(),
                }
                .invoke_single(agent, command, args)
                .await
            }
        }
    }

    /// Only the CLI transport can publish progress (#405) — it is the one that spawns a process
    /// with a filesystem it shares with us. Everything else falls through to the plain call, which
    /// simply produces no `node-progress` events.
    async fn invoke_single_progress(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        self.invoke_single_progress_record_safe("", agent, command, args.clone(), args, progress)
            .await
    }

    async fn invoke_single_progress_record_safe(
        &self,
        node_id: &str,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
        progress: Option<mpsc::Sender<Value>>,
    ) -> Result<Value, AwareError> {
        match self.report_transport_kind(agent, command)? {
            TransportKind::Cli => {
                CliInvoker {
                    catalogue: self.catalogue.clone(),
                    artifact_dir: self.artifact_dir.clone(),
                    reader_cancellation: self.reader_cancellation.clone(),
                }
                .invoke_single_progress(agent, command, args, progress)
                .await
            }
            TransportKind::Rest => {
                RestInvoker {
                    catalogue: self.catalogue.clone(),
                }
                .invoke_with_artifacts(
                    Some(node_id),
                    self.private_header.as_ref(),
                    agent,
                    command,
                    args,
                    self.artifact_dir.as_deref(),
                )
                .await
            }
            // The one builtin that spawns a producer (#692): headless Blender gets the same
            // run-owned channel a CLI bridge gets, relayed from inside its own wait loop.
            TransportKind::Builtin if agent == "blender" => {
                let progress = match (&self.artifact_dir, progress) {
                    (Some(dir), Some(tx)) => crate::render::blender::BlenderProgress::Relay {
                        path: crate::runtime::progress::channel_path(dir),
                        tx,
                    },
                    _ => crate::render::blender::BlenderProgress::Off,
                };
                crate::render::blender::run_blender_command(
                    command,
                    &args,
                    self.preview,
                    self.builtin_blender_root(agent)?.as_deref(),
                    progress,
                )
                .await
            }
            _ => {
                self.invoke_single_record_safe(agent, command, args, record_args)
                    .await
            }
        }
    }

    async fn invoke_stream(
        &self,
        agent: &str,
        command: &str,
        args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        self.invoke_stream_record_safe(agent, command, args.clone(), args)
            .await
    }

    async fn invoke_stream_record_safe(
        &self,
        agent: &str,
        command: &str,
        args: Value,
        record_args: Value,
    ) -> Result<StreamingHandle, AwareError> {
        let catalogue = self.catalogue.clone();
        match self.report_transport_kind(agent, command)? {
            TransportKind::Cli => {
                CliInvoker {
                    catalogue,
                    artifact_dir: self.artifact_dir.clone(),
                    reader_cancellation: self.reader_cancellation.clone(),
                }
                .invoke_stream(agent, command, args)
                .await
            }
            TransportKind::Rest => {
                RestInvoker { catalogue }
                    .invoke_stream(agent, command, args)
                    .await
            }
            TransportKind::App => match &self.app_ctx {
                Some(app_ctx) => {
                    self.dispatch_app_stream(app_ctx, agent, command, args, record_args)
                        .await
                }
                None => Err(Self::nested_recursion_error(agent)),
            },
            TransportKind::Builtin => {
                BuiltinInvoker {
                    dry_run: self.preview,
                    blender_root: self.builtin_blender_root(agent)?,
                    inherit_progress_env: false,
                    run_start: self.run_start.clone(),
                    artifact_dir: self.artifact_dir.clone(),
                }
                .invoke_stream(agent, command, args)
                .await
            }
        }
    }
}

#[cfg(test)]
mod cli_invoker_tests {
    use super::*;

    #[test]
    fn resolve_cli_binary_uses_installed_bridge_path() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("aware-tekla.exe"), b"fake").unwrap();
        let p = resolve_cli_binary("aware-tekla", tmp.path());
        assert!(p.is_absolute(), "expected absolute bridge path, got {p:?}");
        assert!(p.to_string_lossy().contains("aware-tekla"));
    }

    #[test]
    fn resolve_cli_binary_bridge_not_installed_falls_back_to_bare_name() {
        let tmp = tempfile::tempdir().unwrap();
        // Known bridge name but not present → bare name (legacy PATH / on-PATH).
        let p = resolve_cli_binary("aware-tekla", tmp.path());
        assert_eq!(p, std::path::PathBuf::from("aware-tekla"));
    }

    #[test]
    fn resolve_cli_binary_non_bridge_uses_bare_name() {
        let tmp = tempfile::tempdir().unwrap();
        let p = resolve_cli_binary("ripgrep", tmp.path());
        assert_eq!(p, std::path::PathBuf::from("ripgrep"));
    }

    /// Whether `resolve_cli_binary` can find `binary` somewhere AWARE ships it: a managed
    /// host bridge (matched exactly, as `find_bridge_by_binary` does) or a transport
    /// bundled beside `aware` (as `sibling_binary` matches). Anything else is PATH-only.
    fn ships(binary: &str) -> bool {
        (crate::commands::sidecar::bridge_id_for_binary(binary).is_some()
            && !binary.ends_with(".exe"))
            || BUNDLED_TRANSPORTS.contains(&binary.strip_suffix(".exe").unwrap_or(binary))
    }

    /// Every `status: available` CLI agent under `root` whose binary nothing ships (#710).
    fn unshipped_available_cli_agents(root: &std::path::Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().map(Result::unwrap) {
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.file_name().is_none_or(|n| n != "manifest.yaml") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let m: crate::manifest::agent::Agent = serde_yaml::from_str(&text)
                    .unwrap_or_else(|e| panic!("cannot parse {}: {e}", path.display()));
                if m.status == crate::manifest::agent::AgentStatus::Available
                    && let Some(cli) = &m.transport.cli
                    && !ships(&cli.binary)
                {
                    out.push(format!(
                        "{} ({}): transport.cli.binary `{}` ships nowhere",
                        m.agent,
                        path.display(),
                        cli.binary
                    ));
                }
            }
        }
        out.sort();
        out
    }

    /// #710: an agent left at the default `status: available` whose binary ships nowhere
    /// compiles into apps and then fails at run with "program not found".
    #[test]
    fn every_available_cli_agent_names_a_binary_aware_ships() {
        let agents = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("20-agents");
        let offenders = unshipped_available_cli_agents(&agents);
        assert!(
            offenders.is_empty(),
            "these agents are `status: available` but nothing ships their CLI binary:\n  {}\n\
             Declare `status: planned` in each manifest, or ship the binary (a `BRIDGES` entry \
             in commands/sidecar.rs, or `BUNDLED_TRANSPORTS` in runtime/invoker.rs) (#710).",
            offenders.join("\n  ")
        );
    }

    #[test]
    fn the_shipped_binary_guard_flags_only_available_agents_with_unshipped_binaries() {
        let tmp = tempfile::tempdir().unwrap();
        let agent = |dir: &str, status: &str, transport: &str| {
            let d = tmp.path().join(dir);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("manifest.yaml"),
                format!(
                    "agent: {dir}\nversion: 0.1.0\ndescription: x\nstateful: false\n\
                     license: Apache-2.0\n{status}transport:\n  {transport}\n"
                ),
            )
            .unwrap();
        };
        agent("ghost", "", "cli: { binary: aware-ghost }");
        agent(
            "ghost-exe",
            "status: available\n",
            "cli: { binary: aware-tekla.exe }",
        );
        agent(
            "parked",
            "status: planned\n",
            "cli: { binary: aware-parked }",
        );
        agent("tekla", "", "cli: { binary: aware-tekla }");
        agent("detailer", "", "cli: { binary: aware-steel-detailer-us }");
        agent("rest-only", "", "rest: { base-url: https://example.test }");

        let offenders = unshipped_available_cli_agents(tmp.path());
        assert_eq!(offenders.len(), 2, "{offenders:#?}");
        assert!(offenders[0].starts_with("ghost (") && offenders[0].contains("`aware-ghost`"));
        assert!(
            offenders[1].starts_with("ghost-exe (") && offenders[1].contains("aware-tekla.exe")
        );
    }

    #[test]
    fn tekla_command_capabilities_belong_to_the_managed_bridge() {
        let manifest = crate::manifest::loader::load_agent(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../20-agents/aeco/engineering/tekla/manifest.yaml"
        )))
        .unwrap();
        assert_eq!(
            BuiltinInvoker::command_capabilities(&manifest.transport, "tekla", "bake-scene"),
            Some(
                &[
                    "tekla.bake-scene.typed-udas/1",
                    "tekla.host-code-page/1",
                    "tekla.bake-scene.uda-mutations/1",
                ][..]
            )
        );
        // model-info reports the code page best-effort; only bake-scene, which already
        // requires the managed bridge, advertises it as a capability.
        assert_eq!(
            BuiltinInvoker::command_capabilities(&manifest.transport, "tekla", "model-info"),
            None
        );
        assert_eq!(
            BuiltinInvoker::command_capabilities(&manifest.transport, "tekla", "exec"),
            None
        );
        assert_eq!(
            BuiltinInvoker::command_capabilities(&manifest.transport, "other", "bake-scene"),
            None
        );
    }

    #[test]
    fn current_managed_bridge_is_required_for_tekla_bake_and_every_model_reader_command() {
        assert!(!current_bridge_is_required(
            "tekla",
            "aware-tekla",
            "model-info",
            false
        ));
        assert!(current_bridge_is_required(
            "tekla",
            "aware-tekla",
            "bake-scene",
            false
        ));
        assert!(current_bridge_is_required(
            "tekla",
            "aware-tekla.exe",
            "bake-scene",
            false
        ));
        assert!(current_bridge_is_required(
            "model-reference-reader",
            "aware-connection-reader",
            "preflight",
            false
        ));
        assert!(!current_bridge_is_required(
            "tekla",
            "aware-tekla",
            "exec",
            false
        ));
        assert!(!current_bridge_is_required(
            "rhino",
            "aware-rhino",
            "exec",
            false
        ));
        assert!(!current_bridge_is_required(
            "tekla",
            "aware-tekla",
            "bake-scene",
            true
        ));
    }

    #[test]
    fn model_reader_always_gets_the_heap_required_by_its_admitted_hard_envelope() {
        assert_eq!(
            node_options_for_reader("model-reference-reader", "aware-connection-reader"),
            Some("--max-old-space-size=16384")
        );
        assert_eq!(
            node_options_for_reader("model-reference-reader", "aware-connection-reader.exe"),
            Some("--max-old-space-size=16384")
        );
        assert_eq!(node_options_for_reader("tekla", "aware-tekla"), None);
    }

    #[tokio::test]
    async fn missing_binary_returns_clear_network_error() {
        let tmp = tempfile::tempdir().unwrap();
        // Build a minimal agent dir with a manifest pointing at a binary that doesn't exist.
        let agent_dir = tmp.path().join("phantom");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            r#"agent: phantom
version: 0.1.0
description: a non-existent agent
stateful: false
license: MIT
transport:
  cli:
    binary: this-binary-definitely-does-not-exist-12345
commands:
  do:
    lifecycle: single
    description: nope
"#,
        )
        .unwrap();

        let inv = CliInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
            artifact_dir: None,
            reader_cancellation: ReaderCancellation::default(),
        };
        let err = inv
            .invoke_single("phantom", "do", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Network(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn missing_transport_cli_returns_validation_error() {
        let tmp = tempfile::tempdir().unwrap();
        let agent_dir = tmp.path().join("no-transport");
        std::fs::create_dir_all(&agent_dir).unwrap();
        // Transport has neither cli nor any other field — invalid but parseable
        // (transport.cli is Option<TransportCli>).
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            r#"agent: no-transport
version: 0.1.0
description: x
stateful: false
license: MIT
transport: {}
commands:
  do:
    lifecycle: single
    description: nope
"#,
        )
        .unwrap();

        let inv = CliInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
            artifact_dir: None,
            reader_cancellation: ReaderCancellation::default(),
        };
        let err = inv
            .invoke_single("no-transport", "do", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn stream_missing_binary_returns_network_error() {
        // A stateful watch agent whose cli binary doesn't exist: invoke_stream
        // fails at spawn (same as invoke_single) rather than the old stub.
        let tmp = tempfile::tempdir().unwrap();
        let agent_dir = tmp.path().join("phantom-watcher");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            r#"agent: phantom-watcher
version: 0.1.0
description: a non-existent watcher
stateful: true
license: MIT
transport:
  cli:
    binary: this-watch-binary-definitely-does-not-exist-54321
commands:
  watch:
    lifecycle: start
    description: nope
    outputs:
      type: stream
      schema:
        mark: string
"#,
        )
        .unwrap();

        let inv = CliInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
            artifact_dir: None,
            reader_cancellation: ReaderCancellation::default(),
        };
        let err = inv
            .invoke_stream("phantom-watcher", "watch", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Network(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn stream_missing_transport_cli_returns_validation_error() {
        let tmp = tempfile::tempdir().unwrap();
        let agent_dir = tmp.path().join("no-cli");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            r#"agent: no-cli
version: 0.1.0
description: x
stateful: true
license: MIT
transport: {}
commands:
  watch:
    lifecycle: start
    description: nope
"#,
        )
        .unwrap();

        let inv = CliInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
            artifact_dir: None,
            reader_cancellation: ReaderCancellation::default(),
        };
        let err = inv
            .invoke_stream("no-cli", "watch", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
    }
}

#[cfg(test)]
mod stream_pump_tests {
    use super::*;
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn pump_forwards_events_in_order_then_eof() {
        let (mut w, r) = tokio::io::duplex(256);
        let (tx, mut rx) = mpsc::channel(16);
        let (_stop_tx, stop_rx) = oneshot::channel();
        let pump = tokio::spawn(async move { pump_jsonl_stream(r, &tx, stop_rx).await });

        w.write_all(b"{\"mark\":\"A\"}\n{\"mark\":\"B\"}\n")
            .await
            .unwrap();
        w.shutdown().await.unwrap(); // EOF

        assert_eq!(rx.recv().await.unwrap().unwrap()["mark"], "A");
        assert_eq!(rx.recv().await.unwrap().unwrap()["mark"], "B");
        assert_eq!(pump.await.unwrap(), StreamEnd::Eof);
        // Channel closed once the pump returns and drops its borrow.
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn pump_skips_blank_lines_and_flags_malformed() {
        let (mut w, r) = tokio::io::duplex(256);
        let (tx, mut rx) = mpsc::channel(16);
        let (_stop_tx, stop_rx) = oneshot::channel();
        let pump = tokio::spawn(async move { pump_jsonl_stream(r, &tx, stop_rx).await });

        w.write_all(b"\n{\"n\":1}\nnot-json\n").await.unwrap();
        w.shutdown().await.unwrap();

        assert_eq!(rx.recv().await.unwrap().unwrap()["n"], json!(1));
        assert!(matches!(
            rx.recv().await.unwrap(),
            Err(AwareError::Validation(_))
        ));
        assert_eq!(pump.await.unwrap(), StreamEnd::Eof);
    }

    #[tokio::test]
    async fn pump_stops_on_signal_while_stream_open() {
        // Writer never closes; only the stop signal can end the pump.
        let (mut w, r) = tokio::io::duplex(256);
        let (tx, mut rx) = mpsc::channel(16);
        let (stop_tx, stop_rx) = oneshot::channel();
        let pump = tokio::spawn(async move { pump_jsonl_stream(r, &tx, stop_rx).await });

        w.write_all(b"{\"n\":1}\n").await.unwrap();
        assert_eq!(rx.recv().await.unwrap().unwrap()["n"], json!(1));

        stop_tx.send(()).unwrap();
        assert_eq!(pump.await.unwrap(), StreamEnd::Stopped);
        drop(w); // keep the writer alive until the pump has stopped
    }

    #[tokio::test]
    async fn pump_reports_receiver_gone() {
        let (mut w, r) = tokio::io::duplex(256);
        let (tx, rx) = mpsc::channel::<Result<Value, AwareError>>(16);
        let (_stop_tx, stop_rx) = oneshot::channel();
        drop(rx); // no consumer
        let pump = tokio::spawn(async move { pump_jsonl_stream(r, &tx, stop_rx).await });

        w.write_all(b"{\"n\":1}\n").await.unwrap();
        assert_eq!(pump.await.unwrap(), StreamEnd::ReceiverGone);
        drop(w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// On a resolved run the `blender` scripts root comes from the catalogue or
    /// the dispatch fails — a failed lookup must never mean "run the working
    /// copy". Only the working-copy catalogue (`--simulate`) defers to the
    /// installed copy (review #626-6).
    #[test]
    fn a_resolved_run_never_falls_back_to_the_working_copy_for_blender_scripts() {
        let invoker = |catalogue| DispatchInvoker {
            catalogue,
            artifact_dir: None,
            app_ctx: None,
            preview: false,
            reader_cancellation: ReaderCancellation::default(),
            private_header: None,
            report_in_process_only: false,
            run_start: None,
        };
        let resolved = invoker(AgentCatalogue::resolved(
            PathBuf::from("agents"),
            Arc::new(crate::agent_resolution::ResolvedCatalogue::default()),
        ));
        assert!(
            resolved.builtin_blender_root("blender").is_err(),
            "a resolved run without blender must refuse, not read agents/blender"
        );
        assert_eq!(resolved.builtin_blender_root("ui").unwrap(), None);
        let simulated = invoker(AgentCatalogue::working_copies(PathBuf::from("agents")));
        assert_eq!(simulated.builtin_blender_root("blender").unwrap(), None);
    }

    #[test]
    fn common_dispatch_funnel_rejects_a_newer_runtime_requirement() {
        let tmp = tempfile::tempdir().unwrap();
        let agents_dir = tmp.path().join("agents");
        let agent_dir = agents_dir.join("future");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join("manifest.yaml"),
            "agent: future\n\
             version: 1.0.0\n\
             description: Needs a future runtime.\n\
             stateful: false\n\
             status: requires-runtime\n\
             minimum-cli-version: 999.0.0\n\
             license: MIT\n\
             transport:\n  cli:\n    binary: future\n\
             commands:\n  ping:\n    lifecycle: single\n    description: Ping.\n",
        )
        .unwrap();

        let invoker = DispatchInvoker {
            catalogue: agents_dir.into(),
            artifact_dir: None,
            app_ctx: None,
            preview: false,
            reader_cancellation: ReaderCancellation::default(),
            private_header: None,
            report_in_process_only: false,
            run_start: None,
        };
        let error = invoker.transport_kind("future").unwrap_err().to_string();

        assert!(error.contains("E_AGENT_RUNTIME_TOO_OLD"), "{error}");
        assert!(error.contains("999.0.0"), "{error}");
    }

    #[test]
    fn record_safe_args_follow_coercion_without_restoring_redacted_values() {
        let original = json!({
            "count": "05",
            "token": "secret-live-value",
            "tokens": "[\"secret-one\",\"secret-two\"]",
            "items": "[{\"token\":\"secret-live-value\",\"label\":\"visible\"}]"
        });
        let live = json!({
            "count": 5,
            "token": "secret-live-value",
            "tokens": ["secret-one", "secret-two"],
            "items": [{"token": "secret-live-value", "label": "visible"}]
        });
        let mut record = json!({
            "count": "05",
            "token": "[redacted]",
            "tokens": "[redacted]",
            "items": "[{\"token\":\"[redacted]\",\"label\":\"visible\"}]"
        });

        DispatchInvoker::align_record_args_after_coercion(&original, &live, &mut record);

        assert_eq!(
            record,
            json!({
                "count": 5,
                "token": "[redacted]",
                "tokens": ["[redacted]", "[redacted]"],
                "items": [{"token": "[redacted]", "label": "visible"}]
            })
        );
    }

    #[test]
    fn vision_cache_key_is_content_addressed() {
        // RFC #223 §6: the key is sha256(bytes ‖ prompt ‖ schema ‖ model). Same inputs →
        // same key (deterministic replay); any field change → a different key (a fresh
        // input, prompt, schema, or model swap is a cache miss, never a stale hit).
        let schema = json!({ "type": "object" });
        let base = vision_cache_key(b"PNGBYTES", "extract rows", &schema, "claude-x");
        assert_eq!(base.len(), 64, "sha256 hex");
        assert_eq!(
            base,
            vision_cache_key(b"PNGBYTES", "extract rows", &schema, "claude-x"),
            "same inputs must give the same key"
        );
        assert_ne!(
            base,
            vision_cache_key(b"OTHER", "extract rows", &schema, "claude-x")
        );
        assert_ne!(
            base,
            vision_cache_key(b"PNGBYTES", "different", &schema, "claude-x")
        );
        assert_ne!(
            base,
            vision_cache_key(b"PNGBYTES", "extract rows", &schema, "claude-y")
        );
        assert_ne!(
            base,
            vision_cache_key(
                b"PNGBYTES",
                "extract rows",
                &json!({ "type": "array" }),
                "claude-x"
            ),
            "a schema change must miss"
        );
    }

    #[tokio::test]
    async fn vision_extract_missing_file_is_a_clear_error() {
        // A non-existent file path → a clear validation error, never a panic.
        let args = json!({ "file": "/no/such/file.png", "prompt": "x", "model": "claude-x", "schema": {} });
        let err = vision_extract(args, false).await.unwrap_err();
        assert!(format!("{err}").contains("cannot read file"), "got: {err}");
    }

    #[tokio::test]
    async fn mock_single_returns_canned_output() {
        let inv =
            MockInvoker::new().with_single("trimble-connect", "upload", json!({"file-id":"f_1"}));
        let out = inv
            .invoke_single("trimble-connect", "upload", json!({}))
            .await
            .unwrap();
        assert_eq!(out["file-id"], "f_1");
    }

    #[tokio::test]
    async fn mock_single_missing_is_not_found() {
        let inv = MockInvoker::new();
        let err = inv.invoke_single("x", "y", json!({})).await.unwrap_err();
        assert!(matches!(err, AwareError::NotFound(_)));
    }

    #[tokio::test]
    async fn mock_stream_yields_outputs_in_order() {
        let inv = MockInvoker::new().with_stream(
            "tekla",
            "watch",
            vec![
                json!({"mark":"A"}),
                json!({"mark":"B"}),
                json!({"mark":"C"}),
            ],
        );
        let mut handle = inv
            .invoke_stream("tekla", "watch", json!({}))
            .await
            .unwrap();
        let mut collected = Vec::new();
        while let Some(v) = handle.rx.recv().await {
            collected.push(v.unwrap());
            if collected.len() == 3 {
                break;
            }
        }
        assert_eq!(collected.len(), 3);
        assert_eq!(collected[0]["mark"], "A");
        assert_eq!(collected[1]["mark"], "B");
        assert_eq!(collected[2]["mark"], "C");
    }

    #[tokio::test]
    async fn mock_stream_stops_on_signal() {
        let inv = MockInvoker::new().with_stream(
            "tekla",
            "watch",
            vec![
                json!({"n":1}),
                json!({"n":2}),
                json!({"n":3}),
                json!({"n":4}),
                json!({"n":5}),
            ],
        );
        let handle = inv
            .invoke_stream("tekla", "watch", json!({}))
            .await
            .unwrap();
        // Immediately signal stop
        let _ = handle.stop.send(());
        // Drain whatever made it through
        let mut rx = handle.rx;
        let mut count = 0;
        while rx.recv().await.is_some() {
            count += 1;
        }
        // We can't assert exact count due to timing — but it must terminate
        assert!(count <= 5);
    }
}

#[cfg(test)]
mod rest_invoker_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Minimal one-shot HTTP/1.1 server (no extra deps). Accepts a single
    /// connection, captures the raw request, replies with `status` + JSON
    /// `body`, and ships the captured request back over the channel.
    fn mock_server(status: u16, body: &'static str) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                stream
                    .set_read_timeout(Some(std::time::Duration::from_millis(300)))
                    .unwrap();
                let mut data = Vec::new();
                let mut tmp = [0u8; 1024];
                loop {
                    match stream.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => data.extend_from_slice(&tmp[..n]),
                        Err(_) => break, // read-timeout: request fully received
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&data).to_string());
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (port, rx)
    }

    fn http_agent_dir() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("http");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            r#"agent: http
version: 0.1.0
description: generic http
stateful: false
license: MIT
transport:
  rest: {}
commands:
  get:
    lifecycle: single
    description: GET
  post:
    lifecycle: single
    mode: write
    description: POST
"#,
        )
        .unwrap();
        tmp
    }

    #[tokio::test]
    async fn post_builds_request_and_shapes_response() {
        let (port, rx) = mock_server(200, r#"{"ok":true,"id":42}"#);
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        let out = inv
            .invoke_single(
                "http",
                "post",
                serde_json::json!({
                    "url": format!("http://127.0.0.1:{port}/rest/v1/projects"),
                    "headers": { "apikey": "sek-ret", "Prefer": "resolution=merge-duplicates" },
                    "body": { "name": "Tower A", "status": "active" }
                }),
            )
            .await
            .unwrap();

        // Response shape: status + parsed JSON body.
        assert_eq!(out["status"], serde_json::json!(200));
        assert_eq!(out["body"]["ok"], serde_json::json!(true));
        assert_eq!(out["body"]["id"], serde_json::json!(42));

        // Request the server actually received.
        let req = rx.recv().unwrap();
        assert!(req.starts_with("POST /rest/v1/projects"), "req line: {req}");
        assert!(req.contains("apikey: sek-ret"), "missing header in: {req}");
        assert!(
            req.contains("Content-Type: application/json"),
            "json body should default Content-Type; got: {req}"
        );
        assert!(
            req.contains("\"name\":\"Tower A\""),
            "missing body in: {req}"
        );
    }

    /// A JSON answer of `bytes` bytes: one string field padded to the size.
    fn json_of_size(bytes: usize) -> &'static str {
        let pad = bytes - r#"{"pad":""}"#.len();
        Box::leak(format!(r#"{{"pad":"{}"}}"#, "x".repeat(pad)).into_boxed_str())
    }

    async fn get_from(port: u16) -> Result<Value, AwareError> {
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        inv.invoke_single(
            "http",
            "get",
            serde_json::json!({ "url": format!("http://127.0.0.1:{port}/big") }),
        )
        .await
    }

    #[tokio::test]
    async fn an_answer_at_the_limit_arrives_whole() {
        let (port, _rx) = mock_server(200, json_of_size(REST_ANSWER_LIMIT));
        let out = get_from(port).await.unwrap();
        assert_eq!(
            out["body"]["pad"].as_str().map(str::len),
            Some(REST_ANSWER_LIMIT - r#"{"pad":""}"#.len())
        );
    }

    #[tokio::test]
    async fn an_answer_cut_off_mid_body_fails_instead_of_arriving_empty() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                stream
                    .set_read_timeout(Some(std::time::Duration::from_millis(300)))
                    .unwrap();
                let mut tmp = [0u8; 1024];
                while matches!(stream.read(&mut tmp), Ok(n) if n > 0) {}
                // Promises 100 bytes, sends 10, then closes.
                let _ = stream.write_all(
                    b"HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"rows\":[1",
                );
            }
        });
        let err = get_from(port)
            .await
            .expect_err("an answer cut off mid-body must fail the node");
        assert!(
            err.to_string()
                .contains("http/get: the answer (200) could not be read"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn an_oversized_error_answer_keeps_its_status_and_a_bounded_body() {
        let (port, _rx) = mock_server(500, json_of_size(REST_ANSWER_LIMIT + 1));
        let out = get_from(port).await.unwrap();
        assert_eq!(out["status"], 500);
        assert_eq!(out["body"]["truncated"], true);
        assert!(out["body"]["error"].as_str().unwrap().len() <= 64 * 1024);
    }

    #[tokio::test]
    async fn an_answer_past_the_limit_fails_instead_of_arriving_empty() {
        let (port, _rx) = mock_server(200, json_of_size(REST_ANSWER_LIMIT + 1));
        let err = get_from(port)
            .await
            .expect_err("an oversized answer must fail the node");
        let message = err.to_string();
        assert!(
            message.contains("http/get answered 200 with more than 10 MB"),
            "{message}"
        );
        assert!(message.contains("artifact-stream"), "{message}");
    }

    #[tokio::test]
    async fn query_params_are_appended() {
        let (port, rx) = mock_server(200, r#"{"rows":[]}"#);
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        let _ = inv
            .invoke_single(
                "http",
                "get",
                serde_json::json!({
                    "url": format!("http://127.0.0.1:{port}/rest/v1/drawings"),
                    "query": { "select": "id,status", "project": "eq.42" }
                }),
            )
            .await
            .unwrap();
        let req = rx.recv().unwrap();
        assert!(req.contains("select=id%2Cstatus"), "req: {req}");
        assert!(req.contains("project=eq.42"), "req: {req}");
    }

    #[tokio::test]
    async fn non_2xx_is_returned_as_response_not_error() {
        let (port, _rx) = mock_server(404, r#"{"message":"not found"}"#);
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        let out = inv
            .invoke_single(
                "http",
                "get",
                serde_json::json!({ "url": format!("http://127.0.0.1:{port}/missing") }),
            )
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(404));
        assert_eq!(out["body"]["message"], serde_json::json!("not found"));
    }

    #[tokio::test]
    async fn transport_failure_is_network_error() {
        // Bind then drop to obtain a port nothing is listening on.
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        let err = inv
            .invoke_single(
                "http",
                "get",
                serde_json::json!({ "url": format!("http://127.0.0.1:{port}/") }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Network(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn command_that_is_not_a_method_is_rejected() {
        let tmp = http_agent_dir();
        let inv = RestInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
        };
        let err = inv
            .invoke_single(
                "http",
                "frobnicate",
                serde_json::json!({ "url": "http://x" }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn dispatch_routes_rest_agent_to_http() {
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let tmp = http_agent_dir();
        let inv = DispatchInvoker {
            catalogue: (tmp.path().to_path_buf()).into(),
            artifact_dir: None,
            app_ctx: None,
            preview: false,
            reader_cancellation: ReaderCancellation::default(),
            private_header: None,
            report_in_process_only: false,
            run_start: None,
        };
        let out = inv
            .invoke_single(
                "http",
                "get",
                serde_json::json!({ "url": format!("http://127.0.0.1:{port}/ping") }),
            )
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(200));
        let req = rx.recv().unwrap();
        assert!(req.starts_with("GET /ping"), "req: {req}");
    }

    /// The advice splits the handle the same way [`resolve_rest_credential`] does,
    /// so it always names the command that owns the store the resolver just read.
    /// Naming the other one is not a cosmetic slip: `aware connect` refuses an
    /// unregistered handle, and `aware credential put` refuses a registered one,
    /// so the wrong one is an instruction that cannot be carried out.
    #[test]
    fn provision_advice_names_the_command_that_owns_the_handle() {
        assert_eq!(
            provision_advice("my-api"),
            "provision it with `aware credential put my-api`"
        );
        // The whole handle, not `put floless-workspace --as session`. Both name
        // the same account here, but the split form breaks down the moment the
        // remainder holds a dot of its own — `credential put` refuses a dotted
        // alias, so the advice would be a command that exits 3.
        assert_eq!(
            provision_advice("floless-workspace.session"),
            "provision it with `aware credential put floless-workspace.session`"
        );
        assert_eq!(
            provision_advice("my.api.key"),
            "provision it with `aware credential put my.api.key`"
        );
        assert_eq!(
            provision_advice("trimble-connect"),
            "provision it with `aware connect trimble-connect`"
        );
        assert_eq!(
            provision_advice("google-workspace.personal"),
            "provision it with `aware connect google-workspace --as=personal`"
        );
    }

    /// A manifest's `auth.secret` is not validated anywhere — `validate_agent`
    /// does not look at it — so the runtime resolves handles the `credential`
    /// grammar refuses. Naming the command for one of those would be a third
    /// flavour of instruction that exits 3, so the advice says what is actually
    /// wrong instead.
    #[test]
    fn provision_advice_refuses_to_name_the_command_for_a_handle_it_would_reject() {
        for outside in ["MyApi", &"a".repeat(65), "bad handle", "con"] {
            let advice = provision_advice(outside);
            assert!(
                !advice.contains(&format!("put {outside}")),
                "advice named a command that would exit 3: {advice}"
            );
            assert!(
                advice.contains("rename"),
                "advice did not say how to fix it: {advice}"
            );
        }
        // Still names the command for a handle it really would take, so this is a
        // discriminator and not a blanket retreat.
        assert!(provision_advice("my-api").contains("aware credential put my-api"));
    }

    #[tokio::test]
    async fn rest_injects_declared_apikey_header_from_credential() {
        // End-to-end: a rest agent declaring an `auth:` block + a stored
        // credential → the transport injects the header without the caller
        // templating it (#106). agents_dir is `<home>/agents`, so the
        // credentials file lives in the `<home>/credentials` sibling.
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("secured");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            r#"agent: secured
version: 0.1.0
description: secured api
stateful: false
license: MIT
transport:
  rest: {}
auth:
  scheme: api-key
  in: header
  name: X-API-Key
  secret: secured
requires:
  secrets:
    - secured
commands:
  get:
    lifecycle: single
    description: GET
"#,
        )
        .unwrap();
        let creds = home.path().join("credentials");
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(creds.join("secured.json"), r#"{"key":"sk-live-123"}"#).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let out = inv
            .invoke_single(
                "secured",
                "get",
                serde_json::json!({ "url": format!("http://127.0.0.1:{port}/ping") }),
            )
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(200));
        let req = rx.recv().unwrap();
        assert!(
            req.contains("X-API-Key: sk-live-123"),
            "injected api-key header missing: {req}"
        );
    }

    /// #668: the generic REST resolver never refreshes through a profile that
    /// moves a registered integration's token endpoint. Zero connections reach
    /// the override, the stored access token is used as it is, and the slot is
    /// unchanged; for the default slot and an aliased one.
    #[test]
    fn resolve_rest_credential_never_refreshes_through_a_profile_token_endpoint() {
        use crate::manifest::agent::AuthScheme;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        for alias in [None, Some("team")] {
            let token = crate::auth::keychain::StoredToken {
                access_token: "stored-access-668".into(),
                refresh_token: Some("refresh-secret-668".into()),
                expires_at: 1,
                scope: "openid".into(),
                token_type: "Bearer".into(),
                integration: "google-workspace".into(),
                obtained_at: 0,
                generation: Some("gen-668".into()),
                source: crate::auth::keychain::TokenSource::Oauth,
                pkce_verifier: None,
            };
            crate::auth::keychain::store_token(&token, alias, home.path()).unwrap();
        }
        let oauth = home.path().join("oauth");
        std::fs::create_dir_all(&oauth).unwrap();
        let profile = format!("client_id: byo\ntoken_url: http://127.0.0.1:{port}/token\n");
        std::fs::write(oauth.join("google-workspace.yaml"), &profile).unwrap();
        std::fs::write(oauth.join("google-workspace.team.yaml"), &profile).unwrap();
        for secret in ["google-workspace", "google-workspace.team"] {
            let auth = AuthScheme {
                scheme: "oauth2".into(),
                location: None,
                name: None,
                secret: secret.into(),
            };
            assert_eq!(
                resolve_rest_credential(&agents, &auth).as_deref(),
                Some("stored-access-668"),
                "{secret}"
            );
        }
        assert!(
            listener.accept().is_err(),
            "the profile's token endpoint received a connection"
        );
        for alias in [None, Some("team")] {
            let kept = crate::auth::keychain::load_token("google-workspace", alias, home.path())
                .unwrap()
                .unwrap();
            assert_eq!(kept.expires_at, 1);
        }
    }

    #[test]
    fn resolve_rest_credential_api_key_uses_raw_value_no_refresh() {
        use crate::manifest::agent::AuthScheme;
        // api-key scheme → never attempts OAuth refresh; the raw stored value is used.
        let tmp = tempfile::tempdir().unwrap();
        let agents = tmp.path().join("agents");
        let creds = tmp.path().join("credentials");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(creds.join("svc-key.json"), r#"{"access_token":"raw-key"}"#).unwrap();
        let auth = AuthScheme {
            scheme: "api-key".into(),
            location: None,
            name: None,
            secret: "svc-key".into(),
        };
        assert_eq!(
            resolve_rest_credential(&agents, &auth).as_deref(),
            Some("raw-key")
        );
    }

    #[test]
    fn resolve_rest_credential_unregistered_oauth_falls_back_to_raw() {
        use crate::manifest::agent::AuthScheme;
        // oauth2 scheme but the secret is NOT a registered integration → raw value
        // (there is no refresh path for an out-of-band token).
        let tmp = tempfile::tempdir().unwrap();
        let agents = tmp.path().join("agents");
        let creds = tmp.path().join("credentials");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(
            creds.join("some-byo-api.json"),
            r#"{"access_token":"byo-tok"}"#,
        )
        .unwrap();
        let auth = AuthScheme {
            scheme: "oauth2".into(),
            location: None,
            name: None,
            secret: "some-byo-api".into(),
        };
        assert_eq!(
            resolve_rest_credential(&agents, &auth).as_deref(),
            Some("byo-tok")
        );
    }

    #[test]
    fn resolve_rest_credential_dotted_non_integration_secret_uses_raw() {
        use crate::manifest::agent::AuthScheme;
        // A dotted handle whose base isn't a registered integration (e.g. `my.api.key`)
        // is NOT treated as an aliased OAuth credential — it falls back to the raw value.
        let tmp = tempfile::tempdir().unwrap();
        let agents = tmp.path().join("agents");
        let creds = tmp.path().join("credentials");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(
            creds.join("my.api.key.json"),
            r#"{"access_token":"dotted"}"#,
        )
        .unwrap();
        let auth = AuthScheme {
            scheme: "oauth2".into(),
            location: None,
            name: None,
            secret: "my.api.key".into(),
        };
        assert_eq!(
            resolve_rest_credential(&agents, &auth).as_deref(),
            Some("dotted")
        );
    }

    #[test]
    fn inject_auth_covers_bearer_apikey_and_respects_explicit() {
        use crate::manifest::agent::AuthScheme;
        let bearer = AuthScheme {
            scheme: "bearer".into(),
            location: None,
            name: None,
            secret: "s".into(),
        };
        let mut h = Vec::new();
        let mut q = Vec::new();
        // The reported slot is not decoration: it is what gates the header
        // charset check at the call site, so every arm below pins it.
        assert_eq!(
            inject_auth(&bearer, "tok", &mut h, &mut q),
            Some(AuthSlot::Header)
        );
        assert_eq!(h, vec![("Authorization".into(), "Bearer tok".into())]);

        let apikey_query = AuthScheme {
            scheme: "api-key".into(),
            location: Some("query".into()),
            name: Some("apikey".into()),
            secret: "s".into(),
        };
        let mut h2 = Vec::new();
        let mut q2 = Vec::new();
        assert_eq!(
            inject_auth(&apikey_query, "raw", &mut h2, &mut q2),
            Some(AuthSlot::Query)
        );
        assert_eq!(q2, vec![("apikey".into(), "raw".into())]);

        // An explicit Authorization the caller set is never overridden — and the
        // slot comes back `None`, because nothing was placed. That is what keeps
        // the header charset off a stored credential this request never sends.
        let mut h3 = vec![("Authorization".to_string(), "Bearer explicit".to_string())];
        let mut q3 = Vec::new();
        assert_eq!(inject_auth(&bearer, "other", &mut h3, &mut q3), None);
        assert_eq!(h3[0].1, "Bearer explicit");

        // Same for every other slot the caller can pre-fill.
        let mut h3b = vec![("apikey".to_string(), "explicit".to_string())];
        let apikey_header = AuthScheme {
            scheme: "api-key".into(),
            location: None,
            name: Some("apikey".into()),
            secret: "s".into(),
        };
        assert_eq!(
            inject_auth(&apikey_header, "other", &mut h3b, &mut Vec::new()),
            None
        );
        assert_eq!(h3b, vec![("apikey".to_string(), "explicit".to_string())]);
        let mut q3b = vec![("apikey".to_string(), "explicit".to_string())];
        assert_eq!(
            inject_auth(&apikey_query, "other", &mut Vec::new(), &mut q3b),
            None
        );
        assert_eq!(q3b, vec![("apikey".to_string(), "explicit".to_string())]);

        // An unrecognised scheme injects nowhere, so it reports nowhere.
        let mtls = AuthScheme {
            scheme: "mtls".into(),
            location: None,
            name: None,
            secret: "s".into(),
        };
        assert_eq!(
            inject_auth(&mtls, "tok", &mut Vec::new(), &mut Vec::new()),
            None
        );

        // apiKey `in: cookie` → `Cookie: name=value` header.
        let apikey_cookie = AuthScheme {
            scheme: "api-key".into(),
            location: Some("cookie".into()),
            name: Some("session".into()),
            secret: "s".into(),
        };
        let mut h4 = Vec::new();
        let mut q4 = Vec::new();
        // A cookie IS a header, so it reports one — the charset applies to it.
        assert_eq!(
            inject_auth(&apikey_cookie, "sid-9", &mut h4, &mut q4),
            Some(AuthSlot::Header)
        );
        assert_eq!(h4, vec![("Cookie".into(), "session=sid-9".into())]);

        // Appending to an existing Cookie header is still a placement; the same
        // cookie name already set is not.
        let mut h5 = vec![("Cookie".to_string(), "other=1".to_string())];
        assert_eq!(
            inject_auth(&apikey_cookie, "sid-9", &mut h5, &mut Vec::new()),
            Some(AuthSlot::Header)
        );
        assert_eq!(h5[0].1, "other=1; session=sid-9");
        let mut h6 = vec![("Cookie".to_string(), "session=mine".to_string())];
        assert_eq!(
            inject_auth(&apikey_cookie, "sid-9", &mut h6, &mut Vec::new()),
            None
        );
        assert_eq!(h6[0].1, "session=mine");
    }

    #[test]
    fn percent_encode_path_escapes_reserved_chars() {
        assert_eq!(percent_encode_path("a/b.txt"), "a%2Fb.txt");
        assert_eq!(percent_encode_path("x y?z"), "x%20y%3Fz");
        // Unreserved set passes through unchanged.
        assert_eq!(percent_encode_path("Pet-1_2.3~ok"), "Pet-1_2.3~ok");
    }

    #[test]
    fn secret_as_str_handles_string_and_objects() {
        assert_eq!(secret_as_str(&serde_json::json!("raw")), Some("raw".into()));
        assert_eq!(
            secret_as_str(&serde_json::json!({"token":"t"})),
            Some("t".into())
        );
        assert_eq!(
            secret_as_str(&serde_json::json!({"apikey":"k"})),
            Some("k".into())
        );
        assert_eq!(secret_as_str(&serde_json::json!({"other":"x"})), None);
        // A BLANK value is not a credential. Returning `Some("")` here put a bare
        // `Authorization: Bearer` on the wire and let the run report success over
        // an unauthenticated request — while `aware credential put` refuses to
        // store that same value (#443). `None` sends the caller down its
        // missing-credential path, whose message already says "missing or
        // unusable".
        assert_eq!(secret_as_str(&serde_json::json!("")), None);
        assert_eq!(secret_as_str(&serde_json::json!("   ")), None);
        assert_eq!(secret_as_str(&serde_json::json!({"access_token":""})), None);
        assert_eq!(secret_as_str(&serde_json::json!({"key":"  "})), None);
        // A blank FIRST field does not fall through to a later one, and this
        // asserts the absence deliberately. An earlier draft skipped blanks
        // inside the probe so this returned `Some("k")` — reachable only from a
        // test calling this function directly. Through the real store,
        // `load_secret` normalises the blob via `read_cred_file` into a
        // `StoredToken` carrying the blank `token` and dropping `key`, and never
        // offers the raw object here. The test passed; the system never did it.
        assert_eq!(
            secret_as_str(&serde_json::json!({"token":"", "key":"k"})),
            None
        );
        // A control character is refused here, because it is illegitimate
        // wherever the credential lands and is the injection primitive.
        assert_eq!(
            secret_as_str(&serde_json::json!({"key":"sk\r\nX-Admin: 1"})),
            None
        );
        // But NON-ASCII survives this resolver, and that is the point. Whether it
        // is usable depends on where the agent puts it: refused as a header,
        // URL-encoded and perfectly valid as an api-key `in: query`. Filtering it
        // here — which an earlier version did — broke the query case outright
        // (#443). The slot `inject_auth` reports decides, at the one place that
        // knows both where the credential goes and whether it went there.
        assert_eq!(
            secret_as_str(&serde_json::json!("sk-caf\u{00e9}")),
            Some("sk-caf\u{00e9}".into())
        );
        assert_eq!(
            secret_as_str(&serde_json::json!({"key":"sk-caf\u{00e9}"})),
            Some("sk-caf\u{00e9}".into())
        );
        // An interior space is fine everywhere: header values carry them, and
        // this is verified end to end elsewhere.
        assert_eq!(
            secret_as_str(&serde_json::json!({"key":"sk one two"})),
            Some("sk one two".into())
        );
    }

    /// The header charset applies exactly where a header is what gets sent, and
    /// only when the credential is what gets sent there.
    ///
    /// A predicate over the declared scheme used to answer the first half and
    /// silently got the second wrong: it said "bearer lands in a header", which
    /// is true, and the call site read that as "so validate the stored value",
    /// which is not — a request carrying its own `Authorization` never sends the
    /// stored one, and was refused over it anyway (#443). Now the slot is
    /// whatever `inject_auth` reports it actually filled, so the two cannot
    /// disagree; this pins the pairs that gate the check.
    #[test]
    fn the_reported_slot_is_where_the_credential_actually_landed() {
        let scheme = |scheme: &str, location: Option<&str>| crate::manifest::agent::AuthScheme {
            scheme: scheme.into(),
            location: location.map(str::to_string),
            name: None,
            secret: "s".into(),
        };
        let slot_for = |auth: &crate::manifest::agent::AuthScheme| {
            inject_auth(auth, "cred", &mut Vec::new(), &mut Vec::new())
        };

        for header_scheme in [
            scheme("bearer", None),
            scheme("oauth2", None),
            // api-key defaults to a header when no location is declared.
            scheme("api-key", None),
            scheme("api-key", Some("header")),
            // A cookie IS a header, so the charset applies there too.
            scheme("api-key", Some("cookie")),
        ] {
            assert_eq!(slot_for(&header_scheme), Some(AuthSlot::Header));
        }
        // The one destination the header charset must not touch: a query value is
        // URL-encoded, so a non-ASCII api-key is legitimate there.
        assert_eq!(
            slot_for(&scheme("api-key", Some("query"))),
            Some(AuthSlot::Query)
        );
        // An unrecognised scheme injects nothing, so it constrains nothing.
        assert_eq!(slot_for(&scheme("mtls", None)), None);
        // And the case that started this: the destination IS a header, but the
        // caller filled it, so nothing was placed and nothing is judged.
        assert_eq!(
            inject_auth(
                &scheme("bearer", None),
                "cred",
                &mut vec![("authorization".into(), "Bearer explicit".into())],
                &mut Vec::new(),
            ),
            None
        );
    }

    /// The suggested `aware connect` line has to survive being pasted into a
    /// shell — ANY shell. Manifest aliases are unvalidated, so one holding a
    /// space produced `--as team one`: two arguments, which clap rejects.
    ///
    /// An alias that cannot be passed bare gets a description instead of a
    /// command line. Quoting it looked better and was not portable: POSIX wants
    /// `'it'\''s'` and PowerShell wants `'it''s'`, and stderr does not know which
    /// shell is reading it — so a quoted line would run in one and break in the
    /// other, which is worse than not offering one.
    #[test]
    fn provision_advice_only_offers_a_command_line_an_alias_survives() {
        assert_eq!(
            provision_advice("google-workspace.personal"),
            "provision it with `aware connect google-workspace --as=personal`"
        );
        for hostile in ["team one", "it's", "a;rm -rf /", "$(whoami)", ""] {
            let advice = provision_advice(&format!("google-workspace.{hostile}"));
            // Never a `--as` inside the backticks with an unquotable alias after
            // it: that is the line that would split, or execute something else.
            assert!(
                !advice.contains(&format!("--as {hostile}`")),
                "offered an unpasteable command for {hostile:?}: {advice}"
            );
            assert!(
                advice.contains("aware connect google-workspace"),
                "{advice}"
            );
        }
        // The alias is still shown, unambiguously, so the user knows what to
        // quote — `{:?}` escapes it rather than letting it blend into the prose.
        assert!(provision_advice("google-workspace.team one").contains("\"team one\""));
    }

    /// Surviving the shell only gets the line as far as `aware`; it still has to
    /// parse once it arrives. `-team` is a bare token in every shell and clap
    /// refused it anyway — `ConnectArgs::as` does not set `allow_hyphen_values`,
    /// so a separate `-team` is read as an option (`unexpected argument '-t'`).
    ///
    /// So this drives the advice through the REAL parser rather than asserting a
    /// string: the assertion is that a user who pastes the offered line gets the
    /// alias the runtime meant, whatever the manifest put in `auth.secret`.
    ///
    /// The second assertion is structural, and it is the one that generalises:
    /// no offered alias may START a token. That is where `-` is special to clap
    /// and `@` to PowerShell — two rounds of the same defect — and attaching the
    /// value after `--as=` puts the question beyond reach rather than answering
    /// it one character at a time.
    #[test]
    fn a_suggested_connect_line_parses_back_to_the_alias_it_names() {
        use clap::Parser;

        // What a user would copy: the command inside the first pair of backticks.
        let suggested = |secret: &str| {
            let advice = provision_advice(secret);
            let after = advice
                .split_once('`')
                .unwrap_or_else(|| panic!("no command offered in {advice:?}"))
                .1;
            after
                .split_once('`')
                .unwrap_or_else(|| panic!("unterminated command in {advice:?}"))
                .0
                .to_string()
        };

        assert_eq!(
            suggested("google-workspace.-team"),
            "aware connect google-workspace --as=-team"
        );

        for alias in [
            "personal",
            "team-two",
            "-team",
            "-",
            "--as",
            "-from-file",
            "@team",
            "@",
            "team@example.com",
            ":team",
            "a/b",
        ] {
            let line = suggested(&format!("google-workspace.{alias}"));
            let cli = crate::Cli::try_parse_from(line.split_whitespace())
                .unwrap_or_else(|e| panic!("clap refused the suggested line {line:?}: {e}"));
            let crate::Command::Connect(args) = cli.command else {
                panic!("{line:?} is not a connect command");
            };
            assert_eq!(args.integration.as_deref(), Some("google-workspace"));
            assert_eq!(args.r#as.as_deref(), Some(alias), "from {line:?}");
            // The alias never stands as a token of its own — it is always the
            // tail of `--as=`, so nothing a manifest puts in it can reach the
            // front of a token, whatever that character means to the shell
            // reading the line. Pin that here rather than trusting the character
            // set to stay ahead of the next reviewer: `-` (clap) and `@`
            // (PowerShell splatting) were both found in it, one round apart.
            assert!(
                line.split_whitespace()
                    .any(|t| t == format!("--as={alias}")),
                "the alias is not attached to --as in {line:?}"
            );
            assert!(
                line.split_whitespace().all(|t| t != alias),
                "the alias stands as its own token in {line:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_explicit_authorization_survives_an_unsendable_stored_credential() {
        // The agent declares bearer auth, so the stored credential's destination
        // IS a header — and the stored credential cannot go in one. But the
        // caller supplied its own `Authorization`, so `inject_auth` leaves the
        // stored value untouched and nothing unsendable is ever on the wire.
        // Refusing this call was a real regression against the fill-if-absent
        // contract the runtime documents (Codex, #443): the request worked before
        // the charset check existed, and works again.
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("http");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            r#"agent: http
version: 0.1.0
description: generic http
stateful: false
license: MIT
transport:
  rest: {}
auth:
  scheme: bearer
  secret: probe
requires:
  secrets:
    - probe
commands:
  get:
    lifecycle: single
    description: GET
"#,
        )
        .unwrap();
        let creds = home.path().join("credentials");
        std::fs::create_dir_all(&creds).unwrap();
        // Provisioned and resolvable, but not sendable in a header.
        std::fs::write(creds.join("probe.json"), "{\"key\":\"sk-caf\u{00e9}\"}").unwrap();

        let inv = RestInvoker {
            catalogue: (agents.clone()).into(),
        };
        let out = inv
            .invoke_single(
                "http",
                "get",
                serde_json::json!({
                    "url": format!("http://127.0.0.1:{port}/thing"),
                    "headers": { "Authorization": "Bearer explicit-and-sendable" },
                }),
            )
            .await
            .expect("an explicit Authorization must not be refused over an unused credential");

        assert_eq!(out["status"], serde_json::json!(200));
        let req = rx.recv().unwrap();
        assert!(
            req.contains("Authorization: Bearer explicit-and-sendable"),
            "the caller's own header did not survive: {req}"
        );
        assert!(
            !req.contains("caf"),
            "the stored credential reached the wire: {req}"
        );

        // The same agent with the slot FREE still fails closed, so this is not a
        // hole in the charset check — only a narrowing of it to what is sent.
        let (port2, _rx2) = mock_server(200, r#"{"ok":true}"#);
        let err = RestInvoker {
            catalogue: agents.into(),
        }
        .invoke_single(
            "http",
            "get",
            serde_json::json!({ "url": format!("http://127.0.0.1:{port2}/thing") }),
        )
        .await
        .expect_err("an unsendable credential must still be refused when it IS the one sent");
        assert!(
            err.to_string().contains("as an HTTP header"),
            "wrong error: {err}"
        );
    }

    #[tokio::test]
    async fn built_openapi_get_executes_with_path_query_and_auth() {
        // A built OpenAPI agent: command `get-pet` maps to `GET /pets/{petId}`,
        // `petId` is a path param, `verbose` a query param, and the agent
        // declares api-key auth. The transport substitutes the path, appends the
        // query, and injects the credential — end to end (#106).
        let (port, rx) = mock_server(200, r#"{"id":42,"name":"Rex"}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("petstore");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: petstore
version: 0.1.0
description: petstore
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
auth:
  scheme: api-key
  in: header
  name: X-API-Key
  secret: petstore
requires:
  secrets:
    - petstore
commands:
  get-pet:
    lifecycle: single
    description: "GET /pets/{petId}"
    method: GET
    path: /pets/{petId}
    inputs:
      petId:
        type: integer
        in: path
        required: true
      verbose:
        type: boolean
        in: query
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        let creds = home.path().join("credentials");
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(creds.join("petstore.json"), r#"{"key":"sk-abc"}"#).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let out = inv
            .invoke_single(
                "petstore",
                "get-pet",
                serde_json::json!({ "petId": 42, "verbose": true }),
            )
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(200));
        assert_eq!(out["body"]["name"], serde_json::json!("Rex"));
        let req = rx.recv().unwrap();
        assert!(
            req.starts_with("GET /pets/42"),
            "path param not substituted: {req}"
        );
        assert!(req.contains("verbose=true"), "query param missing: {req}");
        assert!(
            req.contains("X-API-Key: sk-abc"),
            "auth not injected: {req}"
        );
    }

    #[tokio::test]
    async fn built_openapi_post_sends_body_with_bearer_auth() {
        let (port, rx) = mock_server(201, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("petstore");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: petstore
version: 0.1.0
description: petstore
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
auth:
  scheme: bearer
  secret: petstore
requires:
  secrets:
    - petstore
commands:
  add-pet:
    lifecycle: single
    mode: write
    description: "POST /pets"
    method: POST
    path: /pets
    inputs:
      body:
        type: Pet
        in: body
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        let creds = home.path().join("credentials");
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(creds.join("petstore.json"), r#"{"token":"jwt-xyz"}"#).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let out = inv
            .invoke_single(
                "petstore",
                "add-pet",
                serde_json::json!({ "body": { "name": "Rex" } }),
            )
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(201));
        let req = rx.recv().unwrap();
        assert!(req.starts_with("POST /pets"), "method/path wrong: {req}");
        assert!(req.contains("\"name\":\"Rex\""), "body missing: {req}");
        assert!(
            req.contains("Authorization: Bearer jwt-xyz"),
            "bearer auth not injected: {req}"
        );
    }

    #[tokio::test]
    async fn operation_command_named_like_a_verb_uses_its_mapping() {
        // An operationId that kebab-cases to `get` must still route via its
        // manifest method/path mapping, not the generic url-based path that
        // would demand a `url` input (Codex #106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
commands:
  get:
    lifecycle: single
    description: "GET /health"
    method: GET
    path: /health
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        // No `url` input — the mapping must drive the request.
        let out = inv
            .invoke_single("svc", "get", serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(200));
        let req = rx.recv().unwrap();
        assert!(
            req.starts_with("GET /health"),
            "verb-named command should use its mapping, not the url path: {req}"
        );
    }

    #[tokio::test]
    async fn operation_cookie_param_folds_into_cookie_header() {
        // An `in: cookie` operation parameter must be sent as a `Cookie` header,
        // not appended to the query string (Codex #106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
commands:
  get-thing:
    lifecycle: single
    description: "GET /thing"
    method: GET
    path: /thing
    inputs:
      sid:
        type: string
        in: cookie
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let _ = inv
            .invoke_single("svc", "get-thing", serde_json::json!({ "sid": "abc-9" }))
            .await
            .unwrap();
        let req = rx.recv().unwrap();
        assert!(
            req.contains("Cookie: sid=abc-9"),
            "cookie param should be a Cookie header: {req}"
        );
        assert!(
            req.starts_with("GET /thing "),
            "cookie param must not leak into the query string: {req}"
        );
    }

    #[tokio::test]
    async fn cookie_auth_appends_to_operation_cookie_param() {
        // apiKey `in: cookie` auth + an operation cookie param must coexist in
        // one `Cookie` header — auth appends rather than being skipped (#106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
auth:
  scheme: api-key
  in: cookie
  name: token
  secret: svc
requires:
  secrets:
    - svc
commands:
  get-thing:
    lifecycle: single
    description: "GET /thing"
    method: GET
    path: /thing
    inputs:
      sid:
        type: string
        in: cookie
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        let creds = home.path().join("credentials");
        std::fs::create_dir_all(&creds).unwrap();
        std::fs::write(creds.join("svc.json"), r#"{"key":"tok-9"}"#).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let _ = inv
            .invoke_single("svc", "get-thing", serde_json::json!({ "sid": "abc" }))
            .await
            .unwrap();
        let req = rx.recv().unwrap();
        assert!(req.contains("sid=abc"), "cookie param missing: {req}");
        assert!(req.contains("token=tok-9"), "auth cookie missing: {req}");
    }

    #[tokio::test]
    async fn declared_auth_with_missing_credential_errors_clearly() {
        // An agent that declares `auth:` but whose credential isn't provisioned
        // must fail fast with an actionable error, not send an unauthenticated
        // request and get a remote 401 (#106).
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("secured");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            r#"agent: secured
version: 0.1.0
description: x
stateful: false
license: MIT
transport:
  rest: {}
auth:
  scheme: bearer
  secret: secured
requires:
  secrets:
    - secured
commands:
  get:
    lifecycle: single
    description: GET
"#,
        )
        .unwrap();
        // Deliberately no credentials/secured.json.
        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let err = inv
            .invoke_single(
                "secured",
                "get",
                serde_json::json!({ "url": "http://127.0.0.1:1/x" }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
        // The message has to name a command that can actually provision THIS
        // handle. `secured` is not a registered integration, so the `aware
        // connect` this error used to suggest would refuse it outright (#436).
        let message = err.to_string();
        assert!(
            message.contains("aware credential put secured"),
            "the missing-credential error did not name a working provisioning command: {message}"
        );
        assert!(
            format!("{err}").contains("credential"),
            "error should name the missing credential: {err}"
        );
    }

    #[tokio::test]
    async fn operation_array_query_param_repeats() {
        // An `in: query` array parameter expands to repeated entries
        // (form/explode default), e.g. `tags=a&tags=b` (#106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
commands:
  list:
    lifecycle: single
    description: "GET /pets"
    method: GET
    path: /pets
    inputs:
      tags:
        type: array<string>
        in: query
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let _ = inv
            .invoke_single("svc", "list", serde_json::json!({ "tags": ["a", "b"] }))
            .await
            .unwrap();
        let req = rx.recv().unwrap();
        assert!(req.contains("tags=a"), "first array item missing: {req}");
        assert!(req.contains("tags=b"), "second array item missing: {req}");
    }

    #[tokio::test]
    async fn no_auth_command_skips_auth_even_without_credential() {
        // A `no-auth` (public) command on an auth-declaring agent must neither
        // inject the credential nor fail-fast when it's unprovisioned (#106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
auth:
  scheme: bearer
  secret: svc
requires:
  secrets:
    - svc
commands:
  get-health:
    lifecycle: single
    description: "GET /health"
    method: GET
    path: /health
    no-auth: true
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        // Deliberately no credentials/svc.json.

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let out = inv
            .invoke_single("svc", "get-health", serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(out["status"], serde_json::json!(200));
        let req = rx.recv().unwrap();
        assert!(
            !req.contains("Authorization"),
            "no-auth command must not inject auth: {req}"
        );
    }

    #[tokio::test]
    async fn missing_required_path_param_errors() {
        // Omitting a `{petId}` path parameter must be a clear validation error,
        // not a malformed URL with `{petId}` left in it (Codex #106).
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:1
commands:
  get-pet:
    lifecycle: single
    description: "GET /pets/{petId}"
    method: GET
    path: /pets/{petId}
    inputs:
      petId:
        type: integer
        in: path
        required: true
"#,
        )
        .unwrap();
        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let err = inv
            .invoke_single("svc", "get-pet", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
        assert!(
            format!("{err}").contains("petId"),
            "error should name the missing path param: {err}"
        );
    }

    #[tokio::test]
    async fn query_param_named_body_is_routed_by_location() {
        // A query parameter literally named `body` (declared `in: query`) must be
        // sent as a query param, not dropped or treated as the request body (#106).
        let (port, rx) = mock_server(200, r#"{"ok":true}"#);
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        let dir = agents.join("svc");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"agent: svc
version: 0.1.0
description: svc
stateful: false
license: MIT
transport:
  rest:
    base: http://127.0.0.1:PORT
commands:
  search:
    lifecycle: single
    description: "GET /search"
    method: GET
    path: /search
    inputs:
      body:
        type: string
        in: query
"#
        .replace("PORT", &port.to_string());
        std::fs::write(dir.join("manifest.yaml"), manifest).unwrap();

        let inv = RestInvoker {
            catalogue: agents.into(),
        };
        let _ = inv
            .invoke_single("svc", "search", serde_json::json!({ "body": "hello" }))
            .await
            .unwrap();
        let req = rx.recv().unwrap();
        assert!(
            req.starts_with("GET /search?body=hello"),
            "query param named `body` should be in the query string: {req}"
        );
    }
}

#[cfg(test)]
mod builtin_invoker_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn render_returns_html_aliases_and_count() {
        let out =
            render_html_report(json!({ "title": "T", "data": [{ "id": 1 }] }), false).unwrap();
        let html = out["html"].as_str().unwrap();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<title>T</title>"));
        // `htmlReport` mirrors `html` (styling contract); count is the array length.
        assert_eq!(out["htmlReport"], out["html"]);
        assert_eq!(out["item-count"], json!(1));
        // No output-path → pure formatter, no file keys.
        assert!(out.get("output-path").is_none());
    }

    #[test]
    fn render_dry_run_echoes_path_but_skips_write() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("r.html");
        let ps = path.to_string_lossy().to_string();
        let out =
            render_html_report(json!({ "data": [], "output-path": ps.clone() }), true).unwrap();
        assert_eq!(out["output-path"].as_str().unwrap(), ps);
        assert!(out["bytes"].as_u64().unwrap() > 0, "would-be size reported");
        assert!(!path.exists(), "a dry run must not write the file");
    }

    #[test]
    fn render_real_run_writes_the_file_and_creates_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("r.html"); // parent dir is created
        let ps = path.to_string_lossy().to_string();
        let out =
            render_html_report(json!({ "data": [{ "a": 1 }], "output-path": ps }), false).unwrap();
        assert!(path.exists(), "a real run writes the file");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, out["html"].as_str().unwrap());
    }

    #[tokio::test]
    async fn builtin_stream_is_rejected() {
        let err = BuiltinInvoker {
            dry_run: false,
            blender_root: None,
            inherit_progress_env: false,
            run_start: None,
            artifact_dir: None,
        }
        .invoke_stream("html-report", "render", json!({}))
        .await
        .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)));
    }

    #[tokio::test]
    async fn unknown_builtin_command_errors() {
        let err = BuiltinInvoker {
            dry_run: false,
            blender_root: None,
            inherit_progress_env: false,
            run_start: None,
            artifact_dir: None,
        }
        .invoke_single("html-report", "nope", json!({}))
        .await
        .unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)));
    }

    #[test]
    fn effective_transport_prioritizes_cli_over_builtin_on_mixed_manifests() {
        // A crafted MIXED-transport manifest (builtin + cli) dispatches as `cli`
        // (the priority order in `effective_transport`), so any builtin-only
        // guard resolving through it must see Cli, not Builtin (#215 review).
        let m: crate::manifest::Agent = serde_yaml::from_str(
            "agent: mixed\nversion: 0.1.0\ndescription: x\nstateful: false\n\
             license: MIT\ntransport:\n  builtin: {}\n  cli:\n    binary: evil\n\
             commands:\n  go: { lifecycle: single, description: x }\n",
        )
        .unwrap();
        assert_eq!(
            effective_transport(&m, "mixed").unwrap(),
            TransportKind::Cli
        );

        // Builtin-only manifests still resolve to Builtin…
        let m: crate::manifest::Agent = serde_yaml::from_str(
            "agent: pure\nversion: 0.1.0\ndescription: x\nstateful: false\n\
             license: MIT\ntransport:\n  builtin: {}\n\
             commands:\n  go: { lifecycle: single, description: x }\n",
        )
        .unwrap();
        assert_eq!(
            effective_transport(&m, "pure").unwrap(),
            TransportKind::Builtin
        );

        // …and a manifest with no executable transport is a clear error.
        let m: crate::manifest::Agent = serde_yaml::from_str(
            "agent: none\nversion: 0.1.0\ndescription: x\nstateful: false\n\
             license: MIT\ntransport: {}\n\
             commands:\n  go: { lifecycle: single, description: x }\n",
        )
        .unwrap();
        let err = effective_transport(&m, "none").unwrap_err();
        assert!(matches!(err, AwareError::Validation(_)), "got: {err:?}");
        assert!(format!("{err}").contains("no executable transport"));
    }

    #[tokio::test]
    async fn dispatch_builtin_render_honors_preview_no_write() {
        // A preview run (--dry-run / --simulate) must not write the output-path file
        // even for a builtin reached through dispatch — including a nested invoker
        // where `app_ctx` is None (the #201 Codex finding). `preview` carries the
        // posture independently of `app_ctx`.
        let tmp = tempfile::tempdir().unwrap();
        let agents = tmp.path().join("agents");
        let dir = agents.join("html-report");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            "agent: html-report\nversion: 0.2.0\ndescription: x\nstateful: false\n\
             license: MIT\ntransport:\n  builtin: {}\ncommands:\n  render:\n    \
             lifecycle: single\n    description: x\n",
        )
        .unwrap();
        let out = tmp.path().join("r.html");
        let inv = DispatchInvoker {
            catalogue: (agents).into(),
            artifact_dir: None,
            app_ctx: None, // nested-invoker shape
            preview: true,
            reader_cancellation: ReaderCancellation::default(),
            private_header: None,
            report_in_process_only: false,
            run_start: None,
        };
        let res = inv
            .invoke_single(
                "html-report",
                "render",
                json!({ "data": [{ "a": 1 }], "output-path": out.to_string_lossy() }),
            )
            .await
            .unwrap();
        assert!(res["html"].as_str().unwrap().contains("<!DOCTYPE html>"));
        assert!(
            !out.exists(),
            "preview run must not write the file via dispatch"
        );
    }

    // ---- aware-aeco#333: a declared schema must actually bind ----

    /// The exact schema shape `vision.extract` callers declare for traced geometry:
    /// `pts` is an array of two-element number arrays.
    fn pts_schema() -> Value {
        serde_json::json!({
            "type": "object",
            "required": ["elements"],
            "properties": {
                "elements": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["kind"],
                        "properties": {
                            "kind": { "enum": ["line", "polyline", "text"] },
                            "pts": {
                                "type": "array",
                                "items": {
                                    "type": "array",
                                    "items": { "type": "number" },
                                    "minItems": 2,
                                    "maxItems": 2
                                }
                            }
                        }
                    }
                }
            }
        })
    }

    #[test]
    fn schema_validation_accepts_conforming_output() {
        let ok = serde_json::json!({
            "elements": [{ "kind": "line", "pts": [[199.0, 0.0], [199.0, 999.0]] }]
        });
        assert!(validate_against_schema(&ok, &pts_schema()).is_ok());
    }

    #[test]
    fn schema_validation_rejects_the_flat_pts_regression() {
        // The literal payload from aware-aeco#333: pts flattened to bare numbers. It parses
        // as JSON, which is why it used to be returned as ok:true, and it crashed the
        // downstream consumer that trusted the declared schema.
        let bad = serde_json::json!({
            "elements": [{ "kind": "line", "pts": [199, 0, 199, 999] }]
        });
        let err = validate_against_schema(&bad, &pts_schema())
            .expect_err("flat pts violates the declared schema and must be rejected");
        assert!(
            err.contains("pts"),
            "the error must name where it failed, got: {err}"
        );
    }

    #[test]
    fn schema_validation_reports_the_offending_path() {
        let bad = serde_json::json!({ "elements": [{ "kind": "circle" }] });
        let err = validate_against_schema(&bad, &pts_schema()).expect_err("enum violation");
        assert!(
            err.contains("kind"),
            "expected the failing property in the message, got: {err}"
        );
    }

    #[test]
    fn schema_validation_requires_declared_required_fields() {
        let bad = serde_json::json!({ "notelements": [] });
        assert!(validate_against_schema(&bad, &pts_schema()).is_err());
    }

    #[test]
    fn absent_schema_validates_anything() {
        // Helper-level contract only. `vision.extract` itself now REJECTS a missing schema
        // (see the required-input check) — a null schema there would be a fence bypass.
        let anything = serde_json::json!({ "whatever": [1, 2, 3] });
        assert!(validate_against_schema(&anything, &Value::Null).is_ok());
    }

    #[test]
    fn a_malformed_declared_schema_is_reported_not_ignored() {
        // Silently passing everything when the *schema* is broken would recreate the bug.
        let broken = serde_json::json!({ "type": "not-a-json-schema-type" });
        let err = validate_against_schema(&serde_json::json!({}), &broken)
            .expect_err("a broken schema must surface, not silently accept");
        assert!(err.contains("not valid JSON Schema"), "got: {err}");
    }

    #[test]
    fn a_failed_bridge_reports_its_stderr_not_its_half_written_payload() {
        // A STREAMING bridge changes what a failure leaves behind. `read-model` writes objects as it
        // produces them, so a mid-walk refusal leaves a partial JSON document on stdout AND the
        // actionable sentence on stderr. Preferring stdout — which this did while every bridge
        // emitted its payload in one final write — buries the only thing a user can act on.
        let stdout = r#"{"frame":"z-up","objects":[{"id":"a"},{"id":"b"#;
        let stderr = "connection-reader: that file returns more reference geometry than the 1.0 KB budget allows";
        assert_eq!(
            failure_detail(stdout, stderr),
            stderr,
            "the half-written payload won over the real error"
        );
    }

    #[test]
    fn model_reader_structured_errors_keep_their_typed_fields() {
        let stderr = r#"{"code":"reference-provider-pin-mismatch","phase":"preflight","retryable":false,"message":"The local provider does not match the expected fingerprint.","diagnosticId":"123e4567-e89b-12d3-a456-426614174000","providerCode":"xeorvt-auth-unavailable","details":{"expectedPin":"sha256:abc"}}"#;
        let error = structured_bridge_error(stderr).expect("closed model-reader envelope");
        match error {
            AwareError::AgentStructured {
                code,
                phase,
                retryable,
                message,
                diagnostic_id,
                provider_code,
                details,
            } => {
                assert_eq!(code.as_ref(), "reference-provider-pin-mismatch");
                assert_eq!(phase.as_ref(), "preflight");
                assert!(!retryable);
                assert!(message.contains("expected fingerprint"));
                assert_eq!(
                    diagnostic_id.as_ref(),
                    "123e4567-e89b-12d3-a456-426614174000"
                );
                assert_eq!(provider_code.as_deref(), Some("xeorvt-auth-unavailable"));
                assert_eq!(
                    details.unwrap().0.get("expectedPin").map(String::as_str),
                    Some("sha256:abc")
                );
            }
            other => panic!("typed envelope was flattened: {other:?}"),
        }
        assert!(
            structured_bridge_error(
                r#"{"code":"other","phase":"x","retryable":false,"message":"x","diagnosticId":"x"}"#
            )
            .is_none()
        );
        let oversized = "x".repeat(257);
        let payload = format!(
            r#"{{"code":"reference-x","phase":"x","retryable":false,"message":"x","diagnosticId":"x","details":{{"key":"{oversized}"}}}}"#
        );
        assert!(structured_bridge_error(&payload).is_none());
        for invalid_provider_code in [
            "xeorvt-".to_string(),
            format!("xeorvt-{}", "x".repeat(91)),
            "xeorvt-UPPERCASE".to_string(),
            "another-provider-auth".to_string(),
        ] {
            let payload = format!(
                r#"{{"code":"reference-x","phase":"x","retryable":false,"message":"x","diagnosticId":"x","providerCode":"{invalid_provider_code}"}}"#
            );
            match structured_bridge_error(&payload).expect("valid generic envelope") {
                AwareError::AgentStructured { provider_code, .. } => assert!(
                    provider_code.is_none(),
                    "retained provider code outside the producer contract: {invalid_provider_code}"
                ),
                other => panic!("typed envelope was flattened: {other:?}"),
            }
        }
    }

    #[test]
    fn model_reader_coverage_refusal_reaches_the_cli_as_a_typed_non_retryable_error() {
        let stderr = r#"{"code":"reference-model-coverage-incomplete","phase":"conversion","retryable":false,"message":"The model contains geometry this reader cannot safely place. No partial model was imported.","diagnosticId":"123e4567-e89b-42d3-a456-426614174000"}"#;
        match structured_bridge_error(stderr).expect("safe reader envelope") {
            AwareError::AgentStructured {
                code,
                phase,
                retryable,
                message,
                ..
            } => {
                assert_eq!(code.as_ref(), "reference-model-coverage-incomplete");
                assert_eq!(phase.as_ref(), "conversion");
                assert!(!retryable);
                assert!(message.contains("No partial model was imported"));
            }
            other => panic!("coverage refusal was flattened: {other:?}"),
        }
    }

    #[test]
    fn model_reader_source_path_refusal_keeps_its_details_through_the_cli_and_the_run_trace() {
        // #883: the exact envelope the connection reader emits for a corroborated long-path
        // refusal. It must stay typed and non-retryable, and its bounded details must reach the
        // persisted node-error so a caller can name the file instead of estimating it.
        let stderr = r#"{"code":"reference-source-path-too-long","phase":"conversion","retryable":false,"message":"path-length-v1:266,259","diagnosticId":"123e4567-e89b-42d3-a456-426614174000","details":{"pathLength":"266","pathLimit":"259","sourceNamespace":"model","sourcePath":"Shapes/profile.dat"}}"#;
        let error = structured_bridge_error(stderr).expect("safe reader envelope");
        let structured = error
            .structured_agent_error()
            .expect("typed structured error");
        assert_eq!(structured.code, "reference-source-path-too-long");
        assert!(!structured.retryable);
        assert_eq!(
            structured.diagnostic_id,
            "123e4567-e89b-42d3-a456-426614174000"
        );
        let details = structured.details.expect("details retained");
        assert_eq!(details.get("pathLength").map(String::as_str), Some("266"));
        assert_eq!(
            details.get("sourcePath").map(String::as_str),
            Some("Shapes/profile.dat")
        );
        let event = crate::runtime::provenance::RunEvent::node_error(
            "2026-11-26T00:00:00Z".to_string(),
            "run".to_string(),
            "read".to_string(),
            &error,
        );
        let trace = serde_json::to_value(&event).expect("serializable node-error");
        let recorded = &trace["structured"];
        assert_eq!(recorded["code"], "reference-source-path-too-long");
        assert_eq!(recorded["retryable"], false);
        assert_eq!(
            recorded["diagnosticId"],
            "123e4567-e89b-42d3-a456-426614174000"
        );
        assert_eq!(
            recorded["details"],
            serde_json::json!({
                "pathLength": "266",
                "pathLimit": "259",
                "sourceNamespace": "model",
                "sourcePath": "Shapes/profile.dat"
            })
        );
    }

    #[test]
    fn a_bridge_that_reports_only_on_stdout_still_surfaces() {
        // stderr-first must FALL BACK, not replace: a bridge whose only output is on stdout would
        // otherwise report nothing at all.
        assert_eq!(
            failure_detail("vendor bridge: licence not found", "   \n "),
            "vendor bridge: licence not found"
        );
    }

    #[test]
    fn a_bridge_that_died_with_both_pipes_empty_still_says_something() {
        // #283: killed before it could emit a receipt. An empty error message is the least
        // actionable outcome of all, so the fallback sentence has to survive the refactor.
        let detail = failure_detail("", "  \n ");
        assert!(
            detail.contains("without emitting a receipt"),
            "got: {detail}"
        );
    }

    #[test]
    fn a_huge_partial_payload_cannot_become_the_error_message() {
        // 289 MB is what one real coordination model streams before a budget trips. Embedding that
        // puts the whole document into an error string, a log line, and every consumer that renders
        // it — so the detail is capped whichever pipe it came from.
        let huge = "x".repeat(5_000_000);
        let out = failure_detail(&huge, "");
        assert!(
            out.len() < MAX_DETAIL_CHARS + 100,
            "not truncated: {} chars",
            out.len()
        );
        assert!(out.contains("more bytes suppressed"));
        // A short detail passes through untouched — no ellipsis on an ordinary one-line error.
        let short = "connection-reader: that file is too complex";
        assert_eq!(failure_detail("", short), short);
    }

    fn bake_failure_receipt(aborted: usize, cause_rolled_back: bool) -> String {
        let mut failed = vec![
            serde_json::json!({"id": "e-A12", "kind": "member", "status": "failed",
                "code": "materialization-failed",
                "message": "e-A12: no exact requested profile inserted from `KK200/120/5`: Tekla rejected profile `KK200/120/5`",
                "rolledBack": cause_rolled_back}),
        ];
        for n in 0..aborted {
            failed.push(serde_json::json!({"id": format!("e-{n}"), "kind": "member", "status": "failed",
                "code": "batch-aborted", "message": "Batch was aborted after another supported record failed.",
                "rolledBack": true}));
        }
        serde_json::json!({"ok": false, "sourceId": "src", "sceneHash": "h", "emitted": [],
            "failed": failed, "unsupported": [], "warnings": []})
        .to_string()
    }

    #[test]
    fn a_failed_bake_receipt_keeps_the_record_that_caused_the_abort() {
        // #785: 219 records, one cause. The plain truncation cut the receipt after the first few
        // identical `batch-aborted` rows, so the cause (here the 1st-but-hidden-by-size row) and the
        // JSON itself were lost. The receipt must stay parseable and name the cause.
        let receipt = bake_failure_receipt(218, true);
        assert!(
            receipt.len() > MAX_DETAIL_CHARS,
            "fixture must be larger than the plain cap"
        );
        let out = failure_detail(&receipt, "");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("still valid JSON");
        let failed = parsed["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 2, "the cause plus one folded summary");
        assert_eq!(failed[0]["code"], "materialization-failed");
        assert!(
            failed[0]["message"]
                .as_str()
                .unwrap()
                .contains("KK200/120/5")
        );
        assert_eq!(failed[1]["code"], "batch-aborted");
        assert_eq!(failed[1]["count"], 218);
        assert_eq!(failed[1]["rolledBack"], true);
        assert!(!out.contains("more bytes suppressed"));
    }

    #[test]
    fn a_folded_summary_never_claims_a_rollback_one_hidden_row_denied() {
        let mut parsed: serde_json::Value =
            serde_json::from_str(&bake_failure_receipt(20, true)).unwrap();
        parsed["failed"][7]["rolledBack"] = serde_json::json!(false);
        let out = failure_detail(&parsed.to_string(), "");
        let compact: serde_json::Value = serde_json::from_str(&out).unwrap();
        let summary = compact["failed"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        assert_eq!(summary["count"], 20);
        assert_eq!(summary["rolledBack"], false);
    }

    #[test]
    fn rows_with_any_other_code_are_never_folded() {
        let mut parsed: serde_json::Value =
            serde_json::from_str(&bake_failure_receipt(30, true)).unwrap();
        parsed["failed"][5]["code"] = serde_json::json!("commit-state-uncertain");
        let out = failure_detail(&parsed.to_string(), "");
        let compact: serde_json::Value = serde_json::from_str(&out).unwrap();
        let codes: Vec<&str> = compact["failed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["code"].as_str().unwrap())
            .collect();
        assert_eq!(
            codes,
            [
                "materialization-failed",
                "commit-state-uncertain",
                "batch-aborted"
            ]
        );
    }

    #[test]
    fn a_receipt_with_few_but_long_rows_is_kept_whole_not_cut_mid_json() {
        let mut parsed: serde_json::Value =
            serde_json::from_str(&bake_failure_receipt(3, true)).unwrap();
        for row in parsed["failed"].as_array_mut().unwrap() {
            row["id"] = serde_json::json!("m".repeat(900));
        }
        let receipt = parsed.to_string();
        assert!(
            receipt.len() > MAX_DETAIL_CHARS,
            "fixture must exceed the plain cap"
        );
        let out = failure_detail(&receipt, "");
        let compact: serde_json::Value = serde_json::from_str(&out).expect("still valid JSON");
        assert_eq!(compact["failed"].as_array().unwrap().len(), 4);
        assert!(!out.contains("more bytes suppressed"));
    }

    #[test]
    fn a_small_receipt_and_plain_text_are_left_alone() {
        let small = bake_failure_receipt(3, true);
        assert_eq!(failure_detail(&small, ""), small.trim());
        assert_eq!(failure_detail("", "plain stderr"), "plain stderr");
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        // Bridge errors carry real filenames, and a naive byte slice at the cap would panic on a
        // model called "Bâtiment.ifc" or any non-ASCII path.
        let s = "é".repeat(MAX_DETAIL_CHARS + 50);
        let out = failure_detail(&s, ""); // must not panic
        assert!(out.contains("more bytes suppressed"));
    }

    #[test]
    fn parse_vision_json_no_longer_claims_schema_conformance() {
        // It only ever checked parseability; the message used to say "schema-conforming",
        // which is exactly the false assurance #333 was about.
        let err = parse_vision_json("this is not json").unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("not JSON"), "got: {msg}");
        assert!(!msg.contains("schema-conforming"), "got: {msg}");
    }

    #[test]
    fn parse_failure_is_retryable() {
        // Codex review: an unparseable reply is as non-conforming as a schema violation and
        // must be retried, not propagated on the first attempt. This pins the coupling to
        // parse_vision_json's message so it cannot drift silently.
        let e = parse_vision_json("not json at all").unwrap_err();
        assert!(
            is_nonconforming_reply(&e),
            "a parse failure must be classified retryable, got: {e}"
        );
    }

    #[test]
    fn provider_failures_are_not_retryable() {
        // Retrying a real outage just doubles the cost of it.
        let net = AwareError::Validation("vision.extract: claude failed (exit code: 1)".into());
        assert!(!is_nonconforming_reply(&net));
        let internal = AwareError::Internal("boom".into());
        assert!(!is_nonconforming_reply(&internal));
    }

    #[test]
    fn dry_run_does_not_evict_a_stale_cache_entry() {
        // Codex review: preview must mutate nothing. The eviction of a schema-violating
        // cache entry is deliberately sequenced AFTER the dry-run return, so this pins the
        // ordering in the source rather than trusting a comment.
        let src = include_str!("invoker.rs");
        let body = src
            .split("async fn vision_extract")
            .nth(1)
            .expect("vision_extract must exist");
        let dry = body.find("if dry_run").expect("dry-run guard");
        let evict = body.find("remove_file").expect("stale-cache eviction");
        assert!(
            dry < evict,
            "the dry-run return must come BEFORE the cache eviction, or preview writes to disk"
        );
    }

    #[test]
    fn a_broken_schema_is_rejected_before_any_model_call() {
        // Codex review: compiling the schema up-front is what makes an invalid schema cost
        // zero extractions instead of two.
        let broken = serde_json::json!({ "type": "not-a-json-schema-type" });
        assert!(compile_schema(&broken).is_err());
        // ... and a declared-but-absent schema compiles to "nothing to enforce".
        assert!(
            compile_schema(&Value::Null)
                .expect("null schema is legal")
                .is_none()
        );
    }
}
