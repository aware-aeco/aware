namespace AwareTekla;

/// <summary>
/// Read-only "do these parts still exist?" query (FloLess epic #4246 row 11). FloLess remembers the GUID of every part it
/// wrote a user attribute on; before it tells a person that a removed value stays on a part, it asks whether the part is
/// still in the open model. Nothing is selected for the user, modified, inserted or committed.
/// A result is `present`, `absent` or `unknown`. `absent` is said only when two independent lookups agree the part is
/// gone; a bad GUID, a failed read or a disagreement is `unknown`, which FloLess treats as "cannot tell".
/// The answer is for ONE model: the caller names the model path it expects, and the script refuses (throws) when the
/// open model is a different one, or when the open model changed while it was reading, so a wrong model can never say "absent".
/// </summary>
internal static class NativeTargetsScript
{
    internal const int MaxGuids = 500;

    internal const string Usings = """
using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using Tekla.Structures.Model;
""";

    /// <summary>BCL-only helpers, separate so tests can execute them without Tekla.</summary>
    internal const string Helpers = """
// The same comparison for both sides: separators and a trailing slash do not make a different model.
Func<string, string> canonicalPath = raw =>
    (raw ?? "").Trim().Replace('/', (char)92).TrimEnd((char)92).ToLowerInvariant();
""";

    internal const string Body = """

object value;
string expectedPath = "";
if (args != null && args.TryGetValue("modelPath", out value)) expectedPath = value as string ?? "";
if (String.IsNullOrWhiteSpace(expectedPath)) throw new Exception("native-targets needs the model path the caller expects.");
var requested = new List<string>();
if (args != null && args.TryGetValue("guids", out value))
{
    var list = value as IList;
    if (list != null)
        foreach (var item in list)
        {
            var text = item as string;
            if (text != null && !requested.Contains(text)) requested.Add(text);
        }
}
if (requested.Count > 500) throw new Exception("native-targets answers at most 500 GUIDs at a time; ask for fewer.");

var m = model as Model;
if (m == null || !m.GetConnectionStatus()) throw new Exception("No Tekla model is open, so there are no parts to look up.");
string openPath = "";
try { openPath = m.GetInfo().ModelPath; } catch (Exception ex) { throw new Exception("Tekla did not say which model is open: " + ex.Message); }
if (canonicalPath(openPath) != canonicalPath(expectedPath))
    throw new Exception("A different Tekla model is open than the one the caller expects, so no part was looked up.");

var results = new List<object>();
foreach (var text in requested)
{
    string state = "unknown";
    Guid guid;
    if (Guid.TryParse(text, out guid) && guid != Guid.Empty)
    {
        try
        {
            // Two independent lookups must agree; anything else (an exception, one null and one not) is "unknown".
            var byGuid = m.GetIdentifierByGUID(guid.ToString());
            bool identifierFound = byGuid != null && byGuid.ID > 0;
            var selected = m.SelectModelObject(new Identifier(guid));
            bool selectFound = selected != null;
            if (identifierFound && selectFound) state = "present";
            else if (!identifierFound && !selectFound) state = "absent";
        }
        catch { state = "unknown"; }
    }
    results.Add(new Dictionary<string, object> { { "guid", text }, { "state", state } });
}

// The model must still be the same one after reading; if it was switched meanwhile, nothing above can be trusted.
string afterPath = "";
try { afterPath = m.GetInfo().ModelPath; } catch (Exception ex) { throw new Exception("Tekla did not say which model is open after the lookup: " + ex.Message); }
if (canonicalPath(afterPath) != canonicalPath(expectedPath))
    throw new Exception("The open Tekla model changed while the parts were being looked up, so the answer was discarded.");

return new Dictionary<string, object>
{
    { "model_path", openPath },
    { "count", results.Count },
    { "results", results },
};
""";

    internal const string Code = Usings + "\n" + Helpers + "\n" + Body;
}
