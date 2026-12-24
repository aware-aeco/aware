# bake-scene

Materializes a canonical millimetre scene in the open Tekla model. This is a
write command and requires stable `scene.meta.sourceId` and `sceneHash` values.

```powershell
$request | ConvertTo-Json -Depth 100 -Compress |
  aware-tekla bake-scene --json-stdin
```

The scene may contain exact-profile members, plates, rods, washers, nuts and
bolt heads; native bolt arrays, fillet welds and finite cylindrical Boolean
cuts; and structural grids with axes and elevation levels. Every element,
operation, reference, plate hole, bolt instance and hole effect needs a unique,
stable ID. Explicit units other than `mm` are rejected before model mutation.

Bevelled plate edges (`edgePreparations` on a plate) and groove welds
(`weldType: "groove"`) are **not written yet**. A later version will write them.
Until then each valid one is listed in `unsupported` under its own ID with code
`tekla-bevel-groove-not-written`; a bevel's row also has `parentId`, its plate.
The plate is placed with square edges, no other weld is placed instead, and the
rest of the scene is baked. A bevel that cannot be made on its plate is listed
with code `edge-preparation-not-possible` and the cause: it would use up an edge,
break the outline, or reach a plate hole or bolt hole. A malformed bevel or
groove weld is an error and stops the batch before anything is written.

Bevelled member ends (`endPreparations` on a member) are **not written yet**
either. The member is placed with a square end, and each valid bevel is listed in
`unsupported` with the same code `tekla-bevel-groove-not-written` and its member
as `parentId`. One that cannot be made is listed with the cause: code
`edge-preparation-not-possible` when the section has no such flange or web (a
double angle, for example), or when the bevel would leave no steel or reach a bolt
hole or cylinder cut; code `end-not-cut` when the flange or web does not end at
its `plane`. All box cuts of the member are judged together: `plane` must be the
end of the member or a face of one of them, and between them they must remove the
whole flange or web up to there. The code is the same when they have removed the
end or the steel that the bevel would be on. A bevel that a box cut removes only a
part of is still valid; once bevels are written it gets a `bevel-partly-cut`
warning. Then every bevel that a box cut meets also gets a
`bevel-volume-not-checked` warning: the volume removed and the corners of the
bevel are not compared with what they should be, so check it in the model. A
malformed record is an error, as for a plate.

A Tekla weld joins one part to one other part. A fillet or groove weld whose
`mainId` or `secondaryId` is an element that Tekla does not hold as one part is
listed in `unsupported` with code `tekla-weld-participant-not-one-part`, and the
rest of the scene is baked. That is a double-angle member (two parts), or an
element of a kind this command does not place, such as a `mesh` or an
`extrusion`. The message names the weld, the field, the element and the reason.
The weld is still checked first: a malformed weld, an ID that is nowhere in the
scene, or a weld to a shank, head, nut or washer of a bolt array is an error and
stops the batch.

Tekla stores one shared rectangular envelope per native Grid, while the canonical
scene may give each axis an independent `startMm` and `endMm`. The bridge inserts
the tightest rectangle that contains every authored segment and both families'
coordinate spans, so no grid line is truncated. When this necessarily lengthens
one or more native lines, the committed result includes a
`tekla-grid-axis-extents-expanded` warning. Every axis and level is emitted with
`realizedBy` pointing to the parent grid and shares that single native GUID.
On resolved Tekla 2026, an exact two-word label separated by one ASCII space is
mapped to a deterministic native token and reported in a
`tekla-grid-label-tokenized` warning. Elevations are always populated through
the one parent Grid's `CoordinateZ`/`LabelZ`; automatically generated grid
planes are verified read-only, never created or modified independently.
Single-family grids, duplicate family offsets/elevations, unproven whitespace
grammars, Tekla 2025 multi-word labels, and overflowing derived
spacings/envelopes are exhaustively `unsupported` without aborting unrelated
supported records.

`bake-scene` owns its commit boundary. It stages source-tagged objects, applies
ownership UDAs after each successful `Insert()`, verifies GUID and tag read-back,
replaces only the previous set with the same source ID, and calls
`CommitChanges()` once. A failure before prior-set retirement deletes staging in
reverse order and commits cleanup, leaving the previous set intact. Tekla does
not expose rollback: a deletion/commit failure after retirement starts is
reported as `commit-state-uncertain`; the bridge deliberately issues no further
commit and requires a source-reconciliation retry. The generic `exec`
auto-commit does not wrap this command.

Members require an exact requested Tekla profile. Connection parts use exact
parametric or authored contour geometry and never fall back to `100*100`.
Profile candidates are accepted only after successful insertion and GUID
read-back; this path does not use `CatalogHandler`.

