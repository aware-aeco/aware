// `bake-scene` verb: materialize a canonical millimetre scene as source-owned
// SketchUp groups — the SketchUp sink for the same host-neutral scene cli-tekla
// bakes into native Tekla parts.
//
// Division of labour with the Ruby (BakeSceneScript.rb):
//
//   here   scene envelope, id rules, kind classification, the ownership
//          vocabulary, the materialization hash. All host-independent, so it is
//          proved by unit tests and refused BEFORE a socket is even opened —
//          the sidecar's version of Tekla's "complete trust-boundary validation
//          before the first Insert".
//   Ruby   geometry, the groups, the ownership stamps, the retirement scan, and
//          the single start_operation/commit_operation that makes a whole drop
//          one SketchUp Undo.
//
// The receipt is the same vocabulary the Tekla sink emits:
// {ok, emitted[], failed[], unsupported[], warnings[]} with rows shaped
// {id, kind, status, code?, message?}.

using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace AwareSketchup.Verbs;

internal static class BakeScene
{
    public const string Verb = "bake-scene";

    /// <summary>
    /// A bake runs inline on SketchUp's main thread and a big scene legitimately
    /// takes a while, so the sidecar waits two minutes before giving up on the
    /// socket. Since bridge 0.35.0 this is the ONLY timeout in play — the bridge's
    /// old 90s watchdog is gone (it answered from a background thread it could not
    /// use to stop the script, so it only ever released the caller early).
    /// </summary>
    public const int DefaultTimeoutMs = 120_000;

    /// <summary>
    /// What to say when the bake may or may not have landed. A timeout does not mean
    /// nothing happened: the materializer runs on SketchUp's main thread and cannot be
    /// interrupted, so it may reach commit_operation after the caller has given up.
    /// Reporting a plain failure would assert an untouched model we have not checked.
    /// </summary>
    internal const string UnknownOutcomeGuidance =
        " — the materializer may still be running on SketchUp's main thread, so the model may"
        + " or may not have received this bake. Check the model before deciding; re-running the"
        + " SAME scene under the same sourceId reconciles it (retire-and-replace) rather than"
        + " inserting a second copy.";

    public const double MillimetresPerInch = 25.4;

    /// <summary>
    /// SketchUp collapses geometry closer together than roughly 0.001 inch. A
    /// length that is perfectly legal in a millimetre scene can be degenerate
    /// here, which is why the check has to happen in inch space.
    /// </summary>
    public const double SketchupToleranceInches = 1.0e-3;

    /// <summary>Scene millimetres to SketchUp internal inches — the C# mirror of Ruby's <c>Numeric#mm</c>.</summary>
    internal static double MmToInches(double millimetres) => millimetres / MillimetresPerInch;

    /// <summary>SketchUp internal inches back to scene millimetres — the C# mirror of Ruby's <c>Length#to_mm</c>.</summary>
    internal static double InchesToMm(double inches) => inches * MillimetresPerInch;

    /// <summary>Element kinds the SketchUp sink materializes. Everything else is reported as `unsupported`, never dropped.</summary>
    internal static readonly string[] MaterializedKinds = { "member", "line", "box" };

    /// <summary>A scene `extrusion` (wall, slab, footing) is named explicitly: SketchUp does not draw one yet,
    /// and nothing is drawn instead.</summary>
    internal const string ExtrusionUnsupportedMessage =
        "element kind extrusion (a wall, slab, footing or extruded shape) is not supported by the SketchUp bake yet; it is reported here and nothing is drawn instead";

    // ── preflight ────────────────────────────────────────────────────────────

    /// <summary>Outcome of the host-independent scene validation.</summary>
    internal sealed class Preflight
    {
        public string SourceId { get; set; } = "";
        public string SceneHash { get; set; } = "";
        public string SceneName { get; set; } = "Steel from Drawings";

        /// <summary>`[{id, kind}]` in scene order — what the Ruby is asked to materialize.</summary>
        public JsonArray Supported { get; } = new();

