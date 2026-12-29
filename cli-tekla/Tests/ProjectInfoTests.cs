using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.Json.Nodes;
using Xunit;

namespace AwareTekla.Tests;

public class ProjectInfoTests
{
    [Theory]
    [InlineData("", null, "written", "applied")]
    [InlineData("", "modify failed", "rejected", "rejected")]
    [InlineData(" ", null, "rejected", "rejected")]
    public void ClearingAStringUdaCanReadBackAbsent(string input, string? error, string status, string outcome)
    {
        var row = TeklaProjectInfo.ValueReceipt("FL_PROBE_TXT", "string", input, null, error, 1252);
        Assert.True(row["storedValue"]!["absent"]!.GetValue<bool>());
        Assert.Equal(status, row["status"]!.GetValue<string>());
        Assert.Equal(outcome, TeklaProjectInfo.WriteOutcome(new JsonArray(row)));
        if (error != null) Assert.Equal(error, row["reason"]!.GetValue<string>());
    }

    public sealed class Project(bool found, string text)
    {
        public bool GetDynamicStringProperty(string name, ref string value)
        {
            value = text;
            return found;
        }
    }

    [Theory]
    [InlineData(true, "")]
    [InlineData(false, "ignored")]
    public void UnsetDynamicStringsHaveNoByteCountAndAcceptBothExpectations(bool found, string text)
    {
        var project = new Project(found, text);
        Assert.Equal("""{"name":"D","bytes":null,"value":{"absent":true}}""",
            TeklaProjectInfo.DynamicRow(project, "D").ToJsonString());
        var expected = JsonNode.Parse("""{"D":{"absent":true},"old":"","other":"x"}""")!.AsObject();
        Assert.Equal("""{"other":{"absent":true}}""", TeklaProjectInfo.Differences(expected,
            name => TeklaProjectInfo.DynamicExpectation(project, name)).ToJsonString());
        Assert.Single(TeklaProjectInfo.Differences(new JsonObject { ["uda"] = "" }, _ => null));
    }

    [Fact]
    public void DynamicTextPreservesSpacesAndUtf8BytesAndClearsReadBackAsAbsent()
    {
        var project = new Project(true, " é ");
        var row = TeklaProjectInfo.DynamicRow(project, "D");
        Assert.Equal(4, row["bytes"]!.GetValue<int>());
        Assert.Equal(" é ", row["value"]!.GetValue<string>());
        Assert.Single(TeklaProjectInfo.Differences(new JsonObject { ["D"] = "" },
            name => TeklaProjectInfo.DynamicExpectation(project, name)));
        var receipt = TeklaProjectInfo.ValueReceipt("D", "dynamic-string", "", null, null, null);
        Assert.Equal("written", receipt["status"]!.GetValue<string>());
        Assert.True(receipt["storedValue"]!["absent"]!.GetValue<bool>());
        Assert.Equal("rejected", TeklaProjectInfo.ValueReceipt("D", "dynamic-string", "X", null, null, null)["status"]!.GetValue<string>());
    }

    [Fact]
    public void ExpectationsReportEveryConflictAndDistinguishAbsentFromEmptyOrZero()
    {
        var expected = JsonNode.Parse(
            """{"missing":{"absent":true},"blank":{"absent":true},"zero":0,"description":"old","deleted":0}""")!.AsObject();
        var current = new Dictionary<string, object?> { ["blank"] = "", ["zero"] = 0, ["description"] = "new" };
        Assert.Equal(
            """{"blank":"","description":"new","deleted":{"absent":true}}""",
            TeklaProjectInfo.Differences(expected, name => current.TryGetValue(name, out var value) ? value : null).ToJsonString());
    }

    [Theory]
    [InlineData("Some text", "Some text", "written", null)]
    [InlineData("Some text", "Some", "cut", 4)]
    [InlineData("Teklę", "Tekle", "folded", null)]
    [InlineData("ASCII", "other", "rejected", null)]
    [InlineData("", null, "rejected", null)]
    public void WriteReceiptUsesTheObservedValue(string input, string? stored, string status, int? length)
    {
        var receipt = TeklaProjectInfo.ValueReceipt("Name", "field", input, stored, null, 1252);
        Assert.Equal(status, receipt["status"]!.GetValue<string>());
        Assert.Equal(length, receipt["storedLength"]?.GetValue<int>());
        if (status == "rejected") Assert.NotNull(receipt["reason"]);
    }

