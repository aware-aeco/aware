using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

namespace AwareTekla;

/// <summary>Model-free planning and receipts for version 1 of bake-scene UDAs.</summary>
public sealed class TeklaUserAttributeContract
{
    const string UnverifiedEmpty = "written-unverified-empty";
    readonly Dictionary<string, List<Value>> valuesById = new(StringComparer.Ordinal);
    readonly bool supportedVersion;

    sealed class Value
    {
        internal string? Name;
        internal string? Type;
        internal string? StorageType;
        internal object? Data;
        internal string? Error;
        internal bool IsMutation;
        internal string? Mutation;
        internal string? ExpectedModel;
        internal Guid ExpectedGuid;
        internal string? ExpectedHash;
    }

    public TeklaUserAttributeContract(IDictionary<string, object> scene) =>
        supportedVersion = !scene.TryGetValue("udasVersion", out var version)
            || version is 1 or 1L or 1d or 1f or 1m or 1u or 1ul
                or (short)1 or (ushort)1 or (byte)1 or (sbyte)1;

    public void AddRecord(string id, IDictionary<string, object> record)
    {
        var values = ParseRecord(record);
        if (values is { Count: > 0 }) valuesById.Add(id, values);
    }

    List<Value>? ParseRecord(IDictionary<string, object> record)
    {
        if (!record.TryGetValue("udas", out var raw)) return null;
        if (raw is not IList list) return new List<Value> { new() { Error = "udas must be an array" } };
        return list.Cast<object?>().Select(Parse).ToList();
    }

    Value Parse(object? raw)
    {
        if (raw is not IDictionary<string, object> entry)
            return new Value { Error = "UDA entry must be an object" };
        var value = new Value
        {
            Name = entry.TryGetValue("name", out var name) ? name as string : null,
            Type = entry.TryGetValue("type", out var type) ? type as string : null,
        };
        value.IsMutation = entry.TryGetValue("mutation", out var mutation);
        value.Mutation = mutation as string;
        entry.TryGetValue("value", out value.Data);
        bool hasMarker = entry.TryGetValue("longText", out var marker);
        value.StorageType = value.Type == "string" && marker is true ? "dynamic-string" : value.Type;
        if (!supportedVersion)
            value.Error = "unsupported udasVersion (expected 1)";
        else if (string.IsNullOrWhiteSpace(value.Name) || value.Name!.Trim() != value.Name
            || value.Name!.Any(char.IsControl))
            value.Error = "name must be a non-empty, trimmed string without control characters";
        else if (hasMarker && (marker is not bool || value.Type is not ("string" or "dynamic-string")))
            value.Error = "longText must be boolean and is allowed only for text values";
        else if (value.IsMutation)
            value.Error = ParseMutation(entry, value);
        else
            switch (value.Type)
            {
                case "string":
                case "dynamic-string":
                    if (value.Data is not string) value.Error = "value must be a string";
                    break;
                case "int":
                    if (value.Data is not int) value.Error = "value must be a signed 32-bit JSON integer";
                    break;
                case "double":
                    if (value.Data is int || value.Data is long)
                        value.Data = Convert.ToDouble(value.Data);
                    if (value.Data is not double d || double.IsNaN(d) || double.IsInfinity(d))
                        value.Error = "value must be a finite JSON number";
                    break;
                default:
                    value.Error = "type must be string, int, double or dynamic-string";
                    break;
            }
        return value;
    }

    static bool IsLowerHex(char c) => c is >= '0' and <= '9' or >= 'a' and <= 'f';