        public JsonArray Failed { get; } = new();
        public JsonArray Unsupported { get; } = new();

        public bool Ok => Failed.Count == 0;
    }

    internal static JsonObject Row(string id, string kind, string status, string? code = null, string? message = null)
    {
        var row = new JsonObject
        {
            ["id"]     = id,
            ["kind"]   = kind,
            ["status"] = status,
        };
        if (!string.IsNullOrEmpty(code)) row["code"] = code;
        if (!string.IsNullOrEmpty(message)) row["message"] = message;
        return row;
    }

    /// <summary>
    /// An id must be trimmed, 1–256 UTF-8 bytes, free of control characters.
    /// Same rule as the Tekla sink, so one scene is accepted or refused
    /// identically by both hosts.
    /// </summary>
    internal static bool IsValidId(string? id)
    {
        if (string.IsNullOrWhiteSpace(id)) return false;
        if (id != id.Trim()) return false;
        if (Encoding.UTF8.GetByteCount(id) > 256) return false;
        foreach (var c in id)
            if (c < 32 || c == 127) return false;
        return true;
    }

    internal static Preflight Validate(JsonNode? sceneNode)
    {
        var pf = new Preflight();
        if (sceneNode is not JsonObject scene)
        {
            pf.Failed.Add(Row("scene", "scene", "failed", "invalid-scene", "scene must be an object"));
            return pf;
        }

        var meta = scene["meta"] as JsonObject;
        var name = Str(meta, "name").Trim();
        if (name.Length > 0) pf.SceneName = name;
        var units = Str(meta, "units").Trim();
        pf.SourceId = Str(meta, "sourceId").Trim();
        pf.SceneHash = Str(meta, "sceneHash").Trim();

        var elements   = ReadCollection(scene, "elements", pf);
        var operations = ReadCollection(scene, "operations", pf);
        var references = ReadCollection(scene, "referenceSystems", pf);

        if (units.Length > 0 && !units.Equals("mm", StringComparison.OrdinalIgnoreCase))
            pf.Failed.Add(Row("scene", "scene", "failed", "unsupported-units",
                "SketchUp bake-scene accepts only millimetres"));
        if (string.IsNullOrWhiteSpace(pf.SourceId))
            pf.Failed.Add(Row("scene", "scene", "failed", "missing-source-id",
                "scene.meta.sourceId is required"));
        if (string.IsNullOrWhiteSpace(pf.SceneHash))
            pf.Failed.Add(Row("scene", "scene", "failed", "missing-scene-hash",
                "scene.meta.sceneHash is required"));

        // Ids are unique across the WHOLE scene, not per collection — the receipt
        // addresses every record by id alone, so a collision would make two rows
        // indistinguishable to the caller.
        //
        // Nested records are classified too. A plate's holes and edge preparations, a member's end
        // preparations, a bolt array's instances and the hole effects inside each one, a grid's axes
        // and levels are all addressable records with their own ids — exactly the set the Tekla sink
        // accounts for. Leaving them out is not a smaller receipt, it is an unreconcilable one: a bake that cannot
        // say what it did with every record cannot prove WHICH scene the model now holds, and this
        // bake is retire-and-replace keyed on that identity. Which collections a record carries is
        // decided by its KIND, so that no row is invented for an id the canonical scene never
        // declared either.
        var seen = new HashSet<string>(StringComparer.Ordinal);
        Classify(elements, "element", "member", MaterializedKinds, "unsupported-kind",
            "element kind is not supported by the SketchUp sink", pf, seen,
            (record, kind) =>
            {
                if (Array.IndexOf(MaterializedKinds, kind) >= 0)
                    ClassifyNested(record, "endPreparations", "edge-preparation", null, null, pf, seen,
                        preparationId => EndPreparationRow(Str(record, "id"), preparationId));
                if (kind != "plate") return;
                ClassifyNested(record, "holes", "opening", null, null, pf, seen);
                ClassifyNested(record, "edgePreparations", "edge-preparation", null, null, pf, seen);
            },
            (record, id, kind, supported) => PlanLabels(record, id, kind, supported, pf));
        Classify(operations, "operation", "operation", Array.Empty<string>(), "unsupported-operation",
            "operation kind is not supported by the SketchUp sink", pf, seen,
            (record, kind) =>
            {
                if (kind == "bolt-array")
                    ClassifyNested(record, "instances", "bolt-instance", "holeEffects", "opening", pf, seen);
            });
        Classify(references, "reference-system", "reference-system", Array.Empty<string>(), "unsupported-reference-system",
            "reference system kind is not supported by the SketchUp sink", pf, seen,
            (record, _) =>
            {
                ClassifyNested(record, "axes", "grid-axis", null, null, pf, seen);
                ClassifyNested(record, "levels", "grid-level", null, null, pf, seen);
            });

        if (pf.Failed.Count > 0)
            AppendBatchAborted(pf, "Batch was aborted because scene identity or envelope validation failed.");

        return pf;
    }