    [Fact]
    public void ExistingExecEnvelopeKeepsItsBytesWithoutProjectInfo()
    {
        var receipt = Program.BuildScriptReceipt(JsonValue.Create(3), "exec", null, null, new());
        Assert.True(receipt.Remove("delivered_at"));
        Assert.Equal("""{"ok":true,"result":3,"host":"tekla","host_version":null,"host_pid":null,"verb":"exec"}""",
            receipt.ToJsonString());
        Assert.False(Program.BuildScriptReceipt(new JsonObject(), TeklaProjectInfo.Get, null, null, new())
            .ContainsKey("delivered_at"));
    }

    [Fact]
    public void JournalAdmitsCancelsAndTombstonesBeforeAnyWrite()
    {
        WithJournal((journal, identity, root) =>
        {
            Assert.Equal("unknown", Status(journal.Lookup()));
            var values = new JsonArray(new JsonObject { ["name"] = "description", ["type"] = "field" });
            Assert.True(journal.Admit(values).New);
            var caller = new TeklaProjectInfoJournal(identity, "op", root);
            Assert.Equal("admitted", Status(caller.Lookup()));

            var cancelled = caller.Cancel();
            Assert.Equal("terminal", Status(cancelled));
            Assert.True(cancelled["cancelled"]!.GetValue<bool>());
            var rejected = Assert.Single(cancelled["values"]!.AsArray());
            Assert.Equal("description", rejected!["name"]!.GetValue<string>());
            Assert.Equal("rejected", rejected["status"]!.GetValue<string>());
            Assert.Equal(cancelled.ToJsonString(), journal.ExecuteAdmitted(
                () => throw new InvalidOperationException("cancelled work must not run")).ToJsonString());
            Assert.False(journal.Admit(new JsonArray()).New);
            Assert.Equal(cancelled.ToJsonString(), journal.Cancel().ToJsonString());

            var unknown = new TeklaProjectInfoJournal(identity, "never-seen", root);
            Assert.Equal("terminal", Status(unknown.Cancel()));
            Assert.False(unknown.Admit(new JsonArray()).New);
        });
    }

    [Fact]
    public void JournalShowsStartedWorkAndKeepsTheTerminalReceiptUnchanged()
    {
        WithJournal((journal, identity, root) =>
        {
            Assert.True(journal.Admit(new JsonArray()).New);
            var caller = new TeklaProjectInfoJournal(identity, "op", root);
            string? observed = null;
            var receipt = journal.ExecuteAdmitted(() =>
            {
                observed = Status(caller.Cancel());
                return new JsonObject { ["ok"] = true, ["outcome"] = "applied", ["modelIdentity"] = identity.DeepClone() };
            });
            Assert.Equal("in-progress", observed);
            Assert.Equal("terminal", Status(receipt));
            Assert.Equal("applied", receipt["outcome"]!.GetValue<string>());
            Assert.Equal(receipt.ToJsonString(), caller.Lookup().ToJsonString());
            Assert.Equal(receipt.ToJsonString(), caller.Cancel().ToJsonString());
            Assert.False(journal.Admit(new JsonArray()).New);

            var otherIdentity = identity.DeepClone().AsObject();
            otherIdentity["guid"] = "52a38c8e-1bf1-4dcc-a923-67c4f8905805";
            Assert.Equal("unknown", Status(new TeklaProjectInfoJournal(otherIdentity, "op", root).Lookup()));
        });
    }

    [Theory]
    [InlineData("lookup", false)]
    [InlineData("cancel", false)]
    [InlineData("admit", false)]
    [InlineData("lookup", true)]
    public void JournalRecoversADeadOrReusedPid(string action, bool reusedPid)
    {
        WithJournal((journal, identity, root) =>
        {
            const int deadPid = int.MaxValue;
            const long startTime = 638900000000000000;
            Assert.True(journal.Admit(new JsonArray(new JsonObject
            {
                ["name"] = "description", ["type"] = "field",
            })).New);
            var entry = Directory.GetFiles(root, "*.json", SearchOption.AllDirectories).Single();
            var state = JsonNode.Parse(File.ReadAllText(entry))!.AsObject();
            state["status"] = "in-progress";
            state["executor"] = new JsonObject { ["pid"] = deadPid, ["startTimeUtcTicks"] = startTime };
            File.WriteAllText(entry, state.ToJsonString());

            var caller = new TeklaProjectInfoJournal(identity, "op", root, pid =>
            {
                Assert.Equal(deadPid, pid);
                return reusedPid ? startTime + 1 : (long?)null;
            });
            var (readmitted, interrupted) = action switch
            {
                "lookup" => (false, caller.Lookup()),
                "cancel" => (false, caller.Cancel()),
                _ => caller.Admit(new JsonArray()),
            };
            Assert.False(readmitted);
            Assert.Equal("terminal", Status(interrupted));
            Assert.Equal("interrupted", interrupted["outcome"]!.GetValue<string>());
            Assert.False(interrupted["ok"]!.GetValue<bool>());
            Assert.Equal("the bridge stopped while writing; read the model back to see which values were written",
                interrupted["reason"]!.GetValue<string>());
            var value = Assert.Single(interrupted["values"]!.AsArray());
            Assert.Equal("description", value!["name"]!.GetValue<string>());
            Assert.Equal("field", value["type"]!.GetValue<string>());
            Assert.Equal("unknown", Status(value.AsObject()));
            Assert.False(value.AsObject().ContainsKey("storedValue"));
            Assert.False(interrupted.ContainsKey("executor"));
            Assert.Equal(interrupted.ToJsonString(), journal.Lookup().ToJsonString());
            Assert.Equal(interrupted.ToJsonString(), journal.Cancel().ToJsonString());
            Assert.False(journal.Admit(new JsonArray()).New);

            bool wrote = false;
            var replay = journal.ExecuteAdmitted(() =>
            {
                wrote = true;
                return new JsonObject();
            });
            Assert.False(wrote);
            Assert.Equal(interrupted.ToJsonString(), replay.ToJsonString());
            Assert.True(new TeklaProjectInfoJournal(identity, "retry", root).Admit(new JsonArray()).New);
        });
    }

