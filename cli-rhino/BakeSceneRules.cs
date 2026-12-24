using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Nodes;

namespace AwareRhino;

/// <summary>
/// Host-neutral validation and identity rules for <c>bake-scene</c>. Rhino is
/// still treated as an untrusted execution boundary, so the embedded Python
/// repeats the geometry checks before it mutates the active document.
/// </summary>
internal static class BakeSceneRules
{
    internal const string SourceIdKey = "AWARE.BAKE.SOURCE_ID";
    internal const string RecordIdKey = "AWARE.BAKE.RECORD_ID";
    internal const string SceneHashKey = "AWARE.BAKE.SCENE_HASH";
    internal const string MarkerKey = "AWARE.BAKE.MARKER";
    internal const string LegacyMarkerPrefix = "AWARE_BAKE_V1:";
    internal const string MarkerPrefix = "AWARE_BAKE_V2:";
    internal const string LayerName = "AWARE";

    internal sealed class Preflight
    {
        internal string SourceId { get; set; } = "";
        internal string SceneHash { get; set; } = "";
        internal JsonArray Supported { get; } = [];
        internal JsonArray Failed { get; } = [];
        internal JsonArray Unsupported { get; } = [];
        internal bool Ok => Failed.Count == 0;
    }

    internal sealed record RhinoInstance(string RhinoId, int Pid, string Version, string ActiveDoc);

    internal sealed record TargetResult(RhinoInstance? Instance, string? Error)
    {
        internal bool Ok => Instance is not null && Error is null;
    }

    internal static JsonObject Row(string id, string kind, string status, string? code = null, string? message = null)
    {
        var row = new JsonObject
        {
            ["id"] = id,
            ["kind"] = kind,
            ["status"] = status,
        };
        if (!string.IsNullOrEmpty(code)) row["code"] = code;
        if (!string.IsNullOrEmpty(message)) row["message"] = message;
        return row;
    }

    internal static JsonObject Envelope(Preflight pf)
        => new()
        {
            ["ok"] = false,
            ["sourceId"] = pf.SourceId,
            ["sceneHash"] = pf.SceneHash,
            ["emitted"] = new JsonArray(),
            ["failed"] = pf.Failed.DeepClone(),
            ["unsupported"] = pf.Unsupported.DeepClone(),
            ["warnings"] = new JsonArray(),
        };

    internal static bool IsValidId(string? id)
    {
        if (string.IsNullOrWhiteSpace(id) || id != id.Trim()) return false;
        if (Encoding.UTF8.GetByteCount(id) > 256) return false;
        return id.All(c => (c >= ' ' && c != '\u007f'));
    }

