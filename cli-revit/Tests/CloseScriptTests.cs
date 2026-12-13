using System.IO;
using System.Linq;
using AwareRevit.Sidecar.Verbs;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Scripting;
using Microsoft.CodeAnalysis.Scripting;
using Xunit;

namespace AwareRevit.Tests;

public class CloseScriptTests
{
    // The real check for #793: compile the exact script the close verb sends,
    // against the Revit API reference assemblies, as the in-Revit ScriptEngine
    // would. A nonexistent member (Application.Exit) fails here at test time
    // instead of as a 30 s timeout. Skipped when no Revit API is available
    // (same policy as BakeSceneScriptTests).
    [Fact]
    public void CloseScript_CompilesAgainstTheRevitApi()
    {
        var revitDir = BakeSceneScriptTests.FindRevitInstall();
        if (revitDir is null) return; // no Revit API assemblies here — nothing to compile against

        var references = new[]
        {
            MetadataReference.CreateFromFile(typeof(object).Assembly.Location),
            MetadataReference.CreateFromFile(typeof(System.Linq.Enumerable).Assembly.Location),
            MetadataReference.CreateFromFile(Path.Combine(revitDir, "RevitAPI.dll")),
            MetadataReference.CreateFromFile(Path.Combine(revitDir, "RevitAPIUI.dll")),
        };

        // ScriptEngine supplies `uiapp` as a global; declare it here so the compile
        // needs no compile-time Revit reference in the test assembly.
        const string globalsStub = "Autodesk.Revit.UI.UIApplication uiapp = null;\n";
        var options = ScriptOptions.Default
            .WithReferences(references)
            .WithImports("System", "Autodesk.Revit.UI");

        var diagnostics = CSharpScript.Create<object>(globalsStub + Close.ExitScript, options).Compile();
        var errors = diagnostics
            .Where(d => d.Severity == DiagnosticSeverity.Error)
            .Select(d => d.ToString())
            .ToList();
        Assert.True(errors.Count == 0, string.Join("\n", errors));
    }

    [Theory]
    [InlineData("{\"ok\":false,\"error\":\"compile error: (1,19): error CS1061\"}")]
    [InlineData("{\"ok\":true,\"result\":{}}\n{\"ok\":false,\"error\":\"runtime exception\"}")]
    public void ExecRefusal_ReturnsTheAddInsErrorWhenTheScriptWasRejected(string execOutput)
    {
        var refusal = Close.ExecRefusal(execOutput);

        Assert.NotNull(refusal);
        Assert.StartsWith("Revit rejected the exit script: ", refusal);
    }

    [Theory]
    [InlineData("")]
    [InlineData("not json")]
    [InlineData("42")]
    [InlineData("{\"ok\":true,\"result\":{\"exit_posted\":true}}")]
    [InlineData("{\"error\":\"no ok key\"}")]
    [InlineData("{\"ok\":\"no\",\"error\":\"non-boolean ok\"}")]
    [InlineData("{\"ok\":false}")]
    [InlineData("{\"ok\":false,\"error\":42}")]
    [InlineData("{\"ok\":false,\"error\":\"pipe transport failed: broken pipe\"}")]
    [InlineData("{\"ok\":false,\"error\":\"response JSON parse failed: bad\"}")]
    public void ExecRefusal_IsNullWhenThereIsNoScriptRefusal(string execOutput)
    {
        // Transport failures are the pipe race (exit pending), and a missing or
        // non-boolean `ok` is not a refusal. None of these may throw either.
        Assert.Null(Close.ExecRefusal(execOutput));
    }
}