    [Fact]
    public void SetWithAnExistingOperationIdNeverWrites()
    {
        WithJournal((journal, identity, root) =>
        {
            var model = new GuardModel(identity["path"]!.GetValue<string>(), identity["guid"]!.GetValue<string>());
            var request = new JsonObject
            {
                ["operationId"] = "op",
                ["modelIdentity"] = identity.DeepClone(),
                ["fields"] = new JsonObject { ["description"] = "must not be written" },
                ["expected"] = new JsonObject(),
            };
            JsonObject Set() => TeklaProjectInfo.Run(TeklaProjectInfo.Set, model, request, root);

            Assert.True(journal.Admit(new JsonArray(new JsonObject
            {
                ["name"] = "description", ["type"] = "field",
            })).New);
            Assert.Equal("admitted", Status(Set()));
            JsonObject? duringExecution = null;
            JsonObject? persisted = null;
            var terminal = journal.ExecuteAdmitted(() =>
            {
                var entry = Directory.GetFiles(root, "*.json", SearchOption.AllDirectories).Single();
                persisted = JsonNode.Parse(File.ReadAllText(entry))!.AsObject();
                duringExecution = Set();
                return new JsonObject { ["ok"] = true, ["outcome"] = "applied" };
            });
            Assert.NotNull(persisted);
            var executor = persisted!["executor"]!.AsObject();
            using var process = Process.GetCurrentProcess();
            Assert.Equal(process.Id, executor["pid"]!.GetValue<int>());
            Assert.Equal(process.StartTime.ToUniversalTime().Ticks, executor["startTimeUtcTicks"]!.GetValue<long>());
            Assert.NotNull(duringExecution);
            Assert.Equal("in-progress", Status(duringExecution!));
            Assert.False(duringExecution!.ContainsKey("executor"));
            Assert.Equal("applied", terminal["outcome"]!.GetValue<string>());
            Assert.Equal(terminal.ToJsonString(), Set().ToJsonString());

            request["operationId"] = "cancelled";
            var cancelled = new TeklaProjectInfoJournal(identity, "cancelled", root).Cancel();
            Assert.True(cancelled["cancelled"]!.GetValue<bool>());
            Assert.Equal(cancelled.ToJsonString(), Set().ToJsonString());
            Assert.Equal("actual", model.Project.Description);
        });
    }

    [Theory]
    [InlineData("written", "written", "applied")]
    [InlineData("written", "rejected", "partial")]
    [InlineData("cut", "folded", "partial")]
    [InlineData("rejected", "rejected", "rejected")]
    public void TerminalOutcomeReflectsAllReceipts(string first, string second, string outcome)
    {
        var values = new JsonArray(new JsonObject { ["status"] = first }, new JsonObject { ["status"] = second });
        Assert.Equal(outcome, TeklaProjectInfo.WriteOutcome(values));
    }

    [Fact]
    public void RejectedSetKeepsStructuredDifferencesOnTheCliSuccessPath()
    {
        var result = JsonNode.Parse("""{"ok":false,"status":"terminal","outcome":"rejected","differences":{"name":"current"}}""");
        var envelope = Program.BuildScriptReceipt(result, TeklaProjectInfo.Set, null, null, new());
        Assert.True(envelope["ok"]!.GetValue<bool>());
        Assert.False(envelope.ContainsKey("delivered_at"));
        Assert.Equal("current", envelope["result"]!["differences"]!["name"]!.GetValue<string>());
    }