    static JsonArray ReadCollection(JsonObject scene, string key, Preflight pf)
    {
        if (!scene.ContainsKey(key)) return new JsonArray();
        if (scene[key] is JsonArray array) return array;
        pf.Failed.Add(Row("scene", "scene", "failed", "invalid-collection", $"scene.{key} must be an array"));
        return new JsonArray();
    }

    /// <param name="classifyNested">Classifies the records nested inside this one, given the parent
    /// object and its kind.</param>
    /// <param name="onSupported">Called with (record, id, kind, supported row) for each record this
    /// sink will materialize, so it can be checked further and its row given what the Ruby needs.</param>
    static void Classify(JsonArray records, string recordLabel, string defaultKind,
                         string[] materialized, string unsupportedCode, string unsupportedMessage,
                         Preflight pf, HashSet<string> seen, Action<JsonObject, string> classifyNested,
                         Action<JsonObject, string, string, JsonObject>? onSupported = null)
    {
        foreach (var raw in records)
        {
            if (raw is not JsonObject record)
            {
                pf.Failed.Add(Row("scene", recordLabel, "failed", "invalid-record", $"{recordLabel} must be an object"));
                continue;
            }

            var id = Str(record, "id");
            var kind = Str(record, "kind").ToLowerInvariant();
            if (kind.Length == 0) kind = defaultKind;

            // A rejected id withholds this record's OWN row, but never its nested
            // collection. Those records have ids of their own: skipping them drops
            // them from the receipt and from `seen`, so a duplicate hiding beneath a
            // bad parent stays invisible until the parent is fixed (#327). This is
            // exactly the rule ClassifyNested already applies one level lower, to a
            // rejected bolt instance and its holeEffects (#326).
            if (AcceptId(id, kind, pf, seen))
            {
                if (Array.IndexOf(materialized, kind) >= 0)
                {
                    var supported = new JsonObject { ["id"] = id, ["kind"] = kind };
                    onSupported?.Invoke(record, id, kind, supported);
                    pf.Supported.Add(supported);
                }
                else
                    pf.Unsupported.Add(Row(id, kind, "unsupported", unsupportedCode,
                        recordLabel == "element" && kind == "extrusion" ? ExtrusionUnsupportedMessage : unsupportedMessage));
            }

            classifyNested(record, kind);
        }
    }

