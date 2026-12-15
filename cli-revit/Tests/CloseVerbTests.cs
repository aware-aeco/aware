using System.IO;
using System.Runtime.CompilerServices;
using Xunit;

namespace AwareRevit.Tests;

public class CloseVerbTests
{
    // The clean-shutdown script is compiled by Revit's Roslyn at runtime, where
    // a missing member only surfaces as a 30 s timeout (#793). Revit's API has
    // no Application.Exit(); the exit path is the PostableCommand.ExitRevit
    // command. Pin that in the verb's source, since the script itself cannot be
    // compiled without the Revit API assemblies.
    [Fact]
    public void CloseScript_ExitsViaPostableExitRevit_NotApplicationExit()
    {
        var closeSource = Path.Combine(
            Path.GetDirectoryName(ThisFile())!, "..", "Sidecar", "Verbs", "Close.cs");
        var source = File.ReadAllText(closeSource);

        Assert.DoesNotContain("Application.Exit(", source);
        Assert.Contains("PostableCommand.ExitRevit", source);
    }

    static string ThisFile([CallerFilePath] string path = "") => path;
}
