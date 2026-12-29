using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace AwareTekla;

internal static class TeklaProjectInfo
{
    internal const string Get = "project-info-get";
    internal const string Set = "project-info-set";
    internal const string Receipt = "project-info-receipt";
    internal const string Cancel = "project-info-cancel";
    internal static bool IsVerb(string verb) => verb is Get or Set or Receipt or Cancel;

    private static readonly Dictionary<string, string> Fields = new(StringComparer.OrdinalIgnoreCase)
    {
        ["name"] = "Name", ["projectNumber"] = "ProjectNumber",
        ["builder"] = "Builder", ["object"] = "Object", ["designer"] = "Designer",
        ["location"] = "Location", ["address"] = "Address", ["postalBox"] = "PostalBox",
        ["town"] = "Town", ["region"] = "Region", ["postalCode"] = "PostalCode",
        ["country"] = "Country", ["startDate"] = "StartDate", ["endDate"] = "EndDate",
        ["info1"] = "Info1", ["info2"] = "Info2", ["description"] = "Description", ["guid"] = "GUID",
    };
    private static readonly string[] UdaTypes = { "string", "int", "double" };

    internal static JsonObject Run(string verb, object? connectedModel, JsonObject request, string? journalRoot = null)
    {
        object nativeModel = connectedModel ?? throw new InvalidOperationException("No live Tekla model.");
        dynamic model = nativeModel;
        if (!model.GetConnectionStatus()) throw new InvalidOperationException("No live Tekla model.");
        object project = model.GetProjectInfo();
        var identity = ReadIdentity(nativeModel, project);
        if (verb == Get) return Read(project, identity, request);

        string operationId = RequiredString(request["operationId"], "operationId");
        var journal = new TeklaProjectInfoJournal(identity, operationId, journalRoot);
        if (verb == Receipt) return journal.Lookup();
        if (verb == Cancel) return journal.Cancel();

        var expectedIdentity = request["modelIdentity"] as JsonObject
            ?? throw new ArgumentException("modelIdentity requires path and guid.");
        RequiredString(expectedIdentity["path"], "modelIdentity.path");
        if (!Guid.TryParse(RequiredString(expectedIdentity["guid"], "modelIdentity.guid"), out var guid) || guid == Guid.Empty)
            throw new ArgumentException("modelIdentity.guid must be a non-empty GUID.");
        var expected = request["expected"] as JsonObject ?? throw new ArgumentException("expected must be an object.");
        var changes = Changes(request);
        var requested = new JsonArray();
        foreach (var change in changes)
            requested.Add(new JsonObject { ["name"] = change.Name, ["type"] = change.Type });

        var (admitted, state) = journal.Admit(requested);
        if (!admitted) return state;
        return journal.ExecuteAdmitted(() => Write(nativeModel, identity, expectedIdentity, expected, changes, requested));
    }

    private static JsonObject ReadIdentity(object connectedModel, object project)
    {
        dynamic model = connectedModel;
        string path = model.GetInfo().ModelPath;
        string? guid = (string?)Property(project, "guid").GetValue(project);
        if (string.IsNullOrWhiteSpace(path) || !Guid.TryParse(guid, out var modelGuid) || modelGuid == Guid.Empty)
            throw new InvalidOperationException("Tekla did not provide a model path and project GUID.");
        return new JsonObject { ["path"] = Path.GetFullPath(path).TrimEnd('\\', '/'), ["guid"] = modelGuid.ToString("D") };
    }

    private static PropertyInfo Property(object project, string field) =>
        project.GetType().GetProperty(Fields[field])
            ?? throw new MissingMemberException(project.GetType().FullName, Fields[field]);

    private static JsonObject Read(object project, JsonObject identity, JsonObject request)
    {
        var fields = new JsonObject();
        foreach (var field in Fields.Keys)
            fields[field] = (string?)Property(project, field).GetValue(project);

        var udas = ReadUserProperties(project);
        foreach (var name in Names(request, "userPropertyNames"))
            if (!udas.ContainsKey(name)) udas.Add(name, (null, null));
        var users = new JsonArray();
        foreach (var entry in udas.OrderBy(row => row.Key, StringComparer.OrdinalIgnoreCase))
            users.Add(new JsonObject { ["name"] = entry.Key, ["type"] = entry.Value.Type, ["value"] = Value(entry.Value.Value) });

        var dynamicStrings = new JsonArray();
        foreach (var name in Names(request, "dynamicStringNames").OrderBy(name => name, StringComparer.OrdinalIgnoreCase))
        {
            dynamicStrings.Add(DynamicRow(project, name));
        }
        return new JsonObject { ["modelIdentity"] = identity, ["fields"] = fields, ["userProperties"] = users, ["dynamicStrings"] = dynamicStrings };
    }