    internal static bool IsOwnershipMarker(string? marker)
    {
        if (marker is null || marker.Length != MarkerPrefix.Length + 64)
            return false;
        var prefixOk = marker.StartsWith(MarkerPrefix, StringComparison.Ordinal)
                       || marker.StartsWith(LegacyMarkerPrefix, StringComparison.Ordinal);
        return prefixOk && marker.AsSpan(MarkerPrefix.Length).ToArray()
            .All(c => (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'));
    }

    internal static string BuildMarker(string materializationHash)
        => MarkerPrefix + materializationHash;

    internal static string ComputeMaterializationHash(JsonNode scene, string hostVersion)
    {
        var payload = scene.ToJsonString() + "\0rhino\0" + hostVersion
                      + "\0" + CrossSectionProfile.GeometryRevision;
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(payload))).ToLowerInvariant();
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
        var units = Str(meta, "units").Trim();
        pf.SourceId = Str(meta, "sourceId").Trim();
        pf.SceneHash = Str(meta, "sceneHash").Trim();
        if (units.Length > 0 && !units.Equals("mm", StringComparison.OrdinalIgnoreCase))
            pf.Failed.Add(Row("scene", "scene", "failed", "unsupported-units",
                "Rhino bake-scene accepts only a canonical millimetre scene"));
        if (pf.SourceId.Length == 0)
            pf.Failed.Add(Row("scene", "scene", "failed", "missing-source-id", "scene.meta.sourceId is required"));
        if (pf.SceneHash.Length == 0)
            pf.Failed.Add(Row("scene", "scene", "failed", "missing-scene-hash", "scene.meta.sceneHash is required"));

        var seen = new HashSet<string>(StringComparer.Ordinal);
        var supported = new List<(string Id, string Kind)>();

        var elements = Collection(scene, "elements", pf);
        if (elements is not null)
        {
            foreach (var raw in elements)
            {
                if (raw is not JsonObject element)
                {
                    pf.Failed.Add(Row("scene", "element", "failed", "invalid-record", "element must be an object"));
                    continue;
                }
                var id = Str(element, "id");
                var kind = Str(element, "kind").Trim().ToLowerInvariant();
                if (kind.Length == 0) kind = "member";
                // A rejected id withholds this element's OWN row, but never its
                // nested collection: the descendants have ids of their own, and
                // skipping them drops them from the receipt and — worse — from
                // `seen`, so a duplicate hiding under a bad parent escapes
                // detection until the parent is fixed (#327). Same rule already
                // applied one level lower, to a rejected bolt instance and its
                // holeEffects (#326).
                var accepted = AcceptId(id, kind, pf, seen);
                if (accepted)
                {
                    if (kind == "member")
                    {
                        supported.Add((id, kind));
                        var profile = ValidateMember(element, id, pf);
                        var supportedRow = new JsonObject { ["id"] = id, ["kind"] = kind };
                        if (profile is not null) supportedRow["profile"] = profile.ToJson();
                        var labels = ValidateLabels(element, id, pf);
                        if (labels is not null) supportedRow["labels"] = labels;
                        pf.Supported.Add(supportedRow);
                    }
                    else
                    {
                        pf.Unsupported.Add(Row(id, kind, "unsupported", "unsupported-kind",
                            kind == "extrusion"
                                ? "element kind extrusion (a wall, slab, footing or extruded shape) is not supported by the Rhino bake yet; it is reported here and nothing is drawn instead"
                                : "element kind is not supported by the Rhino member sink"));
                    }
                }

                if (kind == "plate")
                {
                    AddChildren(element, "holes", "opening", "plate hole", pf, seen);
                    AddChildren(element, "edgePreparations", "edge-preparation", "plate edge preparation", pf, seen);
                }
                else if (kind is "member" or "line" or "box")
                {
                    // Only a `member` is drawn here; under the other two the parent is what is missing.
                    AddChildren(element, "endPreparations", "edge-preparation", "member end preparation", pf, seen,
                        kind == "member" ? preparationId => EndPreparationRow(id, preparationId) : null);
                }
            }
        }

        var operations = Collection(scene, "operations", pf);
        if (operations is not null)
        {
            foreach (var raw in operations)
            {
                if (raw is not JsonObject operation)
                {
                    pf.Failed.Add(Row("scene", "operation", "failed", "invalid-record", "operation must be an object"));
                    continue;
                }
                var id = Str(operation, "id");
                var kind = Str(operation, "kind").Trim().ToLowerInvariant();
                if (kind.Length == 0) kind = "operation";
                // Withhold only this operation's own row; still walk its instances (#327).
                if (AcceptId(id, kind, pf, seen))
                    pf.Unsupported.Add(Row(id, kind, "unsupported", "unsupported-operation",
                        "operation kind is not supported by the Rhino member sink"));
                if (kind == "bolt-array")
                {
                    if (operation["instances"] is JsonArray instances)
                    {
                        foreach (var instanceRaw in instances)
                        {
                            if (instanceRaw is not JsonObject instance)
                            {
                                pf.Failed.Add(Row(id, "bolt-instance", "failed", "invalid-record",
                                    "bolt instance must be an object"));
                                continue;
                            }
                            var instanceId = Str(instance, "id");
                            if (AcceptId(instanceId, "bolt-instance", pf, seen))
                                pf.Unsupported.Add(Row(instanceId, "bolt-instance", "unsupported",
                                    "unsupported-parent", "parent bolt array is unsupported"));
                            AddChildren(instance, "holeEffects", "opening", "bolt hole effect", pf, seen);
                        }
                    }
                    else if (operation.ContainsKey("instances"))
                        pf.Failed.Add(Row(id, "bolt-instance", "failed", "invalid-collection",
                            "bolt-array instances must be an array"));
                }
            }
        }

        var references = Collection(scene, "referenceSystems", pf);
        if (references is not null)
        {
            foreach (var raw in references)
            {
                if (raw is not JsonObject reference)
                {
                    pf.Failed.Add(Row("scene", "reference-system", "failed", "invalid-record",
                        "reference system must be an object"));
                    continue;
                }
                var id = Str(reference, "id");
                var kind = Str(reference, "kind").Trim().ToLowerInvariant();
                if (kind.Length == 0) kind = "reference-system";
                // Withhold only this system's own row; still walk axes + levels (#327).
                if (AcceptId(id, kind, pf, seen))
                    pf.Unsupported.Add(Row(id, kind, "unsupported", "unsupported-reference-system",
                        "reference system kind is not supported by the Rhino member sink"));
                AddChildren(reference, "axes", "grid-axis", "grid axis", pf, seen);
                AddChildren(reference, "levels", "grid-level", "grid level", pf, seen);
            }
        }

        if (pf.Failed.Count > 0)
        {
            var failedIds = pf.Failed.OfType<JsonObject>()
                .Select(r => Str(r, "id")).ToHashSet(StringComparer.Ordinal);
            foreach (var item in supported)
                if (failedIds.Add(item.Id))
                    pf.Failed.Add(Row(item.Id, item.Kind, "failed", "batch-aborted",
                        "Batch was aborted because scene validation failed."));
        }
        return pf;
    }