    /// <summary>
    /// Give every record in a nested collection its own receipt row.
    ///
    /// None of them are materialized by this sink — nor is their parent (a plate, a bolt array, a
    /// grid), except a member, which is drawn with square ends — so they are reported `unsupported`,
    /// which is an honest answer that lets the bake proceed. Being ABSENT is the one thing they may not be.
    /// </summary>
    /// <param name="grandchildProperty">A collection nested one level deeper inside each child — a
    /// bolt instance's `holeEffects`. Null when the child carries none.</param>
    /// <param name="childRow">The row of a child whose parent IS drawn. Null when the parent is not.</param>
    static void ClassifyNested(JsonObject parent, string property, string childKind,
                               string? grandchildProperty, string? grandchildKind,
                               Preflight pf, HashSet<string> seen, Func<string, JsonObject>? childRow = null)
    {
        if (!parent.ContainsKey(property)) return;
        // The canonical scene reads a null list of preparations as none.
        if (childKind == "edge-preparation" && parent[property] is null) return;
        if (parent[property] is not JsonArray children)
        {
            pf.Failed.Add(Row(Str(parent, "id"), childKind, "failed", "invalid-collection",
                $"{property} must be an array"));
            return;
        }
        foreach (var raw in children)
        {
            if (raw is not JsonObject child)
            {
                pf.Failed.Add(Row(Str(parent, "id"), childKind, "failed", "invalid-record",
                    $"{childKind} must be an object"));
                continue;
            }
            var id = Str(child, "id");
            if (AcceptId(id, childKind, pf, seen))
                pf.Unsupported.Add(childRow is not null
                    ? childRow(id)
                    : Row(id, childKind, "unsupported", "unsupported-parent",
                        "the parent record is not supported by the SketchUp sink"));
            // A rejected child id must NOT cost its grandchildren their rows. The hole effects under
            // a bolt instance are records in their own right: skipping them would leave valid ids
            // unclassified and — worse — let a duplicate among THEM go undetected. Both reference
            // sinks (cli-tekla, cli-rhino) walk them whatever the instance id did.
            if (grandchildProperty is not null)
                ClassifyNested(child, grandchildProperty, grandchildKind!, null, null, pf, seen);
        }
    }

    /// <summary>The row of a bevelled member end: the member is drawn, the bevel is not.</summary>
    static JsonObject EndPreparationRow(string memberId, string preparationId)
    {
        var row = Row(preparationId, "edge-preparation", "unsupported", "unsupported-end-preparation",
            $"end preparation `{preparationId}` on member `{memberId}` is not made: the SketchUp bake does not bevel member ends, and this one stays square");
        row["parentId"] = memberId;
        return row;
    }

    // ── a member's own labels (#818) ─────────────────────────────────────────
    //
    // SketchUp's carrier is the attribute dictionary. The description goes into the `AWARE`
    // dictionary this sink already stamps ownership into, under its own `description` key; the
    // property set becomes a dictionary of its own, named by the set, holding its keys as they are.
    // The rules are the IFC writer's, shared through cli-shared/AwareMemberLabels.cs; a malformed
    // label is refused here, before a socket is opened.

    /// <summary>The key, in <see cref="BakeSceneOwnership.DictionaryName"/>, a member's description is written under.</summary>
    internal const string DescriptionKey = "description";

    /// <summary>
    /// Validate a member's labels and put what the Ruby should write on its supported row as
    /// `labels`: `description` {dictionary, key, value}, `properties` {name, dictionary, entries:
    /// [[key, value], ...]} in key order, and `notWritten` [{field, reason}] for a label this sink
    /// knows up front it cannot write. A member that sent none gets no `labels`.
    /// </summary>
    static void PlanLabels(JsonObject record, string id, string kind, JsonObject supported, Preflight pf)
    {
        var error = AwareMemberLabels.Validate(id, AwareMemberLabels.FromJsonNode(record["meta"]), out var labels);
        if (error is not null)
        {
            pf.Failed.Add(Row(id, kind, "failed", AwareMemberLabels.RefusalCode, error));
            return;
        }
        var plan = LabelPlan(labels);
        if (plan is not null) supported["labels"] = plan;
    }

