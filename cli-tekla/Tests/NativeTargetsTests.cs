using System;
using System.Linq;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Scripting;
using Microsoft.CodeAnalysis.Scripting;
using Xunit;

namespace AwareTekla.Tests;

/// <summary>
/// `native-targets` (FloLess #4246 row 11). The BCL-only helper runs as real script code; the Tekla-facing lookups are
/// pinned on the source (no Tekla in CI) and proved against a live Tekla by the follow-up verification.
/// </summary>
public sealed class NativeTargetsTests
{
    private static T Run<T>(string expression)
    {
        var options = ScriptOptions.Default
            .AddReferences(typeof(object).Assembly, typeof(Enumerable).Assembly)
            .AddImports("System");
        return CSharpScript.EvaluateAsync<T>("using System;\n" + NativeTargetsScript.Helpers + "\nreturn " + expression + ";", options).GetAwaiter().GetResult();
    }

    [Fact]
    public void Script_ParsesWithNoSyntaxErrors()
    {
        var tree = Microsoft.CodeAnalysis.CSharp.CSharpSyntaxTree.ParseText(
            NativeTargetsScript.Code, new Microsoft.CodeAnalysis.CSharp.CSharpParseOptions(kind: SourceCodeKind.Script));
        var errors = tree.GetDiagnostics().Where(d => d.Severity == DiagnosticSeverity.Error).Select(d => d.ToString()).ToList();
        Assert.True(errors.Count == 0, "NativeTargetsScript has syntax errors:\n" + string.Join("\n", errors));
    }

    [Fact]
    public void CanonicalPath_IgnoresCaseSeparatorsAndTrailingSlash()
    {
        // (char)92 is one backslash, built inside the script so no escaping is involved.
        var a = Run<string>("canonicalPath(\"C:/Models/Take_5/\")");
        var b = Run<string>("canonicalPath(\"c:\" + (char)92 + \"models\" + (char)92 + \"TAKE_5\")");
        var c = Run<string>("canonicalPath(\"C:\" + (char)92 + \"Models\" + (char)92 + \"Take_5\" + (char)92)");
        var other = Run<string>("canonicalPath(\"C:/Models/Take_6\")");
        Assert.Equal(a, b);
        Assert.Equal(a, c);
        Assert.NotEqual(a, other);
    }

    // Tekla is not available here, so the contract is pinned on the source.
    [Fact]
    public void Script_NeverSaysAbsentOnDoubt()
    {
        var code = NativeTargetsScript.Body;
        // Absent needs BOTH lookups to find nothing; an exception, a bad GUID and a disagreement stay "unknown".
        // Tekla's signature is GetIdentifierByGUID(string); a System.Guid does not compile (no Tekla in CI to say so).
        Assert.Contains("GetIdentifierByGUID(guid.ToString())", code);
        Assert.Contains("SelectModelObject(new Identifier(guid))", code);
        Assert.Contains("else if (!identifierFound && !selectFound) state = \"absent\";", code);
        Assert.Contains("catch { state = \"unknown\"; }", code);
        Assert.Contains("guid != Guid.Empty", code);
        Assert.Equal(1, System.Text.RegularExpressions.Regex.Matches(code, "state = \"absent\"").Count);
    }

    [Fact]
    public void Script_RefusesAWrongOrChangedModelBeforeAnswering()
    {
        var code = NativeTargetsScript.Body;
        Assert.Contains("A different Tekla model is open than the one the caller expects", code);
        Assert.Contains("The open Tekla model changed while the parts were being looked up", code);
        // Identity is read before the lookups and again after them.
        Assert.True(code.IndexOf("canonicalPath(openPath)", StringComparison.Ordinal) < code.IndexOf("GetIdentifierByGUID", StringComparison.Ordinal));
        Assert.True(code.IndexOf("canonicalPath(afterPath)", StringComparison.Ordinal) > code.IndexOf("GetIdentifierByGUID", StringComparison.Ordinal));
    }

    [Fact]
    public void Script_IsReadOnlyAndCapped()
    {
        var code = NativeTargetsScript.Body;
        foreach (var write in new[] { ".Modify(", ".Insert(", ".Delete(", "CommitChanges", ".Select()", "SetUserProperty", "SetDynamicStringProperty" })
            Assert.DoesNotContain(write, code);
        Assert.Contains("requested.Count > " + NativeTargetsScript.MaxGuids, code);
    }
}