    internal static JsonArray ParseInstances(string json)
        => JsonNode.Parse(json) as JsonArray
           ?? throw new InvalidOperationException("rhinocode list did not return a JSON array");

    internal static IReadOnlyList<RhinoInstance> ReadInstances(JsonArray raw)
    {
        var list = new List<RhinoInstance>();
        foreach (var item in raw.OfType<JsonObject>())
        {
            var id = Str(item, "pipeId");
            var version = Str(item, "processVersion");
            var activeDoc = ListInstancesActiveDoc(item["activeDoc"]);
            if (id.Length == 0 || version.Length == 0
                || item["processId"] is not JsonValue pv || !pv.TryGetValue<int>(out var pid))
                continue;
            list.Add(new RhinoInstance(id, pid, TrimVersion(version), activeDoc));
        }
        return list;
    }

    internal static TargetResult ResolveTarget(
        IReadOnlyList<RhinoInstance> all, string? rhinoId, int? hostPid, string? version)
    {
        rhinoId = string.IsNullOrWhiteSpace(rhinoId) ? null : rhinoId.Trim();
        version = string.IsNullOrWhiteSpace(version) ? null : version.Trim();

        IEnumerable<RhinoInstance> matches = all;
        if (rhinoId is not null) matches = matches.Where(i => i.RhinoId == rhinoId);
        if (hostPid is not null) matches = matches.Where(i => i.Pid == hostPid.Value);
        if (version is not null) matches = matches.Where(i => i.Version.StartsWith(version, StringComparison.Ordinal));
        var selected = matches.ToList();

        if (selected.Count == 1) return new(selected[0], null);
        if (selected.Count == 0)
        {
            var selectors = string.Join(", ", new[]
            {
                rhinoId is null ? null : $"rhino_id='{rhinoId}'",
                hostPid is null ? null : $"host_pid={hostPid}",
                version is null ? null : $"version='{version}'",
            }.Where(s => s is not null));
            return new(null, selectors.Length == 0
                ? "no Rhino Script Server session is available"
                : $"no Rhino Script Server session matches {selectors}");
        }

        return new(null,
            $"ambiguous target — {selected.Count} Rhino sessions match; pass exact rhino_id or host_pid "
            + $"(matches: {string.Join(", ", selected.Select(i => $"{i.Pid}/{i.RhinoId}"))})");
    }

