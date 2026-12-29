//! `aware agent ...` — manage installed agents.
//!
//! Phase v0.1 (read-only): `list`, `describe`, `skill`.
//! Phase v0.2 (install + validate): `install`, `uninstall`, `update`,
//!   `validate`, `publish`.

use crate::install::local::{InstallMode, InstallOutcome, LocalStage};
use std::time::Instant;

use clap::Subcommand;
use serde::Serialize;

use crate::context::Context;
use crate::envelope;
use crate::error::AwareError;
use crate::install::{local::InstallExpect, ops, swap, uninstall::UninstallOutcome};
use crate::manifest::agent::Agent;
use crate::manifest::loader::discover_agents;
use crate::plugins::claude_code::Refresh;
use crate::registry::catalog::{self, Catalog};
use crate::registry::fetch::fetch_catalog;
use crate::render::table::Table;
use crate::runtime::invoker::{TransportKind, dispatch_transport};

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// Print a table of installed agents.
    List,
    /// Print an agent's manifest summary + skill index + command list.
    ///
    /// Reads the INSTALLED agent; pass `--available` (or describe an agent that
    /// isn't installed) to read it from the registry catalog instead.
    Describe {
        /// Agent id (e.g. `tekla`, `trimble-connect`).
        agent: String,
        /// Describe a not-yet-installed agent from the registry catalog.
        #[arg(long)]
        available: bool,
    },
    /// Print a skill's content.
    Skill {
        /// Agent id.
        agent: String,
        /// Skill filename (e.g. `drawing-identity.md`) or skill name from frontmatter.
        skill: String,
    },
    /// Install an agent from the registry or a local path. (v0.2)
    Install {
        /// Agent spec (`<name>[@version]`) or a local folder path.
        spec: String,
        /// Store a local folder or exact registry release without installing it.
        #[arg(long)]
        store_only: bool,
        /// Replace the installed copy of this local agent atomically.
        #[arg(long, requires = "expect_previous", conflicts_with = "store_only")]
        replace: bool,
        /// Replace only a working copy with this tree digest.
        #[arg(long, requires = "replace", value_parser = parse_tree_digest)]
        expect_previous: Option<String>,
        /// Replace only this home install generation.
        #[arg(long, requires = "replace")]
        expect_generation: Option<u64>,
        /// Require this agent id in the staged local manifest.
        #[arg(long)]
        expect_agent: Option<String>,
        /// Require this digest of the staged local tree.
        #[arg(long, value_parser = parse_tree_digest)]
        expect_digest: Option<String>,
        /// Record the terminal outcome under this operation id.
        #[arg(long, allow_hyphen_values = true)]
        op_id: Option<String>,
    },
    /// Uninstall an agent. (v0.2)
    Uninstall {
        agent: String,
        /// Remove only a working copy with this tree digest.
        #[arg(long, value_parser = parse_tree_digest)]
        expect_digest: Option<String>,
        /// Remove only this home install generation.
        #[arg(long)]
        expect_generation: Option<u64>,
        /// Record the terminal outcome under this operation id.
        #[arg(long, allow_hyphen_values = true)]
        op_id: Option<String>,
    },
    /// Recover and read an agent operation receipt.
    Op {
        #[arg(allow_hyphen_values = true)]
        op_id: String,
    },
    /// Re-pull an agent — the newest version, or a named one. (v0.2)
    ///
    /// `aware agent update <id>` pulls the newest release;
    /// `aware agent update <id>@<version>` reaches a specific one, including an
    /// OLDER one (#363). The swap is atomic either way: the new copy is fetched
    /// and validated before the installed one is touched, so naming a version
    /// the registry does not have leaves the existing install alone.
    ///
    /// Pass `--all` to update every installed agent instead of a single one.
    /// The `<agent>` argument is required unless `--all` is used, and `--all`
    /// takes no version.
    Update {
        /// Agent to update, as `<id>` or `<id>@<version>`. Omit when `--all` is set.
        agent: Option<String>,
        /// Update every installed agent.
        #[arg(long)]
        all: bool,
        /// Replace an agent even when it was installed from a local folder.
        ///
        /// `update` refuses those by default: the registry's copy would overwrite work that
        /// exists nowhere else (#370). Pass this when taking the registry's version is what you
        /// actually want.
        ///
        /// With `--all` it means something different, deliberately: the local installs are
        /// SKIPPED and named, and everything else updates (#374). One id plus this flag is a
        /// decision about that agent; `--all` plus this flag would be a blanket waiver over a
        /// set you cannot see.
        #[arg(long)]
        force: bool,
    },
    /// Validate an agent folder against the agent-spec. (v0.2)
    Validate {
        /// Path to an agent folder containing manifest.yaml.
        path: std::path::PathBuf,
    },
    /// Validate an agent and stage its local registry entry for review.
    Publish {
        path: std::path::PathBuf,
        /// Full commit SHA already merged into the base branch.
        #[arg(long)]
        commit: Option<String>,
        /// Registry SemVer key when it differs from the pinned manifest version.
        #[arg(long, requires = "commit")]
        release_key: Option<String>,
    },

    /// Browse ALL available agents from the registry catalog (not just installed).
    Catalog,
    /// Search available agents by functionality — name, description, commands, skills.
    Search {
        /// Free-text query; whitespace-separated terms (case-insensitive substring).
        query: String,
        /// Bias matching to command names/methods only ("does an agent DO this?").
        #[arg(long)]
        capability: bool,
    },
    /// Check whether an agent exposes a capability (a command/method/skill).
    ///
    /// Scriptable checkpoint: prints the matching command(s)/skill(s) and exits 0
    /// if found, non-zero if not. Reads the catalog, so it works for not-yet-
    /// installed agents.
    Has {
        /// Agent id.
        agent: String,
        /// Capability to look for (a command name, HTTP method, or skill).
        capability: String,
    },
    /// Regenerate `registry-catalog.json` from the index × on-disk manifests.
    ///
    /// Run inside an aware checkout (one containing `registry-index.json`). The
    /// catalog is the searchable sidecar powering `catalog`/`search`/`has`/
    /// `describe --available`.
    Reindex {
        /// Verify the on-disk catalog is current without writing it (CI). Exit
        /// non-zero if stale.
        #[arg(long)]
        check: bool,
    },
    /// List the runs in progress and the stored tool versions each one is
    /// using (#627 run leases), plus leases left by runs that ended without
    /// releasing them. Read-only.
    Leases,

    /// Remove the stored tool versions nothing needs any more (#629). A dry
    /// run by default: it lists what `--apply` would remove. Removes only what
    /// `aware agent refs` calls removable, and nothing at all while that table
    /// is incomplete (`E_AGENT_GC_REFS_INCOMPLETE`). Waits for no run: when
    /// the store is busy it reports `deferred: store-busy`. With `--json` the
    /// data is schema `aware.agent-gc/v1`.
    Gc {
        /// Remove, rather than list.
        #[arg(long)]
        apply: bool,
        /// How long an unreferenced version is kept after it was last needed
        /// (`<n>{s,m,h,d}`). Default: `agent-store.recovery-window` in
        /// config.yaml, else 30d.
        #[arg(long = "recovery-window", value_name = "DURATION")]
        recovery_window: Option<String>,
        /// Only versions of this agent.
        #[arg(long)]
        agent: Option<String>,
        /// Only this one version, `<agent>@sha256:<hex>`; refused, with what
        /// still needs it, when anything does.
        #[arg(long, value_name = "AGENT@DIGEST", conflicts_with = "agent")]
        only: Option<String>,
        /// How long `--apply` waits for runs and installs to let go of the
        /// store (`<n>{s,m,h,d}`; default 0s).
        #[arg(long, value_name = "DURATION")]
        wait: Option<String>,
    },

    /// The stored tool versions and what still needs each one (#629): the
    /// working copy, an approved lock, a migration candidate, an archived
    /// approval, a run in progress, or nothing, so that `aware agent gc` may
    /// remove it once the recovery window has passed. Read-only. With `--json`
    /// the data is schema `aware.agent-refs/v1`; `complete: false` lists what
    /// could not be read, and GC removes nothing while it is so.
    Refs {
        /// How long an unreferenced version is kept after it was last needed
        /// (`<n>{s,m,h,d}`). Default: `agent-store.recovery-window` in
        /// config.yaml, else 30d.
        #[arg(long = "recovery-window", value_name = "DURATION")]
        recovery_window: Option<String>,
        #[command(subcommand)]
        action: Option<RefsAction>,
    },

    /// Invoke an installed agent's command directly, outside a workflow.
    /// (#215, #711)
    ///
    /// Works for `builtin` agents (in-process pure functions, e.g. `ui.validate`
    /// or `html-report.render`) and for `rest` agents, which run through the same
    /// request path a workflow node uses (base URL, regional routing, auth header,
    /// token refresh) and print the node output `{status, headers, body}`. Only
    /// inputs the command declares are accepted (see `aware agent describe
    /// <agent> --json`), and a redirect is returned as the response, never
    /// followed. `cli` and `app` transports are not supported: compose a `.flo`
    /// app and run it.
    Invoke {
        /// Agent id (must be installed, with a `builtin` or `rest` transport).
        agent: String,
        /// Command name (e.g. `validate`, `catalog`, `render`).
        command: String,
        /// Command inputs as a JSON object string, or `@path/to/file.json`.
        /// Defaults to `{}`.
        #[arg(long)]
        inputs: Option<String>,
        /// REST agents: the credential slot to use, as connected with
        /// `aware connect <integration> --as <alias>`. Omitted: the default slot.
        #[arg(long = "as", value_name = "ALIAS")]
        r#as: Option<String>,
    },

    /// Run an installed agent's declared connection probe, for real (#617).
    ///
    /// A probe is the one fixed, read-only call an agent declares in its
    /// manifest's `probe:` block to prove the connection reaches the real host
    /// or account. Nothing raw leaves AWARE: a failure is a code and a fixed
    /// sentence, success only the declared report strings. With `--json` the
    /// result is the standard envelope; `data` is schema `aware.agent-probe/v1`.
    Probe {
        /// Agent id (must be installed and declare a `probe:` block).
        agent: String,
        /// Account alias: use exactly the slot `<handle>.<alias>`, never another.
        #[arg(long = "as")]
        r#as: Option<String>,
        /// Confirms where the probe may go. Must equal the probe's declared
        /// `rest.origin` exactly. Required for a custom-handle credential and
        /// for a loopback origin (`http://127.0.0.1:<port>`, `[::1]`); a
        /// registered integration never reaches loopback.
        #[arg(long = "allow-origin")]
        allow_origin: Option<String>,
        /// Refuse (E_CREDENTIAL_CHANGED) unless the credential slot still has
        /// this generation — checked before the credential is attached.
        #[arg(long = "expect-generation")]
        expect_generation: Option<String>,
        /// Refuse (E_PROBE_CHANGED) unless the installed manifest's SHA-256 is
        /// still this value — the `manifestSha256` `agent describe --json`
        /// reports (64 lowercase hex). Checked before anything runs: no bridge
        /// is spawned, no request sent, no credential read (#621).
        #[arg(
            long = "expect-manifest",
            value_name = "SHA256",
            value_parser = crate::runtime::probe::parse_expected_manifest
        )]
        expect_manifest: Option<String>,
        /// Probe the verified store package for this working-copy digest.
        #[arg(long, value_parser = parse_tree_digest)]
        expect_digest: Option<String>,
        /// Deadline for the whole probe, 1000..=60000 ms.
        #[arg(
            long = "timeout-ms",
            default_value_t = crate::runtime::probe::DEFAULT_TIMEOUT_MS,
            value_parser = clap::value_parser!(u64).range(
                crate::runtime::probe::MIN_TIMEOUT_MS..=crate::runtime::probe::MAX_TIMEOUT_MS
            )
        )]
        timeout_ms: u64,
    },

    /// Describe a reviewed, read-only, account-bound call and the account slot
    /// it would use (#618). The account is verified live with its provider:
    /// `data` is schema `aware.agent-call-capability/v1`. Reviewed today:
    /// `google-workspace list-files`, `gmail.search` and the Gmail reads
    /// (`gmail.labels.list`, `gmail.list-message-ids`, `gmail.get-message`), the `microsoft-365` reads
    /// (`list-folder`, `get-drive-item`, `outlook.mail.search`, Planner,
    /// SharePoint lists, the Teams reads, the Excel reads,
    /// `get-shared-item` and the Outlook folder reads).
    CallCapabilities {
        /// Agent id.
        agent: String,
        /// Command name.
        command: String,
        /// Account alias: describe exactly the slot `<integration>.<alias>`,
        /// never another.
        #[arg(long = "as")]
        r#as: Option<String>,
        /// Deadline for the whole verb, 1000..=60000 ms.
        #[arg(
            long = "timeout-ms",
            default_value_t = crate::runtime::agent_call::DEFAULT_TIMEOUT_MS,
            value_parser = clap::value_parser!(u64).range(
                crate::runtime::agent_call::MIN_TIMEOUT_MS..=crate::runtime::agent_call::MAX_TIMEOUT_MS
            )
        )]
        timeout_ms: u64,
    },

    /// Run one reviewed, read-only, account-bound call, single-shot (#618).
    ///
    /// Every field — agent, command, the account binding the caller reviewed,
    /// inputs, limits — crosses one private request file (schema
    /// `aware.agent-call/v1`). The account is re-verified with its provider
    /// (Google or Microsoft) before the read, with no fallback to another
    /// account; no token leaves AWARE.
    /// `data` is schema `aware.agent-call-record/v1`.
    Call {
        /// `@<path>` to the request JSON file (at most 64 KiB).
        request: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum RefsAction {
    /// The folders AWARE searches for approved locks besides its own `apps/`
    /// (a front door registers where it keeps its workflows).
    Roots {
        #[command(subcommand)]
        action: RootsAction,
    },
}

#[derive(Subcommand, Debug)]
pub enum RootsAction {
    /// Register a folder; its locks then keep the versions they pin.
    Add {
        dir: std::path::PathBuf,
        /// Who registered it (e.g. `floless`).
        #[arg(long)]
        label: Option<String>,
    },
    /// Unregister a folder (it need not exist any more).
    Remove { dir: std::path::PathBuf },
    /// List the registered folders.
    List,
}

pub async fn dispatch(cmd: AgentCommand, ctx: &Context) -> Result<(), AwareError> {
    match cmd {
        AgentCommand::List => list(ctx),
        AgentCommand::Describe { agent, available } => describe(ctx, &agent, available),
        AgentCommand::Skill { agent, skill } => skill_cmd(ctx, &agent, &skill),
        AgentCommand::Install {
            spec,
            store_only,
            replace: _,
            expect_previous,
            expect_generation,
            expect_agent,
            expect_digest,
            op_id,
        } => install(
            ctx,
            &spec,
            if let Some(previous) = expect_previous.as_deref() {
                InstallMode::Replace {
                    previous,
                    generation: expect_generation,
                }
            } else if store_only {
                InstallMode::StoreOnly
            } else {
                InstallMode::Install
            },
            InstallExpect {
                agent: expect_agent.as_deref(),
                digest: expect_digest.as_deref(),
            },
            op_id.as_deref(),
        ),
        AgentCommand::Uninstall {
            agent,
            expect_digest,
            expect_generation,
            op_id,
        } => uninstall(
            ctx,
            &agent,
            expect_digest.as_deref(),
            expect_generation,
            op_id.as_deref(),
        ),
        AgentCommand::Op { op_id } => op_cmd(ctx, &op_id),
        AgentCommand::Update { agent, all, force } => update(ctx, agent.as_deref(), all, force),
        AgentCommand::Validate { path } => validate_cmd(ctx, &path),
        AgentCommand::Publish {
            path,
            commit,
            release_key,
        } => publish(&path, commit.as_deref(), release_key.as_deref()),
        AgentCommand::Catalog => catalog_cmd(ctx),
        AgentCommand::Search { query, capability } => search_cmd(ctx, &query, capability),
        AgentCommand::Has { agent, capability } => has_cmd(ctx, &agent, &capability),
        AgentCommand::Reindex { check } => reindex(ctx, check),
        AgentCommand::Leases => leases_cmd(ctx),
        AgentCommand::Gc {
            apply,
            recovery_window,
            agent,
            only,
            wait,
        } => gc_cmd(
            ctx,
            apply,
            recovery_window.as_deref(),
            agent,
            only.as_deref(),
            wait.as_deref(),
        ),
        AgentCommand::Refs {
            recovery_window,
            action,
        } => match action {
            None => refs_cmd(ctx, recovery_window.as_deref()),
            Some(RefsAction::Roots { action }) => roots_cmd(ctx, action),
        },
        AgentCommand::Invoke {
            agent,
            command,
            inputs,
            r#as,
        } => invoke_cmd(ctx, &agent, &command, inputs.as_deref(), r#as.as_deref()).await,
        AgentCommand::Probe {
            agent,
            r#as,
            allow_origin,
            expect_generation,
            expect_manifest,
            expect_digest,
            timeout_ms,
        } => {
            let options = crate::runtime::probe::ProbeOptions {
                alias: r#as,
                allow_origin,
                expect_generation,
                expect_manifest,
                expect_digest,
                timeout: std::time::Duration::from_millis(timeout_ms),
            };
            probe_cmd(ctx, &agent, &options).await
        }
        AgentCommand::CallCapabilities {
            agent,
            command,
            r#as,
            timeout_ms,
        } => {
            let started = Instant::now();
            let outcome = crate::runtime::agent_call::capabilities(
                &ctx.paths.aware_home,
                &agent,
                &command,
                r#as.as_deref(),
                std::time::Duration::from_millis(timeout_ms),
            )
            .await;
            finish_call(
                ctx,
                "agent call-capabilities",
                &agent,
                &command,
                started,
                outcome,
            )
        }
        AgentCommand::Call { request } => {
            let started = Instant::now();
            let parsed = read_call_request(&request);
            let (agent, command) = match &parsed {
                Ok(request) => (request.agent().to_string(), request.command().to_string()),
                Err(_) => ("-".to_string(), "-".to_string()),
            };
            let outcome = match parsed {
                Ok(request) => {
                    crate::runtime::agent_call::call(&ctx.paths.aware_home, &request).await
                }
                Err(failure) => Err(failure),
            };
            finish_call(ctx, "agent call", &agent, &command, started, outcome)
        }
    }
}

/// Read `@<path>`: a regular file of at most 64 KiB. Nothing else is accepted —
/// every call field crosses this one private boundary.
fn read_call_request(
    arg: &str,
) -> Result<crate::runtime::agent_call::CallRequest, crate::runtime::agent_call::CallFailure> {
    use crate::runtime::agent_call::{CallFailure, MAX_REQUEST_BYTES, parse_request};
    use std::io::Read;
    let invalid = |reason: &'static str| CallFailure::request_reason(reason);
    let path = arg
        .strip_prefix('@')
        .ok_or_else(|| invalid("not-a-file-reference"))?;
    if path.is_empty() {
        return Err(invalid("not-a-file-reference"));
    }
    let meta = std::fs::metadata(path).map_err(|_| invalid("unreadable"))?;
    if !meta.is_file() {
        return Err(invalid("not-a-file"));
    }
    if meta.len() > MAX_REQUEST_BYTES {
        return Err(invalid("too-large"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_REQUEST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| invalid("unreadable"))?;
    if bytes.len() as u64 > MAX_REQUEST_BYTES {
        return Err(invalid("too-large"));
    }
    parse_request(&bytes)
}

/// Print a call verb's envelope, log one code-only line, and END THE PROCESS —
/// on success too, so a blocking refresh or HTTP thread still in flight can
/// never hold the reply past the verb's deadline (#618).
fn finish_call(
    ctx: &Context,
    verb: &str,
    agent: &str,
    command: &str,
    started: Instant,
    outcome: Result<serde_json::Value, crate::runtime::agent_call::CallFailure>,
) -> ! {
    let logged = match &outcome {
        Ok(_) => "ok",
        Err(failure) => failure.code,
    };
    let short = verb.trim_start_matches("agent ");
    crate::runtime::agent_call::append_log_line(
        &ctx.paths.logs_dir(),
        short,
        agent,
        command,
        logged,
    );
    match outcome {
        Ok(data) => {
            if ctx.json {
                envelope::print_ok(verb, &data, started).ok();
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&data).unwrap_or_default()
                );
            }
            flush_exit(0)
        }
        Err(failure) => {
            if ctx.json {
                let env = envelope::Envelope::<()> {
                    ok: false,
                    data: None,
                    error: Some(envelope::EnvelopeError {
                        code: failure.code.to_string(),
                        message: failure.message().to_string(),
                        details: serde_json::Value::Object(failure.details.clone()),
                    }),
                    meta: envelope::meta_for(verb, started),
                };
                if let Ok(text) = serde_json::to_string(&env) {
                    println!("{text}");
                }
            } else {
                eprintln!("error: [{}] {}", failure.code, failure.message());
            }
            flush_exit(failure.exit_code())
        }
    }
}

/// `aware agent leases` (#627): the runs in progress and what they use.
fn leases_cmd(ctx: &Context) -> Result<(), AwareError> {
    let started = Instant::now();
    let leases = crate::agent_store::lease::list(&ctx.paths)?;
    if ctx.json {
        envelope::print_ok("agent leases", &leases, started)?;
        return Ok(());
    }
    if leases.leases.is_empty() {
        println!("no runs in progress hold stored tool versions");
    }
    for lease in &leases.leases {
        println!(
            "{} {} (instance {}, pid {}, started {})",
            lease.run_id, lease.app, lease.instance, lease.pid, lease.started_at
        );
        for package in &lease.packages {
            let via = package
                .via
                .as_deref()
                .map(|v| format!(" via {v}"))
                .unwrap_or_default();
            println!(
                "  {} {} {}{via}",
                package.agent, package.version, package.digest
            );
        }
    }
    for lease in &leases.stale {
        println!(
            "\u{26a0} {} {}: the run ended without releasing its lease ({})",
            lease.run_id, lease.app, lease.path
        );
    }
    for lease in &leases.unreadable {
        println!("\u{26a0} {}: {}", lease.path, lease.problem);
    }
    Ok(())
}

/// `aware agent gc` (#629): remove the stored versions nothing needs.
fn gc_cmd(
    ctx: &Context,
    apply: bool,
    recovery_window: Option<&str>,
    agent: Option<String>,
    only: Option<&str>,
    wait: Option<&str>,
) -> Result<(), AwareError> {
    use crate::agent_store::{gc, refs};
    let started = Instant::now();
    let options = gc::Options {
        apply,
        window: refs::recovery_window(&ctx.paths, recovery_window)?,
        agent,
        only: only.map(gc::parse_only).transpose()?,
        wait: match wait {
            Some(text) => refs::Window::parse(text)?
                .duration()
                .to_std()
                .unwrap_or_default(),
            None => std::time::Duration::ZERO,
        },
    };
    let report = gc::collect(&ctx.paths, &options)?;
    if ctx.json {
        envelope::print_ok("agent gc", &report, started)?;
        return Ok(());
    }
    if let Some(reason) = report.deferred {
        println!(
            "nothing removed: {}",
            match reason {
                "store-busy" =>
                    "a run, install or update is using the store; try again when it has finished (or pass --wait)",
                _ =>
                    "AWARE_HOME is on a network drive, where the locks that keep runs safe cannot be relied on",
            }
        );
        return Ok(());
    }
    let verb = if report.applied {
        "removed"
    } else {
        "would remove"
    };
    for gone in &report.removed {
        println!(
            "{verb} {} {} ({} bytes){}",
            gone.agent,
            gone.version.as_deref().unwrap_or("(does not verify)"),
            gone.bytes,
            if gone.invalid {
                " - it no longer verifies"
            } else {
                ""
            }
        );
    }
    if report.removed.is_empty() {
        println!("nothing to remove");
    }
    for skipped in &report.skipped {
        println!("\u{26a0} {}: {}", skipped.path, skipped.reason);
    }
    if !report.pending_delete.is_empty() {
        println!(
            "{} removed version(s) could not be deleted from disk yet; the next gc deletes them",
            report.pending_delete.len()
        );
    }
    if !report.applied && !report.removed.is_empty() {
        println!("run `aware agent gc --apply` to remove them");
    }
    if report.complete == Some(false) {
        println!("\u{26a0} --apply would remove nothing until these can be read:");
        for blocker in &report.blockers {
            println!("  {}: {}", blocker.path, blocker.problem);
        }
    }
    Ok(())
}

/// `aware agent refs` (#629): every stored version and what still needs it.
fn refs_cmd(ctx: &Context, recovery_window: Option<&str>) -> Result<(), AwareError> {
    use crate::agent_store::refs::{self, State};
    let started = Instant::now();
    let window = refs::recovery_window(&ctx.paths, recovery_window)?;
    let guard = crate::agent_store::open(&ctx.paths)?;
    let table = refs::table_report(&ctx.paths, &guard, &window, chrono::Utc::now())?;
    drop(guard);
    if ctx.json {
        envelope::print_ok("agent refs", &table, started)?;
        return Ok(());
    }
    let short = |digest: &str| digest.chars().take(19).collect::<String>();
    for package in &table.packages {
        let why = match package.state {
            State::Kept => format!("kept: {}", reasons(&package.references)),
            State::InWindow => format!(
                "kept until {} ({})",
                package.kept_until.as_deref().unwrap_or("?"),
                reasons(&package.references)
            ),
            State::Removable => "nothing needs it; gc may remove it".to_string(),
        };
        println!(
            "{} {} {}  {why}",
            package.agent,
            package.version,
            short(&package.digest)
        );
    }
    if table.packages.is_empty() {
        println!("no stored tool versions");
    }
    for invalid in &table.invalid_packages {
        println!(
            "\u{26a0} {} {}: does not verify ({})",
            invalid.agent,
            short(&invalid.digest),
            invalid.reason
        );
    }
    for leftover in &table.leftovers {
        println!("\u{26a0} {} ({})", leftover.path, leftover.kind);
    }
    if let Some(legacy) = &table.legacy_store {
        println!(
            "the older store {} ({} bytes) is only used by AWARE 0.152 and older; nothing new writes or removes it",
            legacy.path, legacy.bytes
        );
    }
    if table.complete {
        println!("recovery window {}; table complete", table.recovery_window);
    } else {
        println!("\u{26a0} table incomplete: gc will remove nothing until these can be read:");
        for blocker in &table.blockers {
            println!("  {}: {}", blocker.path, blocker.problem);
        }
    }
    Ok(())
}

fn reasons(references: &[crate::agent_store::refs::Reference]) -> String {
    use crate::agent_store::refs::Reference as R;
    let mut out: Vec<&str> = references
        .iter()
        .map(|r| match r {
            R::Current { .. } => "current copy",
            R::CurrentUnhashable { .. } => "current copy could not be read",
            R::ApprovedLock { .. } => "approved lock",
            R::CandidateLock { .. } | R::CandidateBase { .. } => "migration candidate",
            R::PromotionInProgress { .. } => "promotion in progress",
            R::ApprovalArchive { held: true, .. }
            | R::ApprovalOriginal { held: true, .. }
            | R::SuccessorFrom { held: true, .. } => "earlier approval of an app on hold",
            R::ApprovalArchive { .. } | R::ApprovalOriginal { .. } | R::SuccessorFrom { .. } => {
                "earlier approval"
            }
            R::Lease { .. } => "run in progress",
            R::StaleLeaseUnstamped { .. } => "run that ended without releasing it",
            R::Recent { .. } => "recently used",
        })
        .collect();
    out.sort();
    out.dedup();
    out.join(", ")
}

/// `aware agent refs roots add|remove|list` (#629).
fn roots_cmd(ctx: &Context, action: RootsAction) -> Result<(), AwareError> {
    use crate::agent_store::refs;
    let started = Instant::now();
    match action {
        RootsAction::Add { dir, label } => {
            let guard = crate::agent_store::open(&ctx.paths)?;
            let (root, added) = refs::add_root(&ctx.paths, &guard, &dir, label.as_deref())?;
            drop(guard);
            if ctx.json {
                envelope::print_ok(
                    "agent refs roots add",
                    serde_json::json!({ "root": root, "added": added }),
                    started,
                )?;
            } else if added {
                println!(
                    "\u{2713} locks under {} now keep the versions they pin",
                    root.path
                );
            } else {
                println!("{} was already registered", root.path);
            }
        }
        RootsAction::Remove { dir } => {
            let guard = crate::agent_store::open(&ctx.paths)?;
            let removed = refs::remove_root(&ctx.paths, &guard, &dir)?;
            drop(guard);
            if ctx.json {
                envelope::print_ok(
                    "agent refs roots remove",
                    serde_json::json!({ "removed": removed }),
                    started,
                )?;
            } else if removed {
                println!("\u{2713} {} is no longer searched for locks", dir.display());
            } else {
                println!("{} was not registered", dir.display());
            }
        }
        RootsAction::List => {
            let roots = refs::read_roots(&ctx.paths)?;
            if ctx.json {
                envelope::print_ok(
                    "agent refs roots list",
                    serde_json::json!({ "roots": roots }),
                    started,
                )?;
            } else if roots.is_empty() {
                println!("no registered folders; only AWARE's own apps/ is searched");
            } else {
                for root in roots {
                    let label = root.label.map(|l| format!(" ({l})")).unwrap_or_default();
                    println!("{}{label}  added {}", root.path, root.added_at);
                }
            }
        }
    }
    Ok(())
}

/// `aware agent probe <agent>` — run the agent's declared probe and print the
/// receipt (or the refusal) inside the standard envelope.
async fn probe_cmd(
    ctx: &Context,
    agent_id: &str,
    options: &crate::runtime::probe::ProbeOptions,
) -> Result<(), AwareError> {
    let started = Instant::now();
    let outcome =
        crate::runtime::probe::probe_agent(&ctx.paths.aware_home, agent_id, options).await;
    let logged = match &outcome {
        Ok(_) => "ok",
        Err(failure) => failure.code,
    };
    crate::runtime::probe::append_log_line(&ctx.paths.logs_dir(), agent_id, logged);
    match outcome {
        Ok(receipt) => {
            if ctx.json {
                envelope::print_ok("agent probe", &receipt, started).ok();
            } else {
                println!(
                    "\u{2713} {} probe ok ({} ms)",
                    receipt.agent, receipt.duration_ms
                );
                if let Some(summary) = &receipt.reported.summary {
                    println!("  summary:      {summary}");
                }
                if let Some(identity) = &receipt.reported.identity {
                    println!("  identity:     {identity}");
                }
                if let Some(id) = &receipt.reported.stable_id {
                    println!("  stable-id:    {id}");
                }
                if let Some(v) = &receipt.reported.host_version {
                    println!("  host-version: {v}");
                }
                println!(
                    "  reviewed:     {}",
                    if receipt.reviewed { "yes" } else { "no" }
                );
            }
            Ok(())
        }
        Err(failure) => {
            if ctx.json {
                let env = envelope::Envelope::<()> {
                    ok: false,
                    data: None,
                    error: Some(envelope::EnvelopeError {
                        code: failure.code.to_string(),
                        message: failure.message().to_string(),
                        details: serde_json::Value::Object(failure.details.clone()),
                    }),
                    meta: envelope::meta_for("agent probe", started),
                };
                println!("{}", serde_json::to_string(&env)?);
            } else {
                eprintln!("error: [{}] {}", failure.code, failure.message());
            }
            flush_exit(failure.exit_code());
        }
    }
}

/// Every version of a catalogue agent, **oldest first by semver** (#363).
///
/// Not simply `versions.keys()`, which is a `BTreeMap<String, _>` and therefore
/// sorts LEXICOGRAPHICALLY — putting `1.10.0` before `1.9.0`, and `2025.0.10`
/// before `2025.0.2`. This registry ships calendar-shaped versions
/// (`tekla@2025.0.1`), so that is not a hypothetical: the list an operator reads
/// to pick a version would be ordered wrongly at exactly the point they compare
/// two of them.
///
/// Ordering is `validate::compare_version_keys`, the same comparator `Index::resolve` and
/// `CatalogAgent::latest` pick "the latest" with — so the list a reader sees and the version
/// `install` would fetch can no longer disagree. This function had its own copy until #371;
/// that copy compared prerelease suffixes as raw strings (`rc.10` below `rc.2`) and ranked
/// unparseable keys LAST. Both are fixed in the shared one, and an unparseable key now sorts
/// FIRST — below every real version, which is what stops it winning `latest()`.
fn versions_oldest_first(agent: &catalog::CatalogAgent) -> Vec<&str> {
    let mut keys: Vec<&str> = agent.versions.keys().map(String::as_str).collect();
    keys.sort_by(|a, b| crate::validate::compare_version_keys(a, b));
    keys
}

#[cfg(test)]
mod version_listing_tests {
    use super::{catalog, versions_oldest_first};

    #[test]
    fn versions_are_listed_oldest_first_not_in_the_catalog_key_order() {
        // The catalog stores versions in a `BTreeMap`, so the keys arrive sorted
        // as STRINGS — which puts `1.0.0` before its own release candidates and
        // `rc.10` before `rc.2`. `describe --available` prints this list so an
        // operator can name an older release to `agent update <id>@<version>`;
        // printed in key order it tells them the wrong newest.
        let version = serde_json::json!({
            "description": "d",
            "status": "available",
            "stateful": false,
            "transport": "cli",
        });
        let agent: catalog::CatalogAgent = serde_json::from_value(serde_json::json!({
            "versions": {
                "1.0.0": version,
                "1.0.0-rc.2": version,
                "1.0.0-rc.10": version,
                "2025.0.1": version,
                "nightly": version,
            }
        }))
        .expect("catalog agent fixture");

        assert_eq!(
            versions_oldest_first(&agent),
            ["nightly", "1.0.0-rc.2", "1.0.0-rc.10", "1.0.0", "2025.0.1"],
            "oldest first, a key nothing can parse below every key that parses, \
             and prerelease identifiers compared numerically"
        );
    }
}

/// `aware agent invoke <agent> <command> [--inputs <json|@file>] [--as <alias>]`
/// runs one agent command and prints its JSON result (#215, #711).
///
/// `builtin` agents run in-process as single-shot pure functions (no credentials,
/// no child processes): this is what lets a host consume `ui.validate` /
/// `ui.catalog` / `ui.render` without the temp-`.flo` + compile + run detour.
/// `rest` agents run through the workflow's own REST path (`RestInvoker`), so a
/// terminal call and a workflow node cannot drift apart; the extra safety here is
/// that only declared inputs are accepted and a redirect is never followed.
async fn invoke_cmd(
    ctx: &Context,
    agent_id: &str,
    command: &str,
    inputs: Option<&str>,
    alias: Option<&str>,
) -> Result<(), AwareError> {
    use crate::runtime::invoker::{
        AgentInvoker, BuiltinInvoker, DirectRestCall, RestInvoker, TransportKind,
        effective_transport,
    };

    let started = Instant::now();
    // The path comes from `agent_manifest_path` so the id is fenced before it is
    // joined (#365). This one is operator input rather than file input, so it
    // crosses no trust boundary — but it is the same join, and a fence applied at
    // one function is one nobody has to re-reason about per call site. A rejected
    // id lands on the same "not installed" message, which names the remedy.
    let not_installed = || {
        AwareError::NotFound(format!(
            "agent '{agent_id}' is not installed — `aware agent install {agent_id}` first"
        ))
    };
    let manifest_path =
        crate::manifest::loader::agent_manifest_path(&ctx.paths.agents_dir(), agent_id).map_err(
            |error| match error {
                AwareError::NotFound(_) => not_installed(),
                other => other,
            },
        )?;
    if !manifest_path.is_file() {
        return Err(not_installed());
    }
    let m = crate::manifest::loader::load_agent(&manifest_path)?;
    if m.status == crate::manifest::agent::AgentStatus::Planned {
        return Err(AwareError::Validation(format!(
            "agent '{agent_id}' is planned and not runnable"
        )));
    }
    if let Some((code, message)) =
        crate::validate::runtime_requirement_error(&m, crate::validate::CURRENT_CLI_VERSION)
    {
        return Err(AwareError::Validation(format!("[{code}] {message}")));
    }
    // Resolve the EFFECTIVE transport through the same priority order workflow
    // dispatch uses (cli > rest > app > builtin) — NOT a bare `builtin` probe.
    // A crafted MIXED-transport manifest (builtin + cli/rest/app) dispatches as
    // its higher-priority transport, so it must be refused here too; otherwise
    // this guard and dispatch would disagree (#215 Codex review).
    let kind = effective_transport(&m, agent_id)?;
    if !matches!(kind, TransportKind::Builtin | TransportKind::Rest) {
        let kind = kind.as_str();
        return Err(AwareError::Validation(format!(
            "agent invoke supports `builtin` and `rest` agents: '{agent_id}' has a `{kind}` \
             transport. To drive a `{kind}` agent, compose it in a .flo app and `aware app run` it."
        )));
    }
    if alias.is_some() && kind != TransportKind::Rest {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_INVOKE_ALIAS_UNSUPPORTED] --as selects a credential slot, and '{agent_id}' \
             is a `builtin` agent with no credentials"
        )));
    }
    let Some(command_manifest) = m.commands.get(command) else {
        let available: Vec<&str> = m.commands.keys().map(String::as_str).collect();
        return Err(AwareError::Validation(format!(
            "agent '{agent_id}' has no command '{command}' (available: {})",
            available.join(", ")
        )));
    };
    if command_manifest.status == crate::manifest::agent::AgentStatus::Planned {
        return Err(AwareError::Validation(format!(
            "command '{command}' of agent '{agent_id}' is planned and not runnable"
        )));
    }
    if agent_id == "html-report-stream" && command == "render-stream" {
        return Err(AwareError::Validation(
            "html-report-stream/render-stream needs a source artifact owned by the current app run; add it as a node in an app and use `aware app run`".into(),
        ));
    }

    let args = parse_invoke_inputs(inputs)?;
    if kind == TransportKind::Rest {
        let declared = serde_json::to_value(&command_manifest.inputs).unwrap_or_default();
        reject_undeclared_inputs(agent_id, command, &declared, &args)?;
        reject_dot_segments(agent_id, command, &declared, &args)?;
        let result = RestInvoker {
            catalogue: crate::agent_resolution::AgentCatalogue::working_copies(
                ctx.paths.agents_dir(),
            ),
        }
        .invoke_direct(
            agent_id,
            command,
            args,
            &DirectRestCall {
                alias: alias.map(str::to_string),
            },
        )
        .await?;
        if ctx.json {
            envelope::print_ok("agent invoke", result, started).ok();
        } else {
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        return Ok(());
    }
    // Direct invocation is always a REAL run (dry_run: false): there is no
    // --dry-run posture here, and the caller asked for the side effect (e.g. an
    // `output-path` write) explicitly.
    let result = BuiltinInvoker {
        dry_run: false,
        blender_root: None,
        // A caller that exported AWARE_PROGRESS_FILE (FloLess's Render card) tails it itself, so a
        // producer this builtin spawns writes there (#692).
        inherit_progress_env: true,
        run_start: None,
        artifact_dir: None,
    }
    .invoke_single(agent_id, command, args)
    .await?;

    if ctx.json {
        envelope::print_ok("agent invoke", result, started).ok();
    } else {
        println!("{}", serde_json::to_string_pretty(&result)?);
    }
    Ok(())
}