    [Fact]
    public void GuardChecksEveryExpectedValueBeforeCallingNativeSetters()
    {
        WithJournal((_, identity, root) =>
        {
            var model = new GuardModel(identity["path"]!.GetValue<string>(), identity["guid"]!.GetValue<string>());
            var request = new JsonObject
            {
                ["operationId"] = "guard",
                ["modelIdentity"] = identity.DeepClone(),
                ["fields"] = new JsonObject { ["description"] = "proposed" },
                ["expected"] = JsonNode.Parse("""{"description":"outdated","customZero":{"absent":true}}"""),
            };
            var result = TeklaProjectInfo.Run(TeklaProjectInfo.Set, model, request, root);
            Assert.Equal("rejected", result["outcome"]!.GetValue<string>());
            Assert.Equal("""{"description":"actual","customZero":0}""", result["differences"]!.ToJsonString());
            Assert.Equal("actual", model.Project.Description);
        });
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void SetChecksExpectationsOnTheSnapshotItModifies(bool interveningEdit)
    {
        WithJournal((journal, identity, root) =>
        {
            string path = identity["path"]!.GetValue<string>();
            string guid = identity["guid"]!.GetValue<string>();
            var refreshed = new GuardProject(guid)
            {
                Description = interveningEdit ? "edited in Tekla" : "actual",
                CustomZero = interveningEdit ? 7 : 0,
            };
            var model = new GuardModel(path, guid, refreshed);
            var request = new JsonObject
            {
                ["operationId"] = "op",
                ["modelIdentity"] = identity.DeepClone(),
                ["fields"] = new JsonObject { ["description"] = "proposed" },
                ["expected"] = JsonNode.Parse("""{"description":"actual","customZero":0}"""),
            };

            var result = TeklaProjectInfo.Run(TeklaProjectInfo.Set, model, request, root);

            Assert.Equal("terminal", Status(result));
            Assert.Equal(result.ToJsonString(), journal.Lookup().ToJsonString());
            if (interveningEdit)
            {
                Assert.Equal("rejected", result["outcome"]!.GetValue<string>());
                Assert.Equal("""{"description":"edited in Tekla","customZero":7}""", result["differences"]!.ToJsonString());
                Assert.Equal("edited in Tekla", refreshed.Description);
                Assert.Equal(0, model.CommitCount);
            }
            else
            {
                Assert.Equal("applied", result["outcome"]!.GetValue<string>());
                Assert.Empty(result["differences"]!.AsObject());
                Assert.Equal("proposed", refreshed.Description);
                Assert.Equal(1, model.CommitCount);
            }
        });
    }

    public sealed class GuardModel(string path, string guid, GuardProject? refreshed = null)
    {
        private int projectReads;
        public GuardProject Project { get; } = new(guid);
        public int CommitCount { get; private set; }
        public bool GetConnectionStatus() => true;
        public GuardModelInfo GetInfo() => new(path);
        public GuardProject GetProjectInfo()
        {
            projectReads++;
            return projectReads >= 3 && refreshed is not null ? refreshed : Project;
        }

        public bool CommitChanges()
        {
            CommitCount++;
            return true;
        }
    }

    public sealed class GuardModelInfo(string path)
    {
        public string ModelPath { get; } = path;
    }

    public sealed class GuardProject(string guid)
    {
        public string GUID { get; } = guid;
        public string Description { get; set; } = "actual";
        public int CustomZero { get; set; }
        public bool Modify() => true;
        public bool GetStringUserProperties(ref System.Collections.Hashtable values) => false;
        public bool GetDoubleUserProperties(ref System.Collections.Hashtable values) => false;
        public bool GetIntegerUserProperties(ref System.Collections.Hashtable values)
        {
            values["customZero"] = CustomZero;
            return true;
        }
    }

    private static string Status(JsonObject receipt) => receipt["status"]!.GetValue<string>();

    private static void WithJournal(Action<TeklaProjectInfoJournal, JsonObject, string> test)
    {
        string root = Path.Combine(Path.GetTempPath(), "aware-pi-" + Guid.NewGuid().ToString("N"));
        var identity = new JsonObject { ["path"] = @"C:\Models\Sample", ["guid"] = Guid.NewGuid().ToString("D") };
        try { test(new TeklaProjectInfoJournal(identity, "op", root), identity, root); }
        finally { if (System.IO.Directory.Exists(root)) System.IO.Directory.Delete(root, true); }
    }

}
