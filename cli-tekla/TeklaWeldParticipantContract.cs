using System;
using System.Collections.Generic;
using System.Linq;

namespace AwareTekla;

/// <summary>
/// Whether both parts of a weld, fillet or groove, stand in Tekla as one part each. The scene may hold
/// elements that do not: a member placed as two angles, or a kind this bake does not place at all. A sound
/// weld to one of those is left out by name; it does not stop the batch.
/// </summary>
public static class TeklaWeldParticipantContract
{
    public const string LeftOutCode = "tekla-weld-participant-not-one-part";

    /// <param name="kindByElementId">Every element of the scene, whether Tekla places it or not.</param>
    /// <param name="placedIds">The elements this bake places.</param>
    /// <param name="twoPartMemberIds">The members placed as two parts.</param>
    /// <param name="boltPartIds">Shanks, heads, nuts and washers that a bolt array creates.</param>
    /// <param name="leftOut">The receipt of a weld that has to be left out, otherwise null.</param>
    /// <returns>
    /// The id that makes the weld malformed: it names no element of the scene, or a part of a bolt array,
    /// which no weld may join. Null when there is none.
    /// </returns>
    public static string? RefusedParticipant(
        string weldId,
        string mainId,
        string secondaryId,
        IDictionary<string, string> kindByElementId,
        ICollection<string> placedIds,
        ICollection<string> twoPartMemberIds,
        ICollection<string> boltPartIds,
        out Dictionary<string, object>? leftOut)
    {
        leftOut = null;
        foreach (var id in new[] { mainId, secondaryId })
            if (!kindByElementId.ContainsKey(id) || boltPartIds.Contains(id))
                return id;

        string? Reason(string field, string id)
        {
            if (twoPartMemberIds.Contains(id))
                return $"`{field}` is `{id}`, a double-angle member that Tekla holds as two parts";
            return placedIds.Contains(id)
                ? null
                : $"`{field}` is `{id}`, an element of kind `{kindByElementId[id]}` that the Tekla bake does not place";
        }
        var reasons = new[] { Reason("mainId", mainId), Reason("secondaryId", secondaryId) }
            .Where(reason => reason != null).ToList();
        if (reasons.Count > 0)
            leftOut = TeklaBevelGrooveFeature.Receipt(weldId, "weld", "unsupported", LeftOutCode,
                $"weld `{weldId}` is not placed, because a Tekla weld joins one part to one other part: {string.Join(", and ", reasons)}");
        return null;
    }
}