Physical `member`, `line`, and `box` records may carry optional finite numeric
`rot`. Positive degrees follow the canonical right-hand rule about directed
`from→to`; the bridge converts that frame to Tekla's measured FRONT/offset
convention, then verifies both normalized native rotation read-back and the
reselected B-rep vertex orientation before prior-set retirement. Absent/`"z"`
is the only accepted `meta.up`; Y-up fails before mutation.

For guarded automation, pass `expectedModelPath` beside `scene`, or set
`AWARE_TEKLA_EXPECT_MODEL_PATH`. The bridge compares the resolved path with the
live model inside the script immediately before any work-plane change or native
insertion. `AWARE_TEKLA_QA_GUARD=1` makes an expectation mandatory and rejects
conflicting request/environment values.

The result keeps the legacy summary fields and adds exhaustive `emitted`,
`failed`, `unsupported`, and `warnings` arrays. A child or hole effect realized
by a native bolt array carries the bolt array GUID and `realizedBy`, and is not
inserted as a duplicate physical object. Grid axes and levels use the same
parent-realization receipt shape and do not inflate the native object count.

A canonical `xsection.shape:"double-angle"` is the one record kind that becomes
**two** native parts, because Tekla has no native 2L profile. Its row carries
`nativeGuids` (both parts, `a` then `b`) alongside the usual singular
`nativeGuid` (leg `a`), a `legs` array giving each leg's GUID, axis order,
offset and native rotation, and `legProfile` — the derived single-angle profile
actually built. `profile` keeps its usual meaning, the authored designation, and
a `tekla-double-angle-materialized-as-pair` warning names both. Such a member
does contribute 2 to `created`/`native`. The pair's geometry is proved against
the canonical section before commit, so a catalog whose parametric `L` is seated
differently fails the bake rather than committing a wrong pair, and its
`xsection` envelope must agree with the authored `section` exactly as the IFC
and Rhino sinks require. Because one record owns two parts, a bolt or
boolean-cut that names a double-angle member is refused rather than bound to one
leg, and a weld that names one is left out (see above). `tee` remains explicitly
unsupported.

A canonical `xsection.shape:"angle"` is built **mirrored**, because Tekla's
parametric `L h*b*t` seats its vertical leg on +X where the canonical descriptor
puts it on -X. The sink reverses the member's axis — the only way to mirror a
section in Tekla — and carries the matching roll, so the finished part matches
what `viewer-3d`, the IFC sink and Rhino draw. Its row therefore carries
`reversedAxis`, saying that the native part's own from→to is the reverse of the
authored axis and so is what its `nativeRotation` and `nativeRotationOffset` are
measured against; `rot` keeps its usual meaning, the authored canonical roll.
The seating is proved before commit rather than assumed. Every angle's inserted
solid is checked for its heel being on the canonical side and for its bounding
box matching the descriptor's leg lengths — the second is what holds a catalog
profile, whose fillets rule out a vertex comparison but leave its envelope
nominal, so a descriptor cannot resolve to a differently sized catalog angle and
commit. One whose resolved profile is exactly the sharp-corner parametric `L`
the descriptor implies is additionally compared vertex for vertex against the
canonical section. A catalog seated or sized differently therefore fails the bake
instead of committing a wrong member. A wrong leg *thickness* on a catalog
profile stays out of reach, since `t` does not move the envelope.

Its `xsection` envelope must agree with the authored `section` exactly as the IFC
and Rhino sinks require, and `section.w` and `section.d` must both be present and
numeric for that comparison to mean anything — a half-written `section` is
refused rather than quietly skipping the check. A present but malformed `angle`
descriptor (a non-positive dimension, or a `t` that leaves no leg) likewise fails
its record as `invalid-geometry` rather than baking the authored profile
unchecked, exactly as `double-angle` does. Single angles baked before
this change were built unmirrored, so an existing bake must be re-run to pick up
the correct hand.


## A profile the model does not carry (#3312)

A profile that is not in Tekla's catalogue no longer aborts the batch. Tekla cannot hold
an unknown profile string through the Open API — `Insert()` and `Modify()` both return
false for it — so a plain `member`/`line`/`box` record (and a single angle) whose every
candidate profile is verifiably absent from both the library and the parametric grammar
is created as a **profile-less line**: a zero-size `ROD0` part on its exact axis. The
person selects it in Tekla and gives it a profile.

