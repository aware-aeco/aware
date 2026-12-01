using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Nodes;
using Xunit;

namespace AwareTekla.Tests;

public class SerializeResultTests
{
    [Fact]
    public void Null_ReturnsNull()
    {
        Assert.Null(Program.SerializeResult(null));
    }

    [Fact]
    public void String_RoundTrips()
    {
        var node = Program.SerializeResult("hello");
        Assert.Equal("hello", node!.GetValue<string>());
    }

    [Fact]
    public void Int_RoundTrips()
    {
        var node = Program.SerializeResult(7);
        Assert.Equal(7, node!.GetValue<int>());
    }

    [Fact]
    public void Bool_RoundTrips()
    {
        var node = Program.SerializeResult(true);
        Assert.True(node!.GetValue<bool>());
    }

    [Fact]
    public void Guid_SerializesAsString()
    {
        var g = Guid.NewGuid();
        var node = Program.SerializeResult(g);
        Assert.Equal(g.ToString(), node!.GetValue<string>());
    }

    [Fact]
    public void Enumerable_BecomesJsonArray()
    {
        var node = Program.SerializeResult(new List<int> { 1, 2, 3 });
        var arr = Assert.IsType<JsonArray>(node);
        Assert.Equal(3, arr.Count);
        Assert.Equal(1, arr[0]!.GetValue<int>());
    }

    [Fact]
    public void Dictionary_BecomesJsonObject()
    {
        var input = new Dictionary<string, object?> { ["a"] = 1, ["b"] = "two" };
        var node = Program.SerializeResult(input);
        var obj = Assert.IsType<JsonObject>(node);
        Assert.Equal(1, obj["a"]!.GetValue<int>());
        Assert.Equal("two", obj["b"]!.GetValue<string>());
    }

    [Fact]
    public void ObjectWithGuidProperty_SerializesThatGuid()
    {
        var id = new FakeIdentifier { GUID = Guid.NewGuid() };
        var node = Program.SerializeResult(id);
        Assert.Equal(id.GUID.ToString(), node!.GetValue<string>());
    }

    [Fact]
    public void PlainPoco_FallsBackToJsonObject()
    {
        var node = Program.SerializeResult(new Point { X = 4, Y = 9 });
        var obj = Assert.IsType<JsonObject>(node);
        Assert.Equal(4, obj["X"]!.GetValue<int>());
        Assert.Equal(9, obj["Y"]!.GetValue<int>());
    }

    [Fact]
    public void DeepAnonymousResult_RoundTripsThroughExec()
    {
        var (exitCode, receipt, stderr) = RunExec("""
            object result = new { value = 42 };
            for (int i = 0; i < 80; i++) result = new { next = result };
            return result;
            """);

        Assert.Equal(0, exitCode);
        Assert.True(receipt["ok"]!.GetValue<bool>());
        JsonNode? node = receipt["result"];
        for (int i = 0; i < 80; i++) node = Assert.IsType<JsonObject>(node)["next"];
        Assert.Equal(42, node!["value"]!.GetValue<int>());
        Assert.Null(receipt["unserializable_result_paths"]);
        Assert.Empty(stderr);
    }

    [Fact]
    public void Cycle_IsMarkedAndSharedReferencesStillSerialize()
    {
        var input = new ResultLink();
        input.Next = input;
        var shared = new { value = 7 };
        var node = Assert.IsType<JsonObject>(
            Program.SerializeResult(new { input, first = shared, second = shared }));
        var link = Assert.IsType<JsonObject>(node["input"]);
        var marker = Assert.IsType<JsonObject>(link["Next"]);
        Assert.Equal(typeof(ResultLink).FullName, marker["$unserializable"]!.GetValue<string>());
        Assert.Contains("cycle", marker["error"]!.GetValue<string>());
        Assert.Equal("Friday", link["Day"]!.GetValue<string>());
        Assert.Equal(7, node["first"]!["value"]!.GetValue<int>());
        Assert.Equal(7, node["second"]!["value"]!.GetValue<int>());
    }

