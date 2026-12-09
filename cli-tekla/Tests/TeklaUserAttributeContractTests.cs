using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;
using Xunit;

namespace AwareTekla.Tests;

public sealed class TeklaUserAttributeContractTests
{
    [Fact]
    public void SharedSceneWritesTypedValuesAndRefusesSharedGuidCollisions()
    {
        using var fixture = typeof(TeklaUserAttributeContractTests).Assembly
            .GetManifestResourceStream("bake-scene-udas.json")!;
        var document = JsonNode.Parse(fixture)!;
        var sceneNode = (JsonObject)document["scene"]!;
        var scene = Program.JsonObjectToDictionary(sceneNode);
        var contract = new TeklaUserAttributeContract(scene!);
        void Add(JsonNode record) => contract.AddRecord(
            (string)record["id"]!, Program.JsonObjectToDictionary((JsonObject)record)!);
        foreach (var record in sceneNode["elements"]!.AsArray()) Add(record!);
        var operation = sceneNode["operations"]![0]!;
        Add(operation);
        Add(operation["instances"]![0]!);

        var firstLeg = Guid.NewGuid();
        var secondLeg = Guid.NewGuid();
        var bolt = Guid.NewGuid();
        var member = sceneNode["elements"]![0]!;
        Assert.Null(TeklaMemberLabelContract.Validate("member",
            Program.JsonNodeToObject(member["meta"]), out var labels));
        var labelTargets = new Dictionary<Guid, TeklaMemberLabels> { [firstLeg] = labels, [secondLeg] = labels };
        var stored = new Dictionary<(Guid, string, string), object>();
        var reports = contract.Write(id => id switch
            {
                "member" => new[] { firstLeg, secondLeg },
                "operation" => new[] { firstLeg, bolt },
                _ => new[] { bolt },
            },
            labelTargets,
            (guid, name, type, value) =>
            {
                stored[(guid, name, type)] = value;
                return true;
            },
            (guid, name, type) => name == "SHORT" ? "expected" : stored[(guid, name, type)]);

        Assert.Equal(3, reports.Count);
        foreach (var record in document["receipt"]!["emitted"]!.AsArray())
        {
            var expected = record!["udas"]!.AsArray();
            var actual = reports[(string)record["id"]!];
            Assert.Equal(expected.Count, actual.Count);
            for (int i = 0; i < expected.Count; i++)
                foreach (var field in expected[i]!.AsObject())
                    Assert.Equal(Program.JsonNodeToObject(field.Value), actual[i][field.Key]);
        }

        foreach (var leg in new[] { firstLeg, secondLeg })
        {
            Assert.Equal("α", stored[(leg, "MARK", "string")]);
            Assert.Equal(0, Assert.IsType<int>(stored[(leg, "COUNT", "int")]));
            Assert.Equal(1.25, Assert.IsType<double>(stored[(leg, "WEIGHT", "double")]));
            Assert.Equal("line 1\nline 2 — 全文", stored[(leg, "NOTES", "dynamic-string")]);
            Assert.Equal("{ \"state\": \"reviewed\", \"count\": 0 }", stored[(leg, "PAYLOAD", "dynamic-string")]);
        }
        Assert.Equal("", stored[(bolt, "GROUP_ONLY", "string")]);
        Assert.Equal("", stored[(firstLeg, "SHORT", "string")]);
        Assert.Equal("", stored[(secondLeg, "SHORT", "string")]);
        Assert.Equal(2, stored[(bolt, "COUNT", "int")]);
        Assert.DoesNotContain(stored.Keys, key => new[] { "user_field_1", "label_mark", "GROUP", "INVALID_INT" }
            .Contains(key.Item2, StringComparer.OrdinalIgnoreCase));
        Assert.Equal(2, Assert.IsType<List<Dictionary<string, object>>>(reports["member"][0]["targets"]).Count);
    }