The requested designation is kept on the part: in the `AWARE_REQUESTED_PROFILE` user
property, read back before any prior set is retired, or — when that cannot be written —
in the part's Name. Ownership fields `USER_FIELD_1..4` are untouched. The line has its
own read-back path (GUID, ownership tags, profile `ROD0`, axis endpoints); it does not go
through the solid-vertex or roll verification, because a zero-size section has none.

The receipt vocabulary is host-neutral so other bridges can follow. The row stays
`status: "emitted"` and adds:

| Field | Meaning |
|---|---|
| `profile` | what was built (`ROD0`), like every row: the profile Tekla resolved |
| `profileResolution` | `"placeholder-line"` (absent on an ordinary row = native) |
| `requestedProfile` / `nativeProfile` | what was asked for / what was built (`ROD0`, the same as `profile`) |
| `warning` | `profile-not-in-catalogue` (found absent) or `profile-sent-as-line` (the element asked for it) |

`warnings[]` carries one entry per line with the same codes plus the two profile fields,
and `profileLines` counts them. An element may state its intent in `meta.profilePolicy`:
`"line"` goes straight to the line (the reviewed choice, even if the catalogue changed);
`"native"` never degrades — a rejected insert fails the batch with its real cause;
absent, a verified-absent profile falls back with the warning above. A thrown error, or a
name that IS in the catalogue but whose insert Tekla rejects, is still a failure
(`materialization-failed`, everything rolled back).

## A member's own labels (#818)

A `member`, `line` or `box` may carry its own labels in `meta`, under the same rules the
IFC writer applies (`aware render ifc`), so a record's labels are accepted or refused identically by
every sink that builds that record:

- `meta.description`: a string of 1..256 UTF-8 bytes with no C0 or DEL control characters.
- `meta.properties`: `{name, properties}`. The name and every key match
  `^[A-Za-z][A-Za-z0-9_]{0,63}$`; the name may not start with `Pset_` or `Qto_` in any case;
  the set holds 1..16 string values of at most 255 UTF-8 bytes each.

A malformed label fails that record with `invalid-member-label` and a message naming the
member and the rule, before anything is written, and so aborts the batch like any other
preflight failure. `meta.profile` is untouched by either label: it stays exactly the
catalogue key.

The receipt claims only what was written and read back unchanged. An emitted row gains
`description: true` and `propertySet: "<name>"` for what landed, and `labelsNotWritten:
[{field, reason}]` for anything that was sent and did not; each of those also appears in
`warnings[]` as a `member-label-not-written` row. A property set is all or nothing: if one
of its values does not land, the values already written are removed again.

In Tekla:

- The description goes in the part's **Comment** (the `comment` user property).
- Each property becomes a **UDA named by its key**, written and read back through
  `SetUserProperty`/`GetUserProperty`: the same route this sink already uses for its
  ownership stamps and `AWARE_REQUESTED_PROFILE`. Tekla's UDA namespace is flat, so the set's
  name is not stored in the model; the receipt reports it as `propertySet`.
- A key that names a UDA the bake owns (`USER_FIELD_1`..`USER_FIELD_4`, `comment`,
  `AWARE_REQUESTED_PROFILE`, compared without case) is never overwritten: the set is reported
  not written, naming that key.