    static string? ParseMutation(IDictionary<string, object> entry, Value value)
    {
        if (value.Mutation is not ("clear" or "overwrite"))
            return "mutation must be clear or overwrite";
        if (value.Type is not ("string" or "int" or "double" or "dynamic-string"))
            return "type must be string, int, double or dynamic-string";
        if (!entry.TryGetValue("expectModel", out var model) || model is not string path
            || string.IsNullOrWhiteSpace(path))
            return "expectModel must be a non-empty Tekla model directory path";
        if (!entry.TryGetValue("expectGuid", out var guid) || guid is not string guidText
            || !Guid.TryParseExact(guidText, "D", out value.ExpectedGuid) || value.ExpectedGuid == Guid.Empty)
            return "expectGuid must be a non-empty native GUID in hyphenated form";
        if (!entry.TryGetValue("expectValueSha256", out var hash) || hash is not string digest
            || digest.Length != 64 || !digest.All(IsLowerHex))
            return "expectValueSha256 must be a 64-character lowercase SHA-256 hex string";
        try { value.ExpectedModel = TeklaSceneInputContract.CanonicalModelDirectoryPath(path.Trim()); }
        catch (Exception e) when (e is ArgumentException or NotSupportedException or System.IO.PathTooLongException)
        {
            return "expectModel must be a valid Tekla model directory path";
        }
        value.ExpectedHash = digest;

        if (entry.ContainsKey("value"))
            return "mutation entries cannot carry value";
        bool hasOverwrite = entry.TryGetValue("overwrite", out var overwrite);
        if (value.Mutation == "clear" && hasOverwrite)
            return "overwrite is allowed only with mutation: overwrite";
        if (value.Mutation == "overwrite" && (value.StorageType != "dynamic-string" || overwrite is not " "))
            return "overwrite requires a dynamic string and exactly one ASCII space";
        return null;
    }

    public bool HasMutations => valuesById.Values.Any(values => values.Any(value => value.IsMutation));

    /// <summary>Mutate existing GUIDs without entering the scene replacement or fold cleanup paths.</summary>
    public Dictionary<string, List<Dictionary<string, object>>> WriteMutations(
        Func<string> modelPath,
        Func<string, Guid, bool> matchesTarget,
        IReadOnlyDictionary<string, TeklaMemberLabels> labels,
        Func<Guid, string, string, object, bool> set,
        Func<Guid, string, string, object?> read)
    {
        bool mixed = valuesById.Values.Any(values => values.Any(value => !value.IsMutation));
        var claims = new Dictionary<(Guid, string), int>(new TeklaUdaReservation.TargetComparer());
        foreach (var value in valuesById.Values.SelectMany(values => values))
        {
            if (value.Error != null || !value.IsMutation) continue;
            var key = (value.ExpectedGuid, value.Name!);
            claims.TryGetValue(key, out int count);
            claims[key] = count + 1;
        }

        return valuesById.ToDictionary(record => record.Key, record => record.Value.Select((value, index) =>
        {
            if (value.Error != null) return Receipt(value, index, "failed", "invalid-uda", value.Error);
            if (mixed)
                return Receipt(value, index, "failed", "invalid-uda",
                    "send guarded UDA mutations separately from ordinary UDA writes");
            var guid = value.ExpectedGuid;
            var labelTargets = new Dictionary<Guid, TeklaMemberLabels>();
            if (labels.TryGetValue(record.Key, out var label)) labelTargets.Add(guid, label);
            var refusal = TeklaUdaReservation.UserRefusal(value.Name!, new[] { guid }, labelTargets, claims);
            if (refusal != null) return Receipt(value, index, "reserved", "reserved-target", refusal);
            if (value.Mutation == "clear" && value.StorageType != "string")
                return Receipt(value, index, "failed", "cannot-clear", value.StorageType == "dynamic-string"
                    ? "Tekla cannot clear dynamic strings; request a single-space overwrite explicitly"
                    : "Tekla has no verified clear route for " + value.StorageType + " UDAs");

            object? previous;
            try
            {
                string livePath = modelPath();
                if (string.IsNullOrWhiteSpace(livePath)
                    || !string.Equals(TeklaSceneInputContract.CanonicalModelDirectoryPath(livePath),
                        value.ExpectedModel, StringComparison.OrdinalIgnoreCase))
                    return Receipt(value, index, "skipped", "model-mismatch");
                if (!matchesTarget(record.Key, guid))
                    return Receipt(value, index, "skipped", "target-missing");
                previous = read(guid, value.Name!, value.StorageType!);
            }
            catch (Exception e)
            {
                return Receipt(value, index, "failed", "precondition-read-failed", e.Message);
            }

            // Supported mutations are text-only. Hash the exact storage string, including whitespace.
            if (previous is not string text || !string.Equals(HashText(text), value.ExpectedHash, StringComparison.Ordinal))
                return Receipt(value, index, "skipped", "value-changed");

            bool clear = value.Mutation == "clear";
            var target = WriteTarget(guid, value.Name!, value.StorageType!, clear ? "" : " ", set, read,
                ansiCodePage: null, requireExactReadBack: true);
            if ((string)target["status"] == "written")
                target["status"] = clear ? "cleared" : "overwritten-with-space";
            var receipt = Receipt(value, index, (string)target["status"],
                target.TryGetValue("code", out var code) ? (string)code : null,
                target.TryGetValue("error", out var error) ? (string)error : null);
            receipt["targets"] = new List<Dictionary<string, object>> { target };
            if (target.TryGetValue("storedValue", out var stored)) receipt["storedValue"] = stored;
            return receipt;
        }).ToList(), StringComparer.Ordinal);
    }

