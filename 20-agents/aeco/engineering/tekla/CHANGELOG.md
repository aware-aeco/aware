# Changelog

## 0.1.19

- `bake-scene` judges a bevelled member end by all box cuts of the member together, as the viewer and `ifc.write` do. A bevel on a flange or web that a second cut has removed is named with `end-not-cut`, and an end that two or more cuts make together is valid. The message says whether `plane` is no face of a box cut or the cuts leave a part of the steel. Bevels are still not written.

## 0.1.18

- `bake-scene` recognises bevelled member ends (`endPreparations`) but does not write them yet; a later version will. Each valid one is named in `unsupported` (`tekla-bevel-groove-not-written`), one that cannot be made is named with the cause (`edge-preparation-not-possible`, or `end-not-cut` when no cut makes its plane), and the member and the rest of the scene are still baked. A malformed record is an error. No new capability is advertised.
- `bake-scene` no longer stops for a fillet or groove weld to an element that Tekla does not hold as one part (a double-angle member, a `mesh`, an `extrusion` or another kind it does not place). The weld is named in `unsupported` (`tekla-weld-participant-not-one-part`) and the rest of the scene is baked. A malformed weld or an unknown ID is still an error.
- `bake-scene` treats a bolt almost in a plate's plane as the viewer and `ifc.write` do when it checks a bevel, and refuses a direction too long to have a finite length.

## 0.1.17

- `bake-scene` recognises bevelled plate edges (`edgePreparations`) and groove welds (`weldType: "groove"`) but does not write them yet; a later version will. Each valid one is named in `unsupported` (`tekla-bevel-groove-not-written`), a bevel that cannot be made on its plate is named with the cause (`edge-preparation-not-possible`), and the plate and the rest of the scene are still baked. A malformed record is an error. No new capability is advertised.

## 0.1.16

