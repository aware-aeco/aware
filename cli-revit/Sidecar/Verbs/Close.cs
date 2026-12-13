// close verb: clean shutdown via the add-in (PostCommand(ExitRevit)) followed by
// a Process.HasExited wait. Force-kill is gated behind explicit `force: true`.
// Mirrors cli-tekla's data-loss acknowledgement pattern.

using System.Diagnostics;
using System.IO;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace AwareRevit.Sidecar.Verbs;

internal static class Close
{
    // Revit's API has no application-level exit method; the clean exit is the
    // ExitRevit postable command, which keeps Revit's own save prompt for unsaved models.
    internal const string ExitScript =
        """
        // Exit Revit through its own command, so its save prompts still run. PostCommand
        // schedules on the UI thread; the exec call returns immediately after the post.
        var exitId = Autodesk.Revit.UI.RevitCommandId
            .LookupPostableCommandId(Autodesk.Revit.UI.PostableCommand.ExitRevit);
        if (exitId != null) uiapp.PostCommand(exitId);
        return new { exit_posted = exitId != null };
        """;

    public static async Task<int> RunAsync(JsonNode? input)
    {
        var version = input?["version"]?.GetValue<string>();
        int? hostPid = null;
        if (input?["host_pid"] is JsonNode pidNode && pidNode.GetValueKind() == System.Text.Json.JsonValueKind.Number)
            hostPid = pidNode.GetValue<int>();
        var force = input?["force"]?.GetValue<bool>() ?? false;

        var all = RevitProcessFinder.Enumerate();
        var matches = RevitProcessFinder.Filter(all, version, hostPid);
        if (matches.Count == 0)
        {
            Console.WriteLine(Receipts.GenericFail("close",
                all.Count == 0 ? "no Revit instance running" : "no matching target").ToJsonString());
            return 1;
        }
        if (matches.Count > 1)
        {
            Console.WriteLine(Receipts.GenericFail("close",
                $"ambiguous target ({matches.Count} matches). Pass version or host_pid.").ToJsonString());
            return 4;
        }
        var target = matches[0];

        if (force)
        {
            try { Process.GetProcessById(target.Pid).Kill(); }
            catch (Exception e)
            {
                Console.WriteLine(Receipts.GenericFail("close", $"Process.Kill failed: {e.Message}").ToJsonString());
                return 2;
            }
            await WaitForExitAsync(target.Pid, TimeSpan.FromSeconds(15));
            Console.WriteLine(Receipts.CloseOk(target.Pid, target.Version, "force").ToJsonString());
            return 0;
        }

        // Clean path: ask the add-in to exit Revit via an exec request.
        var execInput = new JsonObject
        {
            ["verb"]    = "exec",
            ["host_pid"] = target.Pid,
            ["code"]    = ExitScript,
            ["args"]    = new JsonObject(),
        };

        int execExit;
        using var sw = new StringWriter();
        var originalOut = Console.Out;
        Console.SetOut(sw);
        try { execExit = await Exec.RunAsync(execInput); }
        finally { Console.SetOut(originalOut); }

        // A script the add-in ran and rejected (a compile error, or a runtime
        // exception) will never exit Revit. Report it now instead of waiting.
        if (execExit != 0 && ExecRefusal(sw.ToString()) is string refusal)
        {
            Console.WriteLine(Receipts.GenericFail("close", refusal).ToJsonString());
            return 2;
        }

        // Otherwise the exec reply may be missing because Revit exited while the
        // pipe write was in flight. Treat that as exit-pending and verify via
        // Process.HasExited.
        var exited = await WaitForExitAsync(target.Pid, TimeSpan.FromSeconds(30));
        if (!exited)
        {
            Console.WriteLine(Receipts.GenericFail("close",
                "Revit did not exit within 30s of the exit command. " +
                "Re-issue with force=true if data loss is acceptable.").ToJsonString());
            return 2;
        }
        Console.WriteLine(Receipts.CloseOk(target.Pid, target.Version, "clean").ToJsonString());
        return 0;
    }

    // The exec receipt's error when the add-in returned ok:false for the script,
    // or null when the reply is missing, unparseable, or a transport failure.
    // Transport failures are the pipe race above, so they are not refusals.
    internal static string? ExecRefusal(string execOutput)
    {
        var last = execOutput
            .Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .LastOrDefault();
        if (last is null) return null;

        JsonObject? receipt;
        try { receipt = JsonNode.Parse(last) as JsonObject; }
        catch (JsonException) { return null; }
        if (receipt is null) return null;

        // Only a boolean false is a refusal; a missing or non-boolean `ok` is not.
        if (receipt["ok"] is not JsonValue okNode || !okNode.TryGetValue<bool>(out var ok) || ok)
            return null;
        if (receipt["error"] is not JsonValue errorNode || !errorNode.TryGetValue<string>(out var error)
            || string.IsNullOrEmpty(error))
            return null;
        if (error.StartsWith("pipe transport failed", StringComparison.Ordinal) ||
            error.StartsWith("response JSON parse failed", StringComparison.Ordinal))
            return null;

        return $"Revit rejected the exit script: {error}";
    }

    static async Task<bool> WaitForExitAsync(int pid, TimeSpan timeout)
    {
        var deadline = DateTime.UtcNow + timeout;
        while (DateTime.UtcNow < deadline)
        {
            try
            {
                var p = Process.GetProcessById(pid);
                if (p.HasExited) return true;
            }
            catch (ArgumentException) { return true; /* process gone */ }
            await Task.Delay(500);
        }
        return false;
    }
}