    private static IEnumerable<string> Names(JsonObject request, string key) =>
        Rows(request, key).Select(node => RequiredString(node, key)).Distinct(StringComparer.OrdinalIgnoreCase);

    internal static bool SameIdentity(JsonObject left, JsonObject right) =>
        StringComparer.OrdinalIgnoreCase.Equals(left["path"]?.GetValue<string>(), right["path"]?.GetValue<string>())
        && Guid.TryParse(left["guid"]?.GetValue<string>(), out var leftGuid)
        && Guid.TryParse(right["guid"]?.GetValue<string>(), out var rightGuid)
        && leftGuid == rightGuid;

    private static JsonObject Write(object connectedModel, JsonObject reservedIdentity, JsonObject expectedIdentity,
        JsonObject expected, List<Change> changes, JsonArray requested)
    {
        dynamic model = connectedModel;
        var initialIdentity = ReadIdentity(connectedModel, (object)model.GetProjectInfo());

        // Check the expectations on the same project snapshot that receives the setters.
        object project = model.GetProjectInfo();
        var identity = ReadIdentity(connectedModel, project);
        bool sameActiveModel = SameIdentity(initialIdentity, identity);
        bool identityMatches = sameActiveModel
            && SameIdentity(reservedIdentity, identity)
            && SameIdentity(expectedIdentity, identity);
        var differences = new JsonObject();
        if (sameActiveModel && expected.Count != 0)
        {
            var udas = ReadUserProperties(project);
            differences = Differences(expected, name =>
            {
                if (Fields.ContainsKey(name)) return ReadValue(project, name, "field");
                var change = changes.FirstOrDefault(value => TeklaUdaReservation.NameComparer.Equals(value.Name, name));
                if (change?.Type == "dynamic-string") return DynamicExpectation(project, name);
                if (udas.TryGetValue(name, out var uda)) return uda.Value;
                return change == null ? DynamicExpectation(project, name) : ReadValue(project, name, change.Type);
            });
        }

        var result = new JsonObject
        {
            ["ok"] = false, ["outcome"] = "rejected", ["modelIdentity"] = identity,
            ["identityMatches"] = identityMatches, ["differences"] = differences,
        };
        if (!identityMatches || differences.Count != 0)
        {
            string reason = sameActiveModel ? "precondition mismatch" : "active model changed";
            result["reason"] = reason;
            result["values"] = TeklaProjectInfoJournal.RejectedValues(requested, reason);
            return result;
        }

        var errors = new string?[changes.Count];
        bool staged = false;
        for (int i = 0; i < changes.Count; i++)
        {
            var change = changes[i];
            try
            {
                if (SetValue(project, change)) staged = true;
                else errors[i] = SetterName(change.Type) + " returned false";
            }
            catch (Exception e) { errors[i] = SetterName(change.Type) + ": " + NativeMessage(e); }
        }

        string? modifyError = null;
        if (staged)
        {
            try
            {
                if (!(bool)((dynamic)project).Modify()) modifyError = "Modify returned false";
                else if (!(bool)model.CommitChanges()) modifyError = "CommitChanges returned false";
            }
            catch (Exception e) { modifyError = NativeMessage(e); }
        }

        object? fresh = null;
        string? lookupError = null;
        try
        {
            fresh = model.GetProjectInfo();
            if (!SameIdentity(identity, ReadIdentity(connectedModel, fresh!)))
            {
                fresh = null;
                lookupError = "the active model changed before read-back";
            }
        }
        catch (Exception e)
        {
            fresh = null;
            lookupError = "project read-back: " + NativeMessage(e);
        }

        var values = new JsonArray();
        int codePage = TeklaHostCodePage.Read();
        for (int i = 0; i < changes.Count; i++)
        {
            var change = changes[i];
            var reason = errors[i] ?? modifyError ?? lookupError;
            object? stored = null;
            bool observed = false;
            if (fresh != null)
            {
                try
                {
                    stored = ReadValue(fresh, change.Name, change.Type);
                    observed = true;
                }
                catch (Exception e) { reason ??= "read-back: " + NativeMessage(e); }
            }
            var value = ValueReceipt(change.Name, change.Type, change.Value, stored, reason, codePage);
            if (!observed) value.Remove("storedValue");
            values.Add(value);
        }
        var outcome = WriteOutcome(values);
        result["ok"] = outcome != "rejected";
        result["outcome"] = outcome;
        result["values"] = values;
        return result;
    }

    internal static string WriteOutcome(JsonArray values)
    {
        if (values.All(value => value!["status"]!.GetValue<string>() == "written")) return "applied";
        return values.All(value => value!["status"]!.GetValue<string>() == "rejected") ? "rejected" : "partial";
    }

