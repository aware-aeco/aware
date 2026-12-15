using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Nodes;
using System.Threading;

namespace AwareTekla;

// Each sidecar invocation is a process. Publish complete states atomically so
// a receipt lookup can run while a native write holds the model reservation.
internal sealed class TeklaProjectInfoJournal
{
    private readonly JsonObject identity;
    private readonly string operationId;
    private readonly string modelKey;
    private readonly string operationKey;
    private readonly string directory;
    private readonly string entry;
    private readonly Func<int, long?> runningProcessStartTime;

    internal TeklaProjectInfoJournal(JsonObject identity, string operationId, string? root = null,
        Func<int, long?>? runningProcessStartTime = null)
    {
        this.identity = identity;
        this.operationId = operationId;
        this.runningProcessStartTime = runningProcessStartTime ?? RunningProcessStartTime;
        modelKey = Hash(identity["path"]!.GetValue<string>().ToUpperInvariant() + "\0" + identity["guid"]!.GetValue<string>());
        operationKey = Hash(operationId);
        directory = Path.Combine(root ?? Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "aware", "tekla-project-info"), modelKey);
        entry = Path.Combine(directory, operationKey + ".json");
    }

    private static string Hash(string value)
    {
        using var sha = SHA256.Create();
        return BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(value))).Replace("-", "");
    }

    private static T WithLock<T>(string name, Func<T> action)
    {
        using var mutex = new Mutex(false, "Local\\aware-tekla-project-info-" + name);
        try { mutex.WaitOne(); }
        catch (AbandonedMutexException) { /* Acquired. The journal state survives the process. */ }
        try { return action(); }
        finally { mutex.ReleaseMutex(); }
    }

    private T WithOperationLock<T>(Func<T> action) => WithLock(modelKey + "-" + operationKey, action);

    private JsonObject State(string status) => new()
    {
        ["ok"] = true, ["status"] = status, ["operationId"] = operationId,
        ["modelIdentity"] = identity.DeepClone(),
    };

    internal JsonObject Lookup() => WithOperationLock(() => PublicState(ReadRecovering()));

    private JsonObject ReadState()
    {
        try
        {
            using var stream = new FileStream(entry, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
            using var reader = new StreamReader(stream);
            return JsonNode.Parse(reader.ReadToEnd())!.AsObject();
        }
        catch (FileNotFoundException) { return State("unknown"); }
        catch (DirectoryNotFoundException) { return State("unknown"); }
    }

    // Called with the operation lock held so recovery cannot replace a receipt
    // published by the executing process or by another reader.
    private JsonObject ReadRecovering()
    {
        var current = ReadState();
        if (Status(current) != "in-progress" || current["executor"] is not JsonObject executor)
            return current;

        var pid = executor["pid"]!.GetValue<int>();
        var startTime = executor["startTimeUtcTicks"]!.GetValue<long>();
        try
        {
            if (runningProcessStartTime(pid) == startTime) return current;
        }
        catch (Win32Exception)
        {
            // An inaccessible process cannot be distinguished from a live writer.
            return current;
        }

        const string reason = "the bridge stopped while writing; read the model back to see which values were written";
        var receipt = State("terminal");
        receipt["ok"] = false;
        receipt["outcome"] = "interrupted";
        receipt["reason"] = reason;
        receipt["values"] = ValueRows(current["requested"] as JsonArray, "unknown", reason);
        return Publish(receipt);
    }

    private static long? RunningProcessStartTime(int pid)
    {
        try
        {
            using var process = Process.GetProcessById(pid);
            return process.HasExited ? (long?)null : process.StartTime.ToUniversalTime().Ticks;
        }
        catch (ArgumentException) { return null; }
        catch (InvalidOperationException) { return null; }
    }

    private static JsonObject PublicState(JsonObject state)
    {
        if (Status(state) == "in-progress")
        {
            state.Remove("executor");
            state.Remove("requested");
        }
        return state;
    }

    private JsonObject Publish(JsonObject state)
    {
        Directory.CreateDirectory(directory);
        // Keep the staging file on the same volume without repeating the operation hash.
        var temporary = Path.Combine(directory, Guid.NewGuid().ToString("N") + ".tmp");
        try
        {
            using (var file = new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                var bytes = Encoding.UTF8.GetBytes(state.ToJsonString());
                file.Write(bytes, 0, bytes.Length);
                file.Flush(flushToDisk: true);
            }
            if (File.Exists(entry)) File.Replace(temporary, entry, null);
            else File.Move(temporary, entry);
            return state;
        }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
    }

    private static string Status(JsonObject state) => state["status"]!.GetValue<string>();

    internal (bool New, JsonObject State) Admit(JsonArray requested) => WithOperationLock(() =>
    {
        var current = ReadRecovering();
        if (Status(current) != "unknown") return (false, PublicState(current));
        var admitted = State("admitted");
        admitted["requested"] = requested.DeepClone();
        return (true, Publish(admitted));
    });

    internal JsonObject Cancel() => WithOperationLock(() =>
    {
        var current = ReadRecovering();
        if (Status(current) is "in-progress" or "terminal") return PublicState(current);
        var cancelled = State("terminal");
        cancelled["ok"] = false;
        cancelled["outcome"] = "rejected";
        cancelled["cancelled"] = true;
        const string reason = "cancelled before the operation started";
        cancelled["reason"] = reason;
        cancelled["values"] = RejectedValues(current["requested"] as JsonArray, reason);
        return Publish(cancelled);
    });

    internal static JsonArray RejectedValues(JsonArray? requested, string reason) =>
        ValueRows(requested, "rejected", reason);

    private static JsonArray ValueRows(JsonArray? requested, string status, string reason)
    {
        var values = new JsonArray();
        if (requested == null) return values;
        foreach (var request in requested)
        {
            var property = request!.AsObject();
            values.Add(new JsonObject
            {
                ["name"] = property["name"]?.DeepClone(), ["type"] = property["type"]?.DeepClone(),
                ["status"] = status, ["reason"] = reason,
            });
        }
        return values;
    }

    internal JsonObject ExecuteAdmitted(Func<JsonObject> write) => WithLock(modelKey, () =>
    {
        var (started, state) = WithOperationLock(() =>
        {
            var current = ReadRecovering();
            if (Status(current) != "admitted") return (false, PublicState(current));

            using var process = Process.GetCurrentProcess();
            var executing = State("in-progress");
            executing["executor"] = new JsonObject
            {
                ["pid"] = process.Id,
                ["startTimeUtcTicks"] = process.StartTime.ToUniversalTime().Ticks,
            };
            executing["requested"] = current["requested"]?.DeepClone();
            Publish(executing);
            return (true, current);
        });
        if (!started) return state;

        JsonObject receipt;
        try { receipt = write(); }
        catch (Exception error)
        {
            receipt = State("terminal");
            receipt["ok"] = false;
            receipt["outcome"] = "rejected";
            receipt["reason"] = error.Message;
            receipt["values"] = RejectedValues(state["requested"] as JsonArray, error.Message);
        }
        receipt["status"] = "terminal";
        receipt["operationId"] = operationId;
        receipt["values"] ??= new JsonArray();
        return WithOperationLock(() =>
        {
            var current = ReadState();
            return Status(current) == "in-progress" ? Publish(receipt) : PublicState(current);
        });
    });
}