/// A REST invoke accepts only what the command declares (#711): an undeclared
/// name would otherwise be routed to the query string and sent to the service.
fn reject_undeclared_inputs(
    agent_id: &str,
    command: &str,
    declared: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<(), AwareError> {
    let known: Vec<&str> = declared
        .as_object()
        .map(|m| m.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let extra: Vec<&str> = args
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().map(String::as_str))
        .filter(|name| !known.contains(name))
        .collect();
    if extra.is_empty() {
        return Ok(());
    }
    Err(AwareError::Validation(format!(
        "[E_AGENT_INVOKE_UNDECLARED_INPUT] {agent_id}/{command} does not declare input(s): {} \
         (declared: {})",
        extra.join(", "),
        if known.is_empty() {
            "none".to_string()
        } else {
            known.join(", ")
        }
    )))
}

/// A path input is percent-encoded as ONE segment, but `.` and `..` survive
/// encoding and are resolved by the server (or a proxy) as dot-segments, which
/// would walk the request out of the declared route (#711).
fn reject_dot_segments(
    agent_id: &str,
    command: &str,
    declared: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<(), AwareError> {
    for (name, spec) in declared.as_object().into_iter().flatten() {
        if spec.get("in").and_then(|v| v.as_str()) != Some("path") {
            continue;
        }
        // The value exactly as the request builder renders it into the path.
        let Some(value) = args
            .get(name)
            .map(|v| crate::runtime::invoker::value_pieces(v).join(","))
        else {
            continue;
        };
        if !value.is_empty() && value.chars().all(|c| c == '.') {
            return Err(AwareError::Validation(format!(
                "[E_AGENT_INVOKE_PATH_SEGMENT] {agent_id}/{command}: path input `{name}` is {value:?}, a dot-segment that would leave the declared route"
            )));
        }
    }
    Ok(())
}

/// Parse `--inputs` for `agent invoke`: a JSON object literal, or `@file` to
/// read the JSON from a file. Absent → `{}` (commands with no required inputs,
/// e.g. `ui.catalog`, need no flag).
fn parse_invoke_inputs(inputs: Option<&str>) -> Result<serde_json::Value, AwareError> {
    let Some(raw) = inputs.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(serde_json::json!({}));
    };
    let text = match raw.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| AwareError::Validation(format!("--inputs: read {path}: {e}")))?,
        None => raw.to_string(),
    };
    // Tolerate a UTF-8 BOM: PowerShell's `Out-File -Encoding utf8` (the obvious
    // way to author an `@file` on Windows) prepends one, and serde_json rejects it.
    let text = text.trim_start_matches('\u{feff}');
    let v: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| AwareError::Validation(format!("--inputs: invalid JSON: {e}")))?;
    if !v.is_object() {
        return Err(AwareError::Validation(
            "--inputs must be a JSON object, e.g. '{\"descriptor\": {…}}' (or @file.json)".into(),
        ));
    }
    Ok(v)
}

#[cfg(test)]
mod invoke_input_tests {
    use super::{parse_invoke_inputs, parse_store_only_spec, refuse_store_only_bundle};

    #[test]
    fn an_absent_or_blank_flag_means_an_empty_object() {
        // `ui.catalog` and friends take no inputs, so the flag is optional — and a
        // shell that expands an empty variable into `--inputs ''` must land in the
        // same place rather than on a JSON parse error.
        assert_eq!(parse_invoke_inputs(None).unwrap(), serde_json::json!({}));
        assert_eq!(
            parse_invoke_inputs(Some("")).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            parse_invoke_inputs(Some("  \n\t ")).unwrap(),
            serde_json::json!({})
        );
    }

    #[test]
    fn a_utf8_bom_in_an_inputs_file_is_tolerated() {
        // `Out-File -Encoding utf8` — the obvious way to author an `@file` on
        // Windows PowerShell — writes a BOM, and serde_json rejects one.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("inputs.json");
        std::fs::write(&path, "\u{feff}{\"descriptor\": {\"id\": \"x\"}}").unwrap();

        let parsed = parse_invoke_inputs(Some(&format!("@{}", path.display()))).unwrap();
        assert_eq!(parsed["descriptor"]["id"], serde_json::json!("x"));
    }

    #[test]
    fn an_at_file_is_read_from_disk_rather_than_parsed_as_json() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("inputs.json");
        std::fs::write(&path, "{\"from\": \"file\"}").unwrap();

