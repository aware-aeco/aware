using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;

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
                Receipt(value, index, "failed", "bake-not-confirmed", message)).ToList();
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
        Func<Guid, string, string, object, bool> set, Func<Guid, string, string, object?> read, int? ansiCodePage)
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

        try
        {
            if (!set(guid, name, type, value))
                return Fail("write-failed", setMethod + " returned false");
        }
        catch (Exception e) { return Fail("write-failed", setMethod + ": " + e.Message); }

        object? stored;
        try { stored = read(guid, name, type); }
        catch (Exception e) { return Fail("read-back-failed", getMethod + ": " + e.Message); }
        if (stored == null)
        {
            if (value is not ("" or 0)) return Fail("read-back-failed", getMethod + " returned false");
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
        if (code != null) row["code"] = code;
        if (error != null) row["error"] = error;
        return row;
    }
}