    [Fact]
    public void ThrowingGetter_PreservesSiblingsAndReportsItsPath()
    {
        var (exitCode, receipt, stderr) = RunExec("""
            class Row
            {
                public int Kept => 7;
                public int Broken => throw new InvalidOperationException("getter failed\nextra detail");
                public int this[int index] => throw new Exception("indexer was called");
            }
            return new Dictionary<string, object> { ["a.b"] = new[] { new Row() }, ["other"] = true };
            """);

        Assert.Equal(0, exitCode);
        Assert.True(receipt["ok"]!.GetValue<bool>());
        const string path = """$["a.b"][0]["Broken"]""";
        var paths = Assert.IsType<JsonArray>(receipt["unserializable_result_paths"]);
        Assert.Equal(path, Assert.Single(paths)!.GetValue<string>());
        var result = Assert.IsType<JsonObject>(receipt["result"]);
        Assert.True(result["other"]!.GetValue<bool>());
        var row = Assert.IsType<JsonObject>(result["a.b"]![0]);
        Assert.Equal(7, row["Kept"]!.GetValue<int>());
        Assert.False(row.ContainsKey("Item"));
        var marker = Assert.IsType<JsonObject>(row["Broken"]);
        Assert.Equal(typeof(int).FullName, marker["$unserializable"]!.GetValue<string>());
        Assert.Contains("InvalidOperationException: getter failed", marker["error"]!.GetValue<string>());
        var line = Assert.Single(stderr.TrimEnd().Split('\n'));
        Assert.Contains(path, line);
        Assert.Contains("getter failed", line);
    }

    [Fact]
    public void UnsupportedValues_AreMarkedWithoutLosingSiblings()
    {
        var (exitCode, receipt, stderr) = RunExec("""
            return new object[] { 1, double.NaN, typeof(string), true };
            """);

        Assert.Equal(0, exitCode);
        Assert.True(receipt["ok"]!.GetValue<bool>());
        var paths = Assert.IsType<JsonArray>(receipt["unserializable_result_paths"]);
        Assert.Collection(paths,
            path => Assert.Equal("$[1]", path!.GetValue<string>()),
            path => Assert.Equal("$[2]", path!.GetValue<string>()));
        var result = Assert.IsType<JsonArray>(receipt["result"]);
        Assert.Equal(1, result[0]!.GetValue<int>());
        Assert.Equal(typeof(double).FullName, result[1]!["$unserializable"]!.GetValue<string>());
        Assert.Equal(typeof(string).GetType().FullName, result[2]!["$unserializable"]!.GetValue<string>());
        Assert.True(result[3]!.GetValue<bool>());
        Assert.Equal(2, stderr.TrimEnd().Split('\n').Length);
    }

    static (int ExitCode, JsonNode Receipt, string Stderr) RunExec(string code)
    {
        // CodeBase locates the original executable with its .config and dependencies,
        // even when the .NET Framework test runner shadow-copies loaded assemblies.
        var executable = new Uri(typeof(Program).Assembly.CodeBase).LocalPath;
        using var process = Process.Start(new ProcessStartInfo(executable, "exec --json-stdin")
        {
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        })!;
        var stdout = process.StandardOutput.ReadToEndAsync();
        var stderr = process.StandardError.ReadToEndAsync();
        process.StandardInput.WriteLine(JsonSerializer.Serialize(new { code }));
        process.StandardInput.Close();
        if (!process.WaitForExit(30000))
        {
            process.Kill();
            process.WaitForExit();
            throw new TimeoutException("Model-free Tekla exec did not exit.");
        }
        var output = stdout.GetAwaiter().GetResult();
        var diagnostics = stderr.GetAwaiter().GetResult();
        Assert.False(string.IsNullOrWhiteSpace(output), $"No receipt (exit {process.ExitCode}). {diagnostics}");
        var receipt = JsonNode.Parse(output,
            documentOptions: new JsonDocumentOptions { MaxDepth = int.MaxValue });
        return (process.ExitCode, receipt!, diagnostics);
    }

    sealed class ResultLink
    {
        public ResultLink? Next { get; set; }
        public DayOfWeek Day = DayOfWeek.Friday;
    }

    sealed class FakeIdentifier
    {
        public Guid GUID { get; set; }
    }

    sealed class Point
    {
        public int X { get; set; }
        public int Y { get; set; }
    }
}