        // Surrounding whitespace is the shape a `--inputs " @file "` produces.
        let spec = format!("  @{}  ", path.display());
        let parsed = parse_invoke_inputs(Some(&spec)).unwrap();
        assert_eq!(parsed["from"], serde_json::json!("file"));
    }

    #[test]
    fn an_unreadable_inputs_file_names_the_path_it_tried() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("absent.json");

        let error = parse_invoke_inputs(Some(&format!("@{}", missing.display())))
            .expect_err("a path that is not there cannot be read");
        let message = error.to_string();
        assert!(
            message.contains(&missing.display().to_string()),
            "the diagnostic must name the file the operator meant: {message}"
        );
        assert!(
            !message.contains("invalid JSON"),
            "an I/O failure must not be reported as a syntax error: {message}"
        );
    }

    #[test]
    fn store_only_needs_an_exact_registry_release() {
        assert_eq!(
            parse_store_only_spec("verbot@1.0.0", false).unwrap(),
            ("verbot", "1.0.0")
        );
        for spec in ["verbot", "verbot@", "@1.0.0", " @1.0.0", "verbot@ "] {
            let error = parse_store_only_spec(spec, false).unwrap_err().to_string();
            assert!(
                error.contains("E_AGENT_STORE_ONLY_NEEDS_VERSION"),
                "{spec:?}: {error}"
            );
        }
        let error = refuse_store_only_bundle("aware-aeco@1", true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("E_AGENT_STORE_ONLY_REGISTRY"), "{error}");
        assert!(error.contains("bundle"), "{error}");
        assert!(refuse_store_only_bundle("verbot@1.0.0", false).is_ok());
        let error = parse_store_only_spec("./agents/verbot", true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("E_AGENT_STORE_ONLY_REGISTRY"), "{error}");
    }

    #[test]
    fn a_json_document_that_is_not_an_object_is_refused() {
        // A builtin command's inputs are named, so an array or a scalar can never
        // be bound to one — catching it here beats an opaque failure inside the
        // command's own deserializer.
        for raw in ["[1,2]", "\"text\"", "7", "null", "true"] {
            let Err(error) = parse_invoke_inputs(Some(raw)) else {
                panic!("--inputs {raw} is valid JSON but not an object, so it must be refused");
            };
            assert!(
                error.to_string().contains("must be a JSON object"),
                "the diagnostic must say what shape is expected: {error}"
            );
        }
    }
}

fn parse_tree_digest(value: &str) -> Result<String, &'static str> {
    crate::agent_store::digest_hex(value)
        .map(|_| value.to_owned())
        .ok_or("expected sha256: followed by 64 lowercase hex digits")
}

fn mutation_result<T>(
    ctx: &Context,
    command: &str,
    fallback: &str,
    started: Instant,
    trace: &OpTrace,
    result: Result<T, AwareError>,
) -> Result<T, AwareError> {
    if ctx.json
        && let Err(error) = &result
    {
        envelope::print_error(
            command,
            envelope::code_in(error).unwrap_or(fallback),
            &error.to_string(),
            op_details(&ctx.paths, trace),
            started,
        )?;
    }
    result
}

/// The `--json` data of an op-id install / uninstall and of `agent op` (#919):
/// the durable receipt itself plus `replayed`, so one parser reads all three.
fn receipt_data(receipt: &ops::Receipt, replayed: bool) -> Result<serde_json::Value, AwareError> {
    let mut data = serde_json::to_value(receipt)?;
    if let Some(fields) = data.as_object_mut() {
        fields.insert("replayed".into(), replayed.into());
    }
    Ok(data)
}

/// What an op-id command learned about its operation, for its error details.
#[derive(Default)]
struct OpTrace {
    id: Option<String>,
    /// The new request this command made, if any.
    draft: Option<ops::Receipt>,
    /// The answer came from a receipt recorded before this command ran.
    replayed: bool,
    repaired: Option<crate::agent_store::repair::Repair>,
}

impl OpTrace {
    fn lookup(id: &str) -> Self {
        Self {
            id: Some(id.into()),
            draft: None,
            replayed: true,
            ..Self::default()
        }
    }
}

/// Error details of an op-id command: the terminal receipt of THIS request
/// when one was recorded, so a refusal carries the same object `agent op`
/// returns. A receipt of a different request (an op-id conflict) is not it.
fn op_details(paths: &crate::paths::Paths, trace: &OpTrace) -> serde_json::Value {
    let repair_details = || {
        trace.repaired.as_ref().map_or(
            serde_json::Value::Null,
            |repair| serde_json::json!({ "repaired": repair }),
        )
    };
    let Some(id) = trace.id.as_deref() else {
        return repair_details();
    };
    match ops::read(paths, id) {
        Ok(Some(receipt))
            if trace
                .draft
                .as_ref()
                .is_none_or(|draft| receipt.same_request(draft)) =>
        {
            receipt_data(&receipt, trace.replayed).unwrap_or(serde_json::Value::Null)
        }
        _ => repair_details(),
    }
}

/// Print the success data of an op-id command: the receipt as written.
fn print_op_receipt(
    ctx: &Context,
    command: &str,
    id: &str,
    replayed: bool,
    started: Instant,
) -> Result<(), AwareError> {
    let receipt = ops::read(&ctx.paths, id)?.ok_or_else(|| {
        AwareError::Internal(format!(
            "[E_AGENT_OP_STATE_UNREADABLE] operation {id} committed but its receipt is missing"
        ))
    })?;
    envelope::print_ok(command, receipt_data(&receipt, replayed)?, started)?;
    Ok(())
}

/// Run or replay while the op lock is held. The swap owns the receipt once an
/// intent exists. Pre-swap refusals/failures are recorded here, including an
/// invalid route, so the same id always returns the same terminal outcome.
fn run_agent_op<T>(
    paths: &crate::paths::Paths,
    guard: &crate::agent_store::RefGuard,
    trace: &mut OpTrace,
    mut draft: ops::Receipt,
    fallback: &str,
    replay: impl FnOnce(&ops::Receipt) -> Result<T, AwareError>,
    run: impl FnOnce(&mut ops::Receipt) -> Result<T, AwareError>,
) -> Result<T, AwareError> {
    trace.id = Some(draft.op_id.clone());
    trace.draft = Some(draft.clone());
    let _lock = ops::lock(paths, guard, &draft.op_id)?;
    swap::recover_op(paths, guard, &draft.op_id)?;
    ops::recover_store_only(paths, guard, &draft.op_id)?;
    if let Some(receipt) = ops::replay(paths, &draft)? {
        trace.replayed = true;
        receipt.result()?;
        return replay(&receipt);
    }
    if draft.op != swap::Op::Uninstall {
        draft.repaired =
            crate::agent_store::repair::list(paths, Some(&draft.repair_owner()))?.pop();
    }
    match run(&mut draft) {
        Err(error) => {
            if matches!(error, AwareError::StoreRepairRestart)
                || (matches!(error, AwareError::StoreInvalid(_)) && !guard.is_exclusive())
                || ops::pending_store_only(paths, &draft.op_id)?
                || swap::has_pending_op(paths, &draft.op_id)?
            {
                return Err(error);
            }
            // Unsettled work that this operation id does not own (a store
            // repair interrupted before any swap or store-only intent named
            // the op): the working copy never changed, so the op itself is a
            // terminal failure. Recovery of the repair is the store's business.
            let error = if envelope::code_in(&error) == Some("E_AGENT_OP_UNSETTLED") {
                AwareError::Internal(format!(
                    "[{fallback}] the store repair this operation needed did not finish, and the installed copy was not changed; retry with a new operation id ({error})"
                ))
            } else {
                error
            };
            if let Some(receipt) = ops::read(paths, &draft.op_id)? {
                // A live rollback already recorded the same terminal outcome
                // that a recovery of this swap would have recorded.
                receipt.result()?;
                return replay(&receipt);
            }
            draft.record_error(&error, fallback);
            ops::write(paths, &draft)?;
            Err(error)
        }
        result => result,
    }
}

fn install(
    ctx: &Context,
    spec: &str,
    mode: InstallMode<'_>,
    expect: InstallExpect<'_>,
    op_id: Option<&str>,
) -> Result<(), AwareError> {
    use crate::agent_store::repair;

    const COMMAND: &str = "agent install";
    const FALLBACK: &str = "E_AGENT_INSTALL_FAILED";
    let started = Instant::now();
    let path = std::path::Path::new(spec);
    let local_options = expect.agent.is_some()
        || expect.digest.is_some()
        || op_id.is_some()
        || matches!(mode, InstallMode::Replace { .. });
    if !local_options && !path.is_dir() {
        return if matches!(mode, InstallMode::StoreOnly) {
            install_store_only(ctx, spec)
        } else {
            install_registry(ctx, spec)
        };
    }

    let mut trace = OpTrace::default();
    let mut repaired = None;
    let mut stage = None;
    let mut started_store_intent = false;
    let result = repair::with_install_guard(&ctx.paths, |guard| {
        let mut run = |mut receipt: Option<&mut ops::Receipt>| {
            if let Some(report) = receipt.as_ref().and_then(|r| r.repaired.clone()) {
                repaired = Some(report);
            }
            if stage.is_none() {
                if !path.is_dir() {
                    return Err(AwareError::Validation(
                                "[E_AGENT_EXPECT_LOCAL_ONLY] agent expectations, replace and operation ids require a local folder install".into(),
                            ));
                }
                let source = crate::install::InstallSource::Local {
                    path: path.display().to_string(),
                };
                stage = Some(LocalStage::new(path, &ctx.paths, &source, mode)?);
            }
            let result = crate::install::local::install_local(
                &mut stage,
                &ctx.paths,
                guard,
                mode,
                expect,
                receipt.as_deref_mut(),
                &mut repaired,
            );
            if let Some(receipt) = receipt {
                receipt.repaired = repaired.clone();
            }
            result
        };
        let result = if let Some(id) = op_id {
            let absolute = std::path::absolute(path)?;
            let (expect_previous, expect_generation) = match mode {
                InstallMode::Replace {
                    previous,
                    generation,
                } => (Some(previous), generation),
                _ => (None, None),
            };
            let request = ops::Request {
                op: mode.op(),
                target: &absolute.to_string_lossy(),
                expect_agent: expect.agent,
                expect_digest: expect.digest,
                expect_generation,
                expect_previous,
                store_only: matches!(mode, InstallMode::StoreOnly),
            };
            let draft = ops::Receipt::new(id, &request, expect.agent.unwrap_or(spec))?;
            run_agent_op(
                &ctx.paths,
                guard,
                &mut trace,
                draft,
                FALLBACK,
                |r| InstallOutcome::from_receipt(r, true),
                |draft| run(Some(draft)),
            )
        } else {
            run(None)
        };
        if op_id.is_some()
            && matches!(mode, InstallMode::StoreOnly)
            && stage.is_none()
            && matches!(result, Err(AwareError::StoreRepairRestart))
        {
            started_store_intent = true;
        }
        result.map(|mut outcome| {
            if started_store_intent {
                outcome.replayed = false;
            }
            outcome
        })
    });
    trace.repaired = repaired;
    let installed = mutation_result(ctx, COMMAND, FALLBACK, started, &trace, result)?;
    if ctx.json {
        match op_id {
            Some(id) => print_op_receipt(ctx, COMMAND, id, installed.replayed, started)?,
            None => envelope::print_ok(COMMAND, &installed, started)?,
        }
    } else if installed.store_only {
        println!(
            "✓ stored {} {} ({})",
            installed.agent, installed.version, installed.digest
        );
    } else if installed.replaced_source.as_deref() == Some("registry") {
        println!(
            "✓ replaced the registry-installed {} with a local folder",
            installed.agent
        );
    } else if installed.previous_digest.is_some() {
        println!("✓ replaced {} from {}", installed.agent, path.display());
    } else {
        println!("✓ installed {} from {}", installed.agent, path.display());
    }
    if !installed.replayed && !installed.store_only {
        let _ = auto_regenerate_plugins(ctx, Refresh::Missing);
        let _ = crate::commands::diagram::auto_regenerate(ctx);
    }
    Ok(())
}

fn install_registry(ctx: &Context, spec: &str) -> Result<(), AwareError> {
    let index = crate::registry::fetch::fetch_index_for_install(&ctx.paths.cache_dir())?;
    let started = Instant::now();
    let mut repaired = None;
    let mut install = |id: &str, version: Option<&str>| {
        crate::install::registry::install_registry_with_repair(
            id,
            version,
            &ctx.paths,
            &index,
            &mut repaired,
        )
    };
    if index.bundles.contains_key(spec) {
        let report = crate::install::bundle::install_bundle_with(spec, &index, install)?;
        if ctx.json {
            let mut data = serde_json::json!({ "bundle": report.bundle, "installed": report.installed, "failed": report.failed });
            if let Some(repair) = repaired {
                data["repaired"] = serde_json::to_value(repair)?;
            }
            envelope::print_ok("agent install", data, started)?;
            let _ = auto_regenerate_plugins(ctx, Refresh::Missing);
            let _ = crate::commands::diagram::auto_regenerate(ctx);
            return Ok(());
        }
        println!(
            "✓ bundle {}: {} installed, {} failed",
            report.bundle,
            report.installed.len(),
            report.failed.len()
        );
        for s in &report.installed {
            match report.held_back.iter().find(|(spec, _)| spec == s) {
                Some((_, outcome)) => println!("  ✓ {s}{}", held_back_suffix(outcome)),
                None => println!("  ✓ {s}"),
            }
        }
        for (s, e) in &report.failed {
            println!("  ✗ {s}: {e}");
        }
        // Auto-regenerate host plugins (best-effort — failures don't tear down the install)
        let _ = auto_regenerate_plugins(ctx, Refresh::Missing);
        let _ = crate::commands::diagram::auto_regenerate(ctx);
        return Ok(());
    }
    let (id, version_pin) = match spec.split_once('@') {
        Some((i, v)) => (i, Some(v)),
        None => (spec, None),
    };
    let outcome = install(id, version_pin);
    let trace = OpTrace {
        repaired,
        ..OpTrace::default()
    };
    let outcome = mutation_result(
        ctx,
        "agent install",
        "E_AGENT_INSTALL_FAILED",
        started,
        &trace,
        outcome,
    )?;
    if ctx.json {
        let mut data = serde_json::json!({ "agent": outcome.agent, "registryVersion": outcome.registry_version });
        if let Some(repair) = trace.repaired {
            data["repaired"] = serde_json::to_value(repair)?;
        }
        envelope::print_ok("agent install", data, started)?;
    } else {
        println!(
            "✓ installed {}{}",
            outcome.agent,
            held_back_suffix(&outcome)
        );
    }
    // Auto-regenerate host plugins (best-effort — failures don't tear down the install)
    let _ = auto_regenerate_plugins(ctx, Refresh::Missing);
    let _ = crate::commands::diagram::auto_regenerate(ctx);
    Ok(())
}

fn uninstall(
    ctx: &Context,
    agent: &str,
    expect_digest: Option<&str>,
    expect_generation: Option<u64>,
    op_id: Option<&str>,
) -> Result<(), AwareError> {
    const COMMAND: &str = "agent uninstall";
    const FALLBACK: &str = "E_AGENT_UNINSTALL_FAILED";
    let started = Instant::now();
    let mut trace = OpTrace::default();
    let result = (|| {
        let guard = crate::agent_store::open(&ctx.paths)?;
        let run = |receipt: Option<&mut ops::Receipt>| {
            crate::install::uninstall_agent(
                agent,
                &ctx.paths,
                &guard,
                expect_digest,
                expect_generation,
                receipt,
            )
        };
        if let Some(id) = op_id {
            let request = ops::Request {
                op: swap::Op::Uninstall,
                target: agent,
                expect_agent: None,
                expect_digest,
                expect_generation,
                expect_previous: None,
                store_only: false,
            };
            let draft = ops::Receipt::new(id, &request, agent)?;
            run_agent_op(
                &ctx.paths,
                &guard,
                &mut trace,
                draft,
                FALLBACK,
                |r| Ok(UninstallOutcome::replay(r)),
                |draft| run(Some(draft)),
            )
        } else {
            run(None)
        }
    })();
    let removed = mutation_result(ctx, COMMAND, FALLBACK, started, &trace, result)?;
    if ctx.json {
        match op_id {
            Some(id) => print_op_receipt(ctx, COMMAND, id, removed.replayed, started)?,
            None => envelope::print_ok(COMMAND, &removed, started)?,
        }
    } else {
        println!("✓ uninstalled {agent}");
        // Runs in progress continue on their leased store packages.
        if !removed.replayed
            && let Ok(leases) = crate::agent_store::lease::list(&ctx.paths)
        {
            let using = leases
                .leases
                .iter()
                .filter(|l| l.packages.iter().any(|p| p.agent == agent))
                .count();
            if using > 0 {
                println!(
                    "  {using} run(s) in progress still use {agent}; they keep running on their stored copy, which stays until they finish"
                );
            }
        }
    }
    if !removed.replayed {
        let _ = auto_regenerate_plugins(ctx, Refresh::Missing);
        let _ = crate::commands::diagram::auto_regenerate(ctx);
    }
    Ok(())
}

fn op_cmd(ctx: &Context, id: &str) -> Result<(), AwareError> {
    const COMMAND: &str = "agent op";
    let started = Instant::now();
    let result = crate::agent_store::repair::with_repair_retry(&ctx.paths, |guard| {
        let _lock = ops::lock(&ctx.paths, guard, id)?;
        swap::recover_op(&ctx.paths, guard, id)?;
        ops::recover_store_only(&ctx.paths, guard, id)?;
        let receipt = ops::read(&ctx.paths, id)?.ok_or_else(|| {
            AwareError::NotFound(format!(
                "[E_AGENT_OP_NOT_FOUND] no receipt for operation {id}"
            ))
        })?;
        // A refused or failed op answers exactly as retrying it would: the
        // recorded error, with the receipt as the error details.
        receipt.result()?;
        Ok(receipt)
    })
    .map_err(|error| {
        if matches!(error, AwareError::StoreInvalid(_)) {
            ops::store_only_unsettled(id, error)
        } else {
            error
        }
    });
    let receipt = mutation_result(
        ctx,
        COMMAND,
        "E_AGENT_OP_FAILED",
        started,
        &OpTrace::lookup(id),
        result,
    )?;
    if ctx.json {
        envelope::print_ok(COMMAND, receipt_data(&receipt, true)?, started)?;
    } else {
        println!(
            "{}: {:?} {} {:?} (generation {})",
            receipt.op_id, receipt.op, receipt.agent, receipt.outcome, receipt.generation
        );
        if let Some(message) = receipt.message {
            println!("  {message}");
        }
    }
    Ok(())
}

/// What follows the agent id on a success line when a version-less install or update took an
/// older release because a newer one needs a newer AWARE (#845): ` 0.1.0; script 0.2.0 needs
/// AWARE 0.180.0 or newer`. Empty otherwise, so every other success line reads as before. The
/// installed id stays the first word after `installed` / `updated`, which front ends read.
fn held_back_suffix(outcome: &crate::install::RegistryOutcome) -> String {
    outcome
        .held_back
        .as_ref()
        .map(|held| format!(" {}; {held}", outcome.registry_version))
        .unwrap_or_default()
}

/// `aware agent install <id>@<version> --store-only` (#645): fetch, verify and
/// store exactly that registry release; the installed copy is never touched,
/// so no host plugins or diagrams are regenerated either.
fn install_store_only(ctx: &Context, spec: &str) -> Result<(), AwareError> {
    let started = Instant::now();
    // The input is checked before anything is fetched: a malformed spec gets
    // its own answer even offline.
    let (id, version) = parse_store_only_spec(spec, std::path::Path::new(spec).is_dir())?;
    let index = crate::registry::fetch::fetch_index_for_install(&ctx.paths.cache_dir())?;
    refuse_store_only_bundle(
        spec,
        index.bundles.contains_key(id) && !index.agents.contains_key(id),
    )?;
    // The store reference lock is taken inside, shared, from before the
    // tarball fetch until after the stamp (the index above is read before it,
    // as install does): GC can neither interleave nor remove the package first.
    let stored =
        crate::install::store_only::store_agent_from_registry(id, version, &ctx.paths, &index)?;
    if let Some(warning) = &stored.stamp_warning {
        eprintln!(
            "\u{26a0} {} {} is stored, but when it was last needed could not be recorded ({warning}); \
             garbage collection may count its recovery window from when it was first stored",
            stored.package.agent, stored.package.version
        );
    }
    if ctx.json {
        let mut data = serde_json::json!({
            "store-only": true,
            "agent": stored.package.agent,
            "version": stored.package.version,
            "registry-key": stored.registry_key,
            "registry-version": stored.registry_version,
            "digest": stored.package.digest,
            "receipt-key": stored.package.receipt_key,
            "path": stored.package.root.display().to_string(),
            "official-source": stored.official_source,
            "already-stored": stored.already_stored,
            "stamped": stored.stamp_warning.is_none(),
        });
        if let Some(repair) = stored.repaired {
            data["repaired"] = serde_json::to_value(repair)?;
        }
        envelope::print_ok("agent install", data, started)?;
    } else {
        println!(
            "\u{2713} {} {} {} ({}) from {}@{}; the installed copy was not changed",
            if stored.already_stored {
                "already stored:"
            } else {
                "stored"
            },
            stored.package.agent,
            stored.package.version,
            stored.package.digest,
            stored.registry_key,
            stored.registry_version
        );
    }
    Ok(())
}

/// `<id>@<version>` for `--store-only`: an exact registry release, nothing else.
fn parse_store_only_spec(spec: &str, is_dir: bool) -> Result<(&str, &str), AwareError> {
    if is_dir {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_STORE_ONLY_REGISTRY] {spec} is a folder; --store-only stores a registry release, as <agent>@<version>"
        )));
    }
    match spec.split_once('@') {
        Some((id, version)) if !id.trim().is_empty() && !version.trim().is_empty() => {
            Ok((id, version))
        }
        _ => Err(AwareError::Validation(format!(
            "[E_AGENT_STORE_ONLY_NEEDS_VERSION] agent install --store-only: {spec:?} is not <agent>@<version> \
             - name the exact registry version to store"
        ))),
    }
}

/// A bundle installs several agents; `--store-only` stores one release.
fn refuse_store_only_bundle(spec: &str, is_bundle: bool) -> Result<(), AwareError> {
    if is_bundle {
        return Err(AwareError::Validation(format!(
            "[E_AGENT_STORE_ONLY_REGISTRY] {spec} names a bundle; --store-only stores one agent release, as <agent>@<version>"
        )));
    }
    Ok(())
}

fn update(ctx: &Context, id: Option<&str>, all: bool, force: bool) -> Result<(), AwareError> {
    match (id, all) {
        (Some(_), true) => Err(AwareError::Validation(
            "agent update: pass either <agent> or --all, not both".into(),
        )),
        // No `--all` + version case to guard: the version rides on the `<agent>`
        // positional, so `--all <id>@<v>` is already refused by the arm above as
        // "either <agent> or --all". `--all` alone therefore always means "each
        // installed agent to its newest", which is the only reading that means
        // anything (#363).
        (None, false) => Err(AwareError::Validation(
            "agent update: missing <agent> (or pass --all)".into(),
        )),
        (Some(id), false) => update_one(ctx, id, force),
        (None, true) => update_all(ctx, force),
    }
}