    static CrossSectionProfile.Plan? ValidateMember(JsonObject element, string id, Preflight pf)
    {
        if (!Vec3(element["from"]) || !Vec3(element["to"]))
        {
            pf.Failed.Add(Row(id, "member", "failed", "invalid-geometry",
                "member requires finite from/to points in millimetres"));
            return null;
        }
        var from = (JsonArray)element["from"]!;
        var to = (JsonArray)element["to"]!;
        var length2 = Enumerable.Range(0, 3)
            .Select(i => Number(to[i]) - Number(from[i])).Sum(v => v * v);
        var section = element["section"] as JsonObject;
        var w = Number(section?["w"]);
        var d = Number(section?["d"]);
        if (!(length2 > 0) || !(w > 0) || !(d > 0))
        {
            pf.Failed.Add(Row(id, "member", "failed", "invalid-geometry",
                "member requires a non-zero axis and a positive section {w,d}; Rhino never invents a section"));
            return null;
        }
        var decoded = CrossSectionProfile.Decode(element, w, d);
        if (!decoded.Ok)
        {
            pf.Failed.Add(Row(id, "member", "failed", "invalid-xsection", decoded.Error));
            return null;
        }
        return decoded.Profile;
    }

    // ── A member's own labels (#818) ─────────────────────────────────────────
    // Rhino's carrier is object user text, the key/value pairs Rhino shows under
    // Properties > Attribute User Text. The description is one plain `Description`
    // key; each property is `<set name>.<key>`, so the set's name survives in the
    // model even though user text is a flat list. Set names and keys cannot
    // contain a dot, so neither can collide with the other, nor with a key of
    // three segments such as AWARE.BAKE.SOURCE_ID.

    /// <summary>The user-text key a member's description is written under.</summary>
    internal const string DescriptionKey = "Description";

    /// <summary>The user-text prefix bake-scene keeps its own stamps under.</summary>
    internal const string OwnPrefix = "AWARE";

    /// <summary>Validate the member's labels under the shared rules; on a malformed one add the
    /// refusal row (naming the member) and return null.</summary>
    static JsonObject? ValidateLabels(JsonObject element, string id, Preflight pf)
    {
        var error = AwareMemberLabels.Validate(id, AwareMemberLabels.FromJsonNode(element["meta"]), out var labels);
        if (error is not null)
        {
            pf.Failed.Add(Row(id, "member", "failed", AwareMemberLabels.RefusalCode, error));
            return null;
        }
        return LabelPlan(labels);
    }

    /// <summary>
    /// What the in-Rhino materializer writes for one member, as plain JSON: `description` {key,
    /// value}, `properties` {name, entries: [[user-text key, value], ...]} in key order, and
    /// `notWritten` [{field, reason}] for a label this sink knows up front it cannot write. Null
    /// when the member sent no labels.
    /// </summary>
    internal static JsonObject? LabelPlan(AwareMemberLabelSet labels)
    {
        if (labels.IsEmpty) return null;
        var plan = new JsonObject();
        if (labels.Description is not null)
            plan["description"] = new JsonObject { ["key"] = DescriptionKey, ["value"] = labels.Description };
        if (labels.PropertySetName is not null)
        {
            if (string.Equals(labels.PropertySetName, OwnPrefix, StringComparison.OrdinalIgnoreCase))
            {
                plan["notWritten"] = new JsonArray
                {
                    new JsonObject
                    {
                        ["field"] = AwareMemberLabels.PropertiesField,
                        ["reason"] = $"the set name `{labels.PropertySetName}` is the user-text prefix bake-scene keeps "
                                     + "its own stamps under (AWARE.BAKE.*, AWARE.PROFILE), so its keys could overwrite them",
                    },
                };
            }
            else
            {
                var entries = new JsonArray();
                foreach (var property in labels.Properties)
                    entries.Add(new JsonArray(labels.PropertySetName + "." + property.Key, property.Value));
                plan["properties"] = new JsonObject { ["name"] = labels.PropertySetName, ["entries"] = entries };
            }
        }
        return plan;
    }