- A double angle's two legs both carry the labels, and a value counts as written only when
  every part reads it back whole. A value Tekla shortens (string UDAs are capped by the
  environment's UDA definitions) is removed again and reported, for example `read back as 20
  of its 52 bytes`.

## User attributes

With the `tekla.host-code-page/1` command capability, the bridge receipt
includes `ansi_code_page`, `ansi_code_page_name` and
`ansi_code_page_is_utf8` alongside `result`. These fields describe the
machine running the bridge and Tekla. The bridge measures them with Win32
`GetACP`, the same way as [model-info](model-info.md). The name is the .NET
`WebName` when available. With code page 65001 (UTF-8), ANSI conversion
preserves all Unicode characters.

The `tekla.bake-scene.typed-udas/1` command capability describes this
optional scene shape. The scene-level `udasVersion` defaults to `1` and accepts
numeric values equal to 1, such as `1.0`. Add
`udas` to any record that the sink materializes, including a bolt operation
whose children share its native object. For example, on an element:

```json
{
  "udas": [
    {"name": "REVIEW_MARK", "type": "string", "value": "A-17"},
    {"name": "REVIEW_COUNT", "type": "int", "value": 0},
    {"name": "REVIEW_WEIGHT", "type": "double", "value": 1.25},
    {"name": "REVIEW_NOTES", "type": "string", "longText": true, "value": "Full text"},
    {"name": "REVIEW_DATA", "type": "dynamic-string", "value": "{\"state\":\"reviewed\"}"}
  ]
}
```

Names must be nonempty, trimmed strings without control characters. Integers
must fit a signed 32-bit value. Doubles must be finite JSON numbers. Send long
text and serialized JSON as `dynamic-string`, or mark a string with
`longText: true`. The bridge sends the entire string and verifies an exact
read-back. A plain string goes to `SetUserProperty` whole. If Tekla returns a
shorter value, the receipt reports a mismatch.

Ownership stamps, Comment, the requested-profile stamp and authored member
label keys take precedence. Names are compared case-insensitively across types.
When two user entries target the same name on the same GUID, both are reserved,
even when they came from different records. A double angle receives each
attribute on both legs. If any target write or read-back fails, the bridge
attempts to clear that attribute on every target using the empty string.
The value and each target report `cleared` based on the clear setter's return
value. A failed clear includes a target-level `clearError`.

A record with attributes has a `udas` array in its receipt. Each entry gives
the input `index`, `name`, `type` and `status` of `written`, `reserved` or
`failed`. Reserved and failed values include a `code` and `error`. An attempted
write has `targets` with each native GUID and its outcome. A successful bake may
contain failed user values. Setters returning false, exceptions and read-back
mismatches are reported separately. Each mismatch includes the target's
`storedValue` as observed before clearing. A text mismatch carries
`text-folded-by-code-page` only if Windows' best-fit round trip through the
reported ANSI code page exactly reproduces the observed string. The target
still has status `failed`, and the value receipt carries the code of its
first failed target. Other mismatches carry `read-back-mismatch`. Read-back
occurs on a fresh select by GUID. If a setter accepts an
empty string or integer zero and the getter returns false, the target and the
successful value receipt carry `written-unverified-empty`. A written receipt is
published after the bake commits.

For import, the bridge's read-mode `exec` can select the model object by GUID
and call `GetDynamicStringProperty` directly. Check the boolean before consuming
the value, including when the value is empty. For example, with `guid` and
`name` supplied in the script arguments:

```csharp
var target = ((Model)model).SelectModelObject(new Identifier(Guid.Parse((string)args["guid"])));
string value = "";
bool found = target != null && target.GetDynamicStringProperty((string)args["name"], ref value);
return new { found, value = found ? value : null };
```

The bridge enforces the input ranges above. Tekla-specific name and string
limits, Unicode behavior, zero and empty getter behavior, double read-back
tolerance, and handling of undefined or read-only UDAs still need live
measurement on supported versions. The bridge compares doubles exactly. The
live checks also need
10 kB and 100 kB dynamic round trips and persistence after save/reopen and copy.

## Guarded UDA mutations (#934)

Check for the separate `tekla.bake-scene.uda-mutations/1` command capability
before sending a guarded mutation. Send the scene with its original
`meta.sourceId`, the target record and its usual scene context. Put the
mutation in that record's `udas` array. Use a separate request for ordinary
typed UDA writes. A scene containing mutations takes the in-place path and
creates or retires zero objects.

```json
{
  "name": "REVIEW_MARK",
  "type": "string",
  "mutation": "clear",
  "expectModel": "C:\\TeklaModels\\QA",
  "expectGuid": "e8c5c936-68d9-494c-b43c-54f15124e304",
  "expectValueSha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
}
```

All three preconditions are required. `expectModel` is the canonical model
directory path used by `expectedModelPath`, compared case-insensitively.
`expectGuid` is the exact native GUID from the previous bake. For a double
angle, supply the GUID of the individual leg you intend to change. The bridge
checks the GUID against the source and owning record's stamps.
`expectValueSha256` is the lowercase hexadecimal SHA-256 of the current
stored string's UTF-8 bytes (`abc` in the example). Include all whitespace
exactly as read. The usual ownership and name reservations apply.

- `clear` uses `SetUserProperty(name, "")` for plain `string` entries. The
  receipt is `cleared` only when a fresh getter on that GUID returns an
  exact empty string. Dynamic strings (including `longText: true`), `int`
  and `double` return `failed` with code `cannot-clear` (#910).
- `overwrite` requires `type: "dynamic-string"` (or `type: "string"`
  with `longText: true`) and `overwrite: " "` containing exactly one ASCII
  space. The receipt is `overwritten-with-space` only when a fresh getter
  on that GUID returns exactly one space.

A malformed entry returns `failed` with code `invalid-uda`. A precondition
mismatch returns `skipped` with code `model-mismatch`, `target-missing`
or `value-changed`. A failed setter or read-back reports `failed` with
`storedValue` from the exact target when observable, or `null` if
unavailable. The bridge publishes successful mutation receipts after the
commit succeeds. If the commit cannot be confirmed it reports
`commit-state-uncertain`.
