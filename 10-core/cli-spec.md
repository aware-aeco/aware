# CLI Spec

The contract the `aware` binary satisfies. This is the implementation target — not a wishlist. Phased delivery is documented in [`cli-roadmap.md`](./cli-roadmap.md).

The Windows x64 development build has a separate [geometry development contract](../geometry-worker/README.md) for issue #872.

## Surface

```
aware
├── --help                              show top-level help
├── --version                           print version + git sha
├── --config <path>                     override config file location
│
├── agent ...                           manage installed agents
│   ├── list                            print installed agents (table)
│   ├── describe <agent>                manifest summary + skill index (curated/reflected counts)
│   ├── skill <agent> <skill-name>      print a skill's content
│   ├── install <agent>[@version]       fetch from registry or local path
│   ├── uninstall <agent>
│   ├── op <opId>                       recover and read an operation receipt
│   ├── probe <agent>                   run the agent's declared connection probe
│   ├── update <agent>                  re-pull latest matching version
│   ├── validate <path>                 schema + structure checks
│   └── publish <path>                  open a PR to the GitHub registry
│
├── tree <agent>[/<class>]              text tree of an agent's commands grouped by class
│   ├── --curated                       filter to hand-written workflow verbs only
│   └── --reflected                     filter to auto-generated API methods only
│
├── search <term>                       substring search over INSTALLED agents' command names + descriptions
│                                       (not-yet-installed agents live in `agent search`; every result says so)
│   ├── --limit <n>                     max results per agent (default 5; 0 = unlimited)
│   ├── --agent <id>                    restrict to one agent
│   ├── --curated                       filter to curated workflow verbs only
│   └── --reflected                     filter to reflected API methods only
│
├── app ...                             manage installed apps
│   ├── list                            print installed apps (table)
│   ├── show <app>                      print topology (ASCII) + provenance
│   ├── install <path-or-name>          register an app
│   ├── uninstall <app>
│   ├── run <app> [--instance <id>] [--input <kv>...]       execute
│   ├── stop <app> [--instance <id>]    stop a running app
│   ├── validate <path>                 schema + cycle + cap checks
│   ├── export <app> <output-path>      copy the app file out
│   ├── logs <app> [--instance <id>] [--tail]   read execution traces
│   ├── migrate plan|prepare|discard|hold|unhold|promote|revert|policy   carry an approval to newer agents (#628)
│   └── artifact <app> <id> --output <path> [--max-bytes <n>] copy a run-owned large artifact
│   └── artifact <app> --run-id <id> --usage   measure retained bytes for one run
│
├── connect <integration>               provision OAuth credentials (default: browser-paste)
│   ├── --as <alias>                    named credential for multi-account
│   ├── --refresh                       force refresh
│   ├── --scopes <s1,s2>                add scopes (Google etc.)
│   ├── --from-file <path>              load token from file (CI / service accounts)
│   ├── --from-env                      load token from AWARE_TOKEN_<INTEGRATION>
│   ├── --oauth                         PKCE loopback flow (registered OAuth app)
│   ├── --device-code                   RFC 8628 device-code flow (headless / IT-managed) (v0.13)
│   ├── --tenant <id-or-domain>         M365 tenant override (v0.13)
│   └── --list [--as <alias>]           every stored slot, aliased ones included (#665)
│
├── disconnect <integration> [--as <alias>]    delete credential file
│
├── credential ...                      manage opaque credentials AWARE does not mint
│   ├── put <handle>                    store/rotate from stdin (or file/env)
│   ├── delete <handle>                 revoke idempotently
│   ├── status <handle>                 report present/missing/unusable
│   └── capabilities                    advertise stable machine-readable fingerprints
│
├── skill ...                           skill-builder commands
│   ├── create <agent> <skill-name>     new skill via skill-creator
│   ├── port <source> <target-agent>    port from external source
│   ├── modify <agent> <skill-name>     refine existing
│   └── eval <agent> <skill-name>       run skill-creator eval
│
├── build agent                         agent-builder (the meta primitive)
│   ├── --from-dlls <path>
│   ├── --from-nuget <pkg>[@version]
│   ├── --from-openapi <url-or-path>
│   ├── --from-com <progid>
│   ├── --from-cli <binary>
│   ├── --from-headers <path>
│   ├── --from-python <module>
│   ├── --from-csharp <path>            C# source (.cs file/dir/glob) via aware-roslyn
│   ├── --reference-dir <dir>          extra ref-DLL dir for --from-csharp (repeatable)
│   ├── --from-csproj <path>           C# project (.csproj) via MSBuildWorkspace (needs .NET SDK)
│   ├── --from-sln <path>              C# solution (.sln) via MSBuildWorkspace (needs .NET SDK)
│   ├── --decompile                     opt-in, license-checked
│   ├── --tier-strategy <auto|all-1|all-2>
│   └── --output <agent-id>
│
├── sidecar ...                         manage AWARE runtime sidecars
│   ├── list [--json]                   status of every managed sidecar
│   ├── install <id>                    download one named sidecar
│   ├── repair --installed              refresh all installed stale managed sidecars
│   └── uninstall <id>                  remove one managed sidecar
│
├── policy ...                          the command policy a host sets (command-policy.md)
│   ├── show                            the parsed policy, or why it cannot be read
│   ├── set @<path>                     replace the whole policy
│   ├── deny <id> --agent --command     add or replace one deny rule
│   └── remove <id>                     remove one rule
│
├── provider ...                        manage signed model-provider packages
│   ├── trust-publisher <key> --publisher-id <id>  enroll an Ed25519 trust root
│   ├── enroll <absolute-directory>     verify a signed closed package
│   ├── select <format-id> <manifest-sha256>       select one enrolled package
│   ├── list [--format <format-id>]     list public package/capability metadata
│   ├── unenroll <manifest-sha256>      retire one unselected enrollment record
│   └── prune --format <format-id> [--dry-run]     retire superseded enrollments
│
└── doctor                              health check — config, creds, hosts, registry
```

### Invocation-scoped agent working copies

`AWARE_HOME` selects the persistent home (default `~/.aware`). Set
`AWARE_AGENTS_OVERLAY` to an **absolute directory** to use `<directory>/<id>/manifest.yaml`
in place of that home's `agents/<id>/manifest.yaml` for this process, including
compile, check, invoke, simulation and nested app dispatch. Overlay-only ids are
available too. An unset/empty variable or an empty/missing directory leaves home
lookup unchanged. Relative paths are rejected. Agent ids obey the existing path
and portable-character rules.

A present overlay agent directory shadows the home even when its manifest is
missing or invalid: discovery reports it and compile fails when it is needed.
Compile pins and snapshots the overlay's exact bytes in the existing
`agent-store-v2` format. At run time the existing rules apply: a missing working
**directory** means not installed; a present directory with a missing or invalid
manifest can still use valid digest-pinned stored bytes. Legacy version-only
locks require a usable current manifest. Stored bytes retain the endpoint that
was compiled, regardless of the overlay used for a later invocation.

Overlay copies are unverified local sources. A copied install receipt is ignored
and is not included in their snapshots; an overlay cannot supply registry
verification. Credentials, installed apps, store packages and logs remain in the
persistent home. Install/update/uninstall and package generation still target
that home. GC inventories physical home copies, with overlay snapshots protected
by their app locks and run leases as usual.

`agent list --json` and `agent describe --json` add `source: overlay` for local
copies (`home` otherwise); human output shows an overlay marker. For every
resolved agent, including nested app leaves, `app check --json` adds `source`
(`overlay`, `home`, or `store`). REST agents also carry `rest-base` and, when
authentication is declared, `auth-secret`: only the credential handle name, never
its value. Unresolved agents have no selected source or endpoint fields.

### Large command outputs

An agent command may materialize a large result as a run-owned artifact rather than embed it in a
`node-output` JSONL event. Its ordinary node output is then a small descriptor:

```json
{ "$aware-artifact": { "id": "read-model-<uuid>.json", "mediaType": "application/json", "bytes": 305623149, "items": 2993 } }
```

`id` is opaque and scoped to the app, instance, and run. A local consumer resolves it with
`aware app artifact <app> <id> --run-id <run> --output <path>`; it must never treat an artifact id
as a filesystem path. This keeps JSONL replay bounded while a producer writes data incrementally and
lets a renderer load or batch-read the resulting file without duplicating the payload in the trace.
When a consumer reserves a sealed-copy budget, `--max-bytes <n>` refuses a source larger than
that positive limit, checks the limit before every bounded write, creates the destination
exclusively and removes it on a failed copy. Omitting the option preserves the legacy copy behavior.
`aware app artifact <app> --instance <instance> --run-id <id> --usage` returns
`{app,instance,runId,bytes,files}` for all immediate regular files in that run's
artifact directory (including a failed-run spool or interrupted candidate), without
exposing any path. It refuses linked/reparse entries. A missing directory measures zero.

When `AWARE_REPORT_RESERVATION_ID` is supplied to `aware app run`, AWARE creates an
exclusive, synced reservation owner record before opening the run trace or creating
its artifact directory. The record survives process failure. A trusted local caller
can query `aware app artifact-reservation <reservation-id>` for bounded JSON
`{schemaVersion:"aware.report-reservation/v1",reservationId,app,instance,runId,
artifactScope:{app,instance,runId}}`. The scope is an identity, not a filesystem
path; the caller can then use `artifact --usage` for that exact run. An absent
record exits 7. Invalid, linked or contradictory records fail closed with a
different exit code. Reusing a reservation ID fails instead of replacing its
owner; ordinary runs without the environment variable create no record.

An opt-in REST command may instead declare `response: artifact-stream` in its agent manifest.
Its HTTP 200 NDJSON body is spooled in chunks under the current run's artifact directory,
with a hard `AWARE_REPORT_SOURCE_BYTES` ceiling and a required opaque
`AWARE_REPORT_RESERVATION_ID` supplied by the trusted caller. Its small output is
`{status:200,headers:{"content-type":"application/x-ndjson"},body:{artifact:{schemaVersion:
"aware.artifact-ref/v1",app,instance,runId,id,bytes,sha256,contentType}}}`.
Non-200 error bodies are bounded; no successful response body is parsed as one JSON value.
`html-report-stream.render-stream` resolves only a matching current-run descriptor, verifies
size and SHA-256, checks complete NDJSON counts/ordinals/terminal hash, and emits a
small `bundle` descriptor, exact object/property counts and `complete:true`.
Its candidate is atomically published only after a complete render within the trusted
`AWARE_REPORT_RENDER_BYTES` ceiling; `html-report.render` remains unchanged.
Direct `aware agent invoke html-report-stream render-stream` refuses with an app-run
explanation because it has no current-run artifact scope.
One completed source spool and one completed bundle may consume a given run reservation;
durable run-scoped claim files prevent a second streaming node from reusing its byte
partition. Ordinary failures release their claim; crashes retain it and fail closed.

A trusted launcher may give one `aware app run` invocation a private REST header without
placing the value in an app input or lock. Set `AWARE_PRIVATE_REST_HEADER` to a JSON object
with exact `nodeId`, `agent`, `command`, `method`, `origin`, `path`, and `headerName` fields,
and `AWARE_PRIVATE_REST_HEADER_VALUE` to the visible-ASCII value (16–512 bytes). The origin
is canonical `http(s)://host[:port]` without a trailing slash; the path starts with `/`
and contains no query. The header name must be an `X-` custom name, not an auth, Host,
length, hop-by-hop, or forwarded header. AWARE strips every case-insensitive
`AWARE_PRIVATE_REST_*` variable synchronously before starting Tokio or a child process,
and refuses incomplete, malformed, unknown, or colliding names. A bound node must be a
unique, unfrozen top-level one-shot REST node outside any repeated graph. Immediately
before dispatch, AWARE verifies the node, command, method, exact origin and path, and no
collision with declared/auth headers. It gives the header to exactly one matching request,
with redirects disabled; a second match or a run with zero matches fails. The private
value is not serialized to the trace, artifact, stdout, stderr, or child environment.
The destination can of course echo a header back, so the caller must bind a trusted
destination that consumes it before writing a response.

### Progressive large outputs

A run-owned artifact bounds the trace; it does not make the result *early*. A `single`-lifecycle
command has exactly one output, emitted after the process exits, so a consumer of a 40-second read
can draw nothing for 40 seconds even though the first geometry existed after one. The progress
channel is the second, write-only channel that fixes that.

**The runtime** passes a CLI transport `AWARE_PROGRESS_FILE` — a path inside the same run-owned
artifact directory as `AWARE_ARTIFACT_DIR`, unique per invocation — whenever it will mirror what is
written there. It tails that file while the command runs and writes each valid record into the trace
as a `node-progress` event, flushed on arrival:

```json
{ "kind": "node-progress", "ts": "…", "run_id": "…", "node": "read",
  "data": { "phase": "batch", "seq": 7, "done": 700, "total": 2993,
            "artifact": { "id": "read-model-<uuid>.seg-00007.json", "mediaType": "application/json",
                          "bytes": 1048231, "items": 100, "seq": 7 } } }
```

**A producer** appends newline-delimited `{"$aware-progress": { … }}` records to that path. The
runtime mirrors a record only if it is a JSON object carrying a non-empty `phase` string; is at most
**8 KiB**; and, when it carries an `artifact` descriptor, names an id that passes the same fence
`aware app artifact` applies. Anything else — engine noise, a half-flushed line, an oversized record —
is skipped silently: the channel is advisory and the node output remains the authoritative result.
The size cap is what preserves #402's guarantee, since a channel that mirrored arbitrary JSON would
let a producer stream the payload back into the trace one "progress" record at a time. For the same
reason at most **10,000 records per invocation** are mirrored, and at most **16 MiB** of the channel
is read at all — the second budget covers a channel whose lines are all rejected, which the first
never sees. Past either, the runtime emits one `phase: "progress-suppressed"` record and stops
listening, so a consumer can tell that from a producer that simply went quiet.

`phase` is producer-defined; the conventional ladder for a geometry producer is `parse` →
`tessellate` → `batch` (once per delivered segment) → `complete`. `done`/`total` are optional
counters and `message` optional prose; both are rendered by `aware app logs`.

**Segments** are the delivery mechanism. A record's `artifact` block names an ordered slice that is
already durable in the run-owned artifact directory, retrievable **while the run continues** through
the ordinary `aware app artifact <app> <id> --run-id <run> --output <path>`. Nothing new is needed to
consume it: a consumer reads the run id `aware app run` prints before the first node starts, tails
the trace (`aware app logs <app> --tail`), and fetches each segment as it is announced. Neither the
trace nor the runtime ever holds a mesh.

Semantics a consumer may rely on:

- **Ordering** — records reach the trace in the order the producer wrote them; `seq` numbers segments
  from 1.
- **Durability** — a segment is announced only after it is completely written and renamed into
  place, so an announced id always resolves to a whole document.
- **Cancellation and failure** — segments and progress records already written survive a cancelled
  or failed run. They live beside the trace and are removed with it; nothing else prunes them. A
  producer killed mid-segment leaves an unannounced temporary file, which is never retrievable.
- **No resume** — the channel carries no restart protocol. A consumer that loses its place re-reads
  the announced segments, or falls back to the complete artifact named by the final node output.
- **Opt-in at the producer** — a command that has no reason to segment keeps emitting one
  `$aware-artifact` (or an ordinary inline output) and publishes no records. Small outputs are
  untouched by all of this.

### What "latest" means

`install <agent>` and `update <agent>` with no `@version` resolve to the greatest version by **SemVer §11 precedence** — not the greatest string. `1.10.1` outranks `1.9.0`, and `2025.0.10` outranks `2025.0.2`, which matters because the registry publishes calendar-shaped versions. A release outranks its own prereleases (`1.0.0` > `1.0.0-rc.1`), and build metadata carries no precedence at all (§10).

A version key that is not strict SemVer ranks **below** every key that is: it can still be asked for by name (`install <agent>@<that-key>`), but it never resolves as "latest" — a key nothing can reason about must not be what an unpinned install fetches.

A version after `@` is an **exact key**, not a range. Ranges are an app-pinning syntax; see [Agent Spec](./agent-spec.md) § Installation.