    internal static JsonObject? LabelPlan(AwareMemberLabelSet labels)
    {
        if (labels.IsEmpty) return null;
        var plan = new JsonObject();
        if (labels.Description is not null)
        {
            plan["description"] = new JsonObject
            {
                ["dictionary"] = BakeSceneOwnership.DictionaryName,
                ["key"] = DescriptionKey,
                ["value"] = labels.Description,
            };
        }
        if (labels.PropertySetName is not null)
        {
            var reserved = ReservedDictionary(labels.PropertySetName);
            if (reserved is not null)
            {
                plan["notWritten"] = new JsonArray
                {
                    new JsonObject
                    {
                        ["field"] = AwareMemberLabels.PropertiesField,
                        ["reason"] = $"the set name `{labels.PropertySetName}` is {reserved}",
                    },
                };
            }
            else
            {
                var entries = new JsonArray();
                foreach (var property in labels.Properties)
                    entries.Add(new JsonArray(property.Key, property.Value));
                plan["properties"] = new JsonObject
                {
                    ["name"] = labels.PropertySetName,
                    ["dictionary"] = labels.PropertySetName,
                    ["entries"] = entries,
                };
            }
        }
        return plan;
    }

    /// <summary>
    /// Why a property set may not be written into the attribute dictionary named after it, or null
    /// when it may. SketchUp dictionary names are case-sensitive, but the guard is not, so a near
    /// miss is never written beside the dictionary it imitates.
    /// </summary>
    internal static string? ReservedDictionary(string setName)
    {
        // The ownership dictionary: a set's keys could overwrite the stamps retire-and-replace reads.
        if (string.Equals(setName, BakeSceneOwnership.DictionaryName, StringComparison.OrdinalIgnoreCase))
            return "the attribute dictionary bake-scene keeps its ownership stamps in, so its keys could overwrite them";
        // SketchUp's own Dynamic Components dictionary: keys written there change how the group behaves.
        if (string.Equals(setName, "dynamic_attributes", StringComparison.OrdinalIgnoreCase))
            return "SketchUp's Dynamic Components dictionary, where its keys would change how the group behaves";
        return null;
    }

    /// <summary>Shared id gate: valid shape, and not already claimed anywhere in the scene.</summary>
    static bool AcceptId(string id, string kind, Preflight pf, HashSet<string> seen)
    {
        if (!IsValidId(id))
        {
            pf.Failed.Add(Row(string.IsNullOrEmpty(id) ? "scene" : id, kind, "failed", "invalid-id",
                "id must be unique, trimmed, 1-256 UTF-8 bytes, and contain no control characters"));
            return false;
        }
        if (!seen.Add(id))
        {
            pf.Failed.Add(Row(id, kind, "failed", "duplicate-id", "id is duplicated in the scene"));
            return false;
        }
        return true;
    }

    /// <summary>
    /// A refused batch reports on EVERY supported record, not just the one that
    /// broke — the caller must never have to guess whether an unmentioned record
    /// quietly landed.
    /// </summary>
    static void AppendBatchAborted(Preflight pf, string message)
    {
        var alreadyFailed = new HashSet<string>(StringComparer.Ordinal);
        foreach (var f in pf.Failed)
            if (f is JsonObject row && row["id"] is JsonValue v && v.TryGetValue<string>(out var id))
                alreadyFailed.Add(id);

        foreach (var s in pf.Supported)
        {
            if (s is not JsonObject supported) continue;
            var id = Str(supported, "id");
            if (!alreadyFailed.Add(id)) continue;
            pf.Failed.Add(Row(id, Str(supported, "kind"), "failed", "batch-aborted", message));
        }
    }

    internal static JsonObject Envelope(bool ok, JsonArray emitted, JsonArray failed,
                                        JsonArray unsupported, JsonArray warnings, Preflight? pf = null)
    {
        var envelope = new JsonObject
        {
            ["ok"] = ok,
        };
        if (pf is not null)
        {
            envelope["sourceId"] = pf.SourceId;
            envelope["sceneHash"] = pf.SceneHash;
        }
        envelope["emitted"] = emitted;
        envelope["failed"] = failed;
        envelope["unsupported"] = unsupported;
        envelope["warnings"] = warnings;
        return envelope;
    }

    // ── identity ─────────────────────────────────────────────────────────────