fn update_one(ctx: &Context, spec: &str, force: bool) -> Result<(), AwareError> {
    // `<id>[@<version>]` (#363). Before this there was no single command that
    // reached a version other than the newest: `install` refused while a copy was
    // on disk ("already installed; use `aware agent update`"), and `update` only
    // ever pulled the latest — so the two messages pointed at each other and the
    // only way through was `uninstall` then `install <id>@<version>`, which
    // DESTROYS a locally-installed agent before failing, because a local agent is
    // not in the registry to reinstall from.
    //
    // Split here rather than in `update_agent_from_registry` so the id it resolves
    // is always just an id, and an empty one is caught before any lookup.
    let (id, version_pin) = match spec.split_once('@') {
        Some((id, v)) if id.trim().is_empty() || v.trim().is_empty() => {
            return Err(AwareError::Validation(format!(
                "agent update: {spec:?} is not <agent>[@<version>] — \
                 both sides of the `@` must be present"
            )));
        }
        Some((id, v)) => (id, Some(v)),
        None => (spec, None),
    };
    let index = crate::registry::fetch::fetch_index_for_install(&ctx.paths.cache_dir())?;
    // Atomic: resolve + fetch + validate before the on-disk install is touched,
    // so a failed re-pull — including a version the registry does not have —
    // leaves the existing agent intact (#174). That property is exactly why the
    // version argument went here rather than on `install --force`.
    // #627: store reference lock first; the update takes its swap locks inside.
    let guard = crate::agent_store::open(&ctx.paths)?;
    let outcome = crate::install::update_agent_from_registry(
        id,
        version_pin,
        force,
        &ctx.paths,
        &index,
        &guard,
    )?;
    drop(guard);
    let installed = outcome.agent.clone();
    match (&outcome.held_back, version_pin) {
        (Some(held), _) => println!(
            "\u{2713} updated {installed} to {}; {held}",
            outcome.registry_version
        ),
        (None, Some(v)) => println!("\u{2713} updated {installed} to {v}"),
        (None, None) => println!("\u{2713} updated {installed}"),
    }
    // An updated agent's command descriptions may have changed, which the presence-based
    // (incremental) path would skip — re-check that agent's command files, and only those.
    let _ = auto_regenerate_plugins(ctx, Refresh::Agents(std::slice::from_ref(&installed)));
    let _ = crate::commands::diagram::auto_regenerate(ctx);
    Ok(())
}

fn update_all(ctx: &Context, force: bool) -> Result<(), AwareError> {
    let discovery = discover_agents(&ctx.paths)?;
    if discovery.agents.is_empty() && discovery.unreadable.is_empty() {
        println!("(no agents installed)");
        return Ok(());
    }
    let ids: Vec<String> = discovery
        .agents
        .iter()
        .map(|d| d.manifest.agent.clone())
        .collect();
    println!("updating {} installed agents...", ids.len());

    let mut updated_ids: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    // A damaged agent is not updated (an update reads the installed manifest
    // first) and no longer stops the others either (#660): it is reported as a
    // failure by name, with its load error, and the readable agents update.
    for u in &discovery.unreadable {
        let id = u.dir_name();
        println!("  \u{2717} {id}: [{}] {}", u.code(), u.error);
        failed.push((id, u.error.to_string()));
    }
    let index = if ids.is_empty() {
        None
    } else {
        Some(crate::registry::fetch::fetch_index_for_install(
            &ctx.paths.cache_dir(),
        )?)
    };
    let mut skipped: Vec<String> = Vec::new();
    for (id, index) in ids.iter().filter_map(|id| index.as_ref().map(|i| (id, i))) {
        // Atomic per-agent update: a failure leaves that agent's existing
        // install untouched rather than deleting it (#174). One transient
        // network error must not cost the user an installed agent.
        //
        // `force` is deliberately NOT passed through (#374). For ONE named agent it is a
        // fair trade — the operator typed the id and the flag together. `--all` breaks
        // that pairing: the id is gone, so the flag stops being a decision about a
        // particular agent and becomes a blanket waiver over a set the operator cannot
        // see. It is also the natural thing to reach for, which is what makes it
        // dangerous: `update --all` fails, the failure names `--force`, and the shortest
        // fix is to append it.
        // #627: one store reference lock per agent, so `--all` never holds it
        // across the whole set.
        let updated = crate::agent_store::open(&ctx.paths).and_then(|guard| {
            crate::install::update_agent_from_registry(id, None, false, &ctx.paths, index, &guard)
        });
        match updated {
            Ok(outcome) => {
                println!("  \u{2713} {}{}", outcome.agent, held_back_suffix(&outcome));
                updated_ids.push(outcome.agent);
            }
            // Under `--all --force`, a local install is SKIPPED rather than replaced —
            // the flag means "do not fail the run over my local builds", not "replace
            // them". Classified on the error rather than pre-checked on the id, because
            // every `Conflict` this call can return comes from
            // `check_update_is_not_destructive` at one of its TWO sites: the agent
            // itself, or a payload that renames onto a local install under a different
            // id. A pre-check could only ever see the first, and the second is the route
            // that defeated the first cut of #370.
            Err(AwareError::Conflict(reason)) if force => {
                println!("  - {id}: skipped — {reason}");
                skipped.push(id.clone());
            }
            Err(e) => {
                println!("  \u{2717} {id}: {e}");
                failed.push((id.clone(), e.to_string()));
            }
        }
    }

    // Refresh derived artefacts once at the end (cheaper than per-agent): the updated
    // agents' command descriptions may have changed, so those files are re-checked.
    let _ = auto_regenerate_plugins(ctx, Refresh::Agents(&updated_ids));
    let _ = crate::commands::diagram::auto_regenerate(ctx);

    println!();
    if skipped.is_empty() {
        println!("{} updated, {} failed", updated_ids.len(), failed.len());
    } else {
        println!(
            "{} updated, {} skipped (local installs), {} failed",
            updated_ids.len(),
            skipped.len(),
            failed.len()
        );
        // Named, because a skip the operator cannot see is the thing this replaced.
        println!("  left alone: {}", skipped.join(", "));
        println!(
            "  to replace one with the registry's copy, name it: aware agent update <id> --force"
        );
    }
    if !failed.is_empty() {
        return Err(AwareError::Validation(format!(
            "{} agent(s) failed to update",
            failed.len()
        )));
    }
    Ok(())
}

fn validate_cmd(ctx: &Context, path: &std::path::Path) -> Result<(), AwareError> {
    if ctx.json {
        return validate_json(path);
    }
    let manifest_path = path.join("manifest.yaml");
    let agent = crate::manifest::loader::load_agent(&manifest_path)?;
    let issues = crate::validate::validate_agent_on_disk(&agent, path);
    if issues.is_empty() {
        println!("✓ {} is valid", path.display());
        return Ok(());
    }
    for i in &issues {
        let tag = match i.severity {
            crate::validate::Severity::Error => "✗",
            crate::validate::Severity::Warning => "⚠",
        };
        println!("{tag} [{}] {}", i.code, i.message);
    }
    if crate::validate::has_errors(&issues) {
        return Err(AwareError::Validation("agent failed validation".into()));
    }
    Ok(())
}

fn validate_json(path: &std::path::Path) -> Result<(), AwareError> {
    const COMMAND: &str = "agent validate";
    let started = Instant::now();
    let mut issues = Vec::new();
    // Validate and hash one private snapshot, so the reported verdict, id and
    // version belong to exactly the tree the reported digest names, even if
    // the source changes (and changes back) meanwhile.
    let snapshot = tempfile::Builder::new()
        .prefix("aware-validate-")
        .tempdir()?;
    // Hash the source first: the tree rules refuse links, which a copy would
    // silently dereference into ordinary files (and install would refuse).
    let copied = crate::install::integrity::tree_digest(path).and_then(|_| {
        crate::fs::copy_dir_recursive(path, snapshot.path()).map_err(AwareError::from)
    });
    if let Err(error) = copied {
        let data = serde_json::json!({
            "agent": null, "version": null, "treeDigest": null, "valid": false,
            "issues": [{
                "severity": "error", "code": "E_AGENT_TREE_UNREADABLE",
                "message": format!("{}: {error}", path.display()),
            }],
        });
        envelope::print_error(
            COMMAND,
            "E_AGENT_INVALID",
            &error.to_string(),
            data,
            started,
        )?;
        return Err(error);
    }
    let path = snapshot.path();
    let parsed = crate::manifest::loader::load_agent(&path.join("manifest.yaml"));
    let (agent, version, digest, failure) = match parsed {
        Ok(agent) => {
            let checked = crate::validate::validate_agent_on_disk(&agent, path);
            let invalid = crate::validate::has_errors(&checked);
            issues.extend(checked.into_iter().map(|issue| serde_json::json!({
                "severity": issue.severity.to_string(), "code": issue.code, "message": issue.message,
            })));
            let (digest, failure) = match crate::install::integrity::tree_digest(path) {
                Ok(digest) => (
                    Some(digest),
                    invalid.then(|| AwareError::Validation("agent failed validation".into())),
                ),
                Err(error) => {
                    issues.push(serde_json::json!({
                        "severity": "error", "code": "E_AGENT_TREE_UNREADABLE", "message": error.to_string(),
                    }));
                    (None, Some(error))
                }
            };
            (Some(agent.agent), Some(agent.version), digest, failure)
        }
        Err(error) => {
            issues.push(serde_json::json!({
                "severity": "error",
                "code": crate::manifest::loader::agent_manifest_error_code(&error),
                "message": error.to_string(),
            }));
            (None, None, None, Some(error))
        }
    };
    let data = serde_json::json!({
        "agent": agent, "version": version, "treeDigest": digest, "valid": failure.is_none(), "issues": issues,
    });
    if let Some(error) = failure {
        envelope::print_error(
            COMMAND,
            "E_AGENT_INVALID",
            &error.to_string(),
            data,
            started,
        )?;
        Err(error)
    } else {
        Ok(envelope::print_ok(COMMAND, data, started)?)
    }
}

/// Standard tarball for ordinary substrate-hosted agents. Runtime-gated agents
/// must instead use an immutable full-commit archive.
const SUBSTRATE_TARBALL: &str =
    "https://github.com/aware-aeco/aware/archive/refs/heads/main.tar.gz";

fn validate_publish_source(
    path: &std::path::Path,
    pinned: bool,
) -> Result<crate::manifest::Agent, AwareError> {
    let manifest_path = path.join("manifest.yaml");
    let agent = crate::manifest::loader::load_agent(&manifest_path)?;

    let issues = crate::validate::validate_agent_on_disk(&agent, path);
    for i in &issues {
        let tag = match i.severity {
            crate::validate::Severity::Error => "✗",
            crate::validate::Severity::Warning => "⚠",
        };
        println!("{tag} [{}] {}", i.code, i.message);
    }
    if crate::validate::has_errors(&issues) {
        return Err(AwareError::Validation(
            "agent failed validation; fix the errors above before publishing".into(),
        ));
    }

    if !pinned {
        use crate::manifest::agent::AgentStatus::RequiresRuntime;
        if agent.status == RequiresRuntime
            || agent
                .commands
                .values()
                .any(|command| command.status == RequiresRuntime)
        {
            return Err(AwareError::Validation(format!(
                "agent {}@{} is runtime-gated and must be published from an immutable full-commit archive; use `aware agent publish <path> --commit <sha>`",
                agent.agent, agent.version
            )));
        }
    }
    Ok(agent)
}

/// Validate and hash the same archived subtree as reindex, even if the
/// working tree has moved on since this release.
fn publish(
    path: &std::path::Path,
    commit: Option<&str>,
    release_key: Option<&str>,
) -> Result<(), AwareError> {
    // The path in the requested commit may no longer exist in this checkout.
    let abs = if commit.is_some() {
        std::path::absolute(path)?
    } else {
        path.canonicalize()?
    };
    let Some((index_path, rel)) = find_registry_root(&abs) else {
        if commit.is_some() {
            return Err(AwareError::Validation(
                "pinned publish requires a checkout containing registry-index.json".into(),
            ));
        }
        validate_publish_source(path, false)?;
        println!(
            "To publish, run `aware agent publish` from inside an aware checkout containing registry-index.json."
        );
        return Ok(());
    };
    let repo_root = index_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let relative = rel.replace('\\', "/");
    let (agent, tarball, subdir, digest) = if let Some(sha) = commit {
        if relative.is_empty()
            || relative
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(AwareError::Validation(
                "publish requires an agent directory inside the registry checkout".into(),
            ));
        }
        let tarball = format!("https://github.com/aware-aeco/aware/archive/{sha}.tar.gz");
        let prefix =
            crate::registry::index::github_commit_archive_root(&tarball).ok_or_else(|| {
                AwareError::Validation(
                    "--commit requires exactly 40 lowercase hex characters".into(),
                )
            })?;
        let temp = tempfile::tempdir()?;
        let root = extract_pinned_release(repo_root, sha, &relative, temp.path())?;
        (
            validate_publish_source(&root, true)?,
            tarball,
            format!("{prefix}{relative}"),
            crate::install::integrity::tree_digest(&root)?,
        )
    } else {
        let agent = validate_publish_source(&abs, false)?;
        (
            agent,
            SUBSTRATE_TARBALL.to_owned(),
            format!("aware-main/{relative}"),
            crate::install::integrity::checkout_tree_digest(repo_root, &abs)?,
        )
    };
    let id = &agent.agent;
    let version = release_key.unwrap_or(&agent.version);
    if crate::validate::parse_semver(version).is_none() {
        return Err(AwareError::Validation(format!(
            "invalid release key {version:?}; expected strict SemVer such as 1.2.3"
        )));
    }
    let entry = crate::registry::VersionEntry {
        tarball,
        subdir,
        manifest_agent: Some(id.clone()),
        manifest_version: Some(agent.version.clone()),
        bundle_digest: Some(digest),
        minimum_cli_version: agent.minimum_cli_version,
    };
    let raw = std::fs::read_to_string(&index_path)?;
    let updated = merge_publish_release(&raw, id, version, &entry)?;
    std::fs::write(&index_path, &updated)?;

    println!("✓ staged {id}@{version} in {}", index_path.display());
    println!("  subdir: {}", entry.subdir);
    println!();
    println!("Review the change, then open a PR to the GitHub registry:");
    println!("  aware agent reindex");
    println!("  git add registry-index.json registry-catalog.json");
    println!("  git commit -m \"registry: publish {id}@{version}\"");
    println!("  gh pr create --fill        # or push your fork and open the PR on GitHub");
    Ok(())
}

/// Walk up from `start` for `registry-index.json`. Returns
/// `(index_path, agent_path_relative_to_repo_root)` when found.
fn find_registry_root(start: &std::path::Path) -> Option<(std::path::PathBuf, String)> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let candidate = d.join("registry-index.json");
        if candidate.is_file() {
            let rel = start.strip_prefix(d).ok()?;
            return Some((candidate, rel.to_string_lossy().into_owned()));
        }
        dir = d.parent();
    }
    None
}

/// Insert `id@version → {tarball, subdir}` into a registry index document,
/// refreshing `updated-at`. Pure (string → string) for testability.
///
/// Merges at the JSON-value level (relying on serde_json's `preserve_order`)
/// so existing agents keep their on-disk order — a new agent is appended, and
/// a new version is appended within an existing agent — which keeps the
/// publish diff minimal and reviewable instead of re-sorting the whole index.
///
/// **Refuses to put two of this agent's versions in one subdir.** That subdir holds
/// exactly one manifest, so `agent reindex` cannot describe both keys from it and
/// refuses to build a catalog (#454). Enforcing the same rule here is what stops the
/// registry's producer emitting an index its own generator rejects — publish printing
/// "✓ staged", and the next `reindex` exiting 3 (Codex review, PR #457 round 3).
///
/// **It refuses rather than retiring the old key, and that distinction is the whole
/// point.** An earlier revision superseded any version sharing the payload, which reads
/// as tidy bookkeeping and is in fact destructive: the index key is a RELEASE key on its
/// own axis, not a restatement of `manifest.version`. 68 of the 78 shipped entries prove
/// it — `tekla` is published as `2025.0.1` over a manifest declaring `0.1.4`. Superseding
/// therefore deleted `2025.0.1` and inserted `0.1.4` on an ordinary publish of an
/// UNCHANGED agent, breaking every external pin on the released key, which no rewrite of
/// this repo's own bundles can reach. Whether an existing release key is stale or still
/// pinned is not knowable from the manifest, so this refuses and lets a human decide
/// (Codex review, PR #457 round 6).
#[cfg(test)]
fn merge_publish_entry(
    index_json: &str,
    id: &str,
    version: &str,
    tarball: &str,
    subdir: &str,
) -> Result<String, AwareError> {
    merge_publish_release(
        index_json,
        id,
        version,
        &crate::registry::VersionEntry {
            tarball: tarball.into(),
            subdir: subdir.into(),
            manifest_agent: Some(id.into()),
            manifest_version: Some(version.into()),
            bundle_digest: None,
            minimum_cli_version: None,
        },
    )
}

fn merge_publish_release(
    index_json: &str,
    id: &str,
    version: &str,
    release: &crate::registry::VersionEntry,
) -> Result<String, AwareError> {
    let subdir = release.subdir.as_str();
    let mut doc: serde_json::Value = serde_json::from_str(index_json)?;
    let agents = doc
        .get_mut("agents")
        .and_then(|a| a.as_object_mut())
        .ok_or_else(|| AwareError::Validation("registry index missing `agents` object".into()))?;
    let entry = agents
        .entry(id.to_string())
        .or_insert_with(|| serde_json::json!({ "versions": {} }));
    if let Some(target) = entry.get("alias-of").and_then(|value| value.as_str()) {
        return Err(AwareError::Validation(format!(
            "registry key {id} is a rename alias for {target}, so it cannot publish a new {id} payload; publish the agent under {target}, or remove the alias only if the rename is being reversed"
        )));
    }
    let versions = entry
        .get_mut("versions")
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| {
            AwareError::Validation(format!("registry entry {id} missing a `versions` object"))
        })?;

    // Existing pins are immutable. Keep legacy mutable-to-mutable corrections.
    if let Some(previous) = versions.get(version)
        && (crate::registry::github_commit_archive_source(&release.tarball, subdir).is_some()
            || crate::registry::github_commit_archive_source(
                previous["tarball"].as_str().unwrap_or_default(),
                previous["subdir"].as_str().unwrap_or_default(),
            )
            .is_some())
        && previous != &serde_json::to_value(release)?
    {
        return Err(AwareError::Validation(format!(
            "{id}@{version} already exists; choose a new --release-key to preserve the published entry"
        )));
    }
    // Both sides of the comparison must be portably written or the keys are meaningless.
    // `publish` derives its own subdir with `/`, so this fires on an entry ALREADY in the
    // index — malformed input that would resolve differently per platform.
    crate::registry::check_subdir_portable(subdir).map_err(AwareError::Validation)?;
    for (ver, ve) in versions.iter() {
        if let Some(s) = ve.get("subdir").and_then(|s| s.as_str())
            && let Err(reason) = crate::registry::check_subdir_portable(s)
        {
            return Err(AwareError::Validation(format!("{id}@{ver}: {reason}")));
        }
    }
    // Keyed through the routine `reindex`'s guard AND loader use, so publish cannot stage
    // a pair reindex then refuses — which is exactly how the producer came to emit what
    // the generator rejects (Codex review, PR #457, rounds 3 and 7).
    // Case-folded for the same reason the guard folds: the index is one file served to
    // every platform, and a case-insensitive checkout resolves `foo` and `Foo` to one
    // folder (Codex review, PR #457 round 9).
    // Keep an unpinned publish from silently switching an agent's pinned
    // releases back to a moving archive when the author forgets --commit.
    let source_key = |tarball: &str, path: &str| {
        if release.tarball == SUBSTRATE_TARBALL {
            crate::registry::portable_subdir_key(path)
        } else {
            crate::registry::catalog_source_key(tarball, path)
        }
    };
    let target = source_key(&release.tarball, subdir);
    let conflict = versions.iter().find(|(ver, ve)| {
        ver.as_str() != version
            && ve.get("subdir").and_then(|s| s.as_str()).is_some_and(|s| {
                source_key(ve["tarball"].as_str().unwrap_or_default(), s) == target
            })
    });
    if let Some((other, other_entry)) = conflict {
        // Quote the OCCUPYING entry's subdir as written, not the folded key — the author
        // has to find that string in the file, and `foo` shown for `Foo` sends them
        // looking for a line that is not there.
        let occupied = other_entry
            .get("subdir")
            .and_then(|s| s.as_str())
            .unwrap_or(subdir);
        // A case-only difference is a different mistake with a different remedy: on the
        // author's Linux checkout those ARE two folders, so "already publishes it" would
        // read as simply wrong unless the message says why they collide anyway.
        let why = if crate::registry::checkout_relative_subdir(occupied)
            == crate::registry::checkout_relative_subdir(subdir)
        {
            String::new()
        } else {
            format!(
                " Those two differ only in case, which is two folders on Linux but ONE on a \
                 case-insensitive checkout (Windows, macOS) — and registry-index.json is a \
                 single file served to every platform, so '{subdir}' cannot be a distinct \
                 location for all of them."
            )
        };
        return Err(AwareError::Validation(format!(
            "{id}@{other} already publishes subdir '{occupied}', so staging {id}@{version} \
             there would reuse its folder without a distinct immutable pin.{why} \
             Give {version} its own subdir by using --commit with a different merged commit."
        )));
    }

    versions.insert(version.to_string(), serde_json::to_value(release)?);
    doc["updated-at"] = serde_json::Value::String(crate::builder::now_iso());
    let completed: crate::registry::Index = serde_json::from_value(doc.clone())?;
    for (existing_key, existing_entry) in &completed.agents {
        for (existing_version, existing_release) in &existing_entry.versions {
            crate::registry::index::validate_release_contract(
                existing_key,
                existing_version,
                existing_entry,
                existing_release,
            )
            .map_err(AwareError::Validation)?;
        }
    }
    let mut out = serde_json::to_string_pretty(&doc)?;
    out.push('\n');
    Ok(out)
}