    [Theory]
    [InlineData("user_field_1")]
    [InlineData("User_Field_2")]
    [InlineData("USER_FIELD_3")]
    [InlineData("User_Field_4")]
    [InlineData("COMMENT")]
    [InlineData("aware_requested_profile")]
    public void BuiltInNamesAreReservedForEitherKindOfWriter(string name)
    {
        Assert.NotNull(TeklaUdaReservation.LabelRefusal(name));
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
        AddValue(contract, name, "dynamic-string", "content");
        var reports = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, _, _) => throw new InvalidOperationException("reserved target was written"),
            (_, _, _) => throw new InvalidOperationException("reserved target was read"));
        Assert.Equal("reserved", Assert.Single(reports["object"])["status"]);
    }

    [Theory]
    [InlineData("write-failed", "SetDynamicStringProperty returned false")]
    [InlineData("exception", "SetDynamicStringProperty: native error")]
    [InlineData("read-back-failed", "GetDynamicStringProperty returned false")]
    public void ReportsObservedFailureAndClearsEveryFanOutTarget(string failure, string message)
    {
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
        string payload = new string('a', 100_000) + "é";
        AddValue(contract, "TEXT", "dynamic-string", payload);
        var broken = Guid.NewGuid();
        var healthy = Guid.NewGuid();
        var stored = new Dictionary<Guid, object>();
        int writes = 0;
        var reports = contract.Write(_ => new[] { broken, healthy }, new Dictionary<Guid, TeklaMemberLabels>(),
            (guid, _, type, value) =>
            {
                writes++;
                Assert.Equal("dynamic-string", type);
                stored[guid] = value;
                if (Equals("", value)) return true;
                Assert.Equal(payload, value);
                if (guid == healthy) return true;
                if (failure == "exception") throw new InvalidOperationException("native error");
                return failure != "write-failed";
            },
            (guid, _, _) => guid == healthy ? payload : null);
        var receipt = Assert.Single(reports["object"]);
        Assert.Equal(4, writes);
        Assert.Equal("failed", receipt["status"]);
        Assert.Equal(message, receipt["error"]);
        var targets = Assert.IsType<List<Dictionary<string, object>>>(receipt["targets"]);
        Assert.Equal(broken.ToString(), targets[0]["nativeGuid"]);
        Assert.Equal("failed", targets[0]["status"]);
        Assert.Equal(healthy.ToString(), targets[1]["nativeGuid"]);
        Assert.Equal("written", targets[1]["status"]);
        Assert.All(targets, target => Assert.Equal(true, target["cleared"]));
        Assert.All(stored.Values, value => Assert.Equal("", value));
    }

    [Theory]
    [InlineData("string", "")]
    [InlineData("dynamic-string", "")]
    [InlineData("int", 0)]
    public void EmptyOrZeroWriteWithFalseGetterIsUnverified(string type, object value)
    {
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
        AddValue(contract, "CLEAR", type, value);
        int writes = 0;
        var result = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, _, _) => { writes++; return true; }, (_, _, _) => null);
        var receipt = Assert.Single(result["object"]);
        Assert.Equal("written", receipt["status"]);
        Assert.Equal("written-unverified-empty", receipt["code"]);
        var target = Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(receipt["targets"]));
        Assert.Equal("written-unverified-empty", target["code"]);
        Assert.Equal(1, writes);
    }

    [Theory]
    [InlineData("string", 1252, "Zazólc gesla jazn", "text-folded-by-code-page")]
    [InlineData("dynamic-string", 1252, "Zazólc gesla jazn", "text-folded-by-code-page")]
    [InlineData("string", 1252, "Zazólc gesla", "read-back-mismatch")]
    [InlineData("string", 1250, "Zazólc gesla jazn", "read-back-mismatch")]
    [InlineData("dynamic-string", 1250, "Zażółć gęślą jaźń", null)]
    [InlineData("string", 65001, "Zazólc gesla jazn", "read-back-mismatch")]
    [InlineData("string", 65535, "Zazólc gesla jazn", "read-back-mismatch")]
    public void TextMismatchIsClassifiedByExactHostCodePageRoundTrip(
        string type, int codePage, string observed, string? code)
    {
        const string input = "Zażółć gęślą jaźń";
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
        AddValue(contract, "TEXT", type, input);
        var writes = new List<object>();
        var result = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, _, value) => { writes.Add(value); return true; }, (_, _, _) => observed, codePage);
        var receipt = Assert.Single(result["object"]);
        var target = Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(receipt["targets"]));
        if (code == null)
        {
            Assert.Equal("written", receipt["status"]);
            Assert.False(target.ContainsKey("code"));
            Assert.Equal(input, Assert.Single(writes));
            return;
        }
        Assert.Equal("failed", receipt["status"]);
        Assert.Equal(code, receipt["code"]);
        Assert.Equal(code, target["code"]);
        Assert.Equal(observed, target["storedValue"]);
        Assert.Equal(true, target["cleared"]);
        Assert.Equal(new object[] { input, "" }, writes);
    }

    [Fact]
    public void DoubleMismatchReportsExactStoredValueAndFailedClear()
    {
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
        AddValue(contract, "WEIGHT", "double", 1.25);
        double observed = 1.2500000000000002;
        var writes = new List<(string, object)>();
        var result = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, type, value) => { writes.Add((type, value)); return type == "double"; },
            (_, _, _) => observed);
        var receipt = Assert.Single(result["object"]);
        Assert.Equal("read-back-mismatch", receipt["code"]);
        var target = Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(receipt["targets"]));
        Assert.Equal(observed, target["storedValue"]);
        Assert.Equal(new (string, object)[] { ("double", 1.25), ("string", "") }, writes);
        Assert.Equal(false, target["cleared"]);
        Assert.Equal("SetUserProperty returned false", target["clearError"]);
    }

    [Theory]
    [InlineData("1")]
    [InlineData("1.0")]
    [InlineData("1e0")]
    public void NumericVersionOneIsAccepted(string version)
    {
        var scene = (JsonObject)JsonNode.Parse("{\"udasVersion\":" + version + "}")!;
        var contract = new TeklaUserAttributeContract(Program.JsonObjectToDictionary(scene)!);
        AddValue(contract, "COUNT", "int", 7);
        var result = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, _, _) => true, (_, _, _) => 7);
        Assert.Equal("written", Assert.Single(result["object"])["status"]);
    }

    [Fact]
    public void UnsupportedVersionsAndUnavailableObjectsHaveFailureReceipts()
    {
        var contract = new TeklaUserAttributeContract(new Dictionary<string, object> { ["udasVersion"] = 2 });
        AddValue(contract, "COUNT", "int", 7);
        var result = contract.Write(_ => new[] { Guid.NewGuid() }, new Dictionary<Guid, TeklaMemberLabels>(),
            (_, _, _, _) => throw new InvalidOperationException("unknown version was written"), (_, _, _) => null);
        Assert.Equal("unsupported udasVersion (expected 1)", Assert.Single(result["object"])["error"]);

        var unsupported = new Dictionary<string, object> { ["id"] = "object", ["message"] = "unsupported record" };
        contract.ReportUnavailable(new[] { unsupported });
        var values = Assert.IsType<List<Dictionary<string, object>>>(unsupported["udas"]);
        Assert.Equal("unsupported record", Assert.Single(values)["error"]);
    }

    [Theory]
    [InlineData("member", "failed", "batch-aborted")]
    [InlineData("extrusion", "unsupported", "unsupported-kind")]
    public async System.Threading.Tasks.Task IdentityRejectionReportsEachDuplicateRecordsValuesOnce(
        string firstKind, string firstCollection, string firstCode)
    {
        var scene = new Dictionary<string, object>
        {
            ["elements"] = new[]
            {
                Record(firstKind, "FIRST"),
                Record("member", "SECOND"),
                Record("plate", "THIRD"),
            },
        };

        // Execute the actual identity validation block, which runs before any native object work.
        string code = BakeSceneScript.Code;
        string Slice(string start, string end)
        {
            int offset = code.IndexOf(start, StringComparison.Ordinal);
            return code.Substring(offset, code.IndexOf(end, offset, StringComparison.Ordinal) - offset);
        }
        string script = """
            using System;
            using System.Collections;
            using System.Collections.Generic;
            using System.Linq;

            var scene = (IDictionary<string, object>)args["scene"];
            string units = "", sourceId = "source", sceneHash = "hash", materializationHash = "", attemptId = "";
            bool sceneUpPresent = false;
            object sceneUpValue = null;
            """
            + "\n" + Slice("Func<object,string> text", "Func<IDictionary<string,object>,string,bool> booleanField")
            + Slice("Func<string,string,string,string,string,Dictionary<string,object>> row", "var m = model")
            + Slice("var emitted =", "var realizedChildren")
            + "\nreturn null;";
        var options = Microsoft.CodeAnalysis.Scripting.ScriptOptions.Default
            .AddReferences(typeof(TeklaUserAttributeContract).Assembly, typeof(Enumerable).Assembly);
        var result = await Microsoft.CodeAnalysis.CSharp.Scripting.CSharpScript.EvaluateAsync<object>(
            script, options, new ExecGlobals { args = new Dictionary<string, object?> { ["scene"] = scene } });

        var failed = Rows("failed");
        var first = Assert.Single(Rows(firstCollection), r => Equals(firstCode, r["code"]));
        Assert.Equal("FIRST", ValueName(first));
        Assert.Equal(new[] { "SECOND", "THIRD" }, failed.Where(r => Equals("duplicate-id", r["code"]))
            .Select(ValueName));
        Assert.Equal(3, failed.Concat(Rows("unsupported")).Count(r => r.ContainsKey("udas")));

        List<Dictionary<string, object>> Rows(string property) =>
            Assert.IsType<List<Dictionary<string, object>>>(result.GetType().GetProperty(property)!.GetValue(result));
        static string ValueName(Dictionary<string, object> row) =>
            Assert.IsType<string>(Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(row["udas"]))["name"]);
        static Dictionary<string, object> Record(string kind, string name) => new()
        {
            ["id"] = "duplicate",
            ["kind"] = kind,
            ["udas"] = new[] { new Dictionary<string, object> { ["name"] = name, ["type"] = "int", ["value"] = 1 } },
        };
    }

    const string AbcSha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    [Theory]
    [InlineData("model-mismatch", false, true, "abc")]
    [InlineData("target-missing", true, false, "abc")]
    [InlineData("value-changed", true, true, "abc ")]
    [InlineData("value-changed", true, true, null)]
    public void GuardedMutationsSkipStalePreconditions(string code, bool sameModel, bool sameGuid, string? stored)
    {
        var host = new MutationHost();
        var entry = host.Entry();
        host.Model = sameModel ? host.Model : System.IO.Path.Combine(host.Model, "Other");
        host.Guid = sameGuid ? host.Guid : Guid.NewGuid();
        host.Before = stored;

        var receipt = host.Run(entry);

        Assert.Equal("skipped", receipt["status"]);
        Assert.Equal(code, receipt["code"]);
        Assert.Empty(host.Writes);
        Assert.Equal(sameModel && sameGuid ? 1 : 0, host.Reads);
    }

    [Theory]
    [InlineData("string", "clear", "", "cleared", null)]
    [InlineData("string", "clear", null, "failed", "read-back-failed")]
    [InlineData("string", "clear", "abc", "failed", "read-back-mismatch")]
    [InlineData("dynamic-string", "overwrite", " ", "overwritten-with-space", null)]
    [InlineData("dynamic-string", "overwrite", "", "failed", "read-back-mismatch")]
    [InlineData("dynamic-string", "overwrite", "  ", "failed", "read-back-mismatch")]
    [InlineData("dynamic-string", "overwrite", null, "failed", "read-back-failed")]
    public void GuardedMutationsRequireExactReadBack(string type, string mutation, string? observed,
        string status, string? code)
    {
        var host = new MutationHost { After = observed };
        var receipt = host.Run(host.Entry(type, mutation));

        Assert.Equal((host.Guid, "REVIEW_MARK", type, mutation == "clear" ? "" : " "),
            Assert.Single(host.Writes));
        Assert.Equal(2, host.Reads);
        Assert.Equal(status, receipt["status"]);
        var target = Assert.Single(Assert.IsType<List<Dictionary<string, object>>>(receipt["targets"]));
        Assert.Equal(host.Guid.ToString(), target["nativeGuid"]);
        Assert.Equal(status, target["status"]);
        if (code != null)
        {
            Assert.Equal(code, receipt["code"]);
            Assert.Equal(observed, receipt["storedValue"]);
            Assert.Equal(observed, target["storedValue"]);
        }
    }

    [Fact]
    public void RejectedSetterReportsObservedValueWithoutCleanup()
    {
        var host = new MutationHost { SetterAccepted = false, After = "abc" };
        var receipt = host.Run(host.Entry());

        Assert.Equal("failed", receipt["status"]);
        Assert.Equal("write-failed", receipt["code"]);
        Assert.Equal("abc", receipt["storedValue"]);
        Assert.Single(host.Writes);
        Assert.Equal(2, host.Reads);
    }

    [Theory]
    [InlineData("int", false)]
    [InlineData("double", false)]
    [InlineData("dynamic-string", false)]
    [InlineData("string", true)]
    public void UnsupportedClearTypesNeverWrite(string type, bool longText)
    {
        var host = new MutationHost();
        var entry = host.Entry(type);
        if (longText) entry["longText"] = true;

        var receipt = host.Run(entry);

        Assert.Equal("failed", receipt["status"]);
        Assert.Equal("cannot-clear", receipt["code"]);
        Assert.NotEmpty(Assert.IsType<string>(receipt["error"]));
        Assert.Empty(host.Writes);
    }

    [Theory]
    [InlineData("dynamic-string", null)]
    [InlineData("dynamic-string", "")]
    [InlineData("dynamic-string", "  ")]
    [InlineData("dynamic-string", "\t")]
    [InlineData("dynamic-string", "abc")]
    [InlineData("string", " ")]
    public void OverwriteRequiresExactlyOneSpaceAndDynamicStorage(string type, string? overwrite)
    {
        var host = new MutationHost();
        var entry = host.Entry(type, "overwrite");
        if (overwrite == null) entry.Remove("overwrite");
        else entry["overwrite"] = overwrite;

        var receipt = host.Run(entry);

        Assert.Equal("failed", receipt["status"]);
        Assert.Equal("invalid-uda", receipt["code"]);
        Assert.Contains("exactly one ASCII space", Assert.IsType<string>(receipt["error"]));
        Assert.Empty(host.Writes);
    }

    [Theory]
    [InlineData("expectModel")]
    [InlineData("expectGuid")]
    [InlineData("expectValueSha256")]
    public void EachMutationPreconditionIsRequired(string field)
    {
        var host = new MutationHost();
        var entry = host.Entry();
        entry.Remove(field);

        var receipt = host.Run(entry);

        Assert.Equal("failed", receipt["status"]);
        Assert.Equal("invalid-uda", receipt["code"]);
        Assert.Contains(field, Assert.IsType<string>(receipt["error"]));
        Assert.Empty(host.Writes);
    }

    [Fact]
    public void MutationAndOrdinaryTypedWriteMustBeSentSeparately()
    {
        var host = new MutationHost();
        var ordinary = new Dictionary<string, object> { ["name"] = "COUNT", ["type"] = "int", ["value"] = 1 };
        var receipts = host.RunAll(host.Entry(), ordinary);
        Assert.Equal(2, receipts.Count);
        Assert.All(receipts, receipt => Assert.Equal("invalid-uda", receipt["code"]));
        Assert.Empty(host.Writes);
    }

    sealed class MutationHost
    {
        internal Guid Guid = System.Guid.NewGuid();
        internal string Model = System.IO.Path.GetFullPath("TeklaModel");
        internal string? Before = "abc";
        internal string? After;
        internal bool SetterAccepted = true;
        internal int Reads;
        internal readonly List<(Guid Guid, string Name, string Type, string Value)> Writes = new();

        internal Dictionary<string, object> Entry(string type = "string", string mutation = "clear")
        {
            var entry = new Dictionary<string, object>
            {
                ["name"] = "REVIEW_MARK",
                ["type"] = type,
                ["mutation"] = mutation,
                ["expectModel"] = Model.ToUpperInvariant() + System.IO.Path.DirectorySeparatorChar,
                ["expectGuid"] = Guid.ToString(),
                ["expectValueSha256"] = AbcSha256,
            };
            if (mutation == "overwrite") entry["overwrite"] = " ";
            return entry;
        }

        internal Dictionary<string, object> Run(Dictionary<string, object> entry) => Assert.Single(RunAll(entry));

        internal List<Dictionary<string, object>> RunAll(params Dictionary<string, object>[] entries)
        {
            var contract = new TeklaUserAttributeContract(new Dictionary<string, object>());
            contract.AddRecord("object", new Dictionary<string, object> { ["udas"] = entries });
            Assert.True(contract.HasMutations);
            return contract.WriteMutations(() => Model, (id, candidate) => id == "object" && candidate == Guid,
                new Dictionary<string, TeklaMemberLabels>(), (guid, name, type, value) =>
                {
                    Assert.Equal(Guid, guid);
                    Writes.Add((guid, name, type, Assert.IsType<string>(value)));
                    return SetterAccepted;
                }, (guid, _, _) =>
                {
                    Assert.Equal(Guid, guid);
                    Reads++;
                    return Writes.Count == 0 ? Before : After;
                })["object"];
        }
    }

    static void AddValue(TeklaUserAttributeContract contract, string name, string type, object value) =>
        contract.AddRecord("object", new Dictionary<string, object>
        {
            ["udas"] = new[] { new Dictionary<string, object> { ["name"] = name, ["type"] = type, ["value"] = value } }
        });
}