    private sealed class Change(string name, string type, object value)
    {
        internal readonly string Name = name;
        internal readonly string Type = type;
        internal readonly object Value = value;
    }

    private static List<Change> Changes(JsonObject request)
    {
        var claims = new HashSet<string>(Fields.Keys, TeklaUdaReservation.NameComparer);
        var fields = request["fields"] as JsonObject
            ?? (request.ContainsKey("fields") ? throw new ArgumentException("fields must be an object.") : new JsonObject());
        var writtenFields = new HashSet<string>(TeklaUdaReservation.NameComparer);
        var changes = new List<Change>();
        foreach (var pair in fields)
        {
            if (!Fields.ContainsKey(pair.Key) || TeklaUdaReservation.NameComparer.Equals(pair.Key, "guid"))
                throw new ArgumentException("Unknown or read-only project field: " + pair.Key);
            if (!writtenFields.Add(pair.Key)) throw new ArgumentException("Duplicate field: " + pair.Key);
            changes.Add(new Change(pair.Key, "field", StringValue(pair.Value, pair.Key)));
        }
        foreach (var (key, dynamicStrings) in new[] { ("userProperties", false), ("dynamicStrings", true) })
        {
            foreach (var row in Rows(request, key))
            {
                var item = row as JsonObject ?? throw new ArgumentException(key + " rows must be objects.");
                string name = RequiredString(item["name"], key + ".name");
                if (!claims.Add(name)) throw new ArgumentException("Duplicate or reserved project property name: " + name);
                string type = dynamicStrings ? "dynamic-string" : RequiredString(item["type"], name + ".type");
                object value = type switch
                {
                    "string" or "dynamic-string" when dynamicStrings == (type == "dynamic-string") => StringValue(item["value"], name),
                    "int" when !dynamicStrings && item["value"] is JsonValue integer && integer.TryGetValue<int>(out int i) => i,
                    "double" when !dynamicStrings && item["value"] is JsonValue number && number.TryGetValue<double>(out double d)
                        && !double.IsInfinity(d) && !double.IsNaN(d) => d,
                    _ => throw new ArgumentException("Invalid typed value for " + name),
                };
                changes.Add(new Change(name, type, value));
            }
        }
        return changes;
    }

    private static JsonArray Rows(JsonObject request, string key) => request[key] as JsonArray
        ?? (request.ContainsKey(key) ? throw new ArgumentException(key + " must be an array.") : new JsonArray());

    private static string StringValue(JsonNode? value, string label) =>
        value is JsonValue node && node.TryGetValue<string>(out string? text) && text != null
            ? text : throw new ArgumentException(label + " must be a string.");

    private static string RequiredString(JsonNode? value, string label)
    {
        var text = StringValue(value, label);
        return !string.IsNullOrWhiteSpace(text) ? text : throw new ArgumentException(label + " cannot be blank.");
    }

    // Tekla 2026 can return true and "" for a name that has never been set.
    // Keep this distinction local to dynamic strings. Empty fields and UDAs are values.
    internal static JsonObject DynamicRow(object project, string name)
    {
        var text = (string?)ReadValue(project, name, "dynamic-string");
        return new JsonObject
        {
            ["name"] = name,
            ["bytes"] = text is null ? null : JsonValue.Create(Encoding.UTF8.GetByteCount(text)),
            ["value"] = Value(text),
        };
    }

    private static readonly object MissingDynamic = new();

    internal static object DynamicExpectation(object project, string name) =>
        ReadValue(project, name, "dynamic-string") ?? MissingDynamic;

    internal static JsonObject Differences(JsonObject expected, Func<string, object?> read)
    {
        var differences = new JsonObject();
        var names = new HashSet<string>(TeklaUdaReservation.NameComparer);
        foreach (var pair in expected)
        {
            if (!names.Add(pair.Key) || string.IsNullOrWhiteSpace(pair.Key))
                throw new ArgumentException("Invalid or duplicate expectation name: " + pair.Key);
            var expectedValue = pair.Value;
            bool absent = expectedValue is JsonObject missing && missing.Count == 1
                && missing["absent"] is JsonValue flag && flag.TryGetValue<bool>(out var isAbsent) && isAbsent;
            if (!absent && (expectedValue is not JsonValue scalar
                || scalar.GetValueKind() is not (JsonValueKind.String or JsonValueKind.Number)))
                throw new ArgumentException("Expected value must be a string, number or {absent:true}: " + pair.Key);
            var actual = read(pair.Key);
            if (ReferenceEquals(actual, MissingDynamic))
            {
                if (expectedValue is JsonValue legacy && legacy.TryGetValue<string>(out var old) && old == "") continue;
                actual = null;
            }
            var matches = actual switch
            {
                null => absent,
                string text => expectedValue is JsonValue s && s.TryGetValue<string>(out var requested) && text == requested,
                int or double => expectedValue is JsonValue n && n.GetValueKind() == JsonValueKind.Number
                    && double.TryParse(n.ToJsonString(), NumberStyles.Float, CultureInfo.InvariantCulture, out var number)
                    && number == Convert.ToDouble(actual, CultureInfo.InvariantCulture),
                _ => false,
            };
            if (!matches) differences[pair.Key] = Value(actual);
        }
        return differences;
    }