#[cfg(test)]
mod publish_tests {
    use super::*;

    const SAMPLE: &str = r#"{"version":"1.0","updated-at":"old","agents":{"tekla":{"versions":{"2025.0.1":{"tarball":"t","subdir":"s","manifest-agent":"tekla","manifest-version":"0.1.5"}}}},"bundles":{}}"#;

    #[test]
    fn merge_adds_new_agent_and_preserves_existing() {
        let out = merge_publish_entry(
            SAMPLE,
            "bcf-file",
            "0.2.0",
            SUBSTRATE_TARBALL,
            "aware-main/20-agents/aeco/construction/bcf-file",
        )
        .unwrap();
        let parsed = crate::registry::Index::parse(out.as_bytes()).unwrap();
        assert!(parsed.agents.contains_key("tekla"), "existing agent kept");
        let (v, e) = parsed.resolve("bcf-file", Some("0.2.0")).unwrap();
        assert_eq!(v, "0.2.0");
        assert_eq!(e.tarball, SUBSTRATE_TARBALL);
        assert_eq!(e.subdir, "aware-main/20-agents/aeco/construction/bcf-file");
        assert_eq!(e.manifest_agent.as_deref(), Some("bcf-file"));
        assert_eq!(e.manifest_version.as_deref(), Some("0.2.0"));
        assert_ne!(parsed.updated_at, "old", "updated-at refreshed");
    }

    #[test]
    fn merge_refuses_to_preserve_an_existing_release_without_manifest_bindings() {
        let legacy = r#"{"version":"1.0","updated-at":"old","agents":{"tekla":{"versions":{"2025.0.1":{"tarball":"t","subdir":"s"}}}},"bundles":{}}"#;
        let error = merge_publish_entry(legacy, "demo", "1.0.0", "t", "demo")
            .unwrap_err()
            .to_string();
        assert!(error.contains("tekla@2025.0.1"), "{error}");
        assert!(error.contains("missing manifest-agent"), "{error}");
    }

    #[test]
    fn merge_refuses_to_publish_a_new_payload_through_a_rename_alias() {
        let alias = r#"{"version":"1.0","updated-at":"old","agents":{"old":{"alias-of":"new","versions":{"1.0.0":{"tarball":"t","subdir":"new","manifest-agent":"new","manifest-version":"1.0.0"}}}},"bundles":{}}"#;
        let error = merge_publish_entry(alias, "old", "2.0.0", "t2", "old")
            .unwrap_err()
            .to_string();
        assert!(error.contains("old is a rename alias for new"), "{error}");
        assert!(error.contains("publish the agent under new"), "{error}");
    }

    #[test]
    fn merge_adds_version_to_existing_agent() {
        // A DIFFERENT subdir, so both versions coexist — the multi-version shape that
        // `reindex` can describe, because each key has its own manifest to read.
        let out = merge_publish_entry(SAMPLE, "tekla", "2026.0.0", "tb", "sd").unwrap();
        let parsed = crate::registry::Index::parse(out.as_bytes()).unwrap();
        let tekla = parsed.agents.get("tekla").unwrap();
        assert!(tekla.versions.contains_key("2025.0.1"), "old version kept");
        assert!(tekla.versions.contains_key("2026.0.0"), "new version added");
    }

    #[test]
    fn merge_refuses_to_put_two_versions_in_one_subdir() {
        // #454 at the producer: staging a second key on a folder that already has one
        // would build an index `agent reindex` refuses, since that folder holds a single
        // manifest. Publish says so instead of emitting it (Codex review, PR #457 r3).
        let err = merge_publish_entry(SAMPLE, "tekla", "2026.0.0", "t", "s").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("tekla@2025.0.1") && msg.contains("already publishes subdir"),
            "the message names the occupying key: {msg}"
        );
        assert!(msg.contains("own subdir"), "and states the remedy: {msg}");
    }

    #[test]
    fn merge_refuses_a_conflict_spelled_differently() {
        // The occupying entry's subdir and the incoming one name one directory in two
        // spellings. A raw-string comparison would miss it and stage the conflict anyway
        // (Codex review, PR #457, rounds 2 and 6).
        for spelling in ["s/", "s/.", "./s", "x/../s"] {
            let err = merge_publish_entry(SAMPLE, "tekla", "2026.0.0", "t", spelling)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("tekla@2025.0.1"),
                "'{spelling}' is the same folder as 's': {err}"
            );
        }
    }

    #[test]
    fn merge_does_not_delete_a_release_key_whose_axis_differs_from_the_manifest() {
        // The defect this refusal replaced, pinned so it cannot come back. An index key is
        // a RELEASE key on its own axis: 68 of 78 shipped entries differ from their
        // manifest version, `tekla` being published as `2025.0.1` over a `0.1.4` manifest.
        // An earlier revision "superseded" the payload-sharing key, so publishing that
        // UNCHANGED agent deleted `2025.0.1` — breaking every external pin on the released
        // version (Codex review, PR #457 round 6).
        let err = merge_publish_entry(SAMPLE, "tekla", "0.1.4", "t", "s");
        assert!(
            err.is_err(),
            "the conflict is refused, not resolved by deletion"
        );

        // And nothing in the returned document can have dropped it, because no document
        // is returned at all — the caller writes only on Ok.
        let untouched = crate::registry::Index::parse(SAMPLE.as_bytes()).unwrap();
        assert!(
            untouched.agents["tekla"].versions.contains_key("2025.0.1"),
            "the release key survives"
        );
    }

    #[test]
    fn merge_refuses_a_conflict_hidden_by_the_archive_root_prefix() {
        // Codex review (PR #457 round 7): `reindex` strips `aware-main/` before reading the
        // checkout, so an entry written WITHOUT the prefix names the same folder as one
        // written with it. Publish keys on the same routine, so it refuses here too rather
        // than staging an index reindex will reject.
        let src = r#"{"version":"1.0","updated-at":"old","agents":{"demo":{"versions":{"0.1.0":{"tarball":"t","subdir":"20-agents/demo"}}}},"bundles":{}}"#;
        let err = merge_publish_entry(src, "demo", "0.2.0", "t", "aware-main/20-agents/demo")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("demo@0.1.0"),
            "the prefixed and bare spellings are one folder: {err}"
        );
    }

    #[test]
    fn merge_refuses_a_backslash_subdir_already_in_the_index() {
        // Codex review (PR #457 round 8): a backslash separates on Windows and does not on
        // Linux, so an entry carrying one resolves to different manifests per platform and
        // no collision key over it is meaningful. `publish` derives its own subdir with
        // `/`, so this can only arrive as malformed input already in the index.
        let src = r#"{"version":"1.0","updated-at":"old","agents":{"demo":{"versions":{"0.1.0":{"tarball":"t","subdir":"aware-main\\demo"}}}},"bundles":{}}"#;
        let err = merge_publish_entry(src, "demo", "0.2.0", "t", "aware-main/other")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("backslash") && err.contains("demo@0.1.0"),
            "the malformed entry is named: {err}"
        );
    }

    #[test]
    fn merge_refuses_a_subdir_differing_only_in_case() {
        // Codex review (PR #457 round 9): two folders on Linux, one on a case-insensitive
        // checkout. The message has to explain that, or on the author's Linux machine
        // "already publishes it" reads as simply wrong.
        let src = r#"{"version":"1.0","updated-at":"old","agents":{"demo":{"versions":{"0.1.0":{"tarball":"t","subdir":"aware-main/demo"}}}},"bundles":{}}"#;
        let err = merge_publish_entry(src, "demo", "0.2.0", "t", "aware-main/Demo")
            .unwrap_err()
            .to_string();
        assert!(err.contains("demo@0.1.0"), "names the occupying key: {err}");
        assert!(
            err.contains("differ only in case"),
            "and says why they collide: {err}"
        );
        // The OCCUPYING entry is quoted as written, so the author can find that line.
        assert!(
            err.contains("'aware-main/demo'"),
            "quotes the real stored subdir, not the folded key: {err}"
        );
    }

    #[test]
    fn merge_republishing_one_version_overwrites_its_own_entry() {
        // Re-publishing the SAME key is how a subdir/tarball correction lands, so it must
        // not be mistaken for a conflict with itself.
        let out = merge_publish_entry(SAMPLE, "tekla", "2025.0.1", "t2", "s").unwrap();
        let parsed = crate::registry::Index::parse(out.as_bytes()).unwrap();
        let (_, e) = parsed.resolve("tekla", Some("2025.0.1")).unwrap();
        assert_eq!(e.tarball, "t2", "the entry is updated in place");
        assert_eq!(parsed.agents["tekla"].versions.len(), 1);
    }

    #[test]
    fn merge_preserves_existing_agent_order_and_appends() {
        // Deliberately non-alphabetical on-disk order: zebra before alpha.
        let src = r#"{"version":"1.0","updated-at":"old","agents":{"zebra":{"versions":{"1.0.0":{"tarball":"t","subdir":"z","manifest-agent":"zebra","manifest-version":"1.0.0"}}},"alpha":{"versions":{"1.0.0":{"tarball":"t","subdir":"a","manifest-agent":"alpha","manifest-version":"1.0.0"}}}},"bundles":{}}"#;
        let out = merge_publish_entry(src, "middle", "1.0.0", "t", "m").unwrap();
        let zebra = out.find("\"zebra\"").unwrap();
        let alpha = out.find("\"alpha\"").unwrap();
        let middle = out.find("\"middle\"").unwrap();
        // Original order is kept (zebra, then alpha) and the new agent is appended last —
        // NOT re-sorted alphabetically.
        assert!(
            zebra < alpha,
            "existing order preserved (zebra before alpha)"
        );
        assert!(alpha < middle, "new agent appended after existing ones");
    }
}

#[derive(Serialize)]
struct AgentListRow {
    source: &'static str,
    id: String,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sdk_target: Option<String>,
    kind: String,
    skills: usize,
    commands: usize,
    /// Every `(version, digest)` the immutable agent store holds for this id
    /// (#626) — display only; whether an app runs is `aware app check`'s call.
    stored: Vec<crate::agent_store::StoredVersion>,
    /// Store entries whose record could not be read (path + reason) — shown,
    /// never silently dropped.
    #[serde(rename = "unreadable-stored")]
    unreadable_stored: Vec<crate::agent_resolution::InvalidCandidate>,
}

/// An installed agent whose `manifest.yaml` could not be loaded (#660),
/// reported beside the readable agents instead of failing the listing.
#[derive(Serialize)]
struct AgentListInvalidRow {
    source: &'static str,
    /// The agent's directory under `agents/` — its id by install convention.
    id: String,
    /// The manifest that failed.
    path: String,
    /// `E_AGENT_MANIFEST_INVALID` (parse/validation) or
    /// `E_AGENT_MANIFEST_UNREADABLE` (the file could not be read).
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct AgentListData {
    agents: Vec<AgentListRow>,
    /// Additive (#660): always present, empty when every agent loaded.
    invalid: Vec<AgentListInvalidRow>,
}

fn describe(ctx: &Context, agent_id: &str, available: bool) -> Result<(), AwareError> {
    let started = Instant::now();
    // `--available` reads the registry catalog (a not-yet-installed agent). Without it,
    // `describe` is installed-only and keeps its not-found = exit-7 contract — but the
    // error points at `--available` so a user who meant the catalog gets unstuck.
    if available {
        return describe_from_catalog(ctx, agent_id, started);
    }
    // Damage in another agent no longer fails this describe; damage in THIS
    // agent comes back as its own load error — inside the envelope under
    // `--json` (#660).
    let captured = if ctx.json {
        capture_description(ctx, agent_id)
    } else {
        discover_agents(&ctx.paths)?
            .require_one(agent_id)
            .map(|d| d.map(|d| (d, None)))
    };
    let (d, captured) = match captured {
        Ok(Some(d)) => d,
        Ok(None) => {
            return Err(AwareError::NotFound(format!(
                "agent '{agent_id}' is not installed — try \
                 `aware agent describe {agent_id} --available` to view it in the registry catalog"
            )));
        }
        Err(error) if ctx.json => {
            let code = envelope::code_in(&error)
                .unwrap_or_else(|| crate::manifest::loader::agent_manifest_error_code(&error));
            envelope::print_error(
                "agent describe",
                code,
                &error.to_string(),
                serde_json::Value::Null,
                started,
            )?;
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    if let Some((identity, source, digest)) = captured {
        use crate::install::provenance;
        // The network lookup may block. The manifest, receipt and digests
        // were captured together, and no store or swap lock is held here.
        let official_index = provenance::source_claims_official(source.as_ref())
            .then(crate::registry::fetch::fetch_fresh_official_index)
            .transpose()
            .ok()
            .flatten();
        let provenance = provenance::assess_captured(
            source,
            &d.manifest.agent,
            &d.manifest.version,
            official_index.as_ref(),
            || digest,
        );
        let data = describe_installed_json(ctx, &d.manifest, &d.root, provenance, identity);
        return Ok(envelope::print_ok("agent describe", data, started)?);
    }
    describe_installed(&d.manifest, &d.root)
}

#[derive(Default)]
struct DescriptionIdentity {
    manifest_sha256: Option<String>,
    tree_digest: Option<String>,
    generation: Option<u64>,
}

type CapturedDescription = (
    DescriptionIdentity,
    Option<crate::install::InstallSource>,
    Result<String, AwareError>,
);

/// The lock files of a readable home the caller cannot write (a shared
/// install) cannot be opened.
fn is_unwritable_home(error: &AwareError) -> bool {
    matches!(error, AwareError::Io(error) if matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    ))
}

/// Describe without the lock-dependent identity fields (#924).
fn describe_unlocked(
    ctx: &Context,
    id: &str,
) -> Result<
    Option<(
        crate::manifest::loader::DiscoveredAgent,
        Option<CapturedDescription>,
    )>,
    AwareError,
> {
    let Some(found) = discover_agents(&ctx.paths)?.require_one(id)? else {
        return Ok(None);
    };
    let digest = crate::install::integrity::tree_digest(&found.root);
    let identity = DescriptionIdentity {
        manifest_sha256: std::fs::read(found.root.join("manifest.yaml"))
            .ok()
            .map(|bytes| crate::runtime::probe::manifest_sha256(&bytes)),
        tree_digest: None,
        generation: None,
    };
    let source = crate::install::provenance::read(&found.root);
    Ok(Some((found, Some((identity, source, digest)))))
}

fn capture_description(
    ctx: &Context,
    id: &str,
) -> Result<
    Option<(
        crate::manifest::loader::DiscoveredAgent,
        Option<CapturedDescription>,
    )>,
    AwareError,
> {
    use crate::manifest::loader;
    if !loader::is_safe_segment(id) || swap::is_swap_area(id) {
        return Ok(None);
    }
    // An invocation overlay agent has no home-copy identity, so describing
    // it takes no home locks (AWARE_HOME may be read-only).
    if let Some(found) = discover_agents(&ctx.paths)?.require_one(id)?
        && loader::is_overlay_root(&found.root)
    {
        let manifest = found.root.join("manifest.yaml");
        let digest = crate::install::integrity::tree_digest(&found.root);
        let identity = DescriptionIdentity {
            manifest_sha256: std::fs::read(manifest)
                .ok()
                .map(|bytes| crate::runtime::probe::manifest_sha256(&bytes)),
            tree_digest: None,
            generation: None,
        };
        let source = crate::install::provenance::read(&found.root);
        return Ok(Some((found, Some((identity, source, digest)))));
    }
    // A readable home the caller cannot write (a shared install) cannot open
    // the lock files: describe it without the lock-dependent identity fields
    // rather than fail (#924).
    let guard = match crate::agent_store::open_for_report(&ctx.paths) {
        Ok(guard) => guard,
        Err(error) if is_unwritable_home(&error) => return describe_unlocked(ctx, id),
        Err(error) => return Err(error),
    };
    let held = match swap::read_lock(&ctx.paths, &guard, &[id]) {
        Ok(held) => held,
        Err(error) if is_unwritable_home(&error) => return describe_unlocked(ctx, id),
        Err(error) => return Err(error),
    };
    let Some(mut found) = discover_agents(&ctx.paths)?.require_one(id)? else {
        return Ok(None);
    };
    let manifest = found.root.join("manifest.yaml");
    let overlay = loader::is_overlay_root(&found.root);
    let dir_id = found
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(id);
    // Discovery also accepts manually named folders. For a home copy whose
    // directory differs, lock the actual directory and reload its manifest.
    let held = if !overlay && swap::lock_key(dir_id) != swap::lock_key(id) {
        drop(held);
        let actual = swap::read_lock(&ctx.paths, &guard, &[dir_id])?;
        found.manifest = loader::load_agent(&manifest)?;
        if found.manifest.agent != id {
            return Ok(None);
        }
        actual
    } else {
        held
    };
    let digest = crate::install::integrity::tree_digest(&found.root);
    let identity = DescriptionIdentity {
        manifest_sha256: std::fs::read(manifest)
            .ok()
            .map(|bytes| crate::runtime::probe::manifest_sha256(&bytes)),
        tree_digest: (!overlay).then(|| digest.as_ref().ok().cloned()).flatten(),
        generation: (!overlay)
            .then(|| ops::generation(&ctx.paths, dir_id))
            .transpose()?,
    };
    let source = crate::install::provenance::read(&found.root);
    drop(held);
    Ok(Some((found, Some((identity, source, digest)))))
}

type DescribedInput = (
    String,
    Option<String>,
    String,
    bool,
    serde_json::Value,
    Option<String>,
);

/// One row per declared command input: `(name, type, in, required, default,
/// description)`. `in` is `query` when the manifest names none (the REST
/// request builder's default); `required` is the manifest's flag, else true for
/// a path input (the URL cannot be built without it) and false otherwise.
fn describe_inputs(declared: &serde_json::Value) -> Vec<DescribedInput> {
    let Some(map) = declared.as_object() else {
        return Vec::new();
    };
    map.iter()
        .map(|(name, spec)| {
            let text = |key: &str| spec.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let location = text("in").unwrap_or_else(|| "query".to_string());
            let required = spec
                .get("required")
                .and_then(|v| v.as_bool())
                .unwrap_or(location == "path");
            (
                name.clone(),
                // `name: string` is shorthand for `name: {type: string}`.
                spec.as_str().map(str::to_string).or_else(|| text("type")),
                location,
                required,
                spec.get("default")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                text("description").map(|d| d.trim().to_string()),
            )
        })
        .collect()
}

/// Render an INSTALLED agent's manifest.
fn describe_installed_json<'a>(
    ctx: &Context,
    m: &'a Agent,
    root: &std::path::Path,
    bundle_provenance: crate::install::provenance::BundleProvenance,
    identity: DescriptionIdentity,
) -> impl Serialize + use<'a> {
    #[derive(Serialize)]
    struct CommandRow {
        name: String,
        lifecycle: String,
        category: String,
        status: String,
        description: String,
        /// The command's mode with no calling node (#628).
        mode: &'static str,
        /// `declared` | `overridable` | `inferred` | `inherited` — only
        /// `declared` is the agent author's promise about the effect.
        #[serde(rename = "mode-basis")]
        mode_basis: &'static str,
        #[serde(rename = "mode-overridable")]
        mode_overridable: bool,
        /// App-backed agents: the backing app whose effect this is.
        #[serde(rename = "inherited-from", skip_serializing_if = "Option::is_none")]
        inherited_from: Option<String>,
        /// App-backed agents: every node of the backing app is declared
        /// read-only under its own approved pins.
        #[serde(
            rename = "inherited-read-only",
            skip_serializing_if = "Option::is_none"
        )]
        inherited_read_only: Option<bool>,
        /// App-backed agents: why the inherited effect could not be
        /// evaluated (the backing app is not approved, its pins are not
        /// stored, …); `mode` is then the synthesized boundary mode.
        #[serde(rename = "inherited-detail", skip_serializing_if = "Option::is_none")]
        inherited_detail: Option<String>,
        /// The inputs the command declares (#711), so a caller can build
        /// `agent invoke --inputs` without reading the manifest.
        inputs: Vec<InputRow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        capabilities: Option<&'static [&'static str]>,
        /// The provider permissions to request, and whether the provider
        /// requires tenant admin consent for them (#709). Absent when the
        /// manifest declares none.
        #[serde(skip_serializing_if = "Option::is_none")]
        permissions: Option<PermissionsRow>,
    }
    #[derive(Serialize)]
    struct PermissionsRow {
        scopes: Vec<String>,
        #[serde(rename = "admin-consent")]
        admin_consent: bool,
    }
    #[derive(Serialize)]
    struct InputRow {
        name: String,
        #[serde(rename = "type")]
        ty: Option<String>,
        /// `path` | `query` | `header` | `cookie` | `body` (query when undeclared).
        #[serde(rename = "in")]
        location: String,
        required: bool,
        default: serde_json::Value,
        description: Option<String>,
    }
    #[derive(Serialize)]
    struct DescribeData<'a> {
        source: &'static str,
        agent: &'a str,
        version: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        sdk_target: Option<&'a str>,
        display_name: Option<&'a str>,
        description: &'a str,
        stateful: bool,
        status: &'static str,
        #[serde(
            rename = "minimum-cli-version",
            skip_serializing_if = "Option::is_none"
        )]
        minimum_cli_version: Option<&'a str>,
        license: &'a str,
        vendor: Option<&'a str>,
        commands: Vec<CommandRow>,
        skills: &'a [String],
        skill_count: usize,
        command_count: usize,
        curated_count: usize,
        reflected_count: usize,
        #[serde(rename = "agent-bundle-provenance")]
        bundle_provenance: crate::install::provenance::BundleProvenance,
        /// SHA-256 of the installed manifest's bytes — the same value
        /// `aware agent probe` reports, so a host can tell whether a stored
        /// probe receipt is still current (#617).
        #[serde(rename = "manifestSha256")]
        manifest_sha256: Option<String>,
        #[serde(rename = "treeDigest", skip_serializing_if = "Option::is_none")]
        tree_digest: Option<String>,
        #[serde(rename = "installGeneration", skip_serializing_if = "Option::is_none")]
        install_generation: Option<u64>,
        /// The declared probe, or `null` when none is declared (or the block
        /// is invalid — `aware agent validate` names the rule it broke).
        probe: Option<ProbeSummary>,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ProbeSummary {
        command: String,
        describe: String,
        kind: &'static str,
        reviewed: bool,
        origin: Option<String>,
        credential_handle: Option<String>,
    }

    let probe = crate::manifest::probe::parse_probe(m)
        .ok()
        .flatten()
        .map(|decl| ProbeSummary {
            credential_handle: crate::runtime::probe::credential_handle(m, &decl),
            command: decl.command,
            describe: decl.describe,
            kind: decl.kind.as_str(),
            // The same outside-the-manifest anchor the probe uses: the
            // installed bundle digest against the fresh official index.
            reviewed: bundle_provenance.verified,
            origin: decl.rest_origin,
        });

    let backed_by = m.transport.app.as_ref().map(|t| t.backed_by.clone());
    let cmds: Vec<CommandRow> = m
        .commands
        .iter()
        .map(|(n, c)| {
            let resolved = m.mode_basis(n, Some(c), None);
            let mut row = CommandRow {
                name: n.clone(),
                lifecycle: format!("{:?}", c.lifecycle).to_lowercase(),
                category: format!("{:?}", m.category_of(c)).to_lowercase(),
                status: c.status.as_str().to_string(),
                description: c.description.clone(),
                mode: resolved.mode.as_str(),
                mode_basis: resolved.basis.describe_label(),
                mode_overridable: c.mode_overridable,
                inherited_from: None,
                inherited_read_only: None,
                inherited_detail: None,
                inputs: describe_inputs(&serde_json::to_value(&c.inputs).unwrap_or_default())
                    .into_iter()
                    .map(|i| InputRow {
                        name: i.0,
                        ty: i.1,
                        location: i.2,
                        required: i.3,
                        default: i.4,
                        description: i.5,
                    })
                    .collect(),
                capabilities: crate::runtime::invoker::BuiltinInvoker::command_capabilities(
                    &m.transport,
                    &m.agent,
                    n,
                ),
                permissions: c.permissions.as_ref().map(|p| PermissionsRow {
                    scopes: p.scopes.clone(),
                    admin_consent: p.admin_consent,
                }),
            };
            if resolved.basis == crate::manifest::agent::ModeBasis::Inherited {
                row.inherited_from = backed_by.clone();
                match inherited_effect(ctx, backed_by.as_deref().unwrap_or(""), n) {
                    Ok(effect) => {
                        row.mode = effect.mode.as_str();
                        row.inherited_read_only = Some(effect.read_only);
                    }
                    Err(reason) => row.inherited_detail = Some(reason),
                }
            }
            row
        })
        .collect();

    DescribeData {
        source: if crate::manifest::loader::is_overlay_root(root) {
            "overlay"
        } else {
            "home"
        },
        agent: &m.agent,
        version: &m.version,
        sdk_target: m.sdk_target.as_deref(),
        display_name: m.display_name.as_deref(),
        description: &m.description,
        stateful: m.stateful,
        status: m.status.as_str(),
        minimum_cli_version: m.minimum_cli_version.as_deref(),
        license: &m.license,
        vendor: m.vendor.as_deref(),
        command_count: m.command_count(),
        skill_count: m.skill_count(),
        curated_count: m.curated_count(),
        reflected_count: m.reflected_count(),
        commands: cmds,
        skills: &m.skills,
        bundle_provenance,
        manifest_sha256: identity.manifest_sha256,
        tree_digest: identity.tree_digest,
        install_generation: identity.generation,
        probe,
    }
}