    /// <summary>
    /// Identifies one materialization: the exact scene plus the host that will
    /// realize it. It is stamped (as the ownership marker) onto every group the
    /// bake creates, so a later bake can tell its own prior output from anything
    /// else in the model.
    /// </summary>
    internal static string ComputeMaterializationHash(JsonNode scene, string? hostVersion)
    {
        var payload = "sketchup-scene-materializer-v1\0"
            + (hostVersion ?? "running-host")
            + "\0"
            + scene.ToJsonString(new JsonSerializerOptions { WriteIndented = false });
        var digest = SHA256.HashData(Encoding.UTF8.GetBytes(payload));
        return Convert.ToHexStringLower(digest);
    }

    internal static JsonObject BuildOwnership(string sourceId, string materializationHash) => new()
    {
        ["dictionary"]    = BakeSceneOwnership.DictionaryName,
        ["tag"]           = BakeSceneOwnership.TagName,
        ["sourceIdKey"]   = BakeSceneOwnership.SourceIdKey,
        ["recordIdKey"]   = BakeSceneOwnership.RecordIdKey,
        ["sceneHashKey"]  = BakeSceneOwnership.SceneHashKey,
        ["markerKey"]     = BakeSceneOwnership.MarkerKey,
        ["sourceId"]      = sourceId,
        ["marker"]        = BakeSceneOwnership.BuildMarker(materializationHash),
        ["markerPattern"] = BakeSceneOwnership.MarkerPattern,
    };

    /// <summary>
    /// Folds the sidecar's own `unsupported` rows into the bridge's result, so
    /// one receipt accounts for every record in the scene. Kinds the SketchUp
    /// sink cannot build are classified here and never reach the Ruby, so
    /// without this merge they would be silently absent from the receipt.
    /// </summary>
    internal static JsonNode? MergeUnsupported(JsonNode? result, JsonArray sidecarUnsupported)
    {
        if (sidecarUnsupported.Count == 0) return result;

        var merged = new JsonArray();
        foreach (var row in sidecarUnsupported)
            merged.Add(row?.DeepClone());

        if (result is not JsonObject body)
        {
            // The bridge answered with something other than a receipt object. Do
            // not drop the rows on the floor; hand back a receipt that carries
            // both them and whatever was returned.
            return new JsonObject
            {
                ["ok"] = false,
                ["emitted"] = new JsonArray(),
                ["failed"] = new JsonArray
                {
                    Row("scene", "scene", "failed", "invalid-record",
                        "the SketchUp bridge returned a non-object bake result"),
                },
                ["unsupported"] = merged,
                ["warnings"] = new JsonArray(),
                ["bridge_result"] = result?.DeepClone(),
            };
        }

        if (body["unsupported"] is JsonArray existing)
            foreach (var row in existing)
                merged.Add(row?.DeepClone());

        body["unsupported"] = merged;
        return body;
    }

    // ── verb ─────────────────────────────────────────────────────────────────

    /// <summary>
    /// Turn a bridge-level failure into an honest sentence.
    ///
    /// Most bridge faults mean the bake's rescue already ran abort_operation and the model is
    /// intact. A TIMEOUT answer does not — see <see cref="UnknownOutcomeGuidance"/>. Bridge 0.35.0
    /// no longer produces one (its watchdog is gone), but a SketchUp session that started before
    /// the fixed bridge was installed is still running 0.34.x and can still answer this way, so the
    /// branch stays.
    /// </summary>
    internal static string DescribeBridgeFailure(string? bridgeError)
    {
        var error = string.IsNullOrWhiteSpace(bridgeError)
            ? "bridge reported failure with no error message"
            : bridgeError!;
        var timedOut = error.Contains("timeout", StringComparison.OrdinalIgnoreCase)
                    || error.Contains("timed out", StringComparison.OrdinalIgnoreCase)
                    || error.Contains("watchdog", StringComparison.OrdinalIgnoreCase);
        if (!timedOut) return error;
        return error + UnknownOutcomeGuidance;
    }

