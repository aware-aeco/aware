using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace AwareTekla.Tests;

public sealed class TeklaWeldParticipantContractTests
{
    static readonly Dictionary<string, string> Kinds = new()
    {
        ["PL1"] = "plate", ["PL2"] = "plate", ["DA1"] = "member", ["MESH1"] = "mesh", ["EXT1"] = "extrusion", ["SHANK"] = "bolt-shank",
    };

    [Fact]
    public void TwoOrdinaryPartsAreWelded()
    {
        Assert.Null(Refused("PL2", "PL1", out var leftOut));
        Assert.Null(leftOut);
    }

    [Theory]
    [InlineData("DA1", "`mainId` is `DA1`, a double-angle member that Tekla holds as two parts")]
    [InlineData("MESH1", "`mainId` is `MESH1`, an element of kind `mesh` that the Tekla bake does not place")]
    [InlineData("EXT1", "`mainId` is `EXT1`, an element of kind `extrusion` that the Tekla bake does not place")]
    public void APartThatIsNotOnePartLeavesTheWeldOut(string mainId, string reason)
    {
        Assert.Null(Refused(mainId, "PL1", out var leftOut));

        Assert.Equal("W1", leftOut!["id"]);
        Assert.Equal("weld", leftOut["kind"]);
        Assert.Equal("unsupported", leftOut["status"]);
        Assert.Equal("tekla-weld-participant-not-one-part", leftOut["code"]);
        Assert.Contains("weld `W1`", (string)leftOut["message"]);
        Assert.Contains(reason, (string)leftOut["message"]);
        Assert.DoesNotContain("secondaryId", (string)leftOut["message"]);
    }

    [Fact]
    public void BothPartsAreNamedInOneRow()
    {
        Assert.Null(Refused("DA1", "MESH1", out var leftOut));

        Assert.Contains("`mainId` is `DA1`", (string)leftOut!["message"]);
        Assert.Contains("`secondaryId` is `MESH1`", (string)leftOut["message"]);
    }

    [Theory]
    [InlineData("NOWHERE", "PL1", "NOWHERE")]
    [InlineData("PL1", "", "")]
    [InlineData("SHANK", "PL1", "SHANK")]
    [InlineData("DA1", "NOWHERE", "NOWHERE")]
    [InlineData("MESH1", "SHANK", "SHANK")]
    public void AnUnknownIdAndABoltPartMakeTheWeldMalformed(string mainId, string secondaryId, string refused)
    {
        Assert.Equal(refused, Refused(mainId, secondaryId, out var leftOut));
        Assert.Null(leftOut);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public void ALeftOutWeldMovesToUnsupportedUnlessARecordFailed(bool aRecordFailed)
    {
        Refused("DA1", "PL1", out var leftOut);
        var operations = new Dictionary<string, IDictionary<string, object>>
        {
            ["W1"] = new Dictionary<string, object>(),
            ["W2"] = new Dictionary<string, object>(),
        };
        var order = new List<Tuple<string, string>>
        {
            Tuple.Create("PL1", "plate"), Tuple.Create("W1", "weld"), Tuple.Create("W2", "weld"),
        };
        var unsupported = new List<Dictionary<string, object>>();
        var failed = new List<Dictionary<string, object>>();
        if (aRecordFailed) failed.Add(new Dictionary<string, object> { ["id"] = "PL1" });

        Assert.Equal(!aRecordFailed,
            TeklaBevelGrooveFeature.LeaveOut(new[] { leftOut! }, operations, order, unsupported, failed));

        Assert.Equal(aRecordFailed ? new object[0] : new object[] { "W1" }, unsupported.Select(row => row["id"]));
        Assert.Equal(aRecordFailed ? new[] { "PL1", "W1", "W2" } : new[] { "PL1", "W2" }, order.Select(item => item.Item1));
        Assert.Equal(aRecordFailed ? new[] { "W1", "W2" } : new[] { "W2" }, operations.Keys);
    }

    static string? Refused(string mainId, string secondaryId, out Dictionary<string, object>? leftOut) =>
        TeklaWeldParticipantContract.RefusedParticipant("W1", mainId, secondaryId, Kinds,
            placedIds: new[] { "PL1", "PL2", "DA1", "SHANK" }, twoPartMemberIds: new[] { "DA1" },
            boltPartIds: new[] { "SHANK" }, out leftOut);
}