#[cfg(test)]
mod describe_tests {
    use super::*;

    #[test]
    fn typed_property_sets_capability_follows_the_ifc_write_builtin() {
        assert_ifc_write_builtin_capability("ifc.write.typed-property-sets/1");
    }

    #[test]
    fn member_label_name_capability_follows_the_ifc_write_builtin() {
        assert_ifc_write_builtin_capability("ifc.write.member-label-name/1");
    }

    #[test]
    fn project_info_capability_follows_the_ifc_write_builtin() {
        assert_ifc_write_builtin_capability("ifc.write.project-info/1");
    }

    #[test]
    fn edge_preparation_and_groove_weld_capabilities_follow_the_ifc_write_builtin() {
        assert_ifc_write_builtin_capability("ifc.write.edge-preparation/1");
        assert_ifc_write_builtin_capability("ifc.write.groove-weld/1");
    }

    #[test]
    fn edge_preparation_and_groove_weld_capabilities_follow_the_viewer_render_builtin() {
        assert_builtin_capability("viewer-3d", "render", "viewer-3d.edge-preparation/1");
        assert_builtin_capability("viewer-3d", "render", "viewer-3d.groove-weld/1");
    }

    #[test]
    fn member_end_preparation_capabilities_follow_both_builtins() {
        assert_ifc_write_builtin_capability("ifc.write.member-end-preparation/1");
        assert_builtin_capability("viewer-3d", "render", "viewer-3d.member-end-preparation/1");
    }

    fn assert_ifc_write_builtin_capability(expected: &str) {
        assert_builtin_capability("ifc", "write", expected);
    }

    fn assert_builtin_capability(agent: &str, name: &str, expected: &str) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../20-agents/_core")
            .join(agent);
        let mut manifest =
            crate::manifest::loader::load_agent(&root.join("manifest.yaml")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let ctx = Context {
            paths: crate::paths::Paths {
                aware_home: home.path().to_owned(),
            },
            json: true,
        };
        let describe = |manifest: &Agent| {
            let provenance = crate::install::provenance::assess_against_index(
                &root,
                &manifest.agent,
                &manifest.version,
                None,
            );
            let data = serde_json::to_value(describe_installed_json(
                &ctx,
                manifest,
                &root,
                provenance,
                DescriptionIdentity::default(),
            ))
            .unwrap();
            data["commands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|command| command["name"] == name)
                .unwrap()
                .clone()
        };
        let described = describe(&manifest);
        assert!(
            described["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|capability| capability == expected)
        );

        manifest.transport.cli = Some(serde_yaml::from_str("binary: alternate").unwrap());
        let described = describe(&manifest);
        assert!(
            described.get("capabilities").is_none(),
            "CLI transport advertised builtin capabilities"
        );
    }
}

fn describe_installed(m: &Agent, root: &std::path::Path) -> Result<(), AwareError> {
    let official_index = crate::install::provenance::claims_official(root)
        .then(crate::registry::fetch::fetch_fresh_official_index)
        .transpose()
        .ok()
        .flatten();
    let bundle_provenance = crate::install::provenance::assess_against_index(
        root,
        &m.agent,
        &m.version,
        official_index.as_ref(),
    );
    println!("agent:        {}", m.agent);
    if crate::manifest::loader::is_overlay_root(root) {
        println!("source:       overlay");
    }
    println!("version:      {}", m.version);
    if let Some(sdk) = &m.sdk_target {
        println!("sdk-target:   {sdk}");
    }
    if let Some(dn) = &m.display_name {
        println!("display-name: {dn}");
    }
    println!(
        "description:  {}",
        m.description.lines().next().unwrap_or("").trim()
    );
    println!("stateful:     {}", m.stateful);
    if let Some(v) = &m.vendor {
        println!("vendor:       {v}");
    }
    println!("license:      {}", m.license);
    println!(
        "bundle:       {} — {}",
        if bundle_provenance.verified {
            "verified"
        } else {
            "unverified"
        },
        bundle_provenance.reason
    );
    if let Some(digest) = &bundle_provenance.installed_digest {
        println!("bundle-digest: {digest}");
    }
    println!(
        "executable:   unverified — bundle integrity does not attest PATH/managed executables or REST services"
    );
    print_transport(&m.transport);
    match crate::manifest::probe::parse_probe(m) {
        Ok(Some(decl)) => println!(
            "probe:        {} ({}) — {}",
            decl.command,
            decl.kind.as_str(),
            decl.describe
        ),
        Ok(None) => {}
        Err(issue) => println!("probe:        invalid ({})", issue.reason),
    }
    match m.status {
        crate::manifest::agent::AgentStatus::Available => {}
        crate::manifest::agent::AgentStatus::Planned => println!(
            "status:       \u{26a0} planned — not yet runnable (no shipped transport binary); \
             apps referencing it are rejected at validate/compile (#161)"
        ),
        crate::manifest::agent::AgentStatus::RequiresRuntime => println!(
            "status:       requires-runtime — needs AWARE CLI {} or newer (running {})",
            m.minimum_cli_version.as_deref().unwrap_or("<missing>"),
            crate::validate::CURRENT_CLI_VERSION
        ),
    }
    println!();
    let curated = m.curated_count();
    let reflected = m.reflected_count();
    if reflected > 0 {
        println!("commands ({} curated · {} reflected):", curated, reflected);
    } else {
        println!("commands ({} curated):", curated);
    }
    for (name, c) in &m.commands {
        let lc = format!("{:?}", c.lifecycle).to_lowercase();
        let cat = match m.category_of(c) {
            crate::manifest::agent::Category::Curated => "★",
            crate::manifest::agent::Category::Reflected => " ",
        };
        let desc = c.description.lines().next().unwrap_or("").trim();
        println!("  {cat} {name:<18} {lc:<8} {desc}");
    }
    println!();
    println!("skills ({}):", m.skill_count());
    for s in &m.skills {
        println!("  - {s}");
    }
    Ok(())
}

/// The inherited effect of `command` on an app-backed agent (#628 plan §3):
/// the backing app's own approved source and lock, its agents resolved to the
/// lock's stored bytes WITHOUT writing anything, then
/// [`crate::migration::effect::wrapper_effect`]. `Err` says why it could not be
/// evaluated, as a sentence.
fn inherited_effect(
    ctx: &Context,
    backed_by: &str,
    command: &str,
) -> Result<crate::migration::effect::WrapperEffect, String> {
    if !crate::manifest::loader::is_safe_segment(backed_by) {
        return Err(format!("backing app id {backed_by:?} is not a plain name"));
    }
    let source = crate::manifest::loader::find_app_manifest(&ctx.paths.apps_dir().join(backed_by))
        .ok_or_else(|| format!("backing app {backed_by} is not installed"))?;
    let (app, lock) = crate::app_lock::load_approved_app_with_lock(&source)
        .map_err(|e| format!("backing app {backed_by} has no current approval: {e}"))?;
    let pin_set =
        crate::agent_resolution::PinSet::from_lock(&lock, std::collections::BTreeMap::new())
            .map_err(|e| format!("backing app {backed_by}'s approval is not usable: {e}"))?;
    let pins = crate::agent_resolution::resolve_pins(&ctx.paths, &app, &pin_set).map_err(|e| {
        format!("backing app {backed_by}'s approved agents cannot be resolved: {e}")
    })?;
    let agents: Vec<_> = pins.into_iter().map(|pin| pin.agent).collect();
    Ok(crate::migration::effect::wrapper_effect(
        &app, command, &agents,
    ))
}

/// Print the `transport:` line of `aware agent describe` — the one that dispatches,
/// resolved through [`dispatch_transport`].
///
/// This printed a line per DECLARED transport until #366, and only for `cli` and `app`:
/// a `rest:`+`app:` agent was described as `app` though it runs on `rest` (the issue's
/// own repro, reached from a second command), a `cli:`+`app:` one printed two
/// contradictory lines, and a rest-only or builtin-only agent — 10 of the 78 agents in
/// the shipped catalogue — printed no transport line at all.
///
/// Anything else declared is listed after it, marked as not used: "which one runs" and
/// "what does this manifest declare" are both worth knowing, and only the first was
/// ever the question being answered wrongly.
fn print_transport(t: &crate::manifest::agent::Transport) {
    let line = match dispatch_transport(t) {
        Some(TransportKind::Cli) => match &t.cli {
            Some(c) => format!("cli ({})", c.binary),
            None => "cli".to_string(),
        },
        Some(TransportKind::App) => match &t.app {
            Some(a) => format!("app (backed by app {})", a.backed_by),
            None => "app".to_string(),
        },
        Some(kind) => kind.as_str().to_string(),
        // Not dispatchable. `mcp` alone is refused by `validate_agent`
        // (E_AGENT_MCP_ONLY), so saying so beats printing it like a runnable one.
        None if t.mcp.is_some() => {
            "mcp (not dispatchable on its own — see E_AGENT_MCP_ONLY)".to_string()
        }
        None => "none — this agent cannot be dispatched".to_string(),
    };
    println!("transport:    {line}");

    let dispatched = dispatch_transport(t).map(TransportKind::as_str);
    let also: Vec<&str> = [
        ("cli", t.cli.is_some()),
        ("rest", t.rest.is_some()),
        ("app", t.app.is_some()),
        ("builtin", t.builtin.is_some()),
        ("mcp", t.mcp.is_some()),
    ]
    .into_iter()
    .filter(|(name, present)| *present && Some(*name) != dispatched)
    .map(|(name, _)| name)
    .collect();
    if !also.is_empty() {
        println!(
            "  also declared: {} (not used — see agent-spec § Which one runs)",
            also.join(", ")
        );
    }
}

fn skill_cmd(ctx: &Context, agent_id: &str, skill_name: &str) -> Result<(), AwareError> {
    // Only THIS agent's damage can fail the lookup (#660).
    let d = discover_agents(&ctx.paths)?
        .require_one(agent_id)?
        .ok_or_else(|| AwareError::NotFound(format!("agent: {agent_id}")))?;

    let filename = if skill_name.ends_with(".md") {
        skill_name.to_string()
    } else {
        format!("{skill_name}.md")
    };
    let path = d.root.join("skills").join(&filename);
    if !path.is_file() {
        return Err(AwareError::NotFound(format!(
            "skill: {agent_id}/{filename}"
        )));
    }
    let body = std::fs::read_to_string(&path)?;
    // Raw print — markdown is human-readable and AI-readable as-is.
    print!("{body}");
    Ok(())
}

/// Regenerate host plugins from the installed agents. install/uninstall pass
/// `Refresh::Missing` (incremental — only the changed agent's files are touched, see
/// plugins::claude_code::generate / #244); update passes the agents it replaced (an existing
/// command's description may have changed) and nothing else is rewritten (#671).
fn auto_regenerate_plugins(ctx: &Context, refresh: Refresh<'_>) -> Result<(), AwareError> {
    let home = dirs::home_dir().ok_or_else(|| AwareError::Internal("home dir".into()))?;
    // The readable agents (#660): one damaged manifest no longer leaves every
    // host plugin stale. A damaged agent cannot be loaded to run, so its
    // command files are pruned with the rest of the uninstalled set.
    let agents = crate::manifest::loader::discover_agents(&ctx.paths)?.agents;

    // Only regen for hosts whose plugin dir already exists (or override env var set)
    let claude_target = std::env::var_os("AWARE_PLUGINS_CLAUDE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".claude/plugins"));
    if claude_target.exists() || std::env::var_os("AWARE_PLUGINS_CLAUDE").is_some() {
        let _ = crate::plugins::claude_code::generate(&agents, &claude_target, refresh);
    }
    // codex / opencode left as scaffolds — regen on install would write the same TODO every time

    Ok(())
}

fn list(ctx: &Context) -> Result<(), AwareError> {
    let started = Instant::now();
    // Opening the store first carries over an older CLI's stored versions
    // (#627-b), so `stored` is never empty just after an upgrade.
    let _store = crate::agent_store::open(&ctx.paths)?;
    let discovery = match discover_agents(&ctx.paths) {
        Ok(discovery) => discovery,
        // Only a failure to read `agents/` itself reaches here; a damaged
        // manifest is in `discovery.unreadable` (#660).
        Err(error) if ctx.json => {
            envelope::exit_with_error("agent list", "E_AGENT_LIST_FAILED", &error, started)
        }
        Err(error) => return Err(error),
    };
    let discovered = &discovery.agents;

    if ctx.json {
        let data = AgentListData {
            invalid: discovery
                .unreadable
                .iter()
                .map(|u| AgentListInvalidRow {
                    source: if crate::manifest::loader::is_overlay_root(&u.root) {
                        "overlay"
                    } else {
                        "home"
                    },
                    id: u.dir_name(),
                    path: u.manifest_path.display().to_string(),
                    code: u.code(),
                    message: u.error.to_string(),
                })
                .collect(),
            agents: discovered
                .iter()
                .map(|d| {
                    let listing =
                        crate::agent_store::stored_versions(&ctx.paths, &d.manifest.agent);
                    AgentListRow {
                        source: if crate::manifest::loader::is_overlay_root(&d.root) {
                            "overlay"
                        } else {
                            "home"
                        },
                        id: d.manifest.agent.clone(),
                        version: d.manifest.version.clone(),
                        sdk_target: d.manifest.sdk_target.clone(),
                        kind: d.manifest.kind(),
                        skills: d.manifest.skill_count(),
                        commands: d.manifest.command_count(),
                        stored: listing.stored,
                        unreadable_stored: listing.unreadable,
                    }
                })
                .collect(),
        };
        envelope::print_ok("agent list", data, started).ok();
        return Ok(());
    }

    let mut t = Table::new(["ID", "VERSION", "SDK-TARGET", "KIND", "SKILLS", "COMMANDS"]);
    for d in discovered {
        t.row([
            if crate::manifest::loader::is_overlay_root(&d.root) {
                format!("{} [overlay]", d.manifest.agent)
            } else {
                d.manifest.agent.clone()
            },
            d.manifest.version.clone(),
            d.manifest.sdk_target.clone().unwrap_or_default(),
            d.manifest.kind(),
            d.manifest.skill_count().to_string(),
            d.manifest.command_count().to_string(),
        ]);
    }
    print!("{}", t.render());
    // One damaged agent is reported, not allowed to hide the rest (#660).
    for u in &discovery.unreadable {
        println!("unreadable: {} — [{}] {}", u.dir_name(), u.code(), u.error);
    }
    Ok(())
}

// ── Available-agent catalog (browse / search / capability / regenerate) ───────

/// Flush stdout, then exit — so a piped checkpoint (`aware agent has …`) never
/// drops its block-buffered output when exiting non-zero.
fn flush_exit(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

/// Fetch the catalog; when this registry has no catalog yet, print clean guidance
/// (a valid JSON envelope under `--json`) and return `Ok(None)` so the caller stops.
fn load_catalog(ctx: &Context) -> Result<Option<Catalog>, AwareError> {
    match fetch_catalog(&ctx.paths.cache_dir())? {
        Some(c) => Ok(Some(c)),
        None => {
            if ctx.json {
                // Keep --json output parseable even when the catalog is absent.
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": false,
                        "error": "no agent catalog available for this registry",
                        "hint": "update AWARE (npm i -g @aware-aeco/cli@latest) or run `aware agent reindex`"
                    })
                );
            } else {
                println!(
                    "No agent catalog is available for this registry yet.\n\
                     Update AWARE (`npm i -g @aware-aeco/cli@latest`), or — inside an aware\n\
                     checkout — run `aware agent reindex` to generate registry-catalog.json."
                );
            }
            Ok(None)
        }
    }
}

/// `aware agent catalog` — every available agent (latest version) from the catalog.
fn catalog_cmd(ctx: &Context) -> Result<(), AwareError> {
    let started = Instant::now();
    let Some(catalog) = load_catalog(ctx)? else {
        return Ok(());
    };

    if ctx.json {
        #[derive(Serialize)]
        struct Row<'a> {
            id: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            display_name: Option<&'a str>,
            // `version` is the registry INDEX key (the `agent install <id>@<version>`
            // spec). `manifest_version` is the agent's own manifest.version for that
            // entry — the value `agent list` reports for an installed agent, so a UI can
            // compare the two to detect whether an in-place `agent update` is available.
            version: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            manifest_version: &'a str,
            status: &'a str,
            commands: usize,
            skills: usize,
            description: &'a str,
            // `vendor`/`keywords` come straight from the registry catalog and let a UI
            // group or facet the available agents (e.g. floless.app's "Available" tab)
            // without re-deriving categories from the id. Omitted when absent/empty so
            // the row stays minimal for agents that carry neither.
            #[serde(skip_serializing_if = "Option::is_none")]
            vendor: Option<&'a str>,
            #[serde(skip_serializing_if = "<[_]>::is_empty")]
            keywords: &'a [String],
            // The latest version declares a connection check (#630); omitted when it
            // doesn't, so a UI can offer "update to check its connection" truthfully.
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            connection_check: bool,
        }
        #[derive(Serialize)]
        struct Data<'a> {
            agents: Vec<Row<'a>>,
        }
        let rows: Vec<Row> = catalog
            .agents
            .iter()
            .filter_map(|(id, a)| {
                a.latest().map(|(ver, v)| Row {
                    id,
                    display_name: a.display_name.as_deref(),
                    version: ver,
                    manifest_version: &v.manifest_version,
                    status: &v.status,
                    commands: v.command_count,
                    skills: v.skills.len(),
                    description: &v.description,
                    vendor: a.vendor.as_deref(),
                    keywords: &a.keywords,
                    connection_check: v.connection_check,
                })
            })
            .collect();
        envelope::print_ok("agent catalog", Data { agents: rows }, started).ok();
        return Ok(());
    }

    let mut t = Table::new([
        "ID",
        "NAME",
        "VERSION",
        "STATUS",
        "CMDS",
        "SKILLS",
        "DESCRIPTION",
    ]);
    for (id, a) in &catalog.agents {
        if let Some((ver, v)) = a.latest() {
            t.row([
                id.clone(),
                a.display_name.clone().unwrap_or_default(),
                ver.clone(),
                v.status.clone(),
                v.command_count.to_string(),
                v.skills.len().to_string(),
                v.description.clone(),
            ]);
        }
    }
    print!("{}", t.render());
    println!(
        "\n{} agents available · `aware agent describe <id> --available` for details, \
         `aware agent install <id>` to install",
        catalog.agents.len()
    );
    Ok(())
}