    public static int Run(JsonNode? input, SketchupClient? clientOverride = null, int timeoutMs = DefaultTimeoutMs)
    {
        var sceneNode = input?["scene"];
        if (sceneNode is null)
        {
            Console.WriteLine(Receipts.ExecFail(
                "missing required field: scene (the canonical millimetre scene to bake into the model)",
                "", "", verb: Verb).ToJsonString());
            return 2;
        }

        var pf = Validate(sceneNode);
        if (!pf.Ok)
        {
            // Refused without opening a socket: the model is provably untouched.
            Console.WriteLine(Receipts.BakeResultFail(
                Envelope(false, new JsonArray(), pf.Failed, pf.Unsupported, new JsonArray(), pf),
                null, null, null, "").ToJsonString());
            return 2;
        }

        var sketchupId = Exec.TryStringOrNumber(input, "sketchup_id");
        var version    = Exec.TryString(input, "version");
        var label      = Exec.TryString(input, "label") ?? "";

        var client = clientOverride ?? new SketchupClient();

        // A version filter resolves by PREFIX and takes the first match, which is fine for a read
        // but not for this: bake-scene is retire-and-replace, so picking an arbitrary one of two
        // matching sessions would create members in one model and DELETE source-owned groups from
        // whichever happened to be enumerated first. `Resolve` already refuses to guess when no
        // filter is given; a filter that still matches several is the same ambiguity wearing a
        // filter, so it gets the same refusal. An explicit sketchup_id is always unambiguous.
        if (string.IsNullOrEmpty(sketchupId) && !string.IsNullOrEmpty(version))
        {
            var matching = client.ListInstances()
                .Where(i => i.Version.StartsWith(version!, StringComparison.Ordinal))
                .ToList();
            if (matching.Count > 1)
            {
                Console.WriteLine(Receipts.ExecFail(
                    $"ambiguous target — {matching.Count} SketchUp instances match version='{version}' "
                    + $"(pids: {string.Join(", ", matching.Select(i => i.Pid))}); "
                    + "pass sketchup_id=<pid> to say which model to bake into",
                    "", "", verb: Verb).ToJsonString());
                return 1;
            }
        }

        var inst = client.Resolve(sketchupId, version);
        if (inst is null)
        {
            var all = client.ListInstances();
            string msg = all.Count == 0
                ? "no SketchUp instance found; launch SketchUp and run `aware-sketchup --install-bridge` if you haven't yet"
                : !string.IsNullOrEmpty(sketchupId)
                    ? $"no SketchUp instance with sketchup_id='{sketchupId}'; running: [{string.Join(", ", all.Select(i => i.Pid))}]"
                    : !string.IsNullOrEmpty(version)
                        ? $"no SketchUp instance matches version='{version}'; running: [{string.Join(", ", all.Select(i => i.Version))}]"
                        : $"ambiguous target — {all.Count} SketchUp instances running; pass sketchup_id=<pid> in the request";
            Console.WriteLine(Receipts.ExecFail(msg, "", "", verb: Verb).ToJsonString());
            return 1;
        }

        // Hash against the host that will actually realize the scene, not the
        // caller's requested version — the marker has to identify what landed.
        var materializationHash = ComputeMaterializationHash(sceneNode, inst.Version);

        var request = new JsonObject
        {
            ["type"] = "exec",
            ["code"] = BakeSceneScript.Code,
            ["args"] = new JsonObject
            {
                ["scene"]               = sceneNode.DeepClone(),
                ["label"]               = label,
                ["supported"]           = pf.Supported.DeepClone(),
                ["ownership"]           = BuildOwnership(pf.SourceId, materializationHash),
                ["materializationHash"] = materializationHash,
            },
        };

        JsonNode response;
        try { response = client.SendRequest(inst.Port, request, timeoutMs); }
        catch (BridgeRequestNotDeliveredException nd)
        {
            // No connection was ever made, so the model is untouched — say so plainly
            // rather than hedging with the unknown-outcome guidance. Every failure from
            // the write onwards stays ambiguous and falls to the catches below.
            Console.WriteLine(Receipts.ExecFail(
                $"{nd.Message} — the scene never reached SketchUp, so the model is unchanged"
                + SketchupClient.StaleBridgeNote(inst),
                "", "", inst.Version, inst.Pid, inst.Pid.ToString(), Verb).ToJsonString());
            return 2;
        }
        catch (TimeoutException te)
        {
            // The request WAS fully handed over, so the bake may be running right now.
            Console.WriteLine(Receipts.ExecFail(
                $"timeout talking to SketchUp bridge on port {inst.Port}: {te.Message}"
                + UnknownOutcomeGuidance + SketchupClient.StaleBridgeNote(inst),
                "", "", inst.Version, inst.Pid, inst.Pid.ToString(), Verb).ToJsonString());
            return 2;
        }
        catch (Exception e)
        {
            // Same ambiguity: the request went out, then the socket broke while we waited,
            // and we cannot see whether the bridge had started materializing the scene.
            Console.WriteLine(Receipts.ExecFail(
                $"bridge I/O failed (port {inst.Port}, pid {inst.Pid}): {e.Message}"
                + UnknownOutcomeGuidance + SketchupClient.StaleBridgeNote(inst),
                e.StackTrace ?? "", "", inst.Version, inst.Pid, inst.Pid.ToString(), Verb).ToJsonString());
            return 2;
        }

        if (response is not JsonObject bridgeBody)
        {
            Console.WriteLine(Receipts.ExecFail(
                "bridge returned a non-object response", "", response.ToString() ?? "",
                inst.Version, inst.Pid, inst.Pid.ToString(), Verb).ToJsonString());
            return 2;
        }

        var stdoutLog = bridgeBody["stdout_log"]?.GetValue<string>() ?? "";
        bool dispatched = bridgeBody["ok"]?.GetValue<bool?>() ?? false;
        if (!dispatched)
        {
            // The Ruby raised outside its own rescue, or the bridge itself failed. Usually the
            // bake's rescue has already run abort_operation, so the model is intact.
            //
            // EXCEPT on the watchdog timeout. That answer comes from the bridge's own thread while
            // the materializer is still running on SketchUp's MAIN thread — which the bridge cannot
            // interrupt. The script may therefore reach commit_operation AFTER this reply, so
            // "failed" here does not mean "nothing happened", and a receipt implying an untouched
            // model would be a guess dressed as a fact. Say the outcome is unknown, and say what
            // makes it recoverable: a retry under the SAME sourceId reconciles rather than
            // duplicates, because the bake is retire-and-replace on that identity.
            //
            // The stale-bridge note belongs HERE too, and not only on the catches: a 0.34.x
            // watchdog answers at 90s, inside the client's 120s budget, so a stale session
            // lands in this branch rather than in a timeout — exactly the session the note
            // exists to diagnose. It is empty unless the session really is behind.
            Console.WriteLine(Receipts.ExecFail(
                DescribeBridgeFailure(bridgeBody["error"]?.GetValue<string>())
                + SketchupClient.StaleBridgeNote(inst),
                bridgeBody["stack"]?.GetValue<string>() ?? "",
                stdoutLog, inst.Version, inst.Pid, inst.Pid.ToString(), Verb).ToJsonString());
            return 2;
        }

        var result = MergeUnsupported(bridgeBody["result"], pf.Unsupported);
        bool baked = result is JsonObject r && (r["ok"]?.GetValue<bool?>() ?? false);
        if (!baked)
        {
            Console.WriteLine(Receipts.BakeResultFail(
                result, inst.Version, inst.Pid, inst.Pid.ToString(), stdoutLog).ToJsonString());
            return 2;
        }

        Console.WriteLine(Receipts.ExecOk(
            result, inst.Version, inst.Pid, inst.Pid.ToString(), stdoutLog, Verb).ToJsonString());
        return 0;
    }

    static string Str(JsonObject? obj, string key)
    {
        if (obj is null) return "";
        var node = obj[key];
        if (node is null) return "";
        try { return node.GetValue<string>(); }
        catch { return ""; }
    }
}
