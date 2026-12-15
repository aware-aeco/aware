using System.Text.Json.Nodes;
using AwareRevit.Sidecar.Verbs;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Scripting;
using Microsoft.CodeAnalysis.Scripting;
using Xunit;

namespace AwareRevit.Tests;

public class ProjectInfoTests
{
    [Fact]
    public void ReadOnlyRequestKeepsHostSelection()
    {
        var input = JsonNode.Parse("""{"host_pid":17,"version":"2026","transaction":"auto","code":"ignored"}""");
        var request = ProjectInfo.BuildRequest(input);
        Assert.Equal("none", request["transaction"]!.GetValue<string>());
        Assert.Equal(17, request["host_pid"]!.GetValue<int>());
        Assert.Equal("2026", request["version"]!.GetValue<string>());
        var code = request["code"]!.GetValue<string>();
        Assert.DoesNotContain("ignored", code);
        var script = CSharpSyntaxTree.ParseText(code, new CSharpParseOptions(kind: SourceCodeKind.Script));
        Assert.DoesNotContain(script.GetDiagnostics(), diagnostic => diagnostic.Severity == DiagnosticSeverity.Error);
    }

    [Fact]
    public void ReadScriptCompilesAgainstTheRevitApi()
    {
        var revitDir = BakeSceneScriptTests.FindRevitInstall();
        if (revitDir is null) return;

        var references = new[]
        {
            MetadataReference.CreateFromFile(typeof(object).Assembly.Location),
            MetadataReference.CreateFromFile(typeof(Enumerable).Assembly.Location),
            MetadataReference.CreateFromFile(Path.Combine(revitDir, "RevitAPI.dll")),
            MetadataReference.CreateFromFile(Path.Combine(revitDir, "RevitAPIUI.dll")),
        };
        var options = ScriptOptions.Default.WithReferences(references)
            .WithImports("System", "System.Collections.Generic", "System.Linq", "Autodesk.Revit.DB");
        var code = ProjectInfo.BuildRequest(null)["code"]!.GetValue<string>();

        var errors = CSharpScript.Create<object>(code, options, typeof(ProjectInfoScriptGlobals)).Compile()
            .Where(diagnostic => diagnostic.Severity == DiagnosticSeverity.Error);
        Assert.Empty(errors);
    }

    [Theory]
    [InlineData("Double", true, 1)]
    [InlineData("Double", false, 0)]
    [InlineData("Integer", true, 0)]
    [InlineData("String", false, 0)]
    [InlineData("ElementId", true, 0)]
    public void ParameterMappingPreservesUnsetRawValuesAndUnits(string storage, bool hasValue, int unitReads)
    {
        int reads = 0;
        var row = ProjectInfoParameter.Map("Example", storage, hasValue,
            () => { ++reads; return "spec"; }, false, null,
            () => "", () => 0, () => 12.5, () => -42L);
        Assert.Equal(unitReads, reads);
        Assert.Equal(hasValue, row["value"] != null);
        Assert.Equal(hasValue && storage == "Double", row.ContainsKey("unitTypeId"));
        if (storage == "ElementId") Assert.Equal(-42L, row["value"]);
    }

    [Fact]
    public void ExistingExecReceiptKeepsItsBytes()
    {
        const string golden = """{"ok":true,"verb":"exec","result":{"value":0}}""";
        var receipt = JsonNode.Parse(golden)!.AsObject();
        ProjectInfo.NormalizeReceipt(receipt, "exec");
        Assert.Equal(golden, receipt.ToJsonString());
    }
}

public sealed class ProjectInfoScriptGlobals
{
    public object uiapp { get; set; } = null!;
}