/// `aware agent search <query>` — rank available agents by functionality.
fn search_cmd(ctx: &Context, query: &str, capability: bool) -> Result<(), AwareError> {
    let started = Instant::now();
    let Some(catalog) = load_catalog(ctx)? else {
        return Ok(());
    };
    let hits = catalog::search(&catalog, query, capability);

    if ctx.json {
        #[derive(Serialize)]
        struct Data<'a> {
            query: &'a str,
            capability: bool,
            results: &'a [catalog::SearchMatch],
        }
        envelope::print_ok(
            "agent search",
            Data {
                query,
                capability,
                results: &hits,
            },
            started,
        )
        .ok();
        return Ok(());
    }

    if hits.is_empty() {
        println!("No available agents match \"{query}\".");
        return Ok(());
    }
    println!(
        "{} match{} for \"{query}\"{}:",
        hits.len(),
        if hits.len() == 1 { "" } else { "es" },
        if capability { " (capability)" } else { "" }
    );
    for h in &hits {
        let a = catalog.agents.get(&h.id);
        let name = a.and_then(|a| a.display_name.as_deref()).unwrap_or("");
        let desc = a
            .and_then(|a| a.latest())
            .map(|(_, v)| v.description.as_str())
            .unwrap_or("");
        if name.is_empty() {
            println!("\n  {}", h.id);
        } else {
            println!("\n  {} — {name}", h.id);
        }
        if !desc.is_empty() {
            println!("    {desc}");
        }
        println!("    matched: {}", h.matched.join(", "));
        if let Some(s) = &h.snippet {
            println!("    {s}");
        }
    }
    println!("\nInstall one with `aware agent install <id>`.");
    Ok(())
}

/// `aware agent has <agent> <capability>` — scriptable capability checkpoint.
fn has_cmd(ctx: &Context, agent_id: &str, capability: &str) -> Result<(), AwareError> {
    let started = Instant::now();
    let Some(catalog) = load_catalog(ctx)? else {
        flush_exit(2); // no catalog → can't answer
    };
    let Some(agent) = catalog.agents.get(agent_id) else {
        if ctx.json {
            #[derive(Serialize)]
            struct D<'a> {
                agent: &'a str,
                found: bool,
                error: &'a str,
            }
            envelope::print_ok(
                "agent has",
                D {
                    agent: agent_id,
                    found: false,
                    error: "agent not in catalog",
                },
                started,
            )
            .ok();
        } else {
            println!("✗ '{agent_id}' is not in the registry catalog.");
        }
        flush_exit(1);
    };

    let hits = agent.capability_hits(capability);
    let found = !hits.is_empty();

    if ctx.json {
        #[derive(Serialize)]
        struct D<'a> {
            agent: &'a str,
            capability: &'a str,
            found: bool,
            hits: &'a [catalog::Hit],
        }
        envelope::print_ok(
            "agent has",
            D {
                agent: agent_id,
                capability,
                found,
                hits: &hits,
            },
            started,
        )
        .ok();
    } else if found {
        println!("✓ {agent_id} exposes '{capability}':");
        for h in &hits {
            if h.description.is_empty() {
                println!("  [{}] {}", h.kind, h.name);
            } else {
                println!("  [{}] {} — {}", h.kind, h.name, h.description);
            }
        }
    } else {
        println!("✗ {agent_id} does not expose '{capability}'.");
    }

    if found { Ok(()) } else { flush_exit(1) }
}

/// `aware agent reindex` — regenerate registry-catalog.json from the index × manifests.
fn reindex(ctx: &Context, check: bool) -> Result<(), AwareError> {
    let _ = ctx;
    let index_path = find_index_path().ok_or_else(|| {
        AwareError::Validation(
            "no registry-index.json found — run `aware agent reindex` inside an aware checkout"
                .into(),
        )
    })?;
    let repo_root = index_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    let index = crate::registry::Index::parse(std::fs::File::open(&index_path)?)?;

    let mut digest_errors = Vec::new();
    let mut pinned_sources: std::collections::BTreeMap<String, (Vec<u8>, String)> =
        std::collections::BTreeMap::new();
    let mut digest_targets = Vec::new();
    for (id, entry) in &index.agents {
        for (version, release) in &entry.versions {
            if let Some((commit, relative)) =
                crate::registry::github_commit_archive_source(&release.tarball, &release.subdir)
            {
                match read_pinned_release(&repo_root, &commit, &relative) {
                    Ok((manifest, digest)) => {
                        if let Some(expected) = release.bundle_digest.as_deref()
                            && digest != expected
                        {
                            digest_errors.push((
                                format!("{id}@{version}"),
                                format!(
                                    "bundle-digest drift: index has {expected}, pinned Git tree has {digest}"
                                ),
                            ));
                        }
                        pinned_sources.insert(release.subdir.clone(), (manifest, digest));
                    }
                    Err(error) => digest_errors.push((
                        format!("{id}@{version}"),
                        format!("cannot read pinned release source: {error}"),
                    )),
                }
                continue;
            }
            let Some(expected_digest) = release.bundle_digest.as_deref() else {
                continue; // backward-compatible custom/legacy index entry
            };
            let rel = crate::registry::checkout_relative_subdir(&release.subdir);
            let root = repo_root.join(rel);
            digest_targets.push((format!("{id}@{version}"), expected_digest.to_string(), root));
        }
    }
    if !digest_targets.is_empty() {
        match crate::install::integrity::checkout_tree_digests(
            &repo_root,
            &digest_targets
                .iter()
                .map(|(_, _, root)| root.clone())
                .collect::<Vec<_>>(),
        ) {
            Ok(actual) => {
                for (release, expected, root) in &digest_targets {
                    match actual.get(root) {
                        Some(found) if found == expected => {}
                        Some(found) => digest_errors.push((
                            release.clone(),
                            format!(
                                "bundle-digest drift: index has {expected}, checkout has {found}"
                            ),
                        )),
                        None => digest_errors
                            .push((release.clone(), "bundle digest was not computed".into())),
                    }
                }
            }
            Err(error) => digest_errors.push(("bundle-digests".into(), error.to_string())),
        }
    }

    // #845: the CLI floor each release's manifest declares, by subdir — collected from EVERY
    // release the catalog build loads, alias and deprecated keys included, which stay
    // installable although the catalog leaves them out.
    let mut declared_floors: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    let (cat, errors) = catalog::build_catalog(&index, crate::builder::now_iso(), |subdir| {
        let agent: crate::manifest::Agent = match pinned_sources.get(subdir) {
            Some((manifest, _digest)) => serde_yaml::from_slice(manifest)?,
            None => {
                // The SAME mapping the collision guard keys on, so the two cannot disagree
                // about which entries land on one manifest (Codex review, PR #457 round 7).
                let rel = crate::registry::checkout_relative_subdir(subdir);
                let manifest = repo_root.join(rel).join("manifest.yaml");
                crate::manifest::loader::load_agent(&manifest)?
            }
        };
        declared_floors.insert(subdir.to_owned(), agent.minimum_cli_version.clone());
        Ok(agent)
    });

    // Refuse to emit (or pass --check on) a partial or misleading catalog: a manifest that
    // fails to load, or a version key that shares a subdir with another (#454), is a real
    // problem to fix, not something to silently drop from — or fabricate into — the catalog.
    let mut errors = errors;
    errors.extend(digest_errors);
    errors.extend(unpublished_manifest_versions(&repo_root, &index));
    errors.extend(unindexed_manifests(&repo_root, &index));
    errors.extend(unrecorded_floors(
        &index,
        &declared_floors,
        published_releases(&repo_root)
            .as_ref()
            .map_err(String::as_str),
    ));
    if !errors.is_empty() {
        eprintln!("⚠ {} registry problem(s):", errors.len());
        for (id, e) in &errors {
            eprintln!("  ✗ {id}: {e}");
        }
        return Err(AwareError::Validation(format!(
            "{} registry problem(s) — fix the index/manifest(s) and re-run",
            errors.len()
        )));
    }

    let mut out = serde_json::to_string_pretty(&cat)
        .map_err(|e| AwareError::Validation(format!("serialize catalog: {e}")))?;
    out.push('\n');
    let catalog_path = repo_root.join("registry-catalog.json");

    if check {
        // Compare CONTENT, not bytes: ignore `updated-at` (a fresh timestamp every run) and
        // whitespace/line-ending differences (git may rewrite LF↔CRLF on the committed file).
        let current = std::fs::read_to_string(&catalog_path).unwrap_or_default();
        if catalog_content_eq(&out, &current) {
            println!(
                "✓ registry-catalog.json is up to date ({} agents)",
                cat.agents.len()
            );
            return Ok(());
        }
        return Err(AwareError::Validation(
            "registry-catalog.json is stale — run `aware agent reindex` and commit the result"
                .into(),
        ));
    }

    std::fs::write(&catalog_path, &out)?;
    println!(
        "✓ wrote {} ({} agents)",
        catalog_path.display(),
        cat.agents.len()
    );
    Ok(())
}

/// Agents whose manifest on the base branch declares a newer version than any release the
/// registry index serves (#724 for builtins, widened to every agent by #874).
///
/// Nothing else forces an agent's registry record forward once its manifest is bumped:
/// viewer-3d (a builtin) went 0.1.0 → 0.2.0 on `main` while the index still served 0.1.0, so a
/// `viewer-3d@0.2.x` pin could not be satisfied by any install (#724); model-change-set (a CLI
/// transport agent, which the builtin-only check skipped) shipped 0.5.0 and 0.6.0 in AWARE
/// releases while `aware agent install` and `update` kept handing out 0.4.0 (#874). The
/// comparison is against each release's recorded `manifest-version`, never its release key, so
/// an agent whose keys are on their own axis (`tekla@2025.0.6` binds manifest 0.1.10) is judged
/// by its manifest version all the same. Commit-pinned releases must name a commit
/// already on the base branch, so the bump and its record cannot land in one PR; the check reads
/// the manifest AT THE BASE REF for that reason. The PR that bumps passes; the base branch is red
/// from the moment the bump lands until the follow-up registry PR pins it, which is the point.
///
/// Without a resolvable base ref (an export, a fresh `git init`) the checkout's manifest stands
/// in for it, which is stricter, never looser.
fn unpublished_manifest_versions(
    repo_root: &std::path::Path,
    index: &crate::registry::Index,
) -> Vec<(String, String)> {
    let base_ref = pinned_release_base_ref(repo_root).ok();
    let mut problems = Vec::new();
    for (id, entry) in &index.agents {
        if entry.hidden_from_catalog() {
            continue;
        }
        let Some((served, release)) = entry
            .versions
            .values()
            .filter_map(|release| Some((release.manifest_version.as_deref()?, release)))
            .max_by(|(a, _), (b, _)| crate::validate::compare_version_keys(a, b))
        else {
            continue;
        };
        let relative = match crate::registry::github_commit_archive_source(
            &release.tarball,
            &release.subdir,
        ) {
            Some((_, relative)) => relative,
            None => crate::registry::checkout_relative_subdir(&release.subdir),
        };
        let manifest_rel = format!("{}/manifest.yaml", relative.trim_end_matches('/'));
        let at_base = base_ref.as_deref().and_then(|base| {
            let output = std::process::Command::new("git")
                .current_dir(repo_root)
                .args(["show", &format!("{base}:{manifest_rel}")])
                .output()
                .ok()?;
            output.status.success().then_some(output.stdout)
        });
        let (source, bytes) = match at_base {
            Some(bytes) => (base_ref.clone().unwrap_or_default(), bytes),
            None => match std::fs::read(repo_root.join(&manifest_rel)) {
                Ok(bytes) => ("the checkout".to_owned(), bytes),
                Err(_) => continue, // nothing on disk to be ahead of the index
            },
        };
        let Ok(manifest) = serde_yaml::from_slice::<crate::manifest::agent::Agent>(&bytes) else {
            continue; // an unreadable manifest is the catalog build's finding, not this one's
        };
        if manifest.agent != *id {
            continue;
        }
        if crate::validate::compare_version_keys(&manifest.version, served)
            == std::cmp::Ordering::Greater
        {
            problems.push((
                id.clone(),
                format!(
                    "agent manifest at {source} declares {current}, but the newest \
                     release registry-index.json serves is {served}, so a `{id}@{current}` pin \
                     cannot be installed — publish it: append a record (key `{current}`, or \
                     the agent's next release key when its keys are on their own axis) pinned \
                     to a base-branch commit whose {manifest_rel} declares {current} (tarball \
                     https://github.com/aware-aeco/aware/archive/<sha>.tar.gz, subdir \
                     aware-<sha>/{relative}, manifest-version {current}, bundle-digest from \
                     `aware agent reindex`), then run `aware agent reindex`",
                    current = manifest.version,
                ),
            ));
        }
    }
    problems
}

/// Agent manifests under `20-agents/` whose `agent:` id registry-index.json has no entry for
/// (#879).
///
/// [`unpublished_manifest_versions`] and [`unrecorded_floors`] walk the index, so an agent that
/// never got an entry at all is invisible to both: it ships in the repository and is simply not
/// installable, the same silent miss as #874 one level up. An id counts as indexed when it is an
/// index key or the `manifest-agent` of any release (a rename alias's target). Like
/// [`unpublished_manifest_versions`] it reads the manifests AT THE BASE REF, because an entry
/// must pin a commit already on the base branch: the PR that adds an agent passes, and the base
/// branch is red from the moment it lands until the registry follow-up adds the entry. Without a
/// resolvable base ref the checkout stands in for it, which is stricter, never looser.
fn unindexed_manifests(
    repo_root: &std::path::Path,
    index: &crate::registry::Index,
) -> Vec<(String, String)> {
    let mut indexed: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for (id, entry) in &index.agents {
        indexed.insert(id);
        indexed.extend(
            entry
                .versions
                .values()
                .filter_map(|release| release.manifest_agent.as_deref()),
        );
    }
    let base_ref = pinned_release_base_ref(repo_root).ok();
    let (source, manifests) = match base_ref
        .as_deref()
        .and_then(|base| manifests_at_ref(repo_root, base).map(|found| (base, found)))
    {
        Some((base, found)) => (base.to_owned(), found),
        None => ("the checkout".to_owned(), manifests_in_checkout(repo_root)),
    };
    let mut problems = Vec::new();
    for (path, bytes) in manifests {
        let Ok(value) = serde_yaml::from_slice::<serde_yaml::Value>(&bytes) else {
            continue; // an unreadable manifest is the catalog build's finding, not this one's
        };
        let Some(id) = value.get("agent").and_then(serde_yaml::Value::as_str) else {
            continue;
        };
        if indexed.contains(id) {
            continue;
        }
        let relative = path
            .strip_suffix("/manifest.yaml")
            .unwrap_or(path.as_str())
            .to_owned();
        problems.push((
            id.to_owned(),
            format!(
                "agent manifest {path} at {source} declares agent `{id}`, but \
                 registry-index.json has no entry for it, so `aware agent install {id}` cannot \
                 find it — publish it: add an entry \"{id}\" with a release pinned to a \
                 base-branch commit that contains {path} (tarball \
                 https://github.com/aware-aeco/aware/archive/<sha>.tar.gz, subdir \
                 aware-<sha>/{relative}, manifest-agent {id}, manifest-version, bundle-digest \
                 from `aware agent reindex`), then run `aware agent reindex`"
            ),
        ));
    }
    problems
}

/// Every `20-agents/**/manifest.yaml` in the tree of `base`, as `(path, bytes)`, or `None` when
/// git cannot list or read it (then the checkout stands in).
fn manifests_at_ref(repo_root: &std::path::Path, base: &str) -> Option<Vec<(String, Vec<u8>)>> {
    use std::io::Write as _;
    let listing = std::process::Command::new("git")
        .current_dir(repo_root)
        .args([
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            base,
            "--",
            "20-agents",
        ])
        .output()
        .ok()?;
    if !listing.status.success() {
        return None;
    }
    let paths: Vec<String> = listing
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter(|path| path.ends_with("/manifest.yaml"))
        .map(str::to_owned)
        .collect();
    if paths.is_empty() {
        return Some(Vec::new());
    }
    // One `git cat-file --batch` for all of them rather than a process per manifest.
    let mut child = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let request: String = paths
        .iter()
        .map(|path| format!("{base}:{path}\n"))
        .collect();
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let output = child.wait_with_output().ok()?;
    writer.join().ok()?.ok()?;
    if !output.status.success() {
        return None;
    }
    let mut rest = output.stdout.as_slice();
    let mut found = Vec::with_capacity(paths.len());
    for path in paths {
        let newline = rest.iter().position(|byte| *byte == b'\n')?;
        let header = std::str::from_utf8(&rest[..newline]).ok()?;
        rest = &rest[newline + 1..];
        let mut fields = header.split(' ');
        let (_, kind, size) = (fields.next()?, fields.next()?, fields.next()?);
        if kind != "blob" {
            return None;
        }
        let size: usize = size.parse().ok()?;
        let body = rest.get(..size)?.to_vec();
        rest = rest.get(size + 1..)?; // the body is followed by one newline
        found.push((path, body));
    }
    Some(found)
}

/// Every `20-agents/**/manifest.yaml` in the working tree, as `(path, bytes)` with `/`-separated
/// repo-relative paths, in a stable order.
fn manifests_in_checkout(repo_root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &std::path::Path, relative: &str, found: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{relative}/{name}");
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => walk(&entry.path(), &path, found),
                Ok(kind) if kind.is_file() && name == "manifest.yaml" => {
                    if let Ok(bytes) = std::fs::read(entry.path()) {
                        found.push((path, bytes));
                    }
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&repo_root.join("20-agents"), "20-agents", &mut found);
    found
}

/// Releases added since the base branch whose manifest declares a `minimum-cli-version` their
/// index entry does not record (#845).
///
/// A version-less install on an older CLI reads the recorded floor to pass a too-new release
/// over without downloading it, so every NEW release that needs a newer CLI must record it — the
/// case that matters, since that is exactly the release published ahead of the CLI that runs it.
/// A release the base branch already published keeps its record as it is: published records
/// are immutable (`scripts/check_registry_append_only.py`), and one without a floor is still
/// judged correctly, from its manifest. A recorded floor is checked against the manifest for
/// every release by the catalog build. When the base branch's index cannot be read
/// (`published` is the reason), every release counts as new — stricter, never looser — and each
/// finding says why, since telling the person an old release is new would send them to edit an
/// immutable record. On a push to the base branch itself every release is already published, so
/// this rule bites at pull-request time, where registry changes land.
///
/// `declared` maps a release's `subdir` to the floor its manifest declares. It covers every
/// release whose manifest loaded, so alias and deprecated keys (installable, but not listed
/// in the catalog) are judged too; one whose manifest did not load is already a reindex error.
fn unrecorded_floors(
    index: &crate::registry::Index,
    declared: &std::collections::BTreeMap<String, Option<String>>,
    published: Result<&std::collections::BTreeSet<(String, String)>, &str>,
) -> Vec<(String, String)> {
    let mut problems = Vec::new();
    for (id, entry) in &index.agents {
        for (version, release) in &entry.versions {
            let Some(floor) = declared.get(&release.subdir).and_then(Option::as_deref) else {
                continue;
            };
            if release.minimum_cli_version.is_some()
                || published.is_ok_and(|set| set.contains(&(id.clone(), version.clone())))
            {
                continue;
            }
            let why = match published {
                Ok(_) => "this release is new since the base branch".to_owned(),
                Err(reason) => format!(
                    "the base branch's registry-index.json could not be read ({reason}), so \
                     every release counts as new"
                ),
            };
            problems.push((
                format!("{id}@{version}"),
                format!(
                    "{why}, and its manifest declares minimum-cli-version {floor}, but its index \
                     entry does not record it; add \"minimum-cli-version\": \"{floor}\" to \
                     {id}@{version} so an older AWARE passes it over without downloading it"
                ),
            ));
        }
    }
    problems
}

#[cfg(test)]
mod unrecorded_floor_tests {
    use super::unrecorded_floors;
    use std::collections::{BTreeMap, BTreeSet};

    fn index() -> crate::registry::Index {
        crate::registry::Index::parse(
            br#"{
                "version": "1.0", "updated-at": "x", "bundles": {},
                "agents": {
                    "gated": { "versions": {
                        "1.0.0": { "tarball": "t", "subdir": "g1" },
                        "1.1.0": { "tarball": "t", "subdir": "g2" },
                        "1.2.0": { "tarball": "t", "subdir": "g3", "minimum-cli-version": "0.3.0" }
                    } },
                    "sunset": { "deprecated": true, "versions": {
                        "2.0.0": { "tarball": "t", "subdir": "s1" }
                    } },
                    "plain": { "versions": { "1.0.0": { "tarball": "t", "subdir": "p1" } } }
                }
            }"#
            .as_ref(),
        )
        .unwrap()
    }

    fn declared() -> BTreeMap<String, Option<String>> {
        [
            ("g1", Some("0.1.0")),
            ("g2", Some("0.2.0")),
            ("g3", Some("0.3.0")),
            ("s1", Some("0.4.0")),
            ("p1", None),
        ]
        .into_iter()
        .map(|(subdir, floor)| (subdir.to_owned(), floor.map(str::to_owned)))
        .collect()
    }

    fn named(problems: &[(String, String)]) -> Vec<&str> {
        problems
            .iter()
            .map(|(release, _)| release.as_str())
            .collect()
    }

    #[test]
    fn a_new_release_must_record_its_floor_even_under_a_key_the_catalog_hides() {
        let published: BTreeSet<(String, String)> = [("gated", "1.0.0")]
            .into_iter()
            .map(|(id, v)| (id.to_owned(), v.to_owned()))
            .collect();
        let problems = unrecorded_floors(&index(), &declared(), Ok(&published));
        // 1.0.0 is published (immutable record), 1.2.0 records its floor, `plain` declares none;
        // the deprecated `sunset` is installable, so its new release is judged like any other.
        assert_eq!(named(&problems), ["gated@1.1.0", "sunset@2.0.0"]);
        assert!(
            problems[0].1.contains("\"minimum-cli-version\": \"0.2.0\""),
            "{problems:?}"
        );
    }

    #[test]
    fn with_no_base_branch_every_release_counts_as_new() {
        let problems = unrecorded_floors(&index(), &declared(), Err("no origin/HEAD"));
        assert_eq!(
            named(&problems),
            ["gated@1.0.0", "gated@1.1.0", "sunset@2.0.0"]
        );
        // The finding says why an old release is judged as new, rather than calling it new.
        assert!(
            problems
                .iter()
                .all(|(_, why)| why.contains("could not be read (no origin/HEAD)")),
            "{problems:?}"
        );
    }
}

