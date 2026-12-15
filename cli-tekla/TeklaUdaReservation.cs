using System;
using System.Collections.Generic;
using System.Linq;

namespace AwareTekla;

/// <summary>One case-insensitive target namespace for bake-scene stamps, labels, and user values.</summary>
public static class TeklaUdaReservation
{
    public const string Source = "USER_FIELD_1";
    public const string Record = "USER_FIELD_2";
    public const string Scene = "USER_FIELD_3";
    public const string Owner = "USER_FIELD_4";
    public const string Comment = "comment";
    public const string RequestedProfile = "AWARE_REQUESTED_PROFILE";

    internal static StringComparer NameComparer => StringComparer.OrdinalIgnoreCase;

    static readonly Dictionary<string, string> Reserved = new(NameComparer)
    {
        [Source] = "it is the UDA bake-scene stamps the part's source ownership into",
        [Record] = "it is the UDA bake-scene stamps the part's record id into",
        [Scene] = "it is the UDA bake-scene stamps the part's scene hash into",
        [Owner] = "it is the UDA bake-scene stamps the part's ownership marker into",
        [Comment] = "it is the part's Comment, which carries `meta.description`",
        [RequestedProfile] = "it is the UDA bake-scene records a profile-less line's requested profile in",
    };

    internal static string? LabelRefusal(string name) =>
        Reserved.TryGetValue(name, out var reason) ? reason : null;

    internal static string? UserRefusal(string name, IReadOnlyList<Guid> targets,
        IReadOnlyDictionary<Guid, TeklaMemberLabels> labels,
        IReadOnlyDictionary<(Guid, string), int> claims)
    {
        var reason = LabelRefusal(name);
        if (reason != null) return reason;
        if (targets.Any(guid => labels.TryGetValue(guid, out var label)
            && label.Set.Properties.Any(property => NameComparer.Equals(property.Key, name))))
            return "the target is reserved by a member label";
        if (targets.Any(guid => claims[(guid, name)] > 1))
            return "multiple user values target this name on the same native object";
        return null;
    }

    internal sealed class TargetComparer : IEqualityComparer<(Guid Guid, string Name)>
    {
        public bool Equals((Guid Guid, string Name) x, (Guid Guid, string Name) y) =>
            x.Guid == y.Guid && NameComparer.Equals(x.Name, y.Name);

        public int GetHashCode((Guid Guid, string Name) target) =>
            target.Guid.GetHashCode() ^ NameComparer.GetHashCode(target.Name);
    }
}