    static bool Vec3(JsonNode? node)
        => node is JsonArray a && a.Count >= 3 && Enumerable.Range(0, 3).All(i => double.IsFinite(Number(a[i])));

    static double Number(JsonNode? node)
        => node is JsonValue v && v.TryGetValue<double>(out var d) ? d : double.NaN;

    static JsonArray? Collection(JsonObject scene, string key, Preflight pf)
    {
        if (!scene.ContainsKey(key)) return [];
        if (scene[key] is JsonArray a) return a;
        pf.Failed.Add(Row("scene", "scene", "failed", "invalid-collection", $"scene.{key} must be an array"));
        return null;
    }

    /// <param name="childRow">The row of a child whose parent IS drawn. Null when the parent is not.</param>
    static void AddChildren(JsonObject parent, string key, string kind, string label,
                            Preflight pf, HashSet<string> seen, Func<string, JsonObject>? childRow = null)
    {
        if (!parent.ContainsKey(key)) return;
        // The canonical scene reads a null list of preparations as none.
        if (kind == "edge-preparation" && parent[key] is null) return;
        if (parent[key] is not JsonArray children)
        {
            pf.Failed.Add(Row(Str(parent, "id"), kind, "failed", "invalid-collection",
                $"{label} collection must be an array"));
            return;
        }
        foreach (var raw in children)
        {
            if (raw is not JsonObject child)
            {
                pf.Failed.Add(Row(Str(parent, "id"), kind, "failed", "invalid-record",
                    $"{label} must be an object"));
                continue;
            }
            var id = Str(child, "id");
            if (AcceptId(id, kind, pf, seen))
                pf.Unsupported.Add(childRow is not null
                    ? childRow(id)
                    : Row(id, kind, "unsupported", "unsupported-parent",
                        "parent record is unsupported by the Rhino member sink"));
        }
    }

    /// <summary>The row of a bevelled member end: the member is drawn, the bevel is not.</summary>
    static JsonObject EndPreparationRow(string memberId, string preparationId)
    {
        var row = Row(preparationId, "edge-preparation", "unsupported", "unsupported-end-preparation",
            $"end preparation `{preparationId}` on member `{memberId}` is not made: the Rhino bake does not bevel member ends, and this one stays square");
        row["parentId"] = memberId;
        return row;
    }

    static bool AcceptId(string id, string kind, Preflight pf, HashSet<string> seen)
    {
        if (!IsValidId(id))
        {
            pf.Failed.Add(Row(id.Length == 0 ? "scene" : id, kind, "failed", "invalid-id",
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

    internal static string TrimVersion(string full)
    {
        var parts = full.Split('.');
        return parts.Length >= 2 ? $"{parts[0]}.{parts[1]}" : full;
    }

    static string Str(JsonObject? obj, string key)
        => obj?[key] is JsonValue v && v.TryGetValue<string>(out var s) ? s ?? "" : "";

    static string ListInstancesActiveDoc(JsonNode? node)
    {
        if (node is JsonValue value && value.TryGetValue<string>(out var text))
            return text ?? "";
        if (node is JsonObject obj)
        {
            var location = Str(obj, "location");
            return location.Length > 0 ? location : Str(obj, "title");
        }
        return "";
    }
}