- Add `project-info-get`, `project-info-set`, `project-info-receipt`, and `project-info-cancel` for Tekla project properties, with guarded writes, model-scoped read-back receipts, and cancellation before writes start (aware#931).
- Add `native-targets`, a read-only verb: for each part GUID it answers `present`, `absent` or `unknown` for the open model (`absent` only when two lookups agree; any doubt is `unknown`), and fails instead of answering when a different model is open than the caller named. FloLess uses it to decide whether a removed user-attribute value still sits on a part (#4246 row 11).

## 0.1.15

- `model-info` and `bake-scene` report the Tekla host's Windows ANSI code page (`ansi_code_page`, `ansi_code_page_name`, `ansi_code_page_is_utf8`). `bake-scene` advertises it as capability `tekla.host-code-page/1`; `model-info` adds the fields best-effort and keeps answering with an older bridge. Typed text UDA receipts identify exact best-fit folds (`text-folded-by-code-page`) and include the value read back (AWARE 0.190.0).

## 0.1.14

- `exec` preserves deeply nested return values and marks cycles, throwing getters, and unsupported values in place. The receipt lists affected nodes in `unserializable_result_paths`, with one stderr line per path (#905, AWARE 0.190.0).

## 0.1.13

- Docs (aware#863): `profile-catalog` says `parameters[]` is Tekla's listing order (alphabetical for some shapes), not the order a size is written in (that is `parameter_string`), and that an entry carries no `LIBRARY.SECTION` (the `alias_of` target is in the `profitab.inp` row). `item-create` shows `tekla_version` as the display string Tekla reports (`2026 Service Pack 2.1`), matched as a prefix in a request, not a version number; its example no longer sends `2026.0`, which that Tekla would refuse as `target-changed`.
- `item-create`: the ledger and `undo.request` record the Item's name as Tekla stored it (read back after the insert), not the requested label. Tekla cuts an Item's Name to 61 characters, so replaying the undo of a long label answered `not-created-by-this-run` for the run's own Item (aware#864). `delete` also accepts an older undo whose name is the Tekla-cut form of its recorded name.
- `bake-scene` accepts typed user attributes and whole dynamic strings (#890). Its per-value receipts report write verification, reserved targets, observed failures and clear outcomes. The writer is in the managed Tekla bridge that ships with the AWARE CLI; a caller checks for capability `tekla.bake-scene.typed-udas/1` before sending `udas`, since an older bridge does not write them.

**Registry publication pending (#874).** After merge, add the `tekla@0.1.13` index and catalogue records pinned to the merge commit and use that tree's computed bundle digest.

## 0.1.12 — 2026-11-19

- Add `item-create` (aware#859, FloLess #3382 A5): send a member to Tekla as an Item when Tekla has no profile for its section. It adds the member's solid to the open model's shape catalogue (one shape per distinct length, because Tekla does not stretch a shape), places a `Brep` Item on it, and reads both back. `plan` writes nothing; `create` and `delete` need the person's consent. Tekla's validator runs before every insert, an identical shape is reused, a conflict is never overwritten, a failure partway leaves a ledger and an exact undo, and a shape is never deleted while Items use it unless the count is acknowledged (`delete_with_items`).

## 0.1.11 - 2026-11-19

- Add `profile-create` (aware#858, FloLess #3382 A2, alias route only): registers a new profile prefix as an alias of a section Tekla already loads, by adding one row to the environment's `profitab.inp` (the XS_PROFDB folder). Proven on Tekla 2026.0: the alias registers, measures and takes sizes exactly like the aliased shape. It never writes a `.clb` or any Tekla-owned library, and a shape Tekla lacks is not made here (the Item route, aware#859). Prefix: upper-case letters, digits, `-`, `_`, at most 8 characters (a longer one registers a broken entry), starting with a letter and not ending in a digit. Tekla reads the file only at start, so a write is never live: the result says it takes effect after Tekla restarts. The file is shared by every model on the environment, so `create` keeps a SHA-256 verified backup and a receipt, edits by atomic replace keeping the file's ISO-8859-1 bytes and line endings, reads back and restores on failure; the same definition is `reused-identical`, a different one a `conflict` (never overwritten); `mode: undo` with the receipt restores the exact bytes. Plain file I/O: no Tekla is needed to write.
- Add `profile-verify`, a read-only read-back for use after the restart: it enumerates the parametric catalogue (showing a broken half-registration `SelectByPrefix` cannot see), selects the prefix and measures sample sizes against the aliased shape.

## 0.1.10 — 2026-11-12

- `bake-scene` writes a member's own labels (#818), under the IFC writer's exact rules: `meta.description` goes in the part's Comment, and each value in `meta.properties` becomes a UDA named by its key, through the same `SetUserProperty`/`GetUserProperty` route the bake already uses for its ownership stamps. Tekla's UDA namespace is flat, so the set's name is reported on the receipt, not stored in the model. Every value is read back from a fresh select of every part (both legs of a double angle), and only what reads back whole is claimed: `description: true`, `propertySet: "<name>"`, or `labelsNotWritten: [{field, reason}]` plus a `member-label-not-written` warning. A set is all or nothing, and a key naming a UDA the bake owns (`USER_FIELD_1`..`4`, `comment`, `AWARE_REQUESTED_PROFILE`) is never overwritten. A malformed label fails its record with `invalid-member-label` before the first insert. `meta.profile` is unchanged.

## 0.1.9 — 2026-11-11

- Add `profile-project`, a read-only verb (FloLess #3382 A0p): the Tekla name for each canonical section (rect, i, tee, angle, channel, rhs, chs, solid-circle, in mm) in the open environment, with proof of what it selects. AWARE composes the name itself, in millimetres in every environment, imperial included, at full precision and in Tekla's own order by symbol, because Tekla's `CreateProfileString()` rounds every size to two decimals. It then checks that no library profile has that name and that Tekla reads it back as the intended shape with every size bit for bit, and reports the sizes Tekla derives that are not in the name (the rounding radius). A wide plate says it is Tekla's plate turned a quarter. `measure` is a ready `section-measure` request for the named profiles, which measures their geometry on real members.

## 0.1.8 — 2026-11-10

- `profile-catalog` takes `parametric: true` (#799): it then also lists every parametric shape the environment defines, built-in and user-defined, with its prefixes (aliases of one shape together), Tekla's name order (`parameter_string`), and each parameter's symbol, plain-English label, Tekla label key and property, unit, default and whether it appears in the name, plus the environment that answered. Still read-only; the list is sorted so the same environment gives the same bytes.
- Add `section-measure` (#800): Tekla's own evaluated cross-section for each profile name (outer and hole loops in mm, as defining vertices with Tekla's rounding data and as Tekla's expanded points, area, bounds and the parameter values applied), the point the member axis passes through, and, for each requested rotation, plane and depth position, the member's start face, bounds and frame in world space. Placements are measured on temporary members that are inserted and deleted again, never committed, with any failed delete reported; members an interrupted run left in the model are reported by the next run, never deleted. Built for test harnesses: many names and a placement grid in one run.

## 0.1.7 — 2026-11-08

- `bake-scene` no longer aborts a whole batch for a profile Tekla's catalogue does not carry (#3312). Tekla cannot hold an unknown profile string through the Open API (`Insert()` and `Modify()` both return false), so such a member is created as a profile-less line — a zero-size `ROD0` part on its exact axis, carrying the requested designation in its Name or the `AWARE_REQUESTED_PROFILE` user property — and the person re-profiles it in Tekla. The row stays `status: emitted` with `profileResolution: "placeholder-line"`, `requestedProfile`, `nativeProfile` and `warning`; `warnings[]` and `profileLines` report it. Absence is proved against both the library and the parametric grammar; an element may say `meta.profilePolicy: "line"` or `"native"`. A name that is in the catalogue but rejected, or any thrown error, is still a failure.
- Add `profile-catalog`, a read-only verb: which of the given profile names the open model accepts (`library`, `parametric`, `missing`), and optionally every library profile with its shape family and dimensions, so a caller can suggest a match for a missing name.
## 0.1.6 — 2026-10-02

- Add `model-info`, a curated read-only verb that reads the name and folder of the model open in Tekla Structures (Open API `GetConnectionStatus()` + `GetInfo()`, nothing else). It refuses with a structured code — `host-not-running`, `host-ambiguous` (with the instance count), `host-not-connected`, `model-closed` — rather than guessing which instance to read.
- Declare it as the agent's connection probe (`probe:`, #617), run by `aware agent probe tekla`: it reports the model name, the host, its pid and its version.

## 0.1.5 — 2026-09-12

- Mark the 19 commands the `aware-tekla` bridge does not dispatch as `status: planned`, so an app using `insert`, `part-list`, `report-create`, `uda-get` or any of the others is refused at validate and compile with `E_APP_COMMAND_UNAVAILABLE` instead of compiling clean and then failing at run with `aware-tekla: unknown verb`. No verb's runtime behaviour changed; the contract now says which ones exist.
- **What this does take away, stated plainly:** 10 of the 19 are write-mode, and a write-mode node never reaches the transport under `aware app run --dry-run` — it emits `would-write:` instead. So those 10 could be compiled and dry-run as a preview without ever producing `unknown verb`, and that loop now closes at compile. The preview was of a node that could never really run, which is why refusing is still right, but it is a capability an author had yesterday and does not have today.
- **Two shipped reference apps stop installing as a result, and that is the point.** `30-apps/_examples/detailer-issue-pack.app` (`drawing-issue`, `drawing-export`, `nc-export-phase`, `bolt-list`) and `30-apps/_examples/qa-drawings-to-tekla.app` (`insert`) compose verbs the bridge cannot dispatch. They were already unrunnable — they compiled and died at run — and are now refused up front. Nothing in CI installs the examples, so the suite does not notice.
- Declare `list-instances` and `close`, which the bridge has always dispatched and this manifest never published. `close` carries an explicit `mode: write` — it terminates the host, and the name matches no write-by-convention suffix — so a node calling it must supply a `safety:` block. Its `force` input authorises a force-kill only where the Open API cannot be attached; with the Open API reachable the clean save happens regardless.

## 0.1.4 — 2026-08-19

- Select the member-roll zero frame from the raw axis as `|q|² <= 1e-6·|d|²`, rather than a cancelling `1 - (n·u)²` on the normalized axis, so the bridge and AWARE's canonical `member_frame` never seed the same near-vertical member differently — including at the boundary, where this mirror's reciprocal-multiply normalization and Rust's divide disagreed by an ulp.

## 0.1.3 — 2026-08-18

- Keep every structural-grid elevation on one native Tekla Grid while mapping supported Tekla 2026 two-word labels to deterministic native tokens with transactional receipt warnings and read-only automatic-plane verification.

## 0.1.2 — 2026-08-18

- Materialize finite canonical member roll against Tekla's measured native FRONT frame, verify native rotation plus B-rep orientation before retirement, and add an optional fail-closed expected-model QA guard.

## 0.1.1 — 2026-08-18

- Preserve independent structural-grid axis extents with a verified non-truncating native envelope, exhaustive receipts, and explicit lossy-expansion warnings.