    private static JsonNode Value(object? value) => value switch
    {
        null => new JsonObject { ["absent"] = true },
        double d when double.IsNaN(d) || double.IsInfinity(d) => JsonValue.Create(d.ToString(CultureInfo.InvariantCulture))!,
        _ => JsonSerializer.SerializeToNode(value)!,
    };

    internal static JsonObject ValueReceipt(string name, string type, object requested, object? stored, string? reason, int? codePage)
    {
        string status = "rejected";
        var row = new JsonObject { ["name"] = name, ["type"] = type, ["storedValue"] = Value(stored) };
        if (reason == null)
        {
            // Both string UDAs and dynamic strings can read back absent after a clear.
            if (requested.Equals(stored) || (type is "string" or "dynamic-string" && requested is "" && stored == null))
                status = "written";
            else if (requested is string input && stored is string observed && codePage is int page
                && TeklaHostCodePage.MatchesBestFitFold(page, input, observed))
                status = "folded";
            else if (requested is string text && stored is string prefix && prefix.Length < text.Length
                && (text.StartsWith(prefix, StringComparison.Ordinal) || (codePage is int cp
                    && TeklaHostCodePage.MatchesBestFitFold(cp, text.Substring(0, prefix.Length), prefix))))
            {
                status = "cut";
                row["storedLength"] = prefix.Length;
            }
            else reason = stored == null ? "value is unset after write" : "read-back returned a different value";
        }
        row["status"] = status;
        if (reason != null) row["reason"] = reason;
        return row;
    }

    private static Dictionary<string, (string? Type, object? Value)> ReadUserProperties(object nativeProject)
    {
        dynamic project = nativeProject;
        var rows = new Dictionary<string, (string?, object?)>(TeklaUdaReservation.NameComparer);
        foreach (var type in UdaTypes)
        {
            var values = new Hashtable();
            switch (type)
            {
                case "string": project.GetStringUserProperties(ref values); break;
                case "int": project.GetIntegerUserProperties(ref values); break;
                case "double": project.GetDoubleUserProperties(ref values); break;
            }
            foreach (DictionaryEntry item in values)
                rows.Add((string)item.Key, (type, item.Value));
        }
        return rows;
    }

    private static string SetterName(string type) => type switch
    {
        "field" => "field setter",
        "dynamic-string" => "SetDynamicStringProperty",
        _ => "SetUserProperty",
    };

    private static bool SetValue(object nativeProject, Change change)
    {
        dynamic project = nativeProject;
        switch (change.Type)
        {
            case "field":
                Property((object)project, change.Name).SetValue((object)project, change.Value);
                return true;
            case "dynamic-string": return project.SetDynamicStringProperty(change.Name, (string)change.Value);
            case "string": return project.SetUserProperty(change.Name, (string)change.Value);
            case "int": return project.SetUserProperty(change.Name, (int)change.Value);
            case "double": return project.SetUserProperty(change.Name, (double)change.Value);
            default: throw new InvalidOperationException("Unknown project value type: " + change.Type);
        }
    }

    private static object? ReadValue(object nativeProject, string name, string type)
    {
        dynamic project = nativeProject;
        switch (type)
        {
            case "field": return Property((object)project, name).GetValue((object)project);
            case "dynamic-string":
                string dynamicValue = "";
                return project.GetDynamicStringProperty(name, ref dynamicValue) && !string.IsNullOrEmpty(dynamicValue)
                    ? dynamicValue : null;
            case "string":
                string text = "";
                return project.GetUserProperty(name, ref text) ? text : null;
            case "int":
                int integer = 0;
                return project.GetUserProperty(name, ref integer) ? (object)integer : null;
            case "double":
                double real = 0;
                return project.GetUserProperty(name, ref real) ? (object)real : null;
            default: throw new InvalidOperationException("Unknown project value type: " + type);
        }
    }

    private static string NativeMessage(Exception error) =>
        error is TargetInvocationException { InnerException: Exception inner } ? inner.Message : error.Message;
}