    static string HashText(string text)
    {
        using var sha = SHA256.Create();
        return BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(text))).Replace("-", "").ToLowerInvariant();
    }

    /// <summary>Resolve every target before writing, so aliases cannot overwrite each other.</summary>
    public Dictionary<string, List<Dictionary<string, object>>> Write(
        Func<string, IEnumerable<Guid>> resolve,
        IReadOnlyDictionary<Guid, TeklaMemberLabels> labels,
        Func<Guid, string, string, object, bool> set,
        Func<Guid, string, string, object?> read,
        int? ansiCodePage = null)
    {
        var targets = valuesById.Keys.ToDictionary(id => id, id => resolve(id).Distinct().ToArray(), StringComparer.Ordinal);
        var claims = new Dictionary<(Guid, string), int>(new TeklaUdaReservation.TargetComparer());
        foreach (var record in valuesById)
            foreach (var value in record.Value)
                if (value.Name is string name)
                    foreach (var guid in targets[record.Key])
                    {
                        var key = (guid, name);
                        claims.TryGetValue(key, out int count);
                        claims[key] = count + 1;
                    }

        var reports = new Dictionary<string, List<Dictionary<string, object>>>(StringComparer.Ordinal);
        foreach (var record in valuesById)
        {
            var guids = targets[record.Key];
            if (guids.Length == 0) continue;
            reports.Add(record.Key, record.Value.Select((value, index) =>
            {
                if (value.Name is string name)
                {
                    var refusal = TeklaUdaReservation.UserRefusal(name, guids, labels, claims);
                    if (refusal != null) return Receipt(value, index, "reserved", "reserved-target", refusal);
                }
                if (value.Error != null) return Receipt(value, index, "failed", "invalid-uda", value.Error);
                if (value.IsMutation) return Receipt(value, index, "failed", "invalid-uda",
                    "guarded UDA mutations require an existing native target");

                var outcomes = guids.Select(guid =>
                    WriteTarget(guid, value.Name!, value.StorageType!, value.Data!, set, read, ansiCodePage)).ToList();
                var failure = outcomes.FirstOrDefault(target => (string)target["status"] == "failed");
                Dictionary<string, object> receipt;
                if (failure != null)
                {
                    receipt = Receipt(value, index, "failed", (string)failure["code"], (string)failure["error"]);
                    string clearType = value.StorageType == "dynamic-string" ? "dynamic-string" : "string";
                    for (int i = 0; i < guids.Length; i++)
                        ClearTarget(outcomes[i], guids[i], value.Name!, clearType, set);
                    receipt["cleared"] = outcomes.All(target => (bool)target["cleared"]);
                }
                else
                {
                    bool unverified = outcomes.Any(target => target.ContainsKey("code"));
                    receipt = Receipt(value, index, "written", unverified ? UnverifiedEmpty : null);
                }
                receipt["targets"] = outcomes;
                return receipt;
            }).ToList());
        }
        return reports;
    }

    public void ReportRejectedRecord(Dictionary<string, object> row, IDictionary<string, object> record) =>
        AddUnavailableReceipts(row, ParseRecord(record), (string)row["message"]);

    public void ReportUnavailable(IEnumerable<Dictionary<string, object>> rows)
    {
        var reportedIds = new HashSet<string>(StringComparer.Ordinal);
        foreach (var row in rows)
            if (row.TryGetValue("message", out var message)
                && !(row.TryGetValue("code", out var code) && code is "duplicate-id" or "invalid-id")
                && valuesById.TryGetValue((string)row["id"], out var values)
                && reportedIds.Add((string)row["id"]))
                AddUnavailableReceipts(row, values, (string)message);
    }

    static void AddUnavailableReceipts(Dictionary<string, object> row, List<Value>? values, string message)
    {
        if (values is { Count: > 0 })
            row["udas"] = values.Select((value, index) =>
                value.IsMutation && value.Error != null
                    ? Receipt(value, index, "failed", "invalid-uda", value.Error)
                    : Receipt(value, index, "failed", "bake-not-confirmed", message)).ToList();
    }

    static void ClearTarget(Dictionary<string, object> target, Guid guid, string name, string type,
        Func<Guid, string, string, object, bool> set)
    {
        string method = type == "dynamic-string" ? "SetDynamicStringProperty" : "SetUserProperty";
        target["cleared"] = false;
        try
        {
            if (set(guid, name, type, ""))
                target["cleared"] = true;
            else
                target["clearError"] = method + " returned false";
        }
        catch (Exception e) { target["clearError"] = method + ": " + e.Message; }
    }

    static Dictionary<string, object> WriteTarget(Guid guid, string name, string type, object value,
        Func<Guid, string, string, object, bool> set, Func<Guid, string, string, object?> read, int? ansiCodePage,
        bool requireExactReadBack = false)
    {
        var target = new Dictionary<string, object> { ["nativeGuid"] = guid.ToString(), ["status"] = "written" };
        string setMethod = type == "dynamic-string" ? "SetDynamicStringProperty" : "SetUserProperty";
        string getMethod = type == "dynamic-string" ? "GetDynamicStringProperty" : "GetUserProperty";

        Dictionary<string, object> Fail(string code, string error)
        {
            target["status"] = "failed";
            target["code"] = code;
            target["error"] = error;
            return target;
        }

        string? writeError = null;
        try
        {
            if (!set(guid, name, type, value))
                writeError = setMethod + " returned false";
        }
        catch (Exception e) { writeError = setMethod + ": " + e.Message; }
        if (writeError != null && !requireExactReadBack) return Fail("write-failed", writeError);

        object? stored = null;
        string? readError = null;
        try { stored = read(guid, name, type); }
        catch (Exception e) { readError = getMethod + ": " + e.Message; }
        if (writeError != null)
        {
            target["storedValue"] = stored!;
            return Fail("write-failed", writeError);
        }
        if (readError != null)
        {
            if (requireExactReadBack) target["storedValue"] = null!;
            return Fail("read-back-failed", readError);
        }
        if (stored == null)
        {
            if (requireExactReadBack) target["storedValue"] = null!;
            if (requireExactReadBack || value is not ("" or 0))
                return Fail("read-back-failed", getMethod + " returned false");
            target["code"] = UnverifiedEmpty;
        }
        else if (!value.Equals(stored))
        {
            // Keep even unexpected non-finite doubles serializable in the receipt.
            target["storedValue"] = stored is double d && (double.IsNaN(d) || double.IsInfinity(d))
                ? d.ToString(System.Globalization.CultureInfo.InvariantCulture)
                : stored;
            if (value is string input && stored is string observed && ansiCodePage is int codePage
                && TeklaHostCodePage.MatchesBestFitFold(codePage, input, observed))
                return Fail("text-folded-by-code-page", getMethod + " returned the Windows ANSI best-fit value");
            return Fail("read-back-mismatch", getMethod + " returned a different value");
        }
        return target;
    }

    static Dictionary<string, object> Receipt(Value value, int index, string status, string? code = null, string? error = null)
    {
        var row = new Dictionary<string, object> { ["index"] = index, ["status"] = status };
        if (value.Name != null) row["name"] = value.Name;
        if (value.Type != null) row["type"] = value.Type;
        if (value.Mutation != null) row["mutation"] = value.Mutation;
        if (code != null) row["code"] = code;
        if (error != null) row["error"] = error;
        return row;
    }
}