/// Every `(agent, version)` the base branch's `registry-index.json` publishes, or `None` when
/// there is no base branch or it has no readable index (an export, a fresh `git init`).
fn published_releases(
    repo_root: &std::path::Path,
) -> Result<std::collections::BTreeSet<(String, String)>, String> {
    let base = pinned_release_base_ref(repo_root).map_err(|error| error.to_string())?;
    let output = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["show", &format!("{base}:registry-index.json")])
        .output()
        .map_err(|error| format!("git show {base}:registry-index.json: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git show {base}:registry-index.json: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let document: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("{base}:registry-index.json is not JSON: {error}"))?;
    let shape = || format!("{base}:registry-index.json has no agents/versions objects");
    let mut releases = std::collections::BTreeSet::new();
    for (id, entry) in document
        .get("agents")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(shape)?
    {
        let versions = entry
            .get("versions")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(shape)?;
        for version in versions.keys() {
            releases.insert((id.clone(), version.clone()));
        }
    }
    Ok(releases)
}

/// Read the exact agent payload from a commit-pinned GitHub archive using the
/// equivalent local Git object. This keeps `reindex` offline while ensuring an
/// old release is never described or hashed from today's mutable checkout tree.
fn read_pinned_release(
    repo_root: &std::path::Path,
    commit: &str,
    relative: &str,
) -> Result<(Vec<u8>, String), AwareError> {
    let temp = tempfile::tempdir()?;
    let root = extract_pinned_release(repo_root, commit, relative, temp.path())?;
    let digest = crate::install::integrity::tree_digest(&root)?;
    let manifest_path = root.join("manifest.yaml");
    let manifest = std::fs::read(&manifest_path).map_err(|error| {
        AwareError::Validation(format!(
            "read pinned manifest {}: {error}",
            manifest_path.display()
        ))
    })?;
    Ok((manifest, digest))
}

fn extract_pinned_release(
    repo_root: &std::path::Path,
    commit: &str,
    relative: &str,
    destination: &std::path::Path,
) -> Result<std::path::PathBuf, AwareError> {
    let base_ref = pinned_release_base_ref(repo_root)?;
    let ancestry = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["merge-base", "--is-ancestor", commit, &base_ref])
        .status()
        .map_err(|error| {
            AwareError::Validation(format!(
                "cannot verify pinned commit {commit} against base ref {base_ref}: {error}"
            ))
        })?;
    if !ancestry.success() {
        return Err(AwareError::Validation(format!(
            "pinned commit {commit} is not an ancestor of base ref {base_ref}; pin a commit \
             already merged into the base branch (after a squash merge, pin the squash commit) and ensure \
             the checkout has full history (for actions/checkout use `fetch-depth: 0`)"
        )));
    }
    let output = std::process::Command::new("git")
        .current_dir(repo_root)
        // `git archive` otherwise honors `core.autocrlf` on Git for Windows,
        // making the same immutable Git tree hash differently from Linux and
        // from GitHub's commit archive. Hash canonical blob line endings on
        // every platform.
        .args([
            "-c",
            "core.autocrlf=false",
            "archive",
            "--format=tar",
            commit,
            "--",
            relative,
        ])
        .output()
        .map_err(|error| {
            AwareError::Validation(format!("cannot run git archive for {commit}: {error}"))
        })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(AwareError::Validation(format!(
            "git archive {commit}:{relative} failed: {}; ensure the checkout contains the pinned \
             commit (for actions/checkout use `fetch-depth: 0`)",
            detail.trim()
        )));
    }
    tar::Archive::new(std::io::Cursor::new(output.stdout))
        .unpack(destination)
        .map_err(|error| {
            AwareError::Validation(format!(
                "extract pinned Git tree {commit}:{relative}: {error}"
            ))
        })?;
    Ok(destination.join(relative))
}

/// Resolve the branch that a registry change will ultimately land on. Checking
/// against `HEAD` is insufficient in pull requests: the PR's own commits (and
/// GitHub's synthetic merge commit) are ancestors of `HEAD`, even though a
/// required squash merge will discard those object IDs.
fn pinned_release_base_ref(repo_root: &std::path::Path) -> Result<String, AwareError> {
    if let Ok(explicit) = std::env::var("AWARE_REGISTRY_BASE_REF")
        && !explicit.trim().is_empty()
    {
        return Ok(explicit);
    }
    if let Ok(branch) = std::env::var("GITHUB_BASE_REF")
        && !branch.trim().is_empty()
    {
        return Ok(format!("refs/remotes/origin/{}", branch.trim()));
    }
    if std::env::var("GITHUB_REF_TYPE").as_deref() == Ok("branch")
        && let Ok(branch) = std::env::var("GITHUB_REF_NAME")
        && !branch.trim().is_empty()
    {
        return Ok(format!("refs/remotes/origin/{}", branch.trim()));
    }

    let output = std::process::Command::new("git")
        .current_dir(repo_root)
        .args(["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
        .output()
        .map_err(|error| {
            AwareError::Validation(format!(
                "cannot resolve the registry base branch from origin/HEAD: {error}"
            ))
        })?;
    if !output.status.success() {
        return Err(AwareError::Validation(
            "cannot resolve the registry base branch from origin/HEAD; set \
             AWARE_REGISTRY_BASE_REF to the fetched base/default branch"
                .into(),
        ));
    }
    let reference = String::from_utf8(output.stdout)
        .map_err(|error| AwareError::Validation(format!("origin/HEAD is not UTF-8: {error}")))?;
    let reference = reference.trim();
    if reference.is_empty() {
        return Err(AwareError::Validation(
            "origin/HEAD resolved to an empty ref; set AWARE_REGISTRY_BASE_REF to the fetched \
             base/default branch"
                .into(),
        ));
    }
    Ok(reference.to_string())
}

#[cfg(test)]
mod pinned_release_tests {
    use super::{pinned_release_base_ref, read_pinned_release};
    use crate::test_env::EnvVarGuard;
    use std::ffi::OsStr;
    use std::path::Path;

    /// Every variable the resolver consults. A test names all four so it states
    /// its whole precondition rather than inheriting the machine's: a developer
    /// with `GITHUB_REF_NAME` exported, or any run on a GitHub runner, would
    /// otherwise never reach the `origin/HEAD` fallback the test claims to cover.
    const BASE_REF_VARS: [&str; 4] = [
        "AWARE_REGISTRY_BASE_REF",
        "GITHUB_BASE_REF",
        "GITHUB_REF_TYPE",
        "GITHUB_REF_NAME",
    ];

    /// Unset all four, then apply `set`. Returns the guard, which must be held
    /// for the whole test — dropping it restores the runner's environment.
    fn base_ref_env(set: &[(&'static str, &str)]) -> EnvVarGuard {
        let mut vars: Vec<(&'static str, Option<&OsStr>)> =
            BASE_REF_VARS.iter().map(|key| (*key, None)).collect();
        for (key, value) in set {
            let slot = vars
                .iter_mut()
                .find(|(name, _)| name == key)
                .expect("only the variables the resolver reads can be overridden");
            slot.1 = Some(OsStr::new(*value));
        }
        EnvVarGuard::scope(&vars)
    }

    fn git(root: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("git {args:?}: {error}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// A checkout with one commit on `trunk`. `git init` here is load-bearing:
    /// without it Git would walk up out of the temp directory and answer from
    /// whatever repository `TMPDIR` happens to sit inside.
    fn checkout(root: &Path) {
        git(root, &["init", "--quiet", "-b", "trunk"]);
        git(root, &["config", "user.email", "test@example.invalid"]);
        git(root, &["config", "user.name", "AWARE test"]);
    }

    /// Point `refs/remotes/origin/HEAD` at `trunk`, the shape a cloned checkout has.
    fn set_origin_head(root: &Path) {
        let head = git(root, &["rev-parse", "HEAD"]);
        git(root, &["update-ref", "refs/remotes/origin/trunk", &head]);
        git(
            root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
    }

    /// Commit `20-agents/demo/manifest.yaml` declaring `version`, and return the
    /// commit id. Enough of a manifest for `read_pinned_release` to hash and hand
    /// back; `reindex` parses it, this does not.
    fn commit_manifest(root: &Path, version: &str) -> String {
        let dir = root.join("20-agents/demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.yaml"),
            format!("agent: demo\nversion: {version}\n"),
        )
        .unwrap();
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "-m", version]);
        git(root, &["rev-parse", "HEAD"])
    }

    #[test]
    fn an_explicit_base_ref_outranks_the_pull_request_branch_and_is_used_verbatim() {
        let tmp = tempfile::tempdir().unwrap();
        let _env = base_ref_env(&[
            ("AWARE_REGISTRY_BASE_REF", "refs/heads/release-1.x"),
            ("GITHUB_BASE_REF", "main"),
        ]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/heads/release-1.x",
            "the escape hatch names a ref the caller has already fetched, so it \
             must be passed to Git exactly as given"
        );
    }

    #[test]
    fn a_blank_explicit_base_ref_falls_through_to_the_pull_request_branch() {
        // `env: AWARE_REGISTRY_BASE_REF: ${{ inputs.base }}` with nothing bound
        // exports the name with an empty value; honouring it would resolve every
        // pinned commit against the empty ref and fail the whole registry.
        let tmp = tempfile::tempdir().unwrap();
        let _env = base_ref_env(&[
            ("AWARE_REGISTRY_BASE_REF", "   "),
            ("GITHUB_BASE_REF", "main"),
        ]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/remotes/origin/main"
        );
    }

    #[test]
    fn a_pull_request_base_branch_resolves_to_its_remote_tracking_ref() {
        // The branch NAME is not a ref a PR checkout has locally — only
        // `refs/remotes/origin/<branch>` is — and the name may carry slashes.
        let tmp = tempfile::tempdir().unwrap();
        let _env = base_ref_env(&[("GITHUB_BASE_REF", " release/1.x \n")]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/remotes/origin/release/1.x"
        );
    }

    #[test]
    fn a_branch_build_outranks_origin_head() {
        // `actions/checkout` leaves no `origin/HEAD` on a push build, and where
        // one does exist it may name a different branch than the one being built.
        let tmp = tempfile::tempdir().unwrap();
        checkout(tmp.path());
        commit_manifest(tmp.path(), "1.0.0");
        set_origin_head(tmp.path());
        let _env = base_ref_env(&[("GITHUB_REF_TYPE", "branch"), ("GITHUB_REF_NAME", "main")]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/remotes/origin/main"
        );
    }

    #[test]
    fn a_tag_build_does_not_mistake_its_tag_name_for_a_branch() {
        // `release.yml` runs at a tag, where `GITHUB_REF_NAME` is `v0.137.0`.
        // `refs/remotes/origin/v0.137.0` does not exist, so reading it as a branch
        // would fail every pinned release on exactly the runs that ship one.
        let tmp = tempfile::tempdir().unwrap();
        checkout(tmp.path());
        commit_manifest(tmp.path(), "1.0.0");
        set_origin_head(tmp.path());
        let _env = base_ref_env(&[("GITHUB_REF_TYPE", "tag"), ("GITHUB_REF_NAME", "v0.137.0")]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/remotes/origin/trunk"
        );
    }

    #[test]
    fn outside_github_the_base_ref_comes_from_origin_head() {
        let tmp = tempfile::tempdir().unwrap();
        checkout(tmp.path());
        commit_manifest(tmp.path(), "1.0.0");
        set_origin_head(tmp.path());
        let _env = base_ref_env(&[]);

        assert_eq!(
            pinned_release_base_ref(tmp.path()).unwrap(),
            "refs/remotes/origin/trunk"
        );
    }

    #[test]
    fn a_checkout_without_origin_head_names_the_variable_that_unblocks_it() {
        let tmp = tempfile::tempdir().unwrap();
        checkout(tmp.path());
        commit_manifest(tmp.path(), "1.0.0");
        let _env = base_ref_env(&[]);

        let error = pinned_release_base_ref(tmp.path())
            .expect_err("a checkout with no origin/HEAD cannot answer this");
        assert!(
            error.to_string().contains("AWARE_REGISTRY_BASE_REF"),
            "the diagnostic must name the override that gets the operator moving: {error}"
        );
    }

    #[test]
    fn the_pinned_payload_is_read_from_the_commit_not_the_working_tree() {
        // The whole point of pinning: an older release keeps describing and
        // hashing the bytes it shipped, however the checkout has moved on.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        checkout(root);
        let released = commit_manifest(root, "1.0.0");
        let moved_on = commit_manifest(root, "2.0.0");
        let _env = base_ref_env(&[("AWARE_REGISTRY_BASE_REF", "trunk")]);

        let (manifest, digest) =
            read_pinned_release(root, &released, "20-agents/demo").expect("the pin is an ancestor");
        let text = String::from_utf8(manifest).unwrap();
        assert!(
            text.contains("version: 1.0.0"),
            "read the pinned commit's manifest, got: {text}"
        );
        assert!(
            !text.contains("version: 2.0.0"),
            "the working tree must not leak into a pinned read: {text}"
        );

        let (_, later_digest) = read_pinned_release(root, &moved_on, "20-agents/demo").unwrap();
        assert_ne!(
            digest, later_digest,
            "two commits with different payloads must not hash alike"
        );
        // The value goes straight into `bundle-digest`, so it has to be in the
        // form the index's own reader accepts — checked against that reader
        // rather than a restatement of it.
        assert!(
            crate::registry::index::is_bundle_digest(&digest),
            "a pinned digest must be storable as `bundle-digest`: {digest}"
        );
    }

    #[test]
    fn a_subtree_absent_from_the_pinned_commit_names_the_checkout_remedy() {
        // The usual cause is a shallow clone, not a wrong path, and the remedy
        // is a checkout setting the operator has to go and change.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        checkout(root);
        let released = commit_manifest(root, "1.0.0");
        let _env = base_ref_env(&[("AWARE_REGISTRY_BASE_REF", "trunk")]);

        let error = read_pinned_release(root, &released, "20-agents/absent")
            .expect_err("the commit holds no such subtree");
        let message = error.to_string();
        assert!(
            message.contains("git archive"),
            "the diagnostic must say which step refused: {message}"
        );
        assert!(
            message.contains("fetch-depth: 0"),
            "the diagnostic must name the remedy: {message}"
        );
    }
}

/// Two serialized catalogs are "the same" iff they're equal as JSON once the
/// volatile `updated-at` timestamp is dropped — so `reindex --check` ignores the
/// per-run timestamp and JSON-insignificant whitespace / line-ending churn.
fn catalog_content_eq(a: &str, b: &str) -> bool {
    fn normalized(s: &str) -> Option<serde_json::Value> {
        let mut v: serde_json::Value = serde_json::from_str(s).ok()?;
        if let Some(obj) = v.as_object_mut() {
            obj.remove("updated-at");
        }
        Some(v)
    }
    match (normalized(a), normalized(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false, // an unparseable on-disk catalog counts as stale
    }
}

/// `aware agent describe <agent> --available` — describe a not-installed agent from the catalog.
fn describe_from_catalog(
    ctx: &Context,
    agent_id: &str,
    started: Instant,
) -> Result<(), AwareError> {
    let Some(catalog) = load_catalog(ctx)? else {
        return Ok(());
    };
    let agent = catalog.agents.get(agent_id).ok_or_else(|| {
        AwareError::NotFound(format!(
            "agent '{agent_id}' is not installed and not in the registry catalog"
        ))
    })?;
    let (ver, v) = agent.latest().ok_or_else(|| {
        AwareError::NotFound(format!("agent '{agent_id}' has no versions in the catalog"))
    })?;

    if ctx.json {
        #[derive(Serialize)]
        struct D<'a> {
            agent: &'a str,
            installed: bool,
            // `version` is the registry index key; `manifest_version` is the agent's
            // manifest.version for that entry — the same axis as an installed agent's
            // version (see the `catalog` command for the full rationale).
            version: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            manifest_version: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            display_name: Option<&'a str>,
            description: &'a str,
            status: &'a str,
            #[serde(
                rename = "minimum-cli-version",
                skip_serializing_if = "Option::is_none"
            )]
            minimum_cli_version: Option<&'a str>,
            stateful: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            vendor: Option<&'a str>,
            transport: &'a str,
            /// Total commands (curated + reflected); `commands` lists curated only.
            command_count: usize,
            commands: &'a [catalog::CatalogCommand],
            skills: &'a [String],
            /// EVERY version the registry carries, oldest first by SEMVER — not just the
            /// newest one the fields above describe (#363). Without this there
            /// was no way to discover which older version to ask for when the
            /// newest falls outside an app's `requires:` pin: the information
            /// was in the catalogue and simply never surfaced.
            versions: Vec<&'a str>,
            /// The latest version declares a connection check (#630).
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            connection_check: bool,
        }
        let data = D {
            agent: agent_id,
            installed: false,
            version: ver,
            manifest_version: &v.manifest_version,
            display_name: agent.display_name.as_deref(),
            description: &v.description,
            status: &v.status,
            minimum_cli_version: v.minimum_cli_version.as_deref(),
            stateful: v.stateful,
            vendor: agent.vendor.as_deref(),
            transport: &v.transport,
            command_count: v.command_count,
            commands: &v.commands,
            skills: &v.skills,
            versions: versions_oldest_first(agent),
            connection_check: v.connection_check,
        };
        envelope::print_ok("agent describe", data, started).ok();
        return Ok(());
    }

    println!("agent:        {agent_id}  (from registry catalog — not installed)");
    println!("version:      {ver}");
    // Every version, not just the newest — the one thing an operator needs when
    // an app's `requires:` pin excludes the newest release and they have to name
    // an older one to `aware agent update <id>@<version>` (#363). The catalogue
    // has always held them; nothing printed them.
    if agent.versions.len() > 1 {
        let all = versions_oldest_first(agent);
        println!(
            "versions:     {}  (update with `aware agent update {agent_id}@<version>`)",
            all.join(", ")
        );
    }
    if let Some(dn) = &agent.display_name {
        println!("display-name: {dn}");
    }
    println!("description:  {}", v.description);
    println!("status:       {}", v.status);
    if let Some(minimum) = &v.minimum_cli_version {
        println!("minimum-cli:  {minimum}");
    }
    println!("stateful:     {}", v.stateful);
    if let Some(vd) = &agent.vendor {
        println!("vendor:       {vd}");
    }
    println!("transport:    {}", v.transport);
    println!();
    let reflected = v.command_count.saturating_sub(v.commands.len());
    if reflected > 0 {
        println!(
            "commands ({} total · {} curated · {} reflected not listed — `aware agent install {agent_id}` then `describe` for the full surface):",
            v.command_count,
            v.commands.len(),
            reflected
        );
    } else {
        println!("commands ({}):", v.command_count);
    }
    for c in &v.commands {
        let star = if c.category == "curated" { "★" } else { " " };
        let status = match c.status.as_str() {
            "available" => "",
            "requires-runtime" => " [requires-runtime]",
            _ => " [planned]",
        };
        println!(
            "  {star} {:<20} {:<8} {}{}",
            c.name, c.lifecycle, c.description, status
        );
    }
    println!();
    println!("skills ({}):", v.skills.len());
    for s in &v.skills {
        println!("  - {s}");
    }
    println!();
    println!("Install with `aware agent install {agent_id}`.");
    Ok(())
}

/// Walk up from the cwd for `registry-index.json`; return its path if found.
fn find_index_path() -> Option<std::path::PathBuf> {
    let mut dir: Option<std::path::PathBuf> = std::env::current_dir().ok();
    while let Some(d) = dir {
        let candidate = d.join("registry-index.json");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    None
}

#[cfg(test)]
mod catalog_check_tests {
    use super::catalog_content_eq;

    #[test]
    fn content_eq_ignores_timestamp_and_whitespace() {
        let compact = r#"{"version":"1.0","updated-at":"2026-01-01T00:00:00Z","agents":{"x":{"versions":{}}}}"#;
        // Same content, different timestamp + pretty whitespace + trailing newline (CRLF-ish churn).
        let pretty = "{\n  \"version\": \"1.0\",\n  \"updated-at\": \"2026-06-01T12:34:56Z\",\n  \"agents\": { \"x\": { \"versions\": {} } }\n}\n";
        assert!(
            catalog_content_eq(compact, pretty),
            "only updated-at/whitespace differ → up to date"
        );
    }

    #[test]
    fn content_eq_detects_real_drift() {
        let a = r#"{"version":"1.0","updated-at":"t","agents":{"x":{"versions":{}}}}"#;
        let b = r#"{"version":"1.0","updated-at":"t","agents":{"y":{"versions":{}}}}"#;
        assert!(!catalog_content_eq(a, b), "different agents → stale");
        assert!(
            !catalog_content_eq(a, "not json"),
            "unparseable on-disk catalog → stale"
        );
    }
}

#[cfg(test)]
mod agent_op_tests {
    use super::{OpTrace, ops, run_agent_op, swap};
    use crate::error::AwareError;

    #[test]
    fn unsettled_work_the_op_does_not_own_records_a_terminal_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths {
            aware_home: tmp.path().to_owned(),
        };
        let guard = crate::agent_store::open(&paths).unwrap();
        let request = ops::Request {
            op: swap::Op::Install,
            target: "folder",
            expect_agent: None,
            expect_digest: None,
            expect_generation: None,
            expect_previous: None,
            store_only: false,
        };
        let draft = ops::Receipt::new("repair-cut", &request, "agent").unwrap();
        // A store repair interrupted before any swap or store-only intent
        // named this op: nothing is pending for the op id.
        let error = run_agent_op::<()>(
            &paths,
            &guard,
            &mut OpTrace::default(),
            draft,
            "E_AGENT_INSTALL_FAILED",
            |_| Ok(()),
            |_| {
                Err(AwareError::Internal(
                    "[E_AGENT_OP_UNSETTLED] repair journal is pending".into(),
                ))
            },
        )
        .unwrap_err();
        assert_eq!(
            crate::envelope::code_in(&error),
            Some("E_AGENT_INSTALL_FAILED")
        );
        let receipt = ops::read(&paths, "repair-cut").unwrap().unwrap();
        assert_eq!(receipt.outcome, ops::Outcome::Failed);
        assert_eq!(receipt.code.as_deref(), Some("E_AGENT_INSTALL_FAILED"));
    }
}
