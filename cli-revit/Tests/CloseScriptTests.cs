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
}