**"Latest" is the newest release this CLI can run** (#845). With no `@version`, `install`, `update`, `update --all` and a bundle member walk the releases newest-first in that order and take the first whose `minimum-cli-version` the running CLI meets. A release that needs a newer CLI is *held back*: it is passed over and named, so the success line reads `✓ installed script 0.1.0; script 0.2.0 needs AWARE 0.180.0 or newer` (`✓ updated script to 0.1.0; …` for an update). The installed agent id stays the first word after `installed`/`updated`. With nothing held back the output is unchanged. A release is judged by the floor its index entry records, so a too-new release is never downloaded; when the index records none (a custom or older registry), the release is downloaded and judged by its manifest, and only a release whose **only** problem is that floor is held back. A release that fails any other check (a binding, a digest, a missing file) stops the install as before, and a newer broken release never hands the install to an older one. When no release runs on this CLI, the install refuses with `E_AGENT_RUNTIME_TOO_OLD` and names the lowest floor any release needs; floors need not rise with versions, so that is the lowest, not the oldest release's. A version-less `update` never moves an agent backwards on its own: when it held a release back and the newest release this CLI runs is older than the installed copy (one installed while it still ran here), it refuses with `E_AGENT_UPDATE_WOULD_DOWNGRADE`, leaves the agent alone, and names the exact `update <id>@<version>` that moves it deliberately. That check runs under the update's swap locks, against every copy the swap would replace. `<id>@<version>` is untouched by all of this: it resolves that exact key and refuses a release this CLI cannot run, as before. A CLI from before this rule (0.179.0 and older) still resolves the newest release outright, so publishing a release that needs a newer CLI still breaks version-less installs on those CLIs.

### Registry release identity

Every installable registry version entry includes `manifest-agent` and `manifest-version`. These bind the registry key to the identity the extracted `manifest.yaml` must declare; the registry version and manifest version are deliberately separate values. Install and update require both bindings under every trust mode, validate the agent id with one portable filename-safe grammar, validate the manifest version as strict SemVer, and compare both values after extraction before any installed directory is created, removed, or replaced. `manifest-agent` must be the registry key, the key plus a non-empty dotted suffix, or an explicit `alias-of` target; this preserves versioned implementations without permitting an unrelated payload identity. A rename alias additionally requires `alias-of` to equal `manifest-agent`.

A release whose manifest declares `minimum-cli-version` also records it in its index entry as `minimum-cli-version` (#845), so a version-less install can hold a too-new release back without downloading it. The field is optional for install: an entry without it installs as before, judged by its manifest. When present it must be strict SemVer, refused before download otherwise, and it binds the payload: the extracted manifest must declare exactly that floor, refused before promotion otherwise. `aware agent reindex` (and `--check`) fails on a recorded floor that differs from the one the release's manifest declares, and on a release **added since the base branch** whose manifest declares a floor its entry does not record. That covers the release that matters, the one published ahead of the CLI that runs it. Releases the base branch already published keep their records as they are, because published records are immutable; one without a floor is still judged correctly, from its manifest. With no base branch to compare against, every release counts as new. Older CLIs ignore the field.

`aware agent reindex` (and `--check`) also fails on an agent the registry cannot hand out: one whose manifest on the base branch declares a newer `version` than any release the index serves (#874), and one whose `20-agents/**/manifest.yaml` on the base branch declares an `agent:` id that has no index entry at all, neither as a key nor as a release's `manifest-agent` (#879). Both read the base branch, because a release must pin a commit already on it: the pull request that adds or bumps an agent passes, and the base branch stays red until the registry follow-up publishes it. With no base branch to read, the checkout stands in.

Errors before download name the registry key/version and the missing or invalid binding. A payload mismatch names the release, the bound value, and the value the payload actually declared. Bundle install and `agent update --all` inherit the same checks because they call the single-agent install/update paths.

An official bundle is `verified` only when its fresh registry binding, installation receipt, and installed manifest identity agree and its expected, recorded, and installed digests match. Digest equality alone cannot verify a payload under the wrong release name.

## Filesystem layout (what `aware` reads / writes)

```
~/.aware/
├── config.yaml                         # user config (default editor, default prompts, etc.)
├── command-policy.json                 # deny rules a host sets per agent command + account (command-policy.md)
├── command-policy.json.lock            # held by `aware policy` writers
├── agents/
│   └── <agent-id>/                     # installed agent (manifest + skills + commands)
├── agent-store-v2/<id>/<hex>/<key>/    # verified stored versions (#626/#627)
├── agent-store-v2/.quarantine/        # preserved corrupt packages and repair records (#920)
├── agent-store/                        # the store of AWARE 0.149-0.151; read once, never written (#627-b)
├── agent-store-control/                # store.flock, leases/<run-id>.lease, refs/<id>/<hex>.last-needed, legacy-import.json, roots.yaml
├── agent-ops/                          # <hash>.json receipts, .locks/, .generations/
├── apps/
│   └── <app-id>/                       # installed app
│       ├── <app-id>.<ext>              # app source; <ext> is .app (recommended), .flo, etc.
│       ├── lockfile.yaml               # pinned agent versions resolved at install
│       ├── .aware-migration/           # migration candidate + evidence (#628); never read by a run
│       ├── .aware-approvals/HOLD.<app> # a person's hold: never carry this app forward (#628)
│       └── instances/<id>/state/       # per-instance state (stateful apps)
├── credentials/                        # encrypted; OS keychain on Mac/Linux, DPAPI on Windows
│   ├── trimble-connect.json
│   ├── microsoft-365.json
│   └── google-workspace.<alias>.json
├── permissions/
│   └── <app-id>.yaml                   # user's Allow / Always-allow / Deny decisions
├── model-reader-diagnostics/          # operator-only bounded model-reader failures, keyed by diagnosticId
├── logs/
│   ├── <app-id>/<instance-id>/<run-id>.jsonl    # provenance trail per run
│   └── <app-id>/<instance-id>/<run-id>.artifacts/   # that run's large outputs, addressed by
│                                                    # `aware app artifact` — the whole result, any
│                                                    # progressive segments, and each invocation's
│                                                    # progress channel. A safely retired report run
│                                                    # keeps this empty directory as a tombstone.
│   └── .report-reservations/<reservation-id>.json     # immutable report ownership + writer fence
├── cache/
│   └── registry-index.json             # last-known agent registry index
├── providers/
│   ├── publishers/<key-sha256>.json    # locally trusted Ed25519 public keys
│   ├── packages/<manifest-sha256>.json # verified immutable enrollment records
│   └── selections/<format-id>.json     # active package plus bounded history
└── plugins/                            # generated for each agentic CLI host
    ├── claude-code/aware-aeco/
    ├── codex/aware-aeco/
    └── opencode/aware-aeco/
```

`aware app artifact <app> --instance <instance> --run-id <run> --prune --reservation-id <reservation>`
retires only the artifact files of that exact report run. It returns JSON
`{app,instance,runId,pruned,bytes,files}` after synchronizing the empty artifact
directory and its parent. The `bytes` and `files` values count this invocation's
removed entries, so a retry returns zero. `--usage` must also report zero before
the caller releases a storage reservation. The trace, reservation marker, writer
lease and empty artifact directory remain for audit and crash-safe idempotency;
this command does not bound their cumulative storage. A live writer or reader,
an external-capable writer, a legacy run without the new fence, a mismatched
reservation, a missing/replaced artifact directory, or a linked/non-file artifact
entry makes the command fail closed. The reservation records the operating-system
identity of both the writer lease and the newly created artifact directory.

## Response envelope

All commands that produce structured output use the same JSON envelope when `--json` is passed:

```json
{
  "ok": true | false,
  "data": <command-specific payload>,
  "error": {
    "code": "<machine-readable-code>",
    "message": "<human-readable>",
    "details": <command-specific debug info>
  } | null,
  "meta": {
    "cli-version": "0.1.0",
    "command": "agent describe",
    "duration-ms": 42
  }
}
```

Without `--json`, output is human-readable text. The envelope shape is stable across versions; `data` payload may evolve per command (semver applies).

An agent may return a bounded structured failure with `code`, `phase`, `retryable`, `message`, and `diagnosticId`. A `node-error` JSONL event preserves that object under `structured`. It may also carry an optional `details` string map for non-secret correlation values needed to reconcile an ambiguous side effect (for example `attemptId` and `rfcMessageId`). The field is omitted when absent, so pre-details payloads remain deserializable; it is correlation metadata, not a general debug-payload or secret channel.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | General failure (see stderr) |
| 2 | Misuse / bad args |
| 3 | Validation failed (manifest, app, or schema) |
| 4 | Network error (registry, OAuth, agent runtime) |
| 5 | Permission denied (user refused, or capability not granted) |
| 6 | Auth expired (refresh required) |
| 7 | Agent / app not found |
| 8 | Conflict (already installed, name collision) |
| 64+ | Reserved for future use |

### Agent working-copy and operation error codes (#919)

| Code | Exit | Meaning |
|---|---|---|
| `E_AGENT_INVALID` | 1 or 3 | Validation failed. The details contain the issues and the tree digest, when available. |
| `E_AGENT_TREE_UNREADABLE` | — | Validation issue when the tree cannot be hashed. |
| `E_AGENT_EXPECT_LOCAL_ONLY` | 3 | Install expectations and operation IDs require a local folder install. |
| `E_AGENT_OP_ID_INVALID` | 3 | The operation ID is outside the permitted length or alphabet. |
| `E_AGENT_OP_CONFLICT` | 8 | The operation ID already identifies a different request. |
| `E_AGENT_OP_NOT_FOUND` | 7 | There is no receipt for the operation after recovery. |
| `E_AGENT_OP_UNSETTLED` | 1 | The swap reached a decision and its durable effects still need recovery. Query the operation ID to reconcile the outcome. |
| `E_AGENT_OP_STATE_UNREADABLE` | 1 | The receipt or generation counter could not be read or was invalid, or the counter is exhausted. |
| `E_AGENT_ID_MISMATCH` | 8 | The staged manifest declares a different agent. |
| `E_AGENT_PREVIOUS_CHANGED` | 8 | The installed digest differs from the replace expectation. |
| `E_AGENT_STORE_INVALID` | 3 | The existing package failed verification. |
| `E_AGENT_STORE_BUSY` | 8 | The exclusive store lock was busy or a run lease prevented repair. |
| `E_AGENT_DIGEST_MISMATCH` | 8 | The staged tree or the working copy differs from the expected bytes. |
| `E_AGENT_GENERATION_MISMATCH` | 8 | The working copy is at a different install generation. |
| `E_AGENT_ALREADY_INSTALLED` | 8 | A working copy already exists. |
| `E_AGENT_NOT_INSTALLED` | 7 | There is no working copy to replace, remove or probe. |
| `E_AGENT_SWAP_ROLLED_BACK` | 1 | The receipt records a failed swap that was rolled back. Replaying the request returns this code. |
| `E_AGENT_INSTALL_FAILED`, `E_AGENT_UNINSTALL_FAILED`, `E_AGENT_OP_FAILED` | underlying status | The command failed without a more specific machine code. |

## Command details

### `aware agent list`

Print a table of installed agents.

```
$ aware agent list
ID                       VERSION    KIND              SKILLS  COMMANDS
tekla                    2025.0.1   tekla agent       31      3
trimble-connect          2.4.0      trimble-connect   7       3
microsoft-365            1.0.0      microsoft 365     4       4
google-workspace         1.0.0      google workspace  4       5
html-report              1.0.0      utility           1       1
aware-agent-builder      0.1.0      meta              5       1
aware-skill-builder      0.1.0      meta              6       4
```

Flags: `--json`, `--filter <kw>`, `--sort <name|version|skills>`.

**A damaged agent does not hide the rest (#660).** An installed agent whose `manifest.yaml`
cannot be read or parsed is set aside, never allowed to fail the walk of `agents/`:

- **Listings** — `agent list`, `doctor`, `search`, `diagram regenerate`, `report substrate`,
  `plugins regenerate` and `agent update --all` — use every readable agent, report each damaged
  one by its directory name (its id by install convention), and still exit 0 — except `update
  --all`, which updates the others and counts a damaged agent as a failed update, so it exits 3
  as for any failed update. `agent list --json` adds an
  always-present `data.invalid` array —
  `[{"id": "broken", "path": "<home>/agents/broken/manifest.yaml", "code": "E_AGENT_MANIFEST_INVALID", "message": "validation failed: …"}]`
  — and its text output adds one `unreadable: <id> — [<code>] <error>` line per damaged agent;
  `doctor --json` adds `invalid_agents` (same fields); `search --json` adds `unreadable_agents`
  (`id`, `code`, `message`); the other listings name a damaged agent on stderr. `code` is
  `E_AGENT_MANIFEST_INVALID` for a parse/validation failure and `E_AGENT_MANIFEST_UNREADABLE` when
  the file could not be read. Only a failure to read `agents/` itself fails `agent list`, under
  `--json` as an `ok: false` envelope with `E_AGENT_LIST_FAILED`.
- **Callers that need specific agents** — `agent describe`, `agent skill`, `tree`, `search
  --agent`, and `app compile` / `validate` / `install` / `explain` for the agents the app's nodes
  name — ignore damage in any other agent. When a needed agent is the damaged one (matched by
  directory name, or by a still-readable `agent:` field when no readable agent has that id), they
  fail with that agent's own load error rather than "not installed" — exit 3 for
  `E_AGENT_MANIFEST_INVALID`, 1 for `E_AGENT_MANIFEST_UNREADABLE`; `agent describe --json`, `tree
  --json`, `search --agent <id> --json` and `app explain --json` return it as an `ok: false`
  envelope carrying that code. `app run` was already per-agent and is unchanged.

### `aware agent validate <folder>`

Checks the manifest and on-disk agent structure. With `--json`, success returns
`data { agent, version, treeDigest, valid: true, issues: [{ severity, code, message }] }`.
Warnings may appear on success. A failure returns `E_AGENT_INVALID` with that
same shape in `error.details`, `valid: false`, and the ordinary nonzero exit
status. An unreadable manifest or tree yields `treeDigest: null`.

The tree digest hashes file paths and bytes, excluding the installation and
store metadata files `.aware-install.yaml` and `.aware-package.yaml` at the
root. The digest is written as `sha256:<64 lowercase hex characters>`.
The hash walk refuses symlinks and reparse points. Local installs using an
expectation or operation ID apply the same check to the source before copying,
so a host can take the digest from validation and pin the install to it.

### `aware agent install <folder>` (#919)

```
aware agent install <folder> [--expect-agent <id>] [--expect-digest sha256:<hex>]
                            [--op-id <opId>] [--json]
```

AWARE copies the folder to a private staging directory and validates the
staged manifest. That manifest picks the destination and its swap lock. Under
the lock, AWARE checks the staged ID, tree digest and provenance key and
compares any supplied expectations before publishing a store snapshot or
making the copy live.

For a local install without `--op-id`, the success envelope has
`data { agent, version, digest, generation, receiptKey, effectiveSource, opId: null, replayed }`.
With `--op-id`, `data` is the operation's `aware.agent-op/v1` receipt plus
`replayed` (see `aware agent op`), which carries the same fields.
`effectiveSource` is the provenance object read from the verified package,
or `null` if no provenance was recorded. Expectations and operation IDs are
available for local folders, including with `--store-only`. Applying them to
a registry spec or bundle returns `E_AGENT_EXPECT_LOCAL_ONLY` before fetching.

### `aware agent install <folder> --replace` (#920)

```
aware agent install <folder> --replace --expect-previous sha256:<old>
                            [--expect-generation <u64>] [--expect-digest sha256:<new>]
                            [--expect-agent <id>] [--op-id <opId>] [--json]
```

Replaces the installed agent named by the staged manifest. The previous digest
is required. Under that agent's swap lock, AWARE recovers interrupted swaps
and checks the installed tree's digest, the optional generation, and the staged
identity and expectations before publishing or repairing a snapshot. Missing
installs return `E_AGENT_NOT_INSTALLED` and mismatches leave the working copy
unchanged. The outgoing copy is verified in the store and stamped last-needed
when the swap runs. Existing byte pins and run leases continue to refer to
their packages. Fresh compiles resolve the new working copy.

A committed replacement advances the generation and records local provenance
for the new folder. The JSON result adds `previousDigest` and, when a registry
installation was replaced, `replacedSource: "registry"`. With `--op-id` the
usual receipt has `op: "replace"`. A locked reader sees either complete copy.
Recovery rolls back until the incoming rename succeeds, then commits forward.
`--replace` and `--store-only` are mutually exclusive.

### `aware agent install <folder> --store-only` (#920)

```
aware agent install <folder> --store-only [--expect-agent <id>]
                            [--expect-digest sha256:<hex>] [--op-id <opId>] [--json]
```

Stages and validates the folder, discards any inherited install receipt, and
stores a verified snapshot with local provenance. Expectations apply before
publication. The working copy and its generation stay unchanged. AWARE stamps
the package last-needed under the store reference lock. With `--op-id`, a
durable intent lets a retry or `aware agent op` finish the publication and the
`op: "store-only"` receipt even if the source folder has been removed.
Before committing the receipt and discarding the stage, AWARE makes the
publication durable, including when it reuses a snapshot already renamed into
place by an earlier attempt.
When no folder store-only install is staging, the next one removes abandoned
stages from `agent-ops/.store-only/` and keeps stages named by an intent.

A compatible local copy can restore normal execution of a digest-pinned
approval. A different receipt key creates a separate store variant of the
same bytes. Strict `--require-verified-agents` still requires trusted
provenance and refuses a local-only copy.

### Agent store repair by quarantine (#920)

An install, replacement, or store-only install can repair a corrupt package
when it has verified replacement bytes for the same agent, digest and
receipt key. When a snapshot finds a damaged entry, AWARE releases its shared
store guard and any operation and swap locks. It acquires the store reference
lock exclusively and repeats its checks before moving anything.
An inconclusive filesystem error leaves the entry in place. If a live run
leases that physical package, `E_AGENT_STORE_BUSY` identifies the run. An
unreadable potentially live lease also prevents repair.
A directory in place of `.aware-package.yaml` is corruption. A permission
error inspecting or reading the record is inconclusive.

AWARE durably stages and verifies the replacement before writing a repair
intent and moving the original. The preserved package and its
`quarantine.json` audit record live in
`agent-store-v2/.quarantine/<id>/<hex>/<key>-<timestamp>-<uuid8>/`. The
replacement is published and verified under the same exclusive lock. A
subsequent install or `aware doctor` completes an interrupted repair. Doctor
reports the count and paths in `agent_store_quarantine`. Recovery and reporting
recognize case aliases for agent directories that resolve to the same entry
on the filesystem. Each event keeps the original directory as `package/`
alongside its audit record. The
`.quarantine` namespace is reserved within the agent store and excluded from
store discovery and GC. Delete quarantined copies by hand after inspection if
desired.

Repairs print a warning to stderr and add
`repaired: { quarantinedTo, reason }` to JSON install results and operation
receipts. If the swap later refuses, the reported quarantine still happened
and the working copy is unchanged. Runs, compiles, checks, refs and GC do
not repair packages. An app check reports a corrupt candidate as unusable
and gives it a stored resolution only when a canonical candidate verifies.
It takes shared swap locks when available. If the swap-lock area cannot be
written and no relevant swap is pending, the check can inspect the approval
without a swap lock.

### `aware agent uninstall <agent>` (#919)

```
aware agent uninstall <agent> [--expect-digest sha256:<hex>] [--expect-generation <u64>]
                              [--op-id <opId>] [--json]
```

Removes the physical working copy. AWARE compares the supplied digest and
generation under the swap lock before moving the copy aside. A mismatch
leaves the copy installed. Successful JSON output has
`data { agent, previousDigest, generation, opId: null, replayed }`; with
`--op-id`, `data` is the operation's receipt plus `replayed`. Without a
digest expectation, an unhashable outgoing copy can be removed and its
`previousDigest` is `null`. Active runs keep using their leased packages.

A home install generation starts at zero and advances for every committed
working-copy swap, including updates, uninstalls, synthesized-agent swaps and
new-format swaps recovered after a crash. It survives removal. Reinstalling
identical bytes therefore yields a new generation. Case variants share the
case-folded counter even on a case-sensitive filesystem, so swapping a second
case variant can make an older generation check refuse.

### `aware agent op <opId> [--json]` (#919)

Recovers any unfinished swap or folder store-only publication for this
operation, including store repair from its staged copy when needed, and
answers exactly as a retry of the original command would. A committed receipt
is the success `data`, plus `replayed: true`. A refused or failed receipt is the recorded
error: same `code` and exit status, with the receipt (plus `replayed`) as
`error.details`. An op-id `install` / `uninstall` returns the same object as
`data` on success and as `error.details` on a recorded refusal, so one parser
reads all three. An operation still being settled returns
`E_AGENT_OP_UNSETTLED`; ask again with the same ID. An intent that may have
been published before a durability error also returns `E_AGENT_OP_UNSETTLED`.
An unknown ID returns `E_AGENT_OP_NOT_FOUND`.

IDs are case-sensitive and use `[A-Za-z0-9._-]{1,128}`. AWARE hashes the
exact spelling for the receipt filename in `AWARE_HOME/agent-ops/` and saves
the original `opId` in the receipt. The `aware.agent-op/v1` JSON receipt
includes `opId`, `op`, `agent`, `outcome` (`committed`, `refused`, or
`failed`), `digest`, `generation`, `args` (the request fingerprint) and
`at`. It includes `previousDigest`, `version`, `receiptKey` and
`effectiveSource` when available, and `code`, `message` and `exitCode` for
a recorded error.

A retry with the same ID and arguments returns the original outcome and exit
status. A replay sets `replayed: true`.
Replays work even if the local source folder has since disappeared. Use a
new ID for a fresh attempt. Reusing an ID with different arguments results in
`E_AGENT_OP_CONFLICT`. Read `describe` or `refs` for current state.

The physical swap decides the outcome. Moving the staged tree into place, or
moving the last outgoing tree aside on uninstall, commits the operation.
Recovery can therefore commit forward even if the process died before
writing its `commit` journal line. The swap journal remains until the
generation and receipt are durable and its `effects-done` marker has been
written. Rolling back leaves the generation unchanged and records
`E_AGENT_SWAP_ROLLED_BACK` when the intent carried an operation ID. A crash
before the intent was recorded may leave no receipt.

### `aware agent install <agent>@<version> --store-only` (#645)

Puts exactly that registry release into the agent store **without making it the installed copy**, so `agents/<agent>/` — and so what every later `aware app compile` resolves — is left exactly as it is. It is how an approved app whose pinned version is no longer stored (`aware app check` → `pin-not-installed`, for example after `aware agent gc` removed it) gets its bytes back: when the fetched release has the pinned digest, `app check` says `stored` again and the run uses it. Success means the release is stored, not that a given approval is satisfied: a registry that serves other bytes under the same version (only the official registry binds a version to a `bundle-digest`) leaves the pin `pin-not-installed`, so a front door compares the reported `digest` with the pin. The release is fetched and verified by the same code as `agent install` (release binding, full validation, the official registry's `bundle-digest`, the install receipt), staged in a private temp directory, and published by the store's snapshot; no swap lock or swap transaction is taken and nothing under `agents/` is read or written. After the index is read (as for install), the store reference lock is held shared from the tarball fetch through the snapshot and the stamp, so GC cannot interleave. The package's last-needed stamp is set to now, so even a package no lock AWARE can find pins is kept for the recovery window (register the folder of such a lock with `aware agent refs roots add` to keep it for as long as the lock pins it). If that stamp cannot be written, a package this command just published still has a fresh window (its `snapshotted-at`; `stamped: false` and a warning), while for an already-stored package the command fails with `E_AGENT_STORE_STAMP` — the package is stored and verified, but its window was not restarted. Idempotent: an already-stored package is reused and only its stamp moves.

Needs an exact `<agent>@<version>` (the **registry** version, as `agent describe <agent> --available` lists it); a name without `@<version>` (agent or bundle) fails with `E_AGENT_STORE_ONLY_NEEDS_VERSION` before anything is fetched, a `<bundle>@…` with `E_AGENT_STORE_ONLY_REGISTRY` (exit 3); a version the registry does not have exits 7. Host plugins are not regenerated (nothing installed changed).

`--json` data: `{ "store-only": true, "agent", "version", "registry-key", "registry-version", "digest", "receipt-key", "path", "official-source", "already-stored", "stamped" }`. `stamped: false` (with a warning on stderr) means a newly published package is stored and verified but its last-needed time could not be recorded.

### `aware agent leases` (#627)

Lists the runs in progress and the stored tool versions each one is using — their run leases, `AWARE_HOME/agent-store-control/leases/<run-id>.lease`, each held under an OS lock by the run's process (see [Agent Spec § the agent store](./agent-spec.md)). Read-only.

`--json` data: `{ "leases": [ { "run-id", "app", "instance", "pid", "started-at", "cli-version", "live": true, "path", "packages": [ { "agent", "version", "digest", "receipt-key", "root", "via"? } ] } ], "stale": [ …same, "live": false ], "unreadable": [ { "path", "live", "problem" } ] }`. A stale lease is one whose process ended without releasing it (a kill or crash); it is evidence for garbage collection (#629), which stamps and removes it.

### `aware agent gc` (#629)

Removes the stored tool versions that nothing needs any more: exactly the packages `aware agent refs` calls removable (see [Agent Spec § the agent store](./agent-spec.md)). **A dry run by default**: it lists what `--apply` would remove.

- `--recovery-window <n>{s,m,h,d}`: as for `agent refs`.
- `--agent <id>`: only that agent's versions.
- `--only <id>@sha256:<hex>`: only that one version. It is refused with `E_AGENT_GC_REFERENCED`, naming what still needs the version, when anything does; `E_AGENT_GC_NOT_STORED` when the version is not stored.
- `--wait <d>`: how long `--apply` waits for runs and installs to let go of the store. The default is 0s; when they have not let go, the result is `deferred: store-busy`.

`--apply` removes nothing and fails with `E_AGENT_GC_REFS_INCOMPLETE` while the reference table is incomplete.

`--json` data, schema `aware.agent-gc/v1`: `{ "format", "applied", "deferred"?: "store-busy"|"network-volume", "recovery-window", "complete": true|false|null (null when deferred: no table was built), "removed": [ { "agent", "version", "digest", "receipt-key", "path", "bytes", "invalid"? } ], "kept": [ { "agent", "version", "digest", "references" } ], "in-window": [ { …, "until" } ], "skipped": [ { "path", "reason" } ], "pending-delete": [ path ], "leftovers-removed": [ path ], "stale-leases-removed": [ path ], "blockers": [ { "path", "problem" } ] }`. In a dry run, `removed` lists what `--apply` would remove, and is empty while the table is incomplete (`--apply` would then remove nothing). When only a recovery window keeps a package, the `--only` refusal says so and how to remove it now anyway (`--recovery-window 0s`).

### `aware agent refs` (#629)

Every stored tool version (`agent-store-v2/`) and what still needs it — the reference table garbage collection decides from (see [Agent Spec § the agent store](./agent-spec.md)). Read-only. `--recovery-window <n>{s,m,h,d}` overrides `agent-store.recovery-window` in `config.yaml` (default `30d`).

`--json` data, schema `aware.agent-refs/v1`: `{ "format", "generated-at", "recovery-window", "complete", "roots": [ { "path", "kind": "apps"|"registered", "label"?, "status": "ok"|"missing"|"unreadable", "locks" } ], "blockers": [ { "path", "problem" } ], "packages": [ { "agent", "version", "digest", "receipt-key", "path", "bytes", "snapshotted-at", "last-needed-at", "state": "kept"|"in-window"|"removable", "kept-until"?, "references": [ { "kind", … } ] } ], "invalid-packages": [ { "agent", "digest", "receipt-key", "path", "bytes", "reason", "state", "kept-until"?, "references" } ], "leftovers": [ { "path", "kind": "temp"|"trash"|"unrecognized" } ], "stale-leases": [ … as `agent leases` ], "legacy-store"?: { "path", "bytes" } }`. Reference kinds: `current`, `current-unhashable`, `approved-lock`, `candidate-lock`, `candidate-base`, `promotion-in-progress`, `approval-archive`, `approval-original`, `successor-from` (each of the last three with `until`, or `held: true` while the app is on HOLD), `lease`, `stale-lease-unstamped`, `recent` (`until`). `complete: false` (with `blockers`) means something that might hold a reference could not be read; GC removes nothing then.

`aware agent refs roots add <dir> [--label <who>]` / `roots remove <dir>` / `roots list` — the folders searched for locks besides `AWARE_HOME/apps/`, kept in `agent-store-control/roots.yaml` (`aware.agent-store-roots/v1`). A front door that keeps its workflows elsewhere registers its folder so their locks keep the versions they pin. `add` needs an existing directory, records its real path and is idempotent (the same folder spelled with a trailing separator or, on Windows, in another case is the same root; a new `--label` replaces the old); `remove` works on a folder that no longer exists, given as `roots list` prints it, which is how a person clears its blocker.

A `current` reference carries `installGeneration`, read under the same lock
as the working-copy digest.

### `aware agent describe <agent>`

Print the agent's manifest summary + skill index + command list.

```
$ aware agent describe tekla
agent:        tekla
version:      2025.0.1
description:  Watches the active Tekla model...
stateful:     true
vendor:       trimble
license:      Apache-2.0
transport:    cli

commands:
  watch              start    Subscribe to ModelObjectChanged events
  insert             single   Create a ConnectionPart at a world-space location
  save-attributes    single   Run the Akit save-as pattern

skills (31):
  - drawing-identity.md
  - event-threading.md
  - coordinate-systems.md
  - events-and-clashes.md
  - application-library.md
  ...
```

In installed-agent JSON output, each entry in `data.commands` may include
`capabilities`, an array of string identifiers advertised by the CLI's builtin
handler for that command. The field is omitted when the effective handler
advertises none. The builtin IFC writer advertises `ifc.write.typed-property-sets/1`
and `ifc.write.member-label-name/1` under the command named `write`.

The installed home copy also reports `installGeneration` and, when its tree
can be hashed, `treeDigest`. The manifest and tree identities are captured
under the same swap lock as the generation. Overlay and catalog descriptions
omit these home-copy fields.

### `aware agent invoke <agent> <command>` (#215, #711)

```
aware agent invoke <agent> <command> [--inputs <json|@file>] [--as <alias>] [--json]
```

Runs one command of an installed agent outside a workflow. `builtin` agents run in-process.
`rest` agents run through the same request path a workflow node uses (base URL, regional
routing, auth header, token refresh), so a terminal call and a node cannot drift apart, and the
result is the node output: `{ "status", "headers", "body" }` (a 4xx/5xx is returned as data).
`cli` and `app` transports are refused: compose a `.flo` app and `aware app run` it.

For `rest` agents:

- `--as <alias>` selects the credential slot connected with `aware connect <integration> --as
  <alias>`; omitted, the default slot. The agent's credential must be a connected integration
  (`E_AGENT_INVOKE_ALIAS_UNSUPPORTED` otherwise); a slot that is not connected is
  `E_AGENT_INVOKE_ALIAS_MISSING` and nothing is sent. The token is never printed.
- The pinned multi-step flows (`trimble-connect` upload, download, folder/file management and
  BCF/ToDo writes, `google-workspace` `gmail.send`) are refused with `E_AGENT_INVOKE_PINNED_FLOW`:
  they resolve their own credential and follow redirects by design, so a direct call could not
  give them these rules. Run them from a workflow.
- A `trimble-connect` read that its own code runs (`find-item`, `list-folder-by-path` and the BCF
  topic, comment, viewpoint, document and ToDo reads; floless.app#2466) runs directly: `--as`
  picks the slot before any request (`E_AGENT_INVOKE_ALIAS_MISSING` sends nothing), the agent's
  base must be a published Trimble Connect Core host (`E_CALL_ORIGIN_NOT_ALLOWED` otherwise), no
  redirect is followed and anything but a 2xx is a failure, and the whole call is bounded (40
  requests, 8 MiB of answers, 60 s). A failure is AWARE's own sentence and code with the HTTP
  status (`[E_CALL_FAILED status=401]`, `E_CALL_OUTPUT_TOO_LARGE`, `E_CALL_TIMEOUT`), never the
  service's text. The two binary reads (`get-viewpoint-snapshot`, `download-bcf-document`) stay
  workflow-only.
- A reviewed account read (the code-owned operations of `aware agent call`: Drive `list-files`,
  Gmail `gmail.search` and the `microsoft-365` reads) runs through the same executor a workflow node uses (#745): the
  code-owned request, the operation's scope check, the replacement boundary, the projection and
  the node's timeout and output cap, with no redirect followed. `--as` picks the slot; without it,
  the manifest's own slot. A slot that is not connected (`E_CREDENTIAL_MISSING`) or lacks the
  operation's scope (`E_CALL_SCOPE_MISSING`) sends nothing. The output is the node output, the
  projected body; a Graph or Drive refusal is an error carrying its status.
- Only inputs the command declares are accepted (`E_AGENT_INVOKE_UNDECLARED_INPUT`); `aware agent
  describe <agent> --json` lists them per command.
- A path input is percent-encoded as one segment; `.` and `..` are refused
  (`E_AGENT_INVOKE_PATH_SEGMENT`).
- A redirect is never followed: the 3xx comes back as the response, `location` header included.

### `aware agent probe <agent>`

Run the agent's declared connection probe (`probe:`, see agent-spec § Connection probe) **for
real** — never a dry run — and report a bounded receipt (#617).

```
aware agent probe <agent> [--as <alias>] [--allow-origin <origin>]
                          [--expect-generation <g>] [--expect-manifest <sha256>]
                          [--expect-digest sha256:<hex>]
                          [--timeout-ms <1000..60000>] --json
```

```
$ aware --json agent probe tekla
{"ok":true,"data":{"schema":"aware.agent-probe/v1","agent":"tekla","version":"0.1.6",
 "manifestSha256":"d1a22b3a…","command":"model-info","transport":"cli","reviewed":false,
 "kind":"host","alias":null,"credentialGeneration":null,
 "describe":"Reads the name of the model open in Tekla Structures.",
 "probedAt":"2026-10-02T16:37:34.351894400+00:00","durationMs":2421,
 "reported":{"summary":"Aware Tests.db1","identity":"tekla","stableId":"25068","hostVersion":"2026.0"}},
 "error":null,"meta":{"cli-version":"…","command":"agent probe","duration-ms":2435}}
```

`data` (schema `aware.agent-probe/v1`): `schema, agent, version, manifestSha256` (lowercase hex
SHA-256 of the installed `manifest.yaml` bytes), `command, transport` (`cli`|`rest`),
`reviewed, kind` (`host`|`account`), `alias` (the slot alias used, or `null`),
`credentialGeneration` (the credential slot's generation, or `null`), `describe, probedAt,
durationMs, reported: {summary?, identity?, stableId?, hostVersion?}`. A report is present only
when its pointer resolved to a string or number, at most 256 characters after control
characters are removed.

**Nothing raw leaves AWARE.** A failure is `{ok:false, data:null, error:{code, message,
details}}` where `message` is AWARE's own fixed sentence for the code and `details` holds only
codes, an HTTP status, and counts — never a response body, stderr, bridge message, header or
token. Codes, with their exit status:

| Code | Exit | Meaning |
|---|---|---|
| `E_AGENT_NOT_INSTALLED` | 7 | No such installed agent. |
| `E_AGENT_PLANNED` | 3 | The agent is `status: planned`. |
| `E_PROBE_UNDECLARED` | 3 | The agent declares no probe. |
| `E_PROBE_INVALID` | 3 | The probe block breaks a rule (`details.reason`). |
| `E_PROBE_ORIGIN_NOT_ALLOWED` | 3 | The request would leave its pinned origin, or the credential may not go there (`details.reason`; `token-endpoint-overridden` when a BYO profile moves a registered integration's token endpoint, #668). |
| `E_PROBE_CHANGED` | 3 | The manifest or working-copy tree differs from the requested hash. Tree mismatches carry `details.reason: "tree-changed"`. |
| `E_PROBE_PACKAGE` | 3 | AWARE could not resolve, verify or lease the requested store package. |
| `E_PROBE_ALIAS_CONFLICT` | 3 | `--as` conflicts with an alias already in the manifest, is malformed, or names a slot on a probe that uses no credential. |
| `E_CREDENTIAL_MISSING` | 6 | The exact slot holds no usable credential. |
| `E_CREDENTIAL_EXPIRED` | 6 | The credential expired and could not be refreshed. |
| `E_CREDENTIAL_CHANGED` | 6 | `--expect-generation` does not match the slot. |
| `E_PROBE_FAILED` | 4 | The service answered with HTTP >= 300 (`details.status`), or the transport failed. |
| `E_HOST_UNAVAILABLE` | 4 | The bridge failed; `details.hostCode` is its kebab-case structured code (e.g. `model-closed`, `host-ambiguous` with `details.instanceCount`). |
| `E_PROBE_OUTPUT_TOO_LARGE` | 4 | More than 64 KiB of bridge stdout or response body. |
| `E_PROBE_REPORT_MISSING` | 4 | An account probe answered without its identity / stable id. |
| `E_PROBE_TIMEOUT` | 4 | The deadline (`--timeout-ms`, default 15000) passed. |

**Where a credential may go.** For a `rest` probe the assembled URL's origin must equal the
declared `rest.origin` before any credential is read. A credential of a **registered
integration** (`google-workspace`, `microsoft-365`, `trimble-connect`) goes only to an origin in
that integration's code-owned allowlist (`IntegrationConfig::probe_origins` — google-workspace:
`https://openidconnect.googleapis.com`; the others: none); a **custom handle**'s only with
`--allow-origin` equal to `rest.origin`, which a host passes after the person confirmed where the
credential will be sent. A credential-less probe on a remote `https` origin needs no flag.
`--allow-origin` is compared to the canonical `rest.origin` byte for byte; a different
spelling of the same origin is `allow-origin-mismatch`.

**The refresh token goes only to the integration's own token endpoint (#668).** A registered
integration's credential is refreshed through ONE resolved OAuth configuration, and only when its
token endpoint is the integration's own (bundled, or for `microsoft-365` rewritten by a profile
`tenant`). A BYO profile whose `token_url` moves it elsewhere is refused
(`E_PROBE_ORIGIN_NOT_ALLOWED`, `token-endpoint-overridden`) before any request — whether or not a
refresh is due, so the answer does not change with the clock. The generic REST resolver that
`aware app run` uses applies the same pin: it never refreshes through such a profile, uses the
stored access token as it is, and when a refresh was due says so on stderr with the
`aware connect <integration> [--as=<alias>] --refresh` command that refreshes through the profile.

**This machine is opt-in, and never for an integration (#661).** A `rest.origin` on loopback
(`http(s)://127.0.0.1[:port]` or `http(s)://[::1][:port]`, the only local forms the grammar
accepts) is reached only when the caller passes `--allow-origin` equal to it — with or without a
credential, because a GET to a local service a manifest chose can have local effects — and
**never** with a registered integration's credential (`loopback-not-allowed-for-integration`,
checked before the allowlist and regardless of the flag). The rule is enforced on the addresses
actually dialled, not only on the URL: for a remote origin, every resolved address on this
machine (loopback, unspecified, and their IPv4-mapped/compatible forms) is dropped, and a name
that resolves only there is refused (`resolved-to-loopback`) — a local service is reached by its
IP literal, never by a name such as `localhost`. That refusal happens when connecting, so the
credential slot has been read by then, but no request is sent. Private and link-local addresses
remain reachable from a remote origin by design. Redirects are never followed (a 3xx is `E_PROBE_FAILED`). The stored credential must be what
authenticates the request: if it could not be attached (an unknown scheme, or a probe input
already filling the slot) the probe is refused (`E_PROBE_INVALID`, `auth-not-attached`) before
anything is sent. The request is built from the same manifest bytes that were hashed, and an
agent folder whose manifest declares a different `agent:` is refused (`agent-id-mismatch`).

**Exactly one slot, no fallback.** The manifest's `auth.secret` names the base handle `H`. A
registered integration's `H` is the integration id by the resolver's first-dot split, and `--as`
alongside an alias already in `auth.secret` is `E_PROBE_ALIAS_CONFLICT`; a custom handle is
opaque (dots allowed, never split). `--as A` resolves exactly `H.A`; without it, exactly the
manifest's slot. A missing slot is `E_CREDENTIAL_MISSING`, never another account.
`--expect-generation` is checked before the credential is refreshed or attached.

**Pin the manifest the person confirmed (#621).** A host reads `agent describe --json` to decide
whether the person must confirm the check, then calls `agent probe`; the agent can be replaced
in between (a reinstall, `build agent --probe` committing over it). `--expect-manifest <sha256>`
closes that gap: the value is the `manifestSha256` `describe` reported (exactly 64 lowercase hex
characters, else a usage error, exit 2), and AWARE compares it with the SHA-256 of the installed
`manifest.yaml` bytes it has just read, before parsing them. On a mismatch the probe is refused
with `E_PROBE_CHANGED` and AWARE's fixed sentence, and nothing runs: no bridge is spawned, no
request is sent, no credential is read or refreshed. On a match the probe is planned from those
same hashed bytes, so the check cannot be raced. A host detects support from
`aware agent probe --help`, which lists `--expect-manifest <SHA256>`; an older CLI rejects the
flag as a usage error (exit 2, `unexpected argument '--expect-manifest'`).

**Pin the agent tree (#919).** `--expect-digest` binds to the physical home
working copy, even when an invocation overlay is configured. AWARE checks its
tree digest under the swap lock and verifies the store package with the same
agent, digest and provenance key. If that package is absent, AWARE can snapshot
the matching working copy. An existing package that fails verification
refuses the probe. AWARE acquires a run lease before releasing the locks, then
reads the probe manifest from the package. A successful pinned probe includes
`digest` in its receipt. A tree mismatch refuses before any transport runs.

An explicitly package-relative CLI executable such as `./bin/probe` is
resolved inside the verified package and runs with that directory tree as its
working directory (the package root). External bridges in `AWARE_HOME/bridges`,
executables beside the CLI, absolute executable paths and PATH resolutions
remain outside the agent tree and its digest guarantee. GC can build its
reference table during the probe and refuses targeted removal of its leased
package with `E_AGENT_GC_REFERENCED`.

**Bounded.** `--timeout-ms` bounds the whole probe — credential resolution and refresh, the
call, and the `reviewed` registry lookup (which, if it cannot finish in the time left, leaves
`reviewed: false` rather than failing a proven connection). cli stdout and REST bodies are
capped at 64 KiB. A timeout terminates the bridge's
whole process tree — a Windows Job Object (the child starts suspended and is assigned before it
runs) or a Unix process group — and any process left behind after a normal exit is ended too.

**Persistent writes, exactly:** one code-only line appended to `~/.aware/logs/agent-probe.log`
(`<time> agent-probe <agent> <ok|CODE>`), plus the credential maintenance the resolver already
performs — an OAuth refresh stored back to the same slot, and a generation written for a legacy
credential.

`aware --json agent describe <agent>` publishes the same facts a host needs before the first
check: top-level `manifestSha256` (equal to the probe's) and `probe: {command, describe, kind,
reviewed, origin, credentialHandle}` — `origin` is `rest.origin` (`null` for cli),
`credentialHandle` the base handle the probe would use (`null` when it attaches none). `probe`
is `null` when no valid probe is declared.

Each `commands[]` row also carries `inputs` (#711): the command's declared inputs as
`[{name, type, in, required, default, description}]` (`in` is `query` when the manifest names
none; `required` is true for a path input unless declared; `default` is `null` when none), empty
when the command declares none. It is what `aware agent invoke --inputs` accepts.

Each `commands[]` row also carries `mode` (`read`|`write`), `mode-basis`
(`declared`|`overridable`|`inferred`|`inherited`) and `mode-overridable` (#628): only
`declared` is the agent author's statement of effect (agent-spec § Declared effect). An
app-backed agent's rows add `inherited-from` and `inherited-read-only`, or `inherited-detail`
when the backing app's approved pins could not be resolved — including a lock `app run` would
refuse as inconsistent (`E_APP_LOCK_INVALID`), which gets no verdict (resolution writes nothing).

### `aware app list`

Print a table of installed apps. One app whose manifest cannot be read or parsed does **not** fail
the listing (#659): every readable app is listed, each unreadable one is reported by its directory
name, and the command exits 0. Human output adds one `unreadable: <dir> — <error>` line per damaged
app after the table. `--json` carries both in the envelope:

```json
{"ok": true, "data": {
  "apps":    [{"id": "alpha", "version": "1.0.0", "nodes": 3, "connections": 2, "layout": "linear"}],
  "invalid": [{"id": "broken", "path": "<home>/apps/broken/broken.flo",
               "code": "E_APP_MANIFEST_INVALID", "message": "validation failed: …"}]
}, "error": null, "meta": {…}}
```

`invalid` is always present (empty when every app loads). Its `id` is the app's directory name —
the only name a damaged app has, since its `app:` field is inside the file that failed. `code` is
`E_APP_MANIFEST_INVALID` for a parse/validation failure and `E_APP_MANIFEST_UNREADABLE` when the
file itself could not be read. Only a failure to read `apps/` itself fails the command; under
`--json` that comes back as an `ok: false` envelope with code `E_APP_LIST_FAILED`. `aware doctor
--json` reports the same damaged apps under `invalid_apps`. By-id resolution (`app show`,
`run`, …) scans the readable apps' `app:` fields; when none matches but a damaged manifest's
`app:` field still names the id, it fails with that manifest's load error, not "not found".

### `aware agent call-capabilities <agent> <command>` / `aware agent call @<request>`

One **reviewed, read-only, account-bound** call, single-shot (#618, minimal slice). A host (FloLess)
reads the capability, shows the person which account and operation it binds, and then runs the
call with that exact binding. Reviewed: `google-workspace list-files` (Drive file metadata) and
`google-workspace gmail.search` (Gmail search, AWARE 0.177.0, below) and its Knowledge-source
reads `gmail.labels.list`, `gmail.list-message-ids`, `gmail.get-message` (AWARE 0.179.0, below);
`microsoft-365 list-folder` (OneDrive / SharePoint folder metadata, #667); and the `microsoft-365`
reads of #709 slice B1 — `get-drive-item`, `outlook.mail.search`, `planner.plan.list`,
`planner.task.list`, `sharepoint.list.list`, `sharepoint.list.read`; and the Teams reads of
slice C — `teams.team.list`, `teams.channel.list`, `teams.channel.list-messages`, `teams.chat.list`,
`teams.chat.list-messages`; and the Excel and sharing-link reads of slice B2 — `excel.worksheet.list`,
`excel.range.read`, `get-shared-item`. Every other pair is `E_CALL_UNSUPPORTED`. Design and review records:
`docs/superpowers/specs/2026-10-08-618-agent-call-slice-PLAN.md`,
`docs/superpowers/specs/2026-11-01-709-m365-transport-PLAN.md`. The text below describes the Google
operation; **Microsoft 365** differs as stated under "Microsoft 365 `list-folder`".

```
aware agent call-capabilities <agent> <command> [--as <alias>] [--timeout-ms <1000..60000>] --json
aware agent call @<request.json> --json
```

**The operation is code-owned.** Method, origin, path, the field mask
(`nextPageToken,incompleteSearch,files(id,name,mimeType,size,modifiedTime)`), the input mapping
(`query`→`q` ≤ 2048 bytes, `page-size`→`pageSize` 1..100, default 100), the scope allowlist and the
output projection live in `cli/src/runtime/agent_call.rs`. The installed manifest must declare the
command runnable with `mode: read` and `auth: {scheme: oauth2, secret: google-workspace}`, but cannot
change where the token goes or what is sent. `operationSha256` is the SHA-256 of that operation's
canonical form.

**Exactly one slot, verified live.** The slot is `integration` or `integration.<alias>` (`--as` /
the request's `alias`), never another — an empty alias slot is `missing`, never the default
account. Both verbs resolve one OAuth configuration snapshot and refuse unless its token endpoint
is Google's (`https://oauth2.googleapis.com/token`), refresh through it, and ask Google's OpenID
userinfo endpoint which account the token belongs to. The credential may go only to
`IntegrationConfig::call_origins` (google-workspace: `https://www.googleapis.com`,
`https://openidconnect.googleapis.com`, `https://gmail.googleapis.com`), never through a redirect.
Each operation's own origin must be in that list, and only that origin gets its data request.

`call-capabilities` → `data` (schema `aware.agent-call-capability/v1`): `agent, command,
installedVersion, manifestSha256, operationSha256, integration, alias, transport: "rest",
effect: "read", cancellation: "none", inputs[] {source, location, name, scalar, required, default,
minimum, maximum, maxBytes}, credential, available, unavailableReason, unavailableCode`.
`credential` is `{status: "missing", integration, alias}`, `{status: "unverified", integration,
alias, revision: 0}` (identity unreadable, refresh failed, generation unavailable, token endpoint
not Google's), or `{status: "verified", integration, alias, binding_id, revision: 1,
credential_generation, principal: {integration, stable_id, tenant_id}, presentation_label,
verified_at}` where `stable_id` is Google's `sub`, `tenant_id` is `null` for Google (Google
Workspace has no tenant in this contract; it may stay `null` or absent for any provider without
one), the principal carries `namespace: "google-account"` (AWARE 0.179.0, #838; not part of the
binding) so a host can refuse a principal presented for another connector, `presentation_label`
the email only when Google marks it verified, and `binding_id` a
version-8 UUID derived from (integration, slot, `sub`) — another account in the slot is another
`binding_id`. For Microsoft, `tenant_id` is the verified directory id and is part of the
`binding_id` (see "Microsoft 365 `list-folder`" below). `unavailableCode` ∈ `auth-invalid | command-planned |
credential-missing | credential-expired | generation-unavailable | identity-unverified |
scope-missing`; the account must hold `drive.readonly` or `drive.metadata.readonly`
(`scope-missing` names the reconnect command, with `--as=<alias>`). Hard errors only when there is
nothing to describe: `E_AGENT_NOT_INSTALLED` (7), `E_CALL_UNSUPPORTED`, `E_CALL_INVALID`,
`E_CALL_ALIAS_INVALID`, `E_CALL_ORIGIN_NOT_ALLOWED` (3), `E_CALL_TIMEOUT` (4).

`call` reads one regular file of at most 64 KiB, schema `aware.agent-call/v1` with exactly the fields
`invocationId, agent, command, expectedAgentVersion, expectedManifestSha256, executionTransport
("rest"), operationSchemaVersion (1), expectedOperationSha256, integration, alias, bindingId,
bindingRevision, credentialGeneration, inputs, inputsSha256, owner, connectionRevision,
approvalReceiptId, timeoutMs (1000..60000), maxOutputBytes (1024..1048576)`. `owner`,
`connectionRevision` and `approvalReceiptId` are correlation only, not permission; a repeated
`invocationId` re-reads (no journal yet). Order: request shape → reviewed operation → installed
manifest SHA-256 (before parsing), version, auth, runnable → operation digest → inputs mapped and
bounded, then `inputsSha256` (canonical sorted-key JSON) → origins → the slot's generation (before
any refresh) → refresh → Drive scope → identity, `binding_id` and `bindingRevision` → the slot still
holds the same generation → the Drive read. `data` (schema `aware.agent-call-record/v1`) is
`{invocationId, requestDigest, correlationSha256, bindingId, requestedBindingRevision,
credentialGeneration, resolvedBindingRevision, state: "completed", admittedAt, updatedAt,
cancellationRequested, cancelledAfterDispatch, httpStatus, outcome: "ok", payloadPresent,
resultExpired, result}`, `result` (schema `aware.agent-call-result/v1`) carrying `body: {files:
[{id, name?, mime-type?, size?, modified-time?}], more-available, incomplete-search}` — a
projection, never the raw response.

Failures are `{ok:false, error:{code, message, details}}` with AWARE's own fixed sentence and
details of codes, an HTTP status or field names only — never a body, header, token or query value:

| Code | Exit | Meaning |
|---|---|---|
| `E_CALL_REQUEST_INVALID` | 3 | Not `@<file>`, unreadable, too large, or a field breaks the grammar (`details.field` / `reason`). |
| `E_CALL_UNSUPPORTED` | 3 | Not a reviewed operation, or the wrong integration. |
| `E_CALL_CHANGED` | 3 | Manifest, version or operation is not the one reviewed (`details.reason`). |
| `E_CALL_INVALID` / `E_CALL_UNAVAILABLE` | 3 | The installed agent's auth is not the integration's, or the command is planned. |
| `E_CALL_INPUT_INVALID` | 3 | An unmapped input, a wrong type, or out of bounds. |
| `E_CALL_ORIGIN_NOT_ALLOWED` | 3 | A request URL is not on the integration's call allowlist. |
| `E_CREDENTIAL_MISSING` / `_EXPIRED` / `_CHANGED` | 6 | No usable credential; refresh failed or the token endpoint is not Google's; the generation is not the bound one, or the slot was replaced before the read. |
| `E_CALL_SCOPE_MISSING` | 6 | The slot holds no Drive read scope. |
| `E_BINDING_CHANGED` | 6 | The slot now belongs to another account — for Microsoft, another `oid` or the same `oid` in another tenant (or `bindingRevision` ≠ 1). |
| `E_CALL_IDENTITY_FAILED` | 4 | The provider did not confirm the account (for Microsoft, also its tenant: `details.reason: tenant`). |
| `E_CALL_FAILED` | 4 | Drive answered with HTTP >= 300 (`details.status`), the transport failed, or the shape was wrong. |
| `E_CALL_OUTPUT_TOO_LARGE` | 4 | The response exceeded `maxOutputBytes`. |
| `E_CALL_TIMEOUT` | 4 | `timeoutMs` passed; no phase starts after the budget is spent. |
| `E_COMMAND_DENIED_BY_POLICY` | 5 | The [command policy](./command-policy.md) denies this command for this account (`details.reason`: `denied` / `account-unverified` / `policy-unreadable`; `details.rule`). Decided before the credential is read and again, with the verified account, before the data request. The same code, structured, refuses `agent invoke`, workflow nodes and `agent probe`. |

Both verbs end the process after printing (success too), so no in-flight thread can hold the reply
past the deadline. Persistent writes: one code-only line in `logs/agent-call.log`, plus the
resolver's own credential maintenance. `call-status` / `call-cancel` are not part of this slice.

**Microsoft 365 `list-folder`** (#667, #709). Same verbs, request schema, record and failure codes;
the provider differs:

- **Request.** `GET https://graph.microsoft.com/v1.0/drives/{drive-id}/items/{folder-id}/children`,
  or `/v1.0/me/drive/items/{folder-id}/children` when `drive-id` is exactly `me`;
  `$select=id,name,size,folder,file,lastModifiedDateTime,parentReference`; `page-size`→`$top`
  1..200, default 100. `drive-id` and `folder-id` are required path inputs (`location: "path"`,
  `pattern: "graph-opaque-id"`): 1-256 bytes of `[A-Za-z0-9!_-]` — no dot, slash, percent, colon or
  space — pushed as URL segments one by one, never templated. One page: `@odata.nextLink` is
  reported, never followed.
- **Token endpoint.** The refresh token goes only to
  `https://login.microsoftonline.com/<tenant>/oauth2/v2.0/token`, the bundled or tenant-rewritten
  endpoint with `<tenant>` of `[A-Za-z0-9.-]`; a profile `token_url` is refused
  (`E_CREDENTIAL_EXPIRED`, `reason: token-endpoint`) before any refresh.
- **Identity.** `GET https://graph.microsoft.com/v1.0/me?$select=id,userPrincipalName`;
  `stable_id` is `/me`'s `id`, exact and opaque; `presentation_label` is `userPrincipalName`, never
  part of the binding. Call origins: `https://graph.microsoft.com` only.
- **Tenant** (#764). In the same verification, both verbs read `principal.tenant_id` — the Entra
  directory GUID, lowercase — from Microsoft, never from a cache or a guess:
  1. `GET https://graph.microsoft.com/v1.0/organization?$select=id` with the same token (`User.Read`,
     already required). For a work or school account, member or guest, Graph answers the one
     directory the token was issued in — the directory `/me`'s object lives in. Exactly one entry
     with a GUID `id` is the tenant.
  2. Microsoft documents that read as unsupported for a personal account (an empty list or a 500).
     When the read names no single organisation, AWARE performs one refresh-token grant through
     the pinned token endpoint with `client_info=1` (only when that endpoint's authority is
     `common`, `consumers` or the consumer GUID — a guest signs in through its host directory's
     own authority) and stores it back to the same slot (same generation). From then on the
     refreshed access token is the one used — for the rest of the verification and for `call`'s
     data read — so the tenant is always that of the token actually sent: `/me` must answer the
     same `id` with it, and `/organization` is asked again (one organisation there is the tenant).
     Only then is the consumer tenant `9188040d-6c67-4c5b-b112-36a304b66dad` accepted, and only
     when `client_info.utid` (the HOME tenant) is that GUID, an ID token in the reply, if any,
     says the same `tid`, and `/me`'s `id` is not a directory object id (a GUID; a guest's object
     always is — this check can only refuse). Anything else — an Entra account whose
     `/organization` read failed, a personal account signed in as a guest — is `unverified` /
     `identity-unverified` (`E_CALL_IDENTITY_FAILED`, `reason: tenant`). The access token is never
     parsed.

  `binding_id` is derived from (integration, slot, `oid`, `tenant_id`), so the same `oid` in another
  directory is another binding, and `call` re-verifies both before the data request and refuses
  with `E_BINDING_CHANGED` on a mismatch — no `oid`-only fallback. Google's derivation is unchanged
  byte for byte. Microsoft `binding_id`s minted before 0.174.0 hashed no tenant and no longer
  match: call `call-capabilities` again. `operationSha256` is unchanged (the identity procedure is
  the provider's, not the operation's).
- **Scopes.** `/me` needs `User.Read`, checked before it is asked; without it the credential is
  `unverified` with `unavailableCode: scope-missing` (or `E_CALL_SCOPE_MISSING`) and nothing is
  sent. The data read needs one of `Files.Read`, `Files.Read.All`, `Files.ReadWrite`,
  `Files.ReadWrite.All`; AWARE names `User.Read,Files.Read.All` in the reconnect hint
  (`aware connect microsoft-365 --oauth --scopes …`: browser sign-in). Graph scopes compare without the exact
  `https://graph.microsoft.com/` prefix and case-insensitively — also when a refresh decides whether
  the grant (and its generation) changed. A workflow node, which has no identity step, needs only
  the Files scope.
- **Output.** `body: {items: [{id, drive-id?, name?, is-folder, size?, mime-type?, modified-time?}],
  more-available, omitted}`. `more-available` is true on `@odata.nextLink` or when entries were cut
  at `page-size`; `omitted` counts entries dropped for a malformed id. Ids are kept byte for byte.

**Microsoft 365 reads, slice B1** (#709; AWARE 0.167.0). Same provider rules as `list-folder` (token
endpoint, identity, `User.Read` first, scope folding, one page, nothing followed). Per command:

| Command | Request | Accepted scopes (requested) | Bound |
|---|---|---|---|
| `get-drive-item` | `/v1.0/drives/{drive-id}/items/{item-id}` (`me` → `/v1.0/me/drive/items/{item-id}`), fixed `$select` without the download URL | Files (`Files.Read.All`) | one object |
| `outlook.mail.search` | `/v1.0/me/messages`, `$search="<terms>"`, `$top`, fixed `$select` (preview, never body) | `Mail.Read`, `Mail.ReadWrite` (`Mail.Read`) | `page-size` → `$top` 1..50, default 25 |
| `planner.plan.list` | `/v1.0/me/planner/plans`, no query | `Tasks.Read`, `Tasks.ReadWrite`, `Group.Read.All`, `Group.ReadWrite.All` (`Tasks.Read`) | local 1..200, default 100 |
| `planner.task.list` | `/v1.0/planner/plans/{plan-id}/tasks`, no query | as above | local 1..200, default 100 |
| `sharepoint.list.list` | `/v1.0/sites/{site-id}/lists`, fixed `$select` | `Sites.Read.All`, `Sites.ReadWrite.All` (`Sites.Read.All`) | local 1..200, default 100 |
| `sharepoint.list.read` | `/v1.0/sites/{site-id}/lists/{list-id}/items?$expand=fields` | as above | local 1..200, default 100 |

- **Inputs.** `site-id`: `root` or `host,guid,guid` (`pattern: "sharepoint-site-id"`); `list-id`: a
  GUID (`pattern: "guid"`); other ids `graph-opaque-id`. Mail search takes typed terms, never KQL:
  `text` (`format: "graph-search-words/1"`: 1..16 words of letters, digits, `.`, `_`, `-`, `@`, none
  a KQL operator or starting with `-`) and `from` (`format: "graph-search-from/1"`: one address,
  rendered `from:<address>`); at least one; `location: "search"`. A local page bound has
  `location: "local"` and is never sent. Anything outside a grammar is `E_CALL_INPUT_INVALID` with
  no request.
- **Digest.** These rows use a second canonical form (`"canonical": "v2"`, plus `limitInput`), so the
  page bound, search formats and local locations are part of `operationSha256`; `list-files` and
  `list-folder` keep their shipped digests.
- **Output.** Collections are `{<key>: [...], more-available, omitted}` (`messages`, `plans`,
  `tasks`, `lists`, `items`); `more-available` means only that Graph sent a continuation or AWARE
  cut the page. Text is cut, never dropped, and named in the entry's `truncated`; Planner assignees
  beyond 50 or malformed are counted in `assigned-to-omitted`; a list row keeps scalar column values
  (internal column names; person/lookup columns as their `…LookupId`), counts the rest in
  `skipped-fields`, names cut values in `truncated-fields`, and says `fields-missing` when Graph
  sent none. A drive item never carries a download URL.

**Microsoft Teams reads, slice C** (#709; AWARE 0.168.0). Same provider rules as B1. Per command:

| Command | Request | Accepted scopes (requested) | Bound |
|---|---|---|---|
| `teams.team.list` | `/v1.0/me/joinedTeams`, no query | `Team.ReadBasic.All`, `TeamSettings.Read.All`, `TeamSettings.ReadWrite.All` (`Team.ReadBasic.All`) | local 1..200, default 100 |
| `teams.channel.list` | `/v1.0/teams/{team-id}/channels`, fixed `$select` | `Channel.ReadBasic.All`, `ChannelSettings.Read.All`, `ChannelSettings.ReadWrite.All` (`Channel.ReadBasic.All`) | local 1..200, default 100 |
| `teams.channel.list-messages` | `/v1.0/teams/{team-id}/channels/{channel-id}/messages?$expand=replies`, `Prefer: include-unknown-enum-members` | `ChannelMessage.Read.All`, `Group.Read.All`, `Group.ReadWrite.All` (`ChannelMessage.Read.All`; **admin consent**) | `$top` 1..50, default 20 |
| `teams.chat.list` | `/v1.0/me/chats?$orderby=lastMessagePreview/createdDateTime desc` | `Chat.ReadBasic`, `Chat.Read`, `Chat.ReadWrite` (`Chat.ReadBasic`) | `$top` 1..50, default 25 |
| `teams.chat.list-messages` | `/v1.0/chats/{chat-id}/messages?$filter=lastModifiedDateTime gt <since>&$orderby=lastModifiedDateTime desc`, `Prefer` as above | `Chat.Read`, `Chat.ReadWrite` (`Chat.Read`) | `$top` 1..50, default 20 |

- **Inputs.** `team-id`: a GUID; `channel-id` / `chat-id`: `pattern: "teams-thread-id"` (`19:` +
  1..200 of `[A-Za-z0-9_-]` + one of `@thread.tacv2`, `@thread.v2`, `@thread.skype`,
  `@unq.gbl.spaces`); `since` (required on both message reads): `format: "graph-utc-timestamp/1"`,
  exactly `YYYY-MM-DDTHH:MM:SS[.f{1,7}]Z`, a real instant. For chats AWARE renders it
  (`location: "filter"`, never caller OData); for channels, whose list documents no `$filter`, the
  projection applies it (`location: "local"`).
- **Thread activity.** A channel thread is kept when the latest timestamp of its root and of every
  reply received is strictly after `since`; one whose activity cannot be known (a
  `replies@odata.nextLink`, a missing or unreadable time) is kept with `activity-unknown: true`, never
  declared old. `filtered-before-since` counts threads received and known to be older.
- **Output.** `{messages: [...], more-available, omitted}` (`filtered-before-since` for channels).
  Each message: `id`, times, `message-type`, `sender {kind: user|application|unknown, id?,
  display-name?}` (`sender-withheld` when Microsoft sent one AWARE rejected), `text` (HTML reduced to
  plain text in AWARE: `script`/`style`/… skipped, block boundaries as newlines, cut at 4096 chars and
  named in `truncated`; a decoded `<b>` is literal text), `deleted`, `attachments` (at most 20,
  references only: `url` only for a plain `https` `<tenant>.sharepoint.com` address without query,
  fragment, port, userinfo or `hostedContents`, else `url-withheld`; any payload is never returned and
  flagged `content-withheld`), `attachments-omitted`; channel roots add `replies` (at most 50),
  `replies-omitted` (received and not returned) and `replies-more-available`. `more-available` means
  only a top-level continuation or a local cut of eligible entries. Teams and chats keep `id`, name or
  topic, type and times; members are not listed.
- **Digest.** The rows use `canonical_v2`; the two message rows add their `headers`, which appear in
  the canonical form only when present, so every earlier row's digest is unchanged.

**Excel reads and sharing links, slice B2** (#709; AWARE 0.169.0). Same provider rules as B1. Microsoft
documents only write-class delegated permissions for these calls; AWARE requests the least of them and
sends only `GET`, with no body, no `Workbook-Session-Id` and no `Prefer` header (so a sharing link is
never redeemed). Per command:

| Command | Request | Accepted scopes (requested) | Bound |
|---|---|---|---|
| `excel.worksheet.list` | `/v1.0/drives/{drive-id}/items/{item-id}/workbook/worksheets` (`/v1.0/me/drive/items/…` for `drive-id: me`), fixed `$select` | `Files.ReadWrite`, `Files.ReadWrite.All` (`Files.ReadWrite`) | local 1..200, default 100 |
| `excel.range.read` | `…/workbook/worksheets/{worksheet}/range(address='{range}')`, fixed `$select` | as above | at most 5,000 cells, checked before the request |
| `get-shared-item` | `/v1.0/shares/u!{base64url(sharing-url)}/driveItem`, the `get-drive-item` `$select` | `Files.ReadWrite`, `Files.ReadWrite.All`, `Sites.ReadWrite.All` (`Files.ReadWrite`) | one item |

- **Inputs.** `worksheet`: `pattern: "worksheet-ref"` — a braced GUID exactly as
  `excel.worksheet.list` returns it, or a name of 1..31 characters with no control character, none of
  ``\ / ? * [ ] : '``, no leading or trailing space, not `.`/`..`. `range`:
  `pattern: "excel-a1-range/1"`, `maxCells: 5000` — one cell or one rectangle in A1 notation, no `$`
  and no sheet name, rendered upper-case top-left first (`a1:a1` is `A1`). `sharing-url`:
  `pattern: "sharing-url/1"` — `https://<label>.sharepoint.com/…`, no port, userinfo or fragment,
  printable ASCII, at most 2,048 bytes; encoded as `u!` + unpadded base64url, never sent as text.
- **Range output.** `{address, row-count, column-count, values, text, value-types, truncated-cells,
  truncated-cells-omitted}`. The answer must be the rectangle asked for (`rowCount`, `columnCount`
  and the coordinates after the last `!` of `address`), and `values` / `text` / `valueTypes` exact
  matrices of a string, number or boolean / a string / one of `Empty`, `String`, `Integer`, `Double`,
  `Boolean`, `Error`, `Unknown` — anything else is `response-shape`, never a partial table. Cell
  strings are passed on exactly; the only change is a cut at 2,048 characters, every cut cell listed
  once as zero-based `[row, column]` (at most 100, the rest counted).
- **Worksheets.** `{worksheets: [{id, name, position, visibility}], more-available, omitted}`; an
  entry whose id is not a braced GUID is omitted. `get-shared-item` returns the `get-drive-item`
  projection.
- **Output budget.** For every row, the projected body is held to the call's output budget too;
  larger is `E_CALL_OUTPUT_TOO_LARGE`.
- **Digest.** The new path renderers serialise as objects
  (`{"render":"excel-range/1","input":"range"}`, `{"render":"share-token/1","input":"sharing-url"}`),
  so no earlier row's canonical form or digest changes.

**Outlook folders, a folder's changes and one message** (#763; AWARE 0.175.0). Same provider rules
as B1. Per command:

| Command | Request | Accepted scopes (requested) | Bound |
|---|---|---|---|
| `outlook.mail.folder.list` | `/v1.0/me/mailFolders/{parent-id}/childFolders`, fixed `$select`, `$top`, `$skip` | `Mail.ReadBasic`, `Mail.Read`, `Mail.ReadWrite` (`Mail.Read`) | `$top` 1..100, default 50; `$skip` 0..100,000 |
| `outlook.mail.folder.list-messages` | `/v1.0/me/mailFolders/{folder-id}/messages/delta`, fixed headers `$select`; a cursor request sends only its one state token | `Mail.Read`, `Mail.ReadWrite` (`Mail.Read`) | `Prefer: odata.maxpagesize` 1..50, default 25; raw answer 8 MiB |
| `outlook.mail.folder.list-message-ids` | `/v1.0/me/mailFolders/{folder-id}/messages`, one `$filter` rendered from `received-after` (`receivedDateTime ge …`) and an optional `received-before` (`… and receivedDateTime le …`), fixed `$select=id,receivedDateTime,lastModifiedDateTime,isDraft` and `$orderby=receivedDateTime desc` | `Mail.ReadBasic`, `Mail.Read`, `Mail.ReadWrite` (`Mail.Read`) | `$top` 1..1000, default 500; `$skip` 0..100,000 (default 0, always sent) to page past one received time; raw answer 8 MiB; `received-before` earlier than `received-after` is refused |
| `outlook.mail.get-message` | `/v1.0/me/messages/{id}`, fixed `$select` (headers, folder, `changeKey`, `body`, `uniqueBody`) and `$expand=attachments($select=id,name,contentType,size,isInline)` | `Mail.Read`, `Mail.ReadWrite` (`Mail.Read`) | one message; raw answer 8 MiB |

- **Inputs.** `folder-id` and `id`: `pattern: "outlook-id/1"`, 1..512 bytes of base64url plus at
  most two `=`; a well-known folder name is refused. `parent-id`: `pattern: "outlook-folder-ref/1"`,
  an Outlook id or one of the well-known names (`msgfolderroot`, `inbox`, …), sent lower-case. `cursor`: `pattern: "outlook-delta-cursor/1"`.
  `received-after` / `received-before`: `format: "graph-utc-timestamp/1"`, each one term of the
  one `$filter`; their canonical entries carry `operator` (`ge`, `le`), which no earlier row's
  entry has, so no earlier digest changes.
- **Listing output.** `{messages: [{id, received-at, last-modified-at, draft}], more-available,
  next-skip?, limit-reached?, omitted}`, newest received first, every entry Graph sent kept or
  counted (no local cut). Dates are real UTC instants or withheld (`<key>-withheld`). The next page
  is the same call with `received-before` set to the page's oldest `received-at` (inclusive, so
  boundary ids repeat). `next-skip` (only while `more-available`) is Graph's own `$skip` from its
  next link when that moves past the `skip` sent, else the `skip` sent plus every entry Graph
  returned, omitted ones included; past 100,000 it is replaced by `limit-reached: true`, and an
  empty page with no later offset has neither.
  A page whose oldest `received-at` equals the `received-before` sent is paged within that one
  instant by `next-skip`.
- **Headers.** The message rows send `Prefer: IdType="ImmutableId"` (one `Prefer` value, with
  `odata.maxpagesize=N` folded in for the delta row), so an id survives a move between folders.
- **Delta output.** `{changes, unidentifiable, cursor, more-available}`. `changes` is in Graph's
  order and every entry of the page is returned, never cut: `{change: upsert, id, fields}` (the
  header projection, presence kept: absent is unknown, `null` stays `null`), `{change: removed, id,
  reason?}` (Graph's `@removed`), or `{change: unidentifiable, position}` (no exact id; counted in
  `unidentifiable`, and the cursor is still returned). A page must carry exactly one of
  `@odata.nextLink` (`more-available: true`) or `@odata.deltaLink` (`false`), else `response-shape`.
- **Cursor.** `odc1.` + unpadded base64url of the canonical JSON `{binding, folder, kind, op, token,
  v: 1}`, at most 16 KiB; `kind` is `skip` or `delta`, `op` the operation digest, `binding` the
  account binding id. The token is taken from a link only when it is `https://graph.microsoft.com`
  with no port, userinfo or fragment and exactly one correctly named token pair (at most 8 KiB),
  else `cursor-link-unsupported`. A cursor for another folder, operation or account is
  `E_CALL_INPUT_INVALID` `cursor-context`, before any request on the bound call and before any data
  request on the workflow path. The cursor is not authenticated; it binds context, not secrecy.
- **Account.** The delta row is `bindsAccount`: the workflow and invoke path verify the signed-in
  account (and so need `User.Read`) like the bound call, so a cursor is checked against it.
- **Failures.** Status 410, or 400/404 whose error `code` (body read up to 16 KiB) is
  `syncStateNotFound`, `syncStateInvalid` or `resyncRequired` (case-insensitive), is `reason:
  cursor-expired`; any other status is the status alone, and no error text is returned. Rows with
  a raw cap name the budget broken: `raw-too-large`, or `output-too-large` with `outputBytes`.
- **Message output.** Headers as above plus `parent-folder-id`, `change-key` (exact or
  `-withheld`), `text` and `unique-text` (HTML reduced to plain text, cut at 65,536 characters and
  named in `truncated`), `attachments` (at most 20: `id`, `kind`, `name`, `content-type`, `size`,
  `inline`; a payload is never returned and flagged `content-withheld`), `attachments-omitted` and
  `attachments-state` (`complete`, `partial` or `unavailable`).
- **Digest.** `readCap` and `bindsAccount` enter the canonical form only when set, and the delta
  row's input map names its cursor format, so every earlier row's digest is unchanged (pinned in
  a test captured before the change).

Both operations' capabilities carry `permissions: {identityScopes, anyOfScopes, requestScopes,
adminConsent}`: request `requestScopes`; the call needs every identity scope and at least one of
`anyOfScopes`; `adminConsent` says whether the provider documents the delegated permission as
needing tenant admin consent (a tenant's own policy may still require it). The workflow path checks
that the slot still holds the same generation immediately before the data request, as the bound
call does.

**Gmail search** (`google-workspace gmail.search`; AWARE 0.177.0, manifest 2.3.0). Same Google rules
as `list-files` (token endpoint pinned, identity verified, one slot, nothing followed), and every
route verifies the account — a direct call, `aware agent invoke` and a workflow node alike — because
the output's web link names it. Design and review record:
`docs/superpowers/specs/2026-11-10-gmail-search-PLAN.md`.

- **Scope.** Needs `https://www.googleapis.com/auth/gmail.readonly` and nothing else does: a Drive
  scope never searches mail, and `gmail.readonly` never lists Drive. The reconnect hint requests
  `openid`, `userinfo.email`, `gmail.readonly`. A slot holding it still sends mail.
- **Inputs, typed — never Gmail's query language.** `text` (`format: "gmail-search-words/1"`: 1..16
  words of letters, digits, `.`, `_`, `-`, `@`, each ≤ 64 characters, none `OR`/`AND`/`AROUND`/`NOT`
  in any case or starting with `-`), `from` (`format: "gmail-from/1"`: one address, rendered
  `from:<address>`), both `location: "gmail-q"`; `label` (`pattern: "gmail-label/1"`, 1..64 of
  `[A-Za-z0-9_-]`, never `SPAM` or `TRASH`, sent as `labelIds`); `page-size` → `maxResults` 1..50, default 25. At least one
  of `text`, `from`, `label`. `q` is the sender then the words, single-spaced, and is omitted when
  only a label is given. Anything outside a grammar is `E_CALL_INPUT_INVALID` with no request. The
  Graph grammars are separate and unchanged.
- **Two phases, one budget.** `GET https://gmail.googleapis.com/gmail/v1/users/me/messages` with
  `q`, `labelIds`, `maxResults` and the fixed `includeSpamTrash=false`; then, for each listed id,
  `GET …/messages/{id}?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date`.
  Ids are `gmail-id/1` (1..64 ASCII letters and digits); a malformed or repeated id is dropped and
  counted in `omitted` before any metadata request, and at most 50 are read. One deadline, one
  output budget, one access token and one verified `sub` cover every request; the slot is checked
  immediately before each one (`E_CREDENTIAL_CHANGED`, `reason: replaced`, and nothing more is
  sent). Each answer is capped at 64 KiB. A metadata 404 (deleted between the phases) is counted in
  `omitted`; a metadata answer for another id is `E_CALL_FAILED` (`reason: id-mismatch`); any
  other failure on either phase — a list 404 included — fails the whole call with its `phase`
  (`list`/`metadata`) and status, and nothing partial is returned. `nextPageToken` is never
  followed.
- **Digest.** The row uses its own canonical form (`"canonical": "v2"`): both routes, the metadata
  query, the fixed `includeSpamTrash`, every grammar, bound, cap and the projection are part of
  `operationSha256`. Every other row keeps its shipped digest.
- **Output** `{messages: [...], more-available, omitted}`. A message is `id` plus, when present and
  readable: `thread-id`, `subject`, `from {address, name}` (the first mailbox; `from-count` when
  there are several), `received-at` (`internalDate`, RFC 3339 UTC with milliseconds), `preview`
  (Gmail's snippet, entities decoded, ≤ 512 characters), `label-ids` (≤ 100) and `web-url`
  (`https://mail.google.com/mail/?authuser=<verified email>#all/<id>`, omitted when the email is not
  verified). Headers are parsed as RFC 5322 with RFC 2047 decoding; of duplicates the first counts;
  a value carrying a bare line break is refused. A field cut or unreadable is named in the
  message's `truncated`. `more-available` is a non-empty `nextPageToken` or a page AWARE cut; an
  absent `messages` is an empty result.
- **Rate limit** (AWARE 0.179.0, #838; every Gmail row). A 429 by its status alone, or a 403 whose
  error body (read up to 16 KiB) has an `error.errors[].reason` of `rateLimitExceeded` or
  `userRateLimitExceeded`, is `E_CALL_FAILED` `reason: "rate-limited"` with `status`, `phase` and
  `retry-after-secs` when `Retry-After` was sent (delta-seconds, or an HTTP-date counted from now;
  0..86,400). A 403 whose body is unreadable, oversized or names no such reason stays the bare
  status. Failure details are not part of the request shape, so `gmail.search`'s digest is
  unchanged.

**Gmail Knowledge-source reads** (`google-workspace` `gmail.labels.list`, `gmail.list-message-ids`,
`gmail.get-message`; AWARE 0.179.0, manifest 2.4.0, #838). The counterpart of the Outlook folder
reads (#763) for a Gmail label or search as a synced Knowledge source. Same Google rules as
`gmail.search`: `gmail.readonly` (reconnect hint `openid`, `userinfo.email`, `gmail.readonly`),
every route verifies the account (`bindsAccount`), one deadline and one token for every request of
a call, the slot checked immediately before each, nothing partial, no redirect followed, the rate
limit above. Each row has its own canonical form (`"canonical": "v2"`). Design and review record:
`docs/superpowers/specs/2026-11-15-838-gmail-knowledge-reads-PLAN.md`.

| Command | Request | Inputs | Raw cap |
|---|---|---|---|
| `gmail.labels.list` | `GET /gmail/v1/users/me/labels` | none | 8 MiB |
| `gmail.list-message-ids` | `GET /gmail/v1/users/me/messages` with `q`, `labelIds`, `maxResults`, `pageToken`, fixed `includeSpamTrash=false` | `label`, `text`, `from` (at least one; the `gmail.search` grammars), `received-after` (required), `received-before`, `page-size` 1..500 (default 500), `page-token` | 256 KiB |
| `gmail.get-message` | `GET /gmail/v1/users/me/messages/{id}?format=full`; a body section stored apart: `GET …/messages/{id}/attachments/{attachmentId}` (≤ 4 per message) | `id` (`pattern: "gmail-id/1"`) | 8 MiB (body read 4 MiB) |

- **Labels output** `{labels: [{id, name, type}], omitted, complete}`. `id` is `gmail-label/1`
  (else dropped and counted, as is a repeat); `name` ≤ 256 characters, cut or missing named in the
  label's `truncated`; `type` `system` or `user`, anything else named in `truncated`. Labels are
  kept in Gmail's order (≤ 10,000) while the whole serialized answer fits `maxOutputBytes`; the
  rest are counted in `omitted`, and `complete` is `omitted == 0`. A budget too small for the empty
  envelope is `output-too-large`.
- **Window.** `received-after`/`received-before`: `graph-utc-timestamp/1` instants at or after
  `1970-01-01T00:00:01Z` (`format: "gmail-after/1"`/`"gmail-before/1"`, `location: "gmail-q"`);
  before earlier than after is refused. Rendered `after:<floor(s) − 1>` and `before:<ceil(s) + 1>`
  in epoch seconds, after the `from:` term and the words: a superset of the window whatever Gmail's
  boundary meaning, which the caller post-filters on `gmail.get-message`'s `received-at`. A date
  window alone is not a selection (`E_CALL_INPUT_INVALID`, `input: text`).
- **Ids output** `{messages: [{id, thread-id}], next-page-token?, next-page-token-withheld?,
  more-available, omitted}`. Never cut: every entry Gmail sent is kept or counted (a malformed or
  repeated `gmail-id/1`). A missing or malformed thread id is named in the entry's `truncated`.
  `page-token` and `next-page-token` are `gmail-page-token/1` (1..1024 bytes of 0x21..0x7e, opaque,
  query-encoded); a returned token outside it is withheld with `more-available: true`. No dates.
- **Listing failures.** On a 400/404 (not a rate limit): with a `label`, one
  `GET /gmail/v1/users/me/labels/{label}` probe under the same deadline and slot check — a 404 is
  `reason: "label-not-found"`; otherwise a `page-token` sent is `"page-token-invalid"`; everything
  else `"request-invalid"`. Without a label, `"page-token-invalid"` when a token was sent, else
  `"request-invalid"`. A rate-limited probe is `rate-limited` with `phase: "label-probe"`; a probe
  timeout is `E_CALL_TIMEOUT`.
- **Message output.** `id`, `thread-id`, `label-ids` (always; ≤ 500) and `label-ids-complete`
  (false when Gmail's value was not an array, held an unreadable id or was longer), `received-at`
  (`internalDate`; missing or unreadable is named in `truncated`), `from` (+ `from-count`), `to[]`
  and `cc[]` (always; ≤ 100 each, rest in `recipients-omitted`), `subject`, `text`, `text-source`
  (`text/plain`, `text/html`, `mixed`), `text-state`, `attachments[{name, type, size}]` (≤ 50, rest
  in `attachments-omitted`), `attachments-state` (`complete`, `partial`), `truncated`. A 404 is
  `reason: "gone"`; an answer for another id `id-mismatch`.
- **MIME walk** (depth ≤ 16, ≤ 256 parts, body order). A part with a file name (any `filename`
  but the empty string), `Content-Disposition: attachment` or type `message/rfc822` is listed and its subtree never
  entered; any other non-text leaf is listed too. `text/plain`/`text/html` is a section;
  `multipart/alternative` takes its first child whose sections are all `text/plain`, else its first
  child with any; `multipart/related`/`signed` their first child; any other multipart joins its
  children. HTML is reduced with the Teams/Outlook `html_text` (a parse, nothing executed or
  fetched); data is base64url, padding indifferent; the `Content-Type` charset is decoded
  (UTF-8/ASCII or none as UTF-8, others through mail-parser). Text ≤ 65,536 characters; a cut is
  named in `truncated` whatever `text-state` reports.
  `text-state` is the first of `mime-cut`, `external-not-fetched` (a body read's 404, an answer
  over 4 MiB, an unusable `attachmentId` — `[A-Za-z0-9_-]{1,2048}` — or a fifth section),
  `undecodable`, `truncated`, `none`, `complete`. A body read's other failures fail the call
  (`phase: "body"`). Attachment content is never decoded, returned or fetched.

**Trimble Connect reads** (#788; AWARE 0.175.0). Six read-only operations of the `trimble-connect`
agent run through the same verbs, request schema, record and failure codes: `list-projects`,
`list-topics`, `get-topic`, `list-comments`, `list-todos`, and (after 0.181.0, floless.app#3742)
`list-folders`. They are **bound-call only**: a workflow
node or `aware agent invoke` of the same command keeps its own (unbound) path, unchanged.

- **Token endpoint.** The refresh token goes only to `https://id.trimble.com/oauth/token`, pinned
  exactly; a profile `token_url` elsewhere is `E_CREDENTIAL_EXPIRED` (`reason: token-endpoint`)
  before any refresh. The data read needs the `TrimbleConnect` scope (case-insensitive); the
  reconnect hint requests `openid TrimbleConnect offline_access`.
- **Identity.** `GET https://app.connect.trimble.com/tc/api/2.0/users/me`. `stable_id` is its `id`,
  exact; `presentation_label` is `email`, else `firstName lastName`, never part of the binding.
- **Tenantless principal.** Trimble Connect has no directory tenant in this contract:
  `principal.tenant_id` is always present and `null`, and the principal carries `namespace:
  "trimble-connect-user"` so a host never mistakes a Trimble user id for another provider's.
  `binding_id` is derived from (integration, slot, user `id`) with no tenant, as for Google.
- **Regions.** Every operation takes a required local input `region` (`pattern:
  "trimble-region/1"`), one of the capability's `regions`: `northAmerica`, `europe`,
  `unitedKingdom`, `asia`, `australia`. AWARE resolves it through the public
  `GET https://app.connect.trimble.com/tc/api/2.0/regions` (sent without the token): exactly one
  entry whose `location` is the region, its `tc-api` (Core) and `topic-api` (BCF Topics) URLs each
  with exactly the documented path and an origin on its own allowlist. Core hosts:
  `app`, `app21`, `app22`, `app31`, `app32` `.connect.trimble.com`; Topics hosts: `open11`,
  `open21`, `open22`, `open31`, `open32` `.connect.trimble.com` — the token goes nowhere else, and a
  Topics URL naming a Core host (or the reverse) is refused.
- **Project check.** Every operation but `list-projects` first reads
  `GET {core}/tc/api/2.0/projects/{project-id}` on the region's Core host; its `id` must equal the
  input (`project-mismatch`), so a failure says whether the project or the item was not found.
- **The slot, before every request that carries the token.** A call makes up to three requests, so
  the slot is checked to still hold the verified grant immediately before the project check and
  again before the item read, not only before the first; a disconnect or reconnect while `/regions`
  or the project check is pending is `E_CREDENTIAL_CHANGED` (`reason: replaced`), and nothing
  more is sent.
- **Requests.**

| Command | Request | Bound |
|---|---|---|
| `list-projects` | `{core}/tc/api/2.0/projects?top=…&skip=…` | `top` 1..100, default 100; `skip` 0..100,000 |
| `list-topics` | `{topics}/bcf/2.1/projects/{project-id}/topics?top=…[&skiptoken=…]` | `top` 1..500, default 100 |
| `get-topic` | `{topics}/bcf/2.1/projects/{project-id}/topics/{topic-id}` | one topic |
| `list-comments` | `{topics}/bcf/2.1/projects/{project-id}/topics/{topic-id}/comments?top=…[&skiptoken=…]` | `top` 1..500, default 100 |
| `list-todos` | `{core}/tc/api/2.0/todos?projectId=…`, optional `Range: items=<start>-<end>` | `range` at most 1000 items |
| `list-folders` | `{core}/tc/api/2.0/folders/{folder}/items`, optional `Range: items=<start>-<end>` | `range` at most 1000 items |

- **Folder check (`list-folders`).** Trimble addresses a folder by a global id, never under its
  project, so `{folder}` is never taken on trust. `folder-id` omitted: the project check's own
  `rootId` (none usable is `root-folder-missing`, phase `project`). `folder-id` the project's
  `rootId`: listed as the root. Any other `folder-id`: first `GET {core}/tc/api/2.0/folders/{folder-id}`
  (phase `folder`, 256 KiB, the slot rechecked before it), whose `id` must be the input
  (`folder-mismatch`) and whose `projectId` must be `project-id` (`folder-project-mismatch`;
  absent or `null` is `folder-project-unknown`) before the items are asked for. Nothing that
  writes, moves, renames, deletes, uploads or downloads is a bound operation.

  Ids (`project-id`, `topic-id`, `folder-id`) are `pattern: "trimble-id/1"` (1..128 of `[A-Za-z0-9_-]`);
  `skiptoken` is `pattern: "trimble-skiptoken/1"` (1..2048 printable ASCII); `range` is
  `pattern: "items-range/1"` (`items=<start>-<end>`, zero-based, inclusive, start ≤ end). Raw answers are capped at 8 MiB
  (`/regions` 64 KiB, the project check 256 KiB). Redirects are never followed.
- **Output.** Every body carries `region`. Text is cut, never dropped, and named in the entry's
  `truncated`; a field Trimble sent as `null` stays `null`, one it did not send is absent, and
  `omitted` counts entries dropped for a missing or malformed id. AWARE never invents a field —
  revision evidence (`modified_date`, `modifiedOn`) is returned only when Trimble sends it.
  - `list-projects`: `{projects: [{id, name, location}], more-available, next-skip, omitted,
    regions}` — `more-available` when Trimble answered 206 or the page filled `top`; `next-skip` is
    `skip` plus the entries returned (`null` when not more), replaced by `limit-reached: true` past
    100,000.
  - `list-topics` / `list-comments`: `{items, next-skiptoken, more-available, omitted}`;
    `next-skiptoken` is the `skiptoken` of Trimble's `next` header (`null` without one; a `next`
    without a skiptoken is `next-link-unsupported`). A topic is `{guid, title, topic_type,
    topic_status, priority, assigned_to, due_date, labels, creation_date, modified_date, …}`; a
    comment is `{guid, comment, author, date, modified_date, modified_author, viewpoint_guid,
    reply_to_comment_guid}`, each field present only when sent.
  - `get-topic`: `{topic}` — the listed fields plus `description`; its `guid` must be the one asked
    (`topic-mismatch`).
  - `list-todos`: `{status, partial, range, items, omitted}` — `status` is the HTTP status (200,
    204, 206 or 416, each returned as data), `partial` is `status == 206`, `range` is the parsed
    `Content-Range` `{unit, start, end, total}` (`*` as `null`) or `null`, with
    `content-range-unparsed: true` when Trimble sent one AWARE could not read. A ToDo is `{id,
    label, title, description, status, priority, dueDate, percentComplete, assignees: [{id, type,
    name}], createdOn, modifiedOn}`, each field present only when sent.
  - `list-folders`: `{folder-id, root-folder, status, partial, range, items, omitted}` — the
    folder listed and whether it is the project's root, then the `list-todos` paging shape (200,
    204, 206 and 416 as data). An item is `{id, name, type, parentId, versionId, size, revision,
    status, hasChildren, createdOn, modifiedOn}` (`type` is `FOLDER` or `FILE`, any other value named in `withheld`;
    `size` in bytes), each field present only when sent; who created or changed it, its hash,
    thumbnail and permission are not returned. An item whose `parentId` names another folder is
    dropped and counted in `omitted`. One level deep: list a sub-folder by its `id`.
- **Failures** carry `details.phase`: `region` (region discovery: `region-unknown`,
  `region-ambiguous`, `region-shape`, `E_CALL_ORIGIN_NOT_ALLOWED`), `project` (the project check:
  an HTTP `status`, `project-mismatch`, `root-folder-missing`), `folder` (the `list-folders` folder
  check: an HTTP `status`, `response-shape`, `folder-mismatch`, `folder-project-mismatch`,
  `folder-project-unknown`) or `item` (the data read: `status`, `response-shape`,
  `topic-mismatch`, `next-link-unsupported`). Every phase may also report `redirect-refused` (with
  `status`), `transport`, `E_CALL_TIMEOUT`, or `E_CALL_OUTPUT_TOO_LARGE` with `reason:
  raw-too-large` and `limitBytes` (a raw answer over its cap) or `output-too-large` with
  `outputBytes` and `limitBytes` (the projection over `maxOutputBytes`).
- **Capability.** Each Trimble capability adds `regions`, and its `operationSha256` is over the
  second canonical form (`"canonical": "v2"`) including the region lookup, both host lists, the
  project check, the accepted statuses and `redirects: "refused"`. Download is not part of this
  slice (#789).

### `aware app run <app>`

The heaviest command. It first verifies the installed source against the engineer-approved `<app>.lock`: the lock must be present, parseable, and carry the SHA-256 of the exact raw source bytes. Compilation and runtime each parse and hash one source snapshot, so the compiled plan, approved bytes, and executed app cannot drift between reads. An unsafe `app:` id is rejected before it can become a lock path. A missing (`E_APP_LOCK_MISSING`), unreadable/malformed (`E_APP_LOCK_INVALID`), or mismatched (`E_APP_LOCK_STALE`) lock exits 3 before trace creation or node dispatch and tells the operator to run `aware app compile` again. Before real dispatch, every reachable agent is resolved — once, at preflight — to the immutable agent-store package holding the exact bytes the lock approved (`agent-digests`, else an official `agent-bundle-pins` digest), or, for a legacy lock with no digest, to a snapshot of the current copy if it still matches the pinned version (labelled `approval: version-only`); every later read on the run path uses that resolution, never `agents/` (#626; see [App Spec § Agent pins](./app-spec.md)). Approved bytes that exist nowhere refuse with `E_APP_LOCK_AGENT_PIN_MISMATCH`, a stored copy that does not verify with `E_APP_LOCK_AGENT_BUNDLE_PIN_MISMATCH`, inconsistent digest fields — or an inconsistent or tampered successor approval record — with `E_APP_LOCK_INVALID`. A lock carried forward from an earlier approval (`approval:` block, `successor-v1:` source hash) runs its top-level pins, prints its label, and records `run_config.approval`; a missing approval archive makes the record incomplete and is never a refusal (#628, [App Spec § Successor approvals](./app-spec.md#successor-approvals-628)). `aware app check <app> --json` answers the same question read-only. Simulation remains independent of ambient agent versions because it contacts no binary. Source approval applies independently to the top-level app and every app-backed agent it invokes, including `--dry-run` and `--simulate`.

Agent runtime compatibility is checked at both compile and run. An installed manifest with `status: requires-runtime` is dispatchable only when the running CLI is at least its strict-SemVer `minimum-cli-version`; otherwise validation refuses it before trace creation with `E_APP_AGENT_UNAVAILABLE` and names both versions. The same contract gates local and registry install, so an incompatible agent is never promoted into `~/.aware/agents/` by a current CLI.

Verified bundles additionally carry `agent-bundle-pins`; since #626 every pinned agent also carries `agent-digests`, so changed bytes run only after recompilation — until then the approved bytes run from the agent store. `app run --require-verified-agents` resolves the reachable set before any network or trace creation, snapshots every dispatchable executable bundle once, and refuses with `E_APP_AGENT_BUNDLE_UNVERIFIED` unless its official registry receipt still matches its tree. Frozen subtrees, inline-only graphs, and `--simulate` dispatch nothing and require no registry fetch; dry-run remains gated because read nodes still execute. For the single app-backed hop v0 permits, the approved backing app is traversed and its dispatchable leaf agents are assessed—the synthesized wrapper is routing metadata, not executable provenance. A second app-backed hop is refused. The snapshot is recorded as `verified-at-start` in run-start provenance.

After that gate, it loads the app file, resolves agent dependencies via the lockfile, starts any stateful agents, wires connections, and either:
- Returns immediately (one-shot app with only stateless nodes)
- Blocks until stopped (long-running app with stateful nodes)

Output streams to stdout per run; full trace written to `~/.aware/logs/<app>/<instance>/<run>.jsonl`.

```
$ aware app run welded-to-tc --instance fab-east \
    --input tc-project-id="...." \
    --input tc-folder-id="...."

✓ Loaded welded-to-tc@0.3.1 (instance: fab-east)
✓ Resolved: tekla@2025.0.1 + trimble-connect@2.4.0
✓ Permissions confirmed (cached from previous run)
✓ Started stateful node: tekla-watch
  ... waiting for Tekla events ...

[14:03:42] tekla-watch    event   A-104 (welded)
[14:03:43] filter-welded  pass    A-104
[14:03:43] tc-upload      info    POST /folders/..../files
[14:03:44] tc-upload      ok      A-104 uploaded (file_id=f_8u2k1)

^C   # user pressed Ctrl-C
✓ Stopping...
✓ Stopped: tekla-watch
✓ Final state saved to ~/.aware/apps/welded-to-tc/instances/fab-east/state/
```

### `aware app rename-node <app-or-path> <node-path> <new-id> [--dry-run] [--reformat] [--accept-unverified]` (#701)

The deterministic repair for `E_APP_AMBIGUOUS_NODE_ID`. It rewrites the app **source** only - the node's `id:` and every reference to it - and never reads, writes or refreshes a `<app>.lock`, so an approved lock is left as it is. Nothing is recompiled: the changed source no longer matches the old lock's `source-hash`, so run `aware app compile` for a fresh lock, which a person approves again. `<app-or-path>` is an installed app id or a path to the source (file or directory).

`<node-path>` addresses a node structurally: ancestor ids and the node's own id joined by `/` (`outer/think` is `think` inside `outer`; `outer.think` is one top-level node whose id contains a dot). A segment carries `[n]` (0-based position among siblings) when siblings share an id; `%`, `/`, `[` and `]` in an id are percent-escaped. The validator prints the exact path of every colliding node.

The new id must start with a letter, use letters, digits, `-` and `_` only (no dots), not be a reserved template word (`item`, `inputs`, `true`, ...), and not collide with a sibling or produce a scoped id another node already has; otherwise the command refuses with `E_APP_RENAME_NODE_ID_CONFLICT` and a `suggested-id` that is unique across the whole app.

References rewritten: connection `from`/`to` (top-level nodes), `{{ <id>.… }}` and `{% … %}` heads in every node's string values (config, inputs, `for-each`, `compare`, `assert`, `sweep`, `safety`, ...) and in `engineering`, including the underscore alias spelling, resolved with the compiler's lexical scoping so a same-named node in another scope keeps its own references; `upstream["<id>"]` literals. Left alone: `frozen:` values, inline `code:`/`description:`, plain text outside braces, and template comments/raw blocks. Anything it cannot prove means this node (another node with the same name elsewhere, a quoted string equal to the old id, a connection input-slot name, a change in the scheduling edge set) is listed under `unverified`; the command then changes nothing until re-run with `--accept-unverified` (an ask with a default, not a refusal). `--dry-run` always lists the exact edits and writes nothing.

The edit is byte-preserving (comments and layout survive) and is used only after re-parsing it yields exactly the planned result; for layouts it cannot follow (flow style) it asks for `--reformat`, which rewrites the file from the parsed result (comments and layout are lost). With `--json` it prints one envelope: `data` has `node-path`, `old-id`, `new-id`, `edit-mode` (`text` or `reformat`), `edits` (`kind`, `line`, `before`, `after`), `unverified`, `lock` (`present`, `touched: false`), `next` and `note`; failures are `ok: false` with the code above, `E_APP_RENAME_NODE_NOT_FOUND`, `E_APP_RENAME_NODE_SAME_ID`, `E_APP_RENAME_NODE_NEEDS_REVIEW` or `E_APP_RENAME_NODE_NEEDS_REFORMAT`, and exit 3.

`aware app validate --json` and `aware app compile --json` always print one envelope on stdout. A validation failure is `error.code = E_APP_VALIDATION` (compile: the first issue's code) with every error issue under `error.details.issues[]` (`severity`, `code`, `message`, optional `details`). The `details` of `E_APP_AMBIGUOUS_NODE_ID` carry `scoped-id`, `nodes[]` (`path`, `id`, `location`, `parent`), `repairs[]` (`node-path`, `new-id`, `default`, `command`) and `suggested-id`.

### `aware app migrate plan|prepare|discard|hold|unhold|promote|revert|policy` (#628)

Carries an approved app forward to newer agent versions **without pretending a person re-approved it**. Only `promote` and `revert` replace the approved `<app>.lock`, and only with a person's recorded approval or under a person-approved policy (see [App Spec § Successor approvals](./app-spec.md#successor-approvals-628)); `aware app run` reads only that file and never a candidate (see [App Spec § Migration candidates](./app-spec.md#migration-candidates-628)).

| Verb | Writes |
|---|---|
| `migrate plan [--app <id-or-path>]... \| --all [--to <target>]...` | nothing |
| `migrate prepare <app> [--to <target>]...` | `<source-dir>/.aware-migration/<app>.candidate.lock` and `<app>.evidence.json` (atomic) |
| `migrate discard <app>` | removes both |
| `migrate hold <app> --actor <who> [--reason <text>]` | `<source-dir>/.aware-approvals/HOLD.<app>` |
| `migrate unhold <app> --actor <who>` | removes `HOLD.<app>` |
| `migrate promote <app> --candidate sha256:… (--person <who> --approval <record.json> --front-door <name> \| --policy <id> [--front-door <name>])` | archives under `.aware-approvals/`, then replaces `<app>.lock` (one transaction) |
| `migrate revert <app> --candidate sha256:… (--person <who> --approval <record.json> --front-door <name> \| --automatic --reason run-failed:<run-id> [--front-door <name>])` | the same, as a `reverted` successor |
| `migrate policy record --approval <record.json> --front-door <name>` | `AWARE_HOME/migration-policies/<id>.yaml` (immutable) |
| `migrate policy list` | nothing |
| `migrate policy revoke <id> --actor <who> [--front-door <name>] [--reason <text>]` | `<id>.revoked.yaml` |

`<target>` is `<agent>@sha256:<64 hex>` (exact stored bytes) or `<agent>@<version>` (must name exactly one verified stored byte set: `E_MIGRATE_TARGET_AMBIGUOUS` when several, `E_MIGRATE_TARGET_NOT_STORED` when none). Without `--to`, every agent the app dispatches whose installed copy is not the approved bytes is targeted at the installed copy; every other agent keeps the base lock's own bytes. Candidates are compiled from **verified store packages only** — never the working copy, never a new snapshot. `plan` with no `--app` covers every installed app.

A **candidate** is compiled exactly as `aware app compile` would compile the unchanged approved source (same validators, same compiler) against the target pins. It is never an approval. Its header — recorded in the evidence file — names `base-lock-digest` (sha256 of the approved lock's exact bytes), `base-source-hash`, `targets` (`{agent: {from: {version, digest}, to: {version, digest}}}`), `candidate-digest` (sha256 of the candidate file's bytes) and `plan-digest` (sha256 of the candidate's canonical form — keys sorted at every depth — minus `compiled-at`, `compiler-version`, `front-door` and `approval`, reading a `successor-v1:<hex>` source hash as `sha256:<hex>`). A promoted base lock is planned from its top-level pins; an approval chain that is inconsistent or that its archives contradict (the same verdict `app run` and `app check` reach) is reported `blocked` with reason `approval-invalid`, and an incomplete record (missing archives) is planned as usual with the warning `approval-record-incomplete` (see [App Spec § Successor approvals](./app-spec.md#successor-approvals-628)).

`plan --json` data is `{ "apps": [row…] }`; each row:

```json
{ "app": "tekla-bom", "source": "…/tekla-bom.flo", "lock": "…/tekla-bom.lock",
  "state": "needs-person",            // up-to-date | auto-under-policy | needs-person | blocked | held
  "targets": [ { "agent": "tekla", "from": { "version": "0.1.5", "digest": "sha256:…" },
                 "to": { "version": "0.1.6", "digest": "sha256:…" },
                 "bump": "patch",      // patch|minor|major|prerelease|same-version|downgrade|non-semver
                 "publisher": "official-registry" } ],   // |registry|local|unknown (install receipt)
  "effect": "not-declared-read-only", // | declared-read-only; null when nothing moves
  "effect-detail": { "reasons": ["…"], "old": [node effects], "new": [node effects] },
  "contract": { "unchanged": true, "diff-digest": "sha256:…", "probe-changed": true,
                "diffs": [ aware.contract-diff/v1 … ] },
  "comparison": { "status": "identical-instructions", "method": "static-inspection", "runs": 0,
                  "reason": { "code": "…", "text": "…" }, "per-agent": [ … ] },
  "reasons": [ { "code": "mode-overridable", "text": "plain sentence" },
               { "code": "no-policy", "text": "No carry-forward policy covers this update yet, so a person must approve it (approving can also record a policy for updates like it)." } ],
  "candidate": { "present": true, "candidate-digest": "sha256:…", "fresh": true },
  "running-instances": [ { "instance": "default", "pid": 4242, "run-id": "…", "started-at": "…" } ],
  "hold": null,                       // { "format", "app", "held-by", "held-at", "reason" } when held
  "backing-app-moved": false, "callers": [],
  "warnings": [],                     // e.g. a stored copy that does not verify (skipped)
  "advisory": null,                   // reserved; never changes "state"
  "no-click-available": false,        // declared read-only + unchanged contract + accepted comparison + no backing app + not blocked
  "policy": null }                    // the covering policy id when state is auto-under-policy
```

- **Comparison.** `identical-instructions` (method `static-inspection`, `runs: 0`) means every moved agent's executable contract is unchanged: both versions hand the executor byte-identical instructions. It is checked by inspection, nothing is run, and it is **not** `pass` — but by the owner's ruling of 2026-10-05 (pawellisowski/floless.app#1985) it counts as the fixed-state comparison: it is accepted for the no-click path, alongside an executed `pass`. Its wording never changes. A changed contract is `not-comparable` with a reason per transport — `no-fixed-state` (a CLI/host agent on live state: AWARE has no snapshot to replay, and two live reads are never compared), `no-recorded-exchange` (REST/builtin), `nested-generated-tool` (an app-backed agent). `pass`/`fail` are reserved for an executed method.
- **States.** `no-click-available` is true when the workflow is declared read-only, every moved contract is unchanged, the comparison is accepted (`identical-instructions` or an executed `pass`), no backing app moves and nothing blocks it. The state is then `auto-under-policy` (with `policy` naming it) when an active policy covers the app, every moved agent, a `patch` move and an `official-registry` install receipt — and `needs-person` with reason `no-policy` otherwise. A comparison that is not accepted adds `no-fixed-state-method`. A caller of a moving backing app is never `auto-under-policy`.
- **Effect** is always *declared*: a workflow is `declared-read-only` only when every dispatchable node is read under the agent's own non-overridable `mode:` under BOTH the old and the new pins (or is read-only glue). A `mode-overridable` command (Tekla `exec`) is never a declaration, even with `mode: read` on the node — reason `mode-overridable`.
- **Blocked.** `no-approval`, `approval-invalid`, `source-changed` (compile again), `needs-source-edit` (a node would write without `safety:`, or `requires:` does not admit the target), `agent-unavailable`, or a resolver refusal (`migrate-pin-not-stored`, `migrate-base-version-only`, …).
- **Backing apps.** An `exposes-as-agent` app with a pending move, or an app whose candidate would move an app-backed agent, is `needs-person` with reason `backing-app-moved`; `callers` lists the installed apps that run it, and `plan` marks each caller in the same listing `needs-person` with the same reason. `prepare` on such an app refuses with `E_MIGRATE_BACKING_APP` (`details.callers`) and writes nothing. The person path is `aware app compile` of the backing app and its callers.
- **Candidate freshness.** `fresh` is true when the stored candidate's bytes match the `candidate-digest` its evidence records, and that evidence names the CURRENT lock's `base-lock-digest` and the same `plan-digest` a candidate compiled now would have.

`prepare --json` data: `{ app, state, prepared, candidate, evidence, candidate-digest, plan-digest, evidence-digest, lock-digest, lock-unchanged, row }`. `prepared: false` (with the row's reasons) when nothing moves or the candidate is blocked. A held app's candidate may still be prepared: a hold blocks carrying the app forward, not inspecting what that would mean.

A hold is per app (`HOLD.<app>`, whose record names the app), because several apps may share a source directory. A hold file that cannot be attributed to one app — a plain `HOLD`, or a record that does not parse or names another app — holds **every** app in that directory, and `unhold` refuses with `E_MIGRATE_HOLD_UNREADABLE` (removing nothing) until a person removes it deliberately.

Expected outcomes are `ok: true` data. `ok: false` only when the command cannot run: `E_MIGRATE_APP_NOT_FOUND`, `E_MIGRATE_BAD_TARGET`, `E_MIGRATE_TARGET_UNUSED` / `_AMBIGUOUS` / `_NOT_STORED` (prepare with an explicit `--to`), `E_MIGRATE_BACKING_APP`, `E_MIGRATE_NO_ACTOR`, `E_MIGRATE_HOLD_UNREADABLE`, `E_MIGRATE_FAILED`.

#### `migrate promote` / `migrate revert`

Promotion carries an app's approval forward to its **prepared** candidate (`migrate prepare`). Exactly one approver:

- **A person** — `--person <who> --approval <record.json> --front-door <name>`, all three required. The record is the front door's JSON `{format: 1, kind: "person", actor, front-door, approval-ref, candidate-digest, base-lock-digest, plan-digest, statement-sha256, at}`; its actor and front door must equal the flags and it must name this candidate, the lock it starts from and its plan, or `E_MIGRATE_APPROVAL_MISMATCH`. It is archived and recorded as a claim (`attested: false`): AWARE cannot prove a person clicked, and the trust boundary for "the AI never approves" is the front door (owner decision, pawellisowski/floless.app#1985). With no `--front-door` the refusal is `E_MIGRATE_NO_FRONT_DOOR`, and when an AI-session marker is set (`CLAUDECODE`, `CODEX_SANDBOX`, `AWARE_AI_SESSION`) it says so by name — an accident guard, not a security boundary.
- **A policy** — `--policy <id>`. The policy must exist, verify (its id names its own body) and not be revoked; it must cover the plan row (above); and every new package must verify against a **freshly fetched** official registry index (`official-unverified` when it cannot — offline or an `AWARE_REGISTRY` override). Otherwise `E_MIGRATE_NOT_ELIGIBLE` with `details.reasons`. A revocation cannot land mid-promotion.
- **`revert --automatic --reason run-failed:<run-id>`** — only after a failed run the CLI can find — a trace under `logs/<app>/` of this app, run under the approval being reverted, ending `run-end` with a status other than `ok`/`interrupted` or recording a node error — only when the current approval was carried forward by a policy, and only back to a PLAN a person approved (the original's, or a person-carried successor's). It is recorded under that same policy; the reason and the failed run found go in the archived evidence (`row.revert`).

Under the app's promotion lock (which `aware app compile` takes too), promotion re-reads the candidate and its evidence (`E_MIGRATE_NO_CANDIDATE`, `E_MIGRATE_CANDIDATE_TAMPERED`), requires the candidate's digest to be `--candidate` and the lock on disk to be the one it started from (`E_MIGRATE_CANDIDATE_STALE`), **recompiles it from the current source and lock** and requires the same plan (`E_MIGRATE_CANDIDATE_STALE`), and refuses a held app (`E_MIGRATE_HELD`), a backing app (`E_MIGRATE_BACKING_APP`), a blocked or no-move candidate (`E_MIGRATE_BLOCKED`, `E_MIGRATE_NOTHING_TO_PROMOTE`) and a current record with a missing or changed archive (`E_MIGRATE_ARCHIVE_INVALID`). A revert must move to pins approved before (`E_MIGRATE_REVERT_UNAPPROVED`). A refusal changes nothing.

Then, as one transaction under `.aware-approvals/.txn/<app>.<id>/`: the lock it replaces, the candidate bytes (the resulting plan), the evidence and the person record are staged and fsynced, moved into `.aware-approvals/` content-addressed and synced, the new lock is checked by the same reader `app run` uses, and `<app>.lock` is replaced in one atomic rename. A run reads the lock once, so it runs the old plan or the whole new one; runs already in progress keep theirs (`running-instances`). A crash is finished (the lock had moved) or rolled back (it had not) by the next migrate verb. The consumed candidate is removed.

`promote --json` / `revert --json` data: `{ app, lock, kind, seq, by-kind, replaced-lock-digest, lock-digest, plan-digest, resulting-lock-digest, evidence-digest, from, to, policy?, running-instances, recovered?, warnings, label }`.

#### `migrate policy record|list|revoke`

A policy is a person's standing approval of one narrow kind of update. `policy record` takes the front door's record `{format: 1, kind: "policy", actor, front-door, approval-ref, statement-sha256, at, rule: "read-only-patch", scope: {apps: [ids | "*"], agents: [ids | "*"], publishers: ["official-registry"], bump: "patch"}}` (rule, publishers and bump are closed sets) and writes `migration-policies/<id>.yaml`, where `<id>` is `pol-` and the first 16 hex of the sha256 of the policy body — so an edited policy no longer matches its name and is `invalid`, never obeyed. Recording the same approval again is a no-op (`created: false`). `--front-door` is required, as for a person promotion. `policy list` shows every policy as `active`, `revoked` or `invalid` (with its problem). `policy revoke` writes `<id>.revoked.yaml` (idempotent; an unreadable revocation still revokes) and nothing is deleted. Codes: `E_MIGRATE_POLICY_NOT_FOUND`, `E_MIGRATE_POLICY_INVALID`, `E_MIGRATE_POLICY_CONFLICT`, `E_MIGRATE_POLICY_REVOKED`, `E_MIGRATE_APPROVAL_MISMATCH`, `E_MIGRATE_APPROVAL_UNREADABLE`, `E_MIGRATE_NO_FRONT_DOOR`, `E_MIGRATE_NO_APPROVER`, `E_MIGRATE_APPROVER_CONFLICT`, `E_MIGRATE_BAD_CANDIDATE`.

### `aware connect <integration>`

Provision OAuth credentials. PKCE flow (no client secret needed on-device).

```
$ aware connect trimble-connect

Opening Trimble OAuth in your default browser...
✓ Waiting for callback on http://localhost:7421/callback
   (signed in as: pawel@bimstudio.io)
✓ Received auth code
✓ Exchanged for tokens
✓ Encrypted to ~/.aware/credentials/trimble-connect.json
✓ Done.

The trimble-connect agent can now make authenticated calls.
```

Subsequent commands transparently use the credential. Refresh happens automatically inside `aware app run`.

**Every slot names itself (#665).** The success line names the exact slot and the home whose
file fallback may hold it — `✓ stored OAuth token in slot google-workspace.uat618 (OS keychain,
or <home>/credentials if it does not fit)`. `--json` adds `alias` and `slot` to the `connect`, `connect --refresh` and
device-code `result` objects, and `disconnect` names the slot it removed.

**Credentials belong to their `AWARE_HOME` (#782, #642).** This holds for OAuth tokens, `aware
credential` secrets and BYO client secrets, in the OS keychain and in the file fallback alike:

- The **default home** (`.aware` in the OS user's own home, by the native user record, not `$HOME`;
  an `AWARE_HOME` that resolves to it counts) uses keychain service `aware-aeco`, the name every
  entry written before this rule carries. Its sign-ins carry on without any migration.
- **Any other home** uses service `aware-aeco.home-<16 hex of the SHA-256 of its canonical path>`,
  with the same account name. On Windows that is the target
  `<account>.aware-aeco.home-<hash>`. A home that does not exist yet already has its namespace; a
  home whose path cannot be resolved fails rather than falling back to `aware-aeco`.
- A non-default home **never reads, overwrites or deletes** the `aware-aeco` entries, and does not
  adopt them: a new home reports `missing`, and one that relied on an unscoped entry connects again
  (`connect --list` says so on stderr, without looking in the keychain). The entry itself stays
  where it is. Moving a non-default home, or retargeting a symlink to one, changes its namespace in
  the same way; a symlink to a home is that home.
- `disconnect` and `credential delete` remove this home's keychain entry and file and nothing else;
  `disconnect` also leaves a BYO client secret in place. With `AWARE_DISABLE_KEYRING=1` the
  credentials file is the only store and this namespace never comes into it.

`aware connect --list` without `--as` lists each integration's default slot first, then every
aliased slot this home knows, sorted by alias; each `--json` row carries its `alias` (`null` for
the default). The keychain cannot be enumerated, so "knows" means: a slot connected from this
home (an empty marker file `<home>/credentials/slots/<integration>/<hex(alias)>`, one per
slot so concurrent connects never lose one, removed again by `disconnect --as`), a file-fallback credential `credentials/<integration>.<alias>.json`, or a
BYO profile `oauth/<integration>.<alias>.yaml`. A slot connected only from another home is
neither listed nor readable here; `--list --as <alias>` reads exactly that alias of every
integration in this home. A known slot that holds nothing is listed as `missing`, with the
`aware connect <integration> --as=<alias>` command that fills it. An unreadable
directory is a stderr warning, never a failed listing.

Machine-readable connect surfaces expose capability metadata without exposing
token material. A successful `aware --json connect ...` result, each entry from
`aware --json connect --list [--as <alias>]`, and each credential entry in
`aware doctor --json` includes:

- `scopes`: the granted OAuth scope identifiers, sorted and deduplicated. When a
  successful OAuth token response omits `scope`, the scopes sent in that grant
  request are recorded. User-imported opaque tokens report only scope metadata
  supplied by the imported credential object; AWARE never infers a grant from a
  bearer token.
- `generation`: an opaque random identifier for the stored material grant. A
  fresh connection or import mints a new generation. Refresh preserves it when
  the normalized grant is unchanged and replaces it when the provider reports a
  materially different scope set. Disconnect removes it with the credential.

Credentials stored by older CLI versions remain valid. Their first materializing
read (including `connect --list`, but excluding `doctor`) lazily persists a
generation; repeated reads therefore return the same value. Materialization and
credential rotation are serialized per account across processes, and metadata is
written back to the same backend that supplied the credential. If the metadata
lock or write cannot be completed, the readable credential remains usable and
reports `generation: null` until a later materializing read can persist one;
AWARE never reports an ephemeral generation as stable. Missing or unreadable
credentials likewise report `generation: null` and an empty `scopes` array. The
generation is not derived from access or refresh token bytes and is not an
authenticator.

OS-keyring accounts use a stable per-user lock namespace, keyed by the account
name and resolved from the native current-user identity/location rather than
`HOME`, `XDG_DATA_HOME`, `LOCALAPPDATA`, or `AWARE_HOME`. The keyring itself is
per user, so two homes briefly serialize on the same account name even though
their entries are separate, and an older binary on the default home still
contends on the same lock. Credentials-file locks remain inside their
owning `AWARE_HOME`. An operation that may touch both acquires the keyring lock
first and the file lock second; account-derived lock filenames are SHA-256 hashes
rather than user-controlled path segments.

Credential reads, metadata migration, and refresh CAS bind their lock, snapshot,
and write destination to the exact requested account slot. Embedded `integration`
metadata is descriptive and never selects another account. Both base-plus-alias
lookups and direct alias-qualified handles therefore resolve and materialize the
same slot without allowing copied metadata to mutate its original account.

Refresh does not hold the credential lock during provider network I/O. It keeps
the complete raw backend snapshot it started from (distinct from the normalized
view returned to callers), then acquires the account lock,
re-reads the authoritative backend, and compare-and-stores the refresh response
only when that snapshot is unchanged, using the normal credential backend
selection and fallback policy. A concurrent connect, import, or rotation wins;
the stale refresh returns a conflict asking the caller to retry and never
overwrites the newer credential.

`connect` covers the integrations AWARE ships an OAuth client for, and validates its
`INTEGRATION` argument against that list. For a handle AWARE runs no OAuth flow for, use
`aware credential` below.

### `aware credential put|delete|status <handle>`

Provision, rotate and revoke an **opaque** credential — a generic REST bearer or API key
AWARE stores but does not mint. The REST transport already resolves any handle an agent
declares in `auth: { scheme: bearer, secret: <handle> }`; this is the supported way to put
one there, so callers that generate their own short-lived tokens never write
`~/.aware/credentials/` by hand.

The secret is read from stdin (default), `--from-file`, or `--from-env`
(`AWARE_TOKEN_<HANDLE>`) — **never from argv**, where it would land in shell history and in
every process listing on the machine.

```
$ printf %s "$TOKEN" | aware credential put floless-workspace --as session
✓ stored credential floless-workspace.session (OS keychain or this home's credentials file)

$ aware --json credential status floless-workspace --as session
{"status":"present","handle":"floless-workspace.session","generation":"5c9f0d3e-…"}

$ printf %s "$NEW_TOKEN" | aware --json credential put floless-workspace --as session
{"status":"rotated","handle":"floless-workspace.session"}

$ aware --json credential delete floless-workspace --as session
{"status":"revoked","handle":"floless-workspace.session"}
```

Contract:

- **`handle`** is the string an agent manifest names in `auth.secret`. With `--as <alias>`
  the stored handle is `<handle>.<alias>`, which is what the manifest must then carry — the
  command echoes it back as `handle` so a caller never has to derive it.
- **`put` replaces atomically.** The next REST invocation uses the new value; a concurrent
  one sees either the whole old credential or the whole new one, never a torn read.
- **`delete` is idempotent and fails closed.** An absent handle is success (`absent`); a
  removal that could not be completed is an error, never a success that leaves the
  credential readable.
- **`status` never prints the secret** and always exits 0 — it reports `present`, `missing`
  or `unusable` in its field, so a script branches on
  `aware --json credential status <handle> | jq -r .status`, not on the exit code.
  `present` answers the question the caller is actually asking — *would the REST transport
  authenticate with this?* — so it is decided by the transport's own resolver, not by a
  second reader with its own idea of what counts. `unusable` means something **is** stored
  and no usable secret came out of it: corrupt JSON, an unreachable keychain, or a blank
  value. A blank credential is never `present`; the runtime treats it as absent too, rather
  than sending a bare `Authorization: Bearer` and reporting a successful run.
- **`status` reports the slot's `generation`** — the same opaque identity `connect --list`
  reports — or `null` when nothing usable is stored or the stored shape cannot carry one (a bare
  string). A credential stored before generations existed gets one written on its first
  `status` read, so every `put` credential reports one; a caller treats `null` as "cannot
  confirm this account".
- **A secret belongs to its `AWARE_HOME`.** Two homes hold two values under the same handle
  and never overwrite each other (see the home rule under `aware connect`), so a caller that
  runs one home per server needs no namespacing of its own.
- **Storage stays AWARE's.** Whether the bytes live in the OS keychain or the
  `<home>/credentials/` fallback is not the caller's concern and is not part of this
  contract.
- Handles are lowercase `a-z0-9`, `-`, `_`, dot-separated, starting and ending
  alphanumeric. A registered OAuth integration is refused and points at `aware connect`,
  which owns its refresh token; the `oauth-app.` prefix is reserved for BYO client secrets.

`aware --json credential capabilities` is the fail-closed discovery surface for callers
that provision generic local-agent credentials. It returns the bare JSON object:

```json
{"schemaVersion":1,"capabilities":["secret.put.v1","secret.revoke.v1"]}
```

`secret.put.v1` means the canonical `credential put <handle>` contract above: raw opaque
secret bytes arrive through stdin by default, never argv, and success returns only
`status` plus the resolved `handle`. `secret.revoke.v1` means the canonical idempotent
`credential delete <handle>` contract. The identifiers describe semantic capabilities;
they do not introduce a second `secret` command group. Callers must check the exact
identifiers rather than infer support from `aware --version`.

### `aware policy show|set|deny|remove`

Read and write the **command policy**, `<AWARE_HOME>/command-policy.json`: deny rules a host sets per
agent command and credential account, which AWARE checks at every credential-bearing operation dispatch
(bound calls, `agent invoke`, every workflow node including each event of a watcher, probes,
`vision.extract`). The file format, the selectors, evaluation, fail-safe behaviour and the refusal
(`E_COMMAND_DENIED_BY_POLICY`, exit 5) are specified in [`command-policy.md`](./command-policy.md).

```
aware policy show                                   the parsed policy, or why it cannot be read
aware policy set @<path>                            replace the whole policy with a validated document
aware policy deny <id> --agent <a> --command <c|*>  add a rule, or replace the rule with this id
                 [--account <slot>[=<binding>]]...  accounts denied (none given: every account)
                 [--except <slot>=<binding>]...     accounts exempt (a binding is required)
                 [--note <text>]
aware policy remove <id>                            remove one rule (absent: `removed: false`)
```

- `show --json` → `data`: `{path, state, …}` where `state` is `absent` (with `rules: []`), `readable`
  or `partly-unreadable` (with `schema`, `rules`, `unreadableRules: [{agent, id}]`), or `unreadable`
  (with `error` and `effect`).
- `set --json` → `{rules: <count>}`; `deny --json` → `{rule, replaced}`; `remove --json` →
  `{id, removed}`.
- Writers hold `<AWARE_HOME>/command-policy.json.lock` across read, validate and replace; the file is
  replaced atomically and never written over 256 KiB. `set` is last-writer-wins. `deny` and `remove`
  refuse to merge into an unreadable file and point at `set`.
- Failures: an invalid document or argument is `[E_COMMAND_POLICY_INVALID]`, an existing file that cannot
  be merged into is `[E_COMMAND_POLICY_UNREADABLE]`, both exit 3; a filesystem error is exit 1.

### `aware doctor`

Health check. No mutations. Credential inspection does not create lock files,
rewrite legacy credentials, normalize stored bytes, or materialize generation
metadata; a legacy credential therefore reports `generation: null`. Useful
before filing a bug.

```
$ aware doctor

CLI:
  ✓ aware v0.1.0 (built 2026-04-15 abc123f)
  ✓ Config at ~/.aware/config.yaml

Filesystem:
  ✓ ~/.aware/ writable
  ✓ ~/.aware/credentials/ has correct permissions (0700)

Agents:
  ✓ 7 installed
  ⚠ tekla@2025.0.1 — host software not detected (Tekla Structures not on PATH)

Apps:
  ✓ 2 installed (welded-to-tc, qa-drawings-to-tekla)

Credentials:
  ✓ trimble-connect       valid    expires in 23 minutes (will auto-refresh)
  ✓ microsoft-365         valid    expires in 41 minutes
  ✗ google-workspace      missing  run: aware connect google-workspace

Plugins (host-side):
  ✓ ~/.claude/plugins/aware-aeco/   in sync
  ✗ ~/.codex/plugins/aware-aeco/    out of date — run: aware plugins regenerate

Registry:
  ✓ aware-aeco/aware (last index pull: 4 hours ago)
```

### `aware sidecar list --json`

Returns AWARE's complete managed-sidecar catalogue using the standard response
envelope. Consumers use this contract instead of carrying their own list of
sidecar IDs or inspecting the `~/.aware/bridges/` filesystem layout.

```json
{
  "ok": true,
  "data": {
    "schema-version": 1,
    "runtime-version": "0.120.0",
    "sidecars": [
      {
        "id": "connection-reader",
        "binary": "aware-connection-reader",
        "description": "Connection Reader (Node + web-ifc WASM; extract steel connections from IFC)",
        "status": "stale",
        "installed-version": "0.119.0",
        "repair-eligible": true
      }
    ]
  },
  "error": null,
  "meta": { "cli-version": "0.120.0", "command": "sidecar list", "duration-ms": 1 }
}
```

`status` is owned by AWARE and is one of:

| Status | Meaning | `repair --installed` |
|---|---|---|
| `current` | A managed copy, its version marker and its protocol stamp match the running CLI. | Skipped. |
| `stale` | A managed copy exists but its version marker is absent or from another CLI version, or its `.protocol` stamp is missing or wrong (#632). | Refreshed. |
| `legacy` | Only an unmanaged PATH copy was found. | Never overwritten; use `sidecar install <id>` to migrate deliberately. |
| `missing` | No copy was found. | Never installed implicitly. |

Each row also carries `protocol` (the bridge protocol the bridge built in the running release speaks) and `installed-protocol` (the number the installing CLI stamped for the managed copy, `1` for a copy installed before stamping existed, or `null` when AWARE cannot say) — see [Agent Spec § Bridge protocol](./agent-spec.md#bridge-protocol-transportclibridge-protocol-632). Both are additive; `schema-version` stays 1.

`aware sidecar repair --installed` snapshots every `stale` entry in this
catalogue and refreshes each with the currently running CLI's release asset. It
does not accept a consumer-supplied tool list, install absent sidecars, or alter
legacy PATH copies. A caller queries `sidecar list --json` again after repair to
observe the authoritative result.

### `aware provider trust-publisher|enroll|select|list|unenroll|prune`

These operator commands establish a local, format-neutral trust boundary for model-provider
packages. Package manifests use `aware.model-provider-package/v1`, closed canonical JSON and an
Ed25519 signature over the manifest SHA-256. They declare opaque package, format and capability IDs,
protocol version, source-capture/request/result/artifact/cache contract IDs, one relative launcher,
an AWARE compatibility range and a complete file allowlist with byte counts and SHA-256 receipts.

Enrollment requires an absolute regular directory, a previously trusted publisher and an exact
inventory containing only the manifest, signature and receipted files. Links, reparse points, extra
files, unsafe relative paths, duplicate capabilities/files, incompatible versions, signature failure
and receipt drift are refused. Selection binds an opaque format to an exact enrolled manifest digest
and increments a local generation while retaining at most eight prior digests.

`list --json` exposes package ID/version, format ID, manifest/publisher digests, declared capabilities,
selection status and a closed `verification` depth. It never exposes the package root, launcher,
file allowlist or provider output. Every listed package passed re-verification at the depth it
names. Each format's selected package is verified `complete`: every receipted file is re-hashed, as
`select`, `admit-policy` and the runtime do. Every other enrollment is verified to `inventory` depth:
its record, publisher trust, manifest digest and signature, the closed file allowlist and every
receipted byte count are re-checked, but file contents are not re-hashed. This keeps `list`'s cost
from growing with every build a host enrolls; it weakens no trust decision, because nothing selects
or runs a package on `list`'s word (#624). An enrollment whose package no longer re-verifies is not
listed as a package; it is reported under `unavailable` with its manifest digest, package
ID/version, format ID, selection status and a closed `reason` — `package-missing` when the enrolled
directory or one of its files is gone, otherwise `verification-failed` — so one stale package root
never makes the whole inventory unreadable. Store-record corruption (a malformed selection or
enrollment record) still fails the command.

`unenroll <manifest-sha256>` and `prune --format <format-id> [--dry-run]` retire enrollments. Both
remove only AWARE's enrollment record and the dependency policies admitted for that exact package;
the package directory belongs to its publisher or host, may already hold a newer enrolled build,
and is never touched. Both refuse to remove the format's active selection or any digest in its
rollback history, so no selection can name a retired record. `select` and `admit-policy` re-check
their record under the same per-format lock the retire verbs hold, so neither can publish a
selection or a policy for a record retired while it waited. `unenroll` removes one named enrollment
and fails with a conflict (exit 8) on a selected or rollback digest, or not-found (exit 7) on an
unknown one. `prune` removes every superseded enrollment of one format: not selected, not in the
rollback history, and enrolled before the current selection was made. An enrollment newer than the
selection — one a host has just enrolled and is about to select — is kept, as is everything in a
format with no selection. "Before" is read from the store's own record timestamps, and a tie keeps
the enrollment; a clock set backwards or a store restored with fresh timestamps can make a pending
enrollment look superseded, in which case the host's `select` fails not-found and enrolling again
recovers it. Timestamps decide only what is kept, never what is trusted. `prune --json` reports
`formatId`, `dryRun`, `retired[]` (`manifestSha256`, `packageId`, `packageVersion`, `formatId`,
`dependencyPolicies`) and `kept[]` (`manifestSha256`, `packageId`, `packageVersion` and a closed
`reason`: `selected`, `rollback-history` or `not-superseded`); the `data` of `unenroll --json` is
one such retired-package object. `prune` reads and classifies every record before it removes any,
so a record it cannot read fails the command with the store untouched. Policies are removed before
the record, whose single unlink is the commit, so an interrupted retire leaves a valid enrolled
package and re-running the verb finishes it. A retired package can be enrolled again.

The `model-reference-reader` protocol-v3 path consumes the same selected record and brackets every
provider invocation with complete package re-verification. A caller must supply a non-empty,
bounded opaque `provider-authorization` value for `preflight`, `fingerprint-source`, `probe`,
`read-model` and `read-snapshot`. AWARE passes that value to the provider unchanged. It has no key,
endpoint or rule that can mint, refresh or interpret the authorization, and it fails before launch
when the value is absent. This is a host authorization boundary, not an AWARE entitlement system.

Protocol v3 captures ordered source namespaces into an immutable private closure, invokes
`discover`, applies the admitted dependency policy, invokes the package's read-only `convert`
operation, and admits only its closed output inventory. Entity, property and relationship JSONL
records are schema-checked, canonicalized, externally sorted and sharded with unique identities and
referential integrity. A relationship record is a closed union keyed by `kind`: `contains`, `hosts`
and `depends-on` carry exactly `id`, `kind`, `from` and `to`; `provider-explicit` additionally
requires a non-empty `providerRelationKind` of at most 256 characters, which the canonical
relationship shard preserves. Any other kind or field is refused. Geometry is admitted as one or
more contiguous GLB tiles; entity ownership and bounds must name an admitted tile. The exception
is a model with nothing drawable, which may publish **zero** geometry tiles in two cases: a
**degraded** conversion (its effective source lists an admitted `degraded` absence), and a
**properties-only model** whose provider declares the geometry state of every entity it emitted
(below). In both, the provider writes no `geometry/` files and no geometry receipt, AWARE publishes
`geometry.index.json` with `objects: []` and `itemCount: 0` (no bounds), `counts.geometry` is `0`,
and no entity may claim geometry. A complete conversion with zero tiles that declares nothing is
refused (`reference-geometry-invalid`, "A complete model conversion requires at least one geometry
tile."), the signed root refuses a non-degraded empty geometry index that carries no
`geometryState`, and an empty GLB tile (no meshes or primitives) is never admitted in any mode — "no
geometry" is the absence of tiles, so no bounds are ever invented for it. AWARE signs and
publishes a `model-reference-manifest/v2` root, four family indexes and content-addressed objects.
Cancellation or failure before root publication leaves no visible root.

**Properties-only models (#869).** A provider that read every object but can draw none of them
declares each entity's geometry state in `metadata/geometry-state-NNNNNN.jsonl` shards
(`kind: "geometry-state"`, `application/x-ndjson`, at most 256 contiguous shards, receipted and
canonical like every other JSONL kind, no bounds). Each record is a closed union keyed by `state`:
`{"entityId", "reason", "state": "not-drawn"}` for an entity whose geometry the provider could not
draw, with an opaque reason code matching `^[A-Za-z0-9._-]{1,128}$`, or
`{"entityId", "state": "no-geometry"}` for an entity with no geometry of its own (an assembly, a
group, a component definition). Canonicalization admits the shards only when the conversion has no
geometry tile, and requires every emitted entity to be declared exactly once, at least one entity to
be `not-drawn`, and at most 64 distinct reasons; any other declaration is refused
(`reference-metadata-semantic-invalid`, or `reference-artifact-v2-limit` for the reason bound). A
conversion whose every entity declares `no-geometry` claims to be empty and stays refused when it is
complete. The declarations are reduced to a signed label in the root, present only on such a model:

```json
"geometryState": {
  "state": "nothing-drawable-yet",
  "notDrawn": 61, "noGeometry": 75,
  "reasons": [{ "reason": "<provider reason code>", "count": 61 }]
}
```

`notDrawn + noGeometry` equals the entities index `itemCount`, and `reasons` is the exact tally of
`notDrawn` in byte order of `reason`. `completeness` keeps its meaning (source coverage) and stays
whatever the effective source says; the label is what tells a host that nothing is drawn yet, and it
never appears beside a geometry tile. The counts are the provider's own declaration over the entities
it emitted: AWARE guarantees that each emitted entity is classified exactly once and that the label
is the exact tally, not that the provider emitted every source object or classified it truthfully.
The per-entity declarations are not published; a provider that wants per-object detail shown
carries it in its own property records. The `probe`, `read-model` and `read-snapshot` results carry the same
`geometryState` beside `completeness` and `counts`, copied from the signed root. A warm cache hit on
a properties-only root rebuilds the root from its cached effective source and indexes and must
reproduce the cached bytes, so the cache cannot carry a label the cold path would have refused. A
conversion with no `geometry-state` shard produces exactly the root, cache entry and result it did
before; an AWARE that predates this contract refuses the unknown kind
(`reference-provider-output-invalid`), so a provider that emits it declares this AWARE release as its
package `minimumAwareVersion`, which AWARE already enforces before launch
(`reference-provider-package-incompatible`).

Canonical artifact files are written and synced under unique temporary names in the run-owned
artifact directory, then installed at their content-addressed names without replacing an existing
file. A complete matching object may be reused. A filesystem write failure leaves no new final
artifact and retains its filesystem cause in `reference-artifact-write-failed`; an existing truncated
object is `reference-artifact-incomplete`, while an existing same-length object with a different
digest is `reference-artifact-collision`.

For protocol-v3 conversion, a provider may refuse incomplete geometry coverage by exiting nonzero
with empty stdout and an exact canonical JSON stderr object containing only `code`, `phase`,
`retryable`, `message` and `diagnosticId`. The reader recognizes only
`reference-model-coverage-incomplete` with `phase: "conversion"`, `retryable: false`, bounded text
and a UUID diagnostic ID. It forwards the code through its own safe error envelope and always
replaces the provider diagnostic ID. It normally replaces provider-controlled text too. The sole
exception is an exact `coverage-counts-v1:` payload for the same coverage code: six comma-separated
canonical unsigned decimal counts (0–10,000,000, no leading zeros), at least one nonzero, with no
other bytes. These are opaque counts to AWARE, not Tekla-specific labels or source details. An
invalid count payload retains the ordinary generic coverage message. Malformed, oversized or
unrecognized stderr remains the generic `reference-provider-failed` error. No partial model is
published in either case.

A provider may also refuse, in **discovery or conversion**, a staged source file it cannot open
because its path is too long, with code `reference-source-path-too-long` and `retryable: false`
(#883). The object then carries one more key, `source: { "namespaceId", "path" }` — the
admitted logical file it failed on — and its `message` is exactly
`path-length-v1:<length>,<limit>` (canonical unsigned decimals, no leading zeros). `<length>` is
the length in **UTF-16 code units** of the absolute path the provider opened, formed from the
request's `capture.root` joined with `namespaces`, the namespace ID and the logical path's
segments (Windows separators), without the terminating NUL. `<limit>` is the longest usable
path, also without the NUL: it must be `259` (classic `MAX_PATH` 260), the only limit AWARE can
corroborate today. A provider raises this code only for a corroborated long-path failure on
Windows: error 206 (`ERROR_FILENAME_EXCED_RANGE`), or error 3 (`ERROR_PATH_NOT_FOUND`) on a path
longer than the limit that does exist through a long-path-capable lookup (the `\\?\` form); the
provider attests the native error. The reader admits it only when it runs on Windows, the phase
matches the call, `source` names a file in the capture manifest handed to **that** call
(discovery: the full capture; conversion: the consumed closure), AWARE's own recomputation of
the path length equals `<length>`, and `<length>` is 260–32,767 inclusive (32,767 is the
extended-length ceiling). A refusal is honoured only after
the staged source, provider package and admitted policy re-verify, so an integrity failure takes
precedence. Anything short of that — a missing or unknown `source`, a length mismatch, another
limit, another platform — stays the generic retryable `reference-provider-failed`. An admitted
refusal is forwarded with AWARE's own message `path-length-v1:<length>,259`, AWARE's own
diagnostic ID, and the safe envelope's `details`: `pathLength`, `pathLimit`, and — when each is at
most 256 UTF-8 bytes — `sourceNamespace` and `sourcePath`, copied from AWARE's capture manifest,
never from provider bytes. The logical path is the caller's own source file name; it appears in
the public error and the run trace so the operator can shorten or move that file. No partial
model is published.

The model-reader dispatcher retains unexpected failures privately at
`$AWARE_HOME/model-reader-diagnostics/<diagnosticId>.json` (default `~/.aware/`).
The `aware.model-reader-diagnostic/v1` record contains the safe error envelope and bounded
failure evidence; captured provider stdout/stderr is base64 with original and retained byte
counts and an explicit truncation flag. Only known failure fields are retained; request
authorization, environments and source closures are never serialized. Retention is at most
64 records of 256 KiB each, with each stream limited to 64 KiB; the oldest records are removed
under an exclusive writer fence before publishing another. POSIX directories/files are
operator-owned 0700/0600; Windows records inherit a protected DACL granting only the current
operator access. Linked directories or records are refused. Writes are synchronized before
the command emits its failure. Storage is best-effort: unavailable private storage or a busy
writer fence preserves the original failure, and never prints private diagnostics publicly.
Operators use the diagnostic ID from the run record to open the corresponding local JSON
file; it is not a run artifact and is never returned by `aware app artifact`.
A writer killed during retention may leave `.lock`; further writes skip rather than reclaiming
a possibly replaced fence. The operator may remove it after ensuring no diagnostic writer is live.

The compatibility branches are explicit and non-negotiated:

| Provider protocol | Commands | Reader request | Artifact contract |
|---|---|---|---|
| `1` local file | `preflight`, `probe`, `read-model`, `read-snapshot` | existing v1/v2 bytes | frozen five-object legacy package |
| `2` managed cloud | same | existing v2 bytes plus conversion attempt | frozen five-object legacy package |
| `3` enrolled source set | all of the above plus `fingerprint-source` | explicit `model-reference-reader/v3`, package identity, namespaces and opaque authorization | indexed `model-reference-manifest/v2` CAS root |

There is no fallback between protocol 3 and either legacy protocol. Missing v3 fields refuse before
provider I/O; legacy request serialization, cache identity, errors and artifacts remain unchanged.

## Out of scope for the CLI itself

These belong to other components, not the CLI binary:

- **A visual authoring canvas** (a separate downstream project). Reads the same files (the installed apps under `~/.aware/apps/`, agent manifests). Separate executable, separate license.
- **The registry web service.** v0 uses GitHub-hosted JSON; later replaced by a hosted service. CLI just consumes the index.
- **Hosted execution.** AWARE is local-first. Cloud execution is a separate product layer if/when it ships.

## Versioning

- The CLI follows semver: `<major>.<minor>.<patch>`.
- The agent spec, app spec, and CLI spec evolve **together** under the same major version. v0.x is pre-stable; signatures may change. v1.0 = locked.
- Breaking changes to any spec require a `BREAKING.md` note + major bump.

## Verification before commit (for CLI work)

- [ ] `cargo fmt --all` passes (no diff)
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] `cargo test` passes (unit + integration)
- [ ] New commands have at least one integration test under `cli/tests/`
- [ ] Help text (`aware <cmd> --help`) is informative — read it back and confirm
- [ ] Exit codes match the table above
- [ ] If the command touches the filesystem, the path is documented in this spec
