using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace AwareTekla.Tests;

// Every expected number here is worked out by hand from the plate's own dimensions.
public sealed class TeklaEdgePreparationContractTests
{
    static readonly double[][] Rectangle = Outline(0, 0, 300, 0, 300, 200, 0, 200);

    [Fact]
    public void TheWriterShipsOff()
    {
        Assert.False(TeklaBevelGrooveFeature.WriterEnabled);
    }

    [Fact]
    public void AValidBevelIsNamedAsNotWrittenOnItsPlate()
    {
        var row = TeklaBevelGrooveFeature.NotWrittenPreparationRow("PL1", "PL1-prep-1");

        Assert.Equal("PL1-prep-1", row["id"]);
        Assert.Equal("PL1", row["parentId"]);
        Assert.Equal("edge-preparation", row["kind"]);
        Assert.Equal("unsupported", row["status"]);
        Assert.Equal("tekla-bevel-groove-not-written", row["code"]);
        Assert.Contains("PL1-prep-1", (string)row["message"]);
    }

    [Fact]
    public void ASoundRecordKeepsBothSides()
    {
        var read = EdgePreparation.TryRead(
            Record(("edge", 1L), ("front", Bevel(12, 45)), ("back", Bevel(6, 45)), ("rootFaceMm", 2.0)),
            4, 20, out var preparation, out var error);

        Assert.True(read, error);
        Assert.Equal(1, preparation!.Edge);
        Assert.Equal(12, preparation.Front!.DepthMm);
        Assert.Equal(6, preparation.Back!.DepthMm);
    }

    public static IEnumerable<object[]> Refused()
    {
        yield return Case("unknown field `udas`", ("edge", 1), ("front", Bevel(12, 45)), ("udas", new object[0]));
        yield return Case("edge must be a whole number from 0 to 3", ("edge", 4), ("front", Bevel(12, 45)));
        yield return Case("edge must be a whole number from 0 to 3", ("edge", 1.5), ("front", Bevel(12, 45)));
        yield return Case("edge must be a whole number from 0 to 3", ("edge", "1"), ("front", Bevel(12, 45)));
        yield return Case("at least one of front and back is required", ("edge", 1));
        yield return Case("front: must be an object", ("edge", 1), ("front", 12));
        yield return Case("front: depthMm must be a number above 0", ("edge", 1), ("front", Bevel(0, 45)));
        yield return Case("back: angleDeg must be a number above 0 and below 90", ("edge", 1), ("back", Bevel(6, 90)));
        yield return Case("front: form must be `bevel` or `j`", ("edge", 1),
            ("front", Json(("form", "v"), ("depthMm", 12), ("angleDeg", 45))));
        yield return Case("front: radiusMm is not allowed on a bevel", ("edge", 1),
            ("front", Json(("form", "bevel"), ("depthMm", 12), ("angleDeg", 45), ("radiusMm", 6))));
        yield return Case("front: unknown field `depth`", ("edge", 1),
            ("front", Json(("form", "bevel"), ("depth", 12), ("angleDeg", 45))));
        yield return Case("front: radiusMm must be a number above 0", ("edge", 1),
            ("front", Json(("form", "j"), ("depthMm", 12), ("angleDeg", 30))));
        // 6 x (1 - sin 30) = 3.
        yield return Case("front: depthMm 2 is less than the 3 the radius needs", ("edge", 1), ("front", J(2, 30, 6)));
        yield return Case("depth 21 is more than the plate thickness 20", ("edge", 1), ("front", Bevel(12, 45)), ("back", Bevel(9, 45)));
        yield return Case("front depth + back depth + rootFaceMm is 21, not the plate thickness 20",
            ("edge", 1), ("front", Bevel(12, 45)), ("back", Bevel(6, 45)), ("rootFaceMm", 3));
    }

    [Theory]
    [MemberData(nameof(Refused))]
    public void AMalformedRecordIsRefusedByNameAndReason(string reason, IDictionary<string, object> record)
    {
        Assert.False(EdgePreparation.TryRead(record, 4, 20, out var preparation, out var error));
        Assert.Null(preparation);
        Assert.Equal("edge preparation `prep-1`: " + reason, error);
    }

    [Fact]
    public void AJFollowsItsArcAndThenItsSlope()
    {
        var face = new PreparationFace(PreparationForm.J, 12, 30, 6);

        Assert.Equal(3, face.ArcHeightMm, 6);
        Assert.Equal(0, face.SetbackAt(0), 6);
        Assert.Equal(3.968627, face.SetbackAt(1.5), 6);
        Assert.Equal(5.196152, face.SetbackAt(3), 6);
        Assert.Equal(10.392305, face.MaxSetbackMm, 6);
    }

    [Fact]
    public void ASingleBevelTakesItsTriangleOffTheEdge()
    {
        var plan = Plan(Rectangle, Prepared(1, front: Face(12, 45)));

        Assert.Equal(1_200_000, plan.SquareVolumeMm3, 3);
        Assert.Equal(1_185_600, plan.ExpectedVolumeMm3, 3);
        Assert.Empty(plan.LeftOutRows);
        AssertPoints(plan.ExpectedPoints,
            P(288, 0, 10), P(288, 200, 10), P(300, 0, -2), P(300, 200, -2));
    }

    [Fact]
    public void ADoubleBevelTakesBothTrianglesInTwoCuts()
    {
        var plan = Plan(Rectangle, Prepared(1, Face(12, 45), Face(6, 45)));

        Assert.Equal(1_182_000, plan.ExpectedVolumeMm3, 3);
        Assert.Equal(new[] { "front", "back" }, plan.Cutters.Select(cutter => cutter.Side));
        Assert.All(plan.Cutters, cutter => Assert.Equal("prep-1", cutter.PreparationId));
    }

    [Fact]
    public void AClockwiseOutlineLosesTheSameSteel()
    {
        var plan = Plan(Outline(0, 0, 0, 200, 300, 200, 300, 0), Prepared(2, Face(12, 45)));

        Assert.Equal(1_185_600, plan.ExpectedVolumeMm3, 3);
        AssertPoints(plan.ExpectedPoints,
            P(288, 0, 10), P(288, 200, 10), P(300, 0, -2), P(300, 200, -2));
    }

    [Fact]
    public void AJTakesItsArcAndSlope()
    {
        var plan = Plan(Rectangle, Prepared(1, new PreparationFace(PreparationForm.J, 12, 30, 6)));

        // Section 11.0553 (arc) + 70.1481 (slope) = 81.2034 mm2. The cutter's straight pieces stay inside
        // the arc by at most 0.05 mm over its 6.28 mm length, which is under 63 mm3 on a 200 mm edge.
        var removed = plan.SquareVolumeMm3 - plan.ExpectedVolumeMm3;
        Assert.InRange(removed, 16_240.7 - 63, 16_240.7);
    }

    [Fact]
    public void TwoBevelsMeetInAMitreAtAnOutwardCorner()
    {
        // (300 + 200) x 50, less the 10^3 / 3 both bevels share at the corner.
        var plan = Plan(Rectangle, Prepared(0, Face(10, 45)), Prepared(1, Face(10, 45), id: "prep-2"));

        Assert.Empty(plan.LeftOutRows);
        Assert.Equal(1_175_333.333, plan.ExpectedVolumeMm3, 2);
    }

    [Fact]
    public void AnAcuteCornerShortensTheStrip()
    {
        // 200 x 50, less 10^3 / 6 at the 45 degree corner.
        var plan = Plan(Outline(0, 0, 200, 0, 0, 200), Prepared(0, Face(10, 45)));

        Assert.Empty(plan.LeftOutRows);
        Assert.Equal(390_166.667, plan.ExpectedVolumeMm3, 2);
    }

    [Fact]
    public void AnInwardRightAngleIsExactForOneBevelOnly()
    {
        var angle = Outline(0, 0, 300, 0, 300, 100, 100, 100, 100, 200, 0, 200);

        var one = Plan(angle, Prepared(2, Face(10, 45)));
        Assert.Empty(one.LeftOutRows);
        Assert.Equal(790_000, one.ExpectedVolumeMm3, 3);

        var two = new[] { Prepared(2, Face(10, 45)), Prepared(3, Face(10, 45), id: "prep-2") };
        // (200 + 100) x 50, plus the 10^3 / 3 mitre that opens at an inward corner.
        var anyCutter = new TeklaEdgePreparationPlan("PL1", 20, angle, two, Array.Empty<PlateHole>(), false);
        Assert.Empty(anyCutter.LeftOutRows);
        Assert.Equal(784_666.667, anyCutter.ExpectedVolumeMm3, 2);

        var tekla = Plan(angle, two);
        Assert.Equal(new object[] { "prep-1", "prep-2" }, tekla.LeftOutRows.Select(row => row["id"]));
        Assert.All(tekla.LeftOutRows, row => Assert.Contains("inward corner", (string)row["message"]));
        Assert.Equal(800_000, tekla.ExpectedVolumeMm3, 3);
    }

    [Fact]
    public void ABevelStopsSquareWhereAStraightEdgeContinues()
    {
        var plan = Plan(Outline(0, 0, 300, 0, 300, 100, 300, 200, 0, 200), Prepared(1, Face(12, 45)));

        Assert.Empty(plan.LeftOutRows);
        Assert.Equal(1_192_800, plan.ExpectedVolumeMm3, 3);
    }

    [Fact]
    public void TheCutterRunsPastFreeSteelOnly()
    {
        var cutter = Assert.Single(Plan(Rectangle, Prepared(1, Face(12, 45))).Cutters);

        Assert.Equal(202, cutter.LengthMm, 6);
        AssertPoints(cutter.Section,
            P(301, 100, -2), P(300, 100, -2), P(288, 100, 10), P(288, 100, 11), P(301, 100, 11));
    }

    [Fact]
    public void OnlyTheBevelsThatCannotBeMadeAreLeftOut()
    {
        // The corner cut (5,200) to (0,195) is 7.07 mm long: a 12 mm setback on the top edge uses it up.
        // The right edge is two straight pieces, one beside the plate hole and one beside the bolt hole.
        var outline = Outline(0, 0, 300, 0, 300, 100, 300, 200, 5, 200, 0, 195);
        var plan = new TeklaEdgePreparationPlan("PL1", 20, outline,
            new[]
            {
                Prepared(0, Face(12, 45), id: "good"),
                Prepared(1, Face(12, 45), id: "at-plate-hole"),
                Prepared(2, Face(12, 45), id: "at-bolt-hole"),
                Prepared(3, Face(12, 45), id: "uses-up-edge"),
            },
            new[]
            {
                PlateHole.FromPlate("H1", 290, 50, 10),
                PlateHole.FromBolt("E1", P(285, 150, 0), P(0, 0, 1), 22, 20)!,
            },
            true);

        Assert.Equal("good", Assert.Single(plan.Kept).Id);
        Assert.Equal(1_178_150, plan.ExpectedVolumeMm3, 3);
        Assert.Equal(new object[] { "at-plate-hole", "at-bolt-hole", "uses-up-edge" }, plan.LeftOutRows.Select(row => row["id"]));
        Assert.All(plan.LeftOutRows, row =>
        {
            Assert.Equal("unsupported", row["status"]);
            Assert.Equal("edge-preparation-not-possible", row["code"]);
            Assert.Equal("PL1", row["parentId"]);
        });
        Assert.Contains("plate hole `H1`", (string)plan.LeftOutRows[0]["message"]);
        Assert.Contains("bolt hole `E1`", (string)plan.LeftOutRows[1]["message"]);
        Assert.Contains("edge 4 would be used up", (string)plan.LeftOutRows[2]["message"]);
    }

    [Fact]
    public void ABoltThatPassesBesideThePlateIsNoHoleInIt()
    {
        Assert.Null(PlateHole.FromBolt("E1", P(15, 100, 30), P(1, 0, 0), 22, 20));
        Assert.Null(PlateHole.FromBolt("E1", P(285, 100, 500), P(0, 1, 0), 22, 20));
        Assert.NotNull(PlateHole.FromBolt("E1", P(285, 100, 0), P(0, 1, 0), 22, 20));
        // At 10 + 11 = 21 it touches the plate's face, and rounding does not change that.
        Assert.Null(PlateHole.FromBolt("E1", P(285, 100, 21), P(0, 1, 0), 22, 20));
        Assert.Null(PlateHole.FromBolt("E1", P(285, 100, 20.9999995), P(0, 1, 0), 22, 20));
        Assert.NotNull(PlateHole.FromBolt("E1", P(285, 100, 20.999), P(0, 1, 0), 22, 20));
    }

    // The axis climbs 5 mm per km, so 500 mm above the plate the bolt meets it 98 to 102 km away.
    [Fact]
    public void ABoltAlmostInThePlatesPlaneMeetsThePlateWhereItsAxisDoes()
    {
        var hole = PlateHole.FromBolt("E1", P(285, 100, 500), P(0, 1, 5e-6), 22, 20)!;

        Assert.Equal(285, hole.From[0], 6);
        Assert.Equal(100 - 102e6, hole.From[1], 3);
        Assert.Equal(100 - 98e6, hole.To[1], 3);
        Assert.Equal(2.2e6, hole.RadiusMm, 3);
    }

    [Fact]
    public void ANotWrittenBevelAndGrooveLeaveTheWorkListAndTheRestGoesOn()
    {
        var work = new Work();

        Assert.True(work.LeaveOut(writerEnabled: false));

        Assert.Equal(new object[] { "PL1-prep-1", "W1" }, work.Unsupported.Select(row => row["id"]));
        Assert.All(work.Unsupported, row =>
        {
            Assert.Equal("unsupported", row["status"]);
            Assert.Equal("tekla-bevel-groove-not-written", row["code"]);
        });
        Assert.Equal("PL1", work.Unsupported[0]["parentId"]);
        Assert.Equal(new[] { "M1", "PL1", "F1" }, work.Order.Select(item => item.Item1));
        Assert.Equal(new[] { "F1" }, work.Operations.Keys);
        Assert.Empty(work.Failed);
    }

    [Fact]
    public void AFailedRecordStopsTheBatchBeforeAnythingIsLeftOut()
    {
        var work = new Work();
        work.Failed.Add(new Dictionary<string, object> { ["id"] = "M1" });

        Assert.False(work.LeaveOut(writerEnabled: false));

        Assert.Empty(work.Unsupported);
        Assert.Equal(5, work.Order.Count);
        Assert.Equal(2, work.Operations.Count);
    }

    [Fact]
    public void WithTheWriterOnOnlyAnImpossibleBevelIsLeftOut()
    {
        var work = new Work();
        Assert.True(work.LeaveOut(writerEnabled: true));
        Assert.Empty(work.Unsupported);
        Assert.Equal(5, work.Order.Count);
        Assert.Equal(2, work.Operations.Count);

        // The 10 mm hole reaches u = 295, inside the 12 mm the bevel takes off the 300 mm edge.
        var blocked = new Work(PlateHole.FromPlate("H1", 290, 100, 10));
        Assert.True(blocked.LeaveOut(writerEnabled: true));
        Assert.Equal("edge-preparation-not-possible", Assert.Single(blocked.Unsupported)["code"]);
        Assert.Equal(new[] { "M1", "PL1", "W1", "F1" }, blocked.Order.Select(item => item.Item1));
    }

    [Fact]
    public void TheBakeScriptLeavesTheDecisionToTheContract()
    {
        var code = BakeSceneScript.Code;

        // The records are left out first; only a failed record then stops the batch.
        var leaveOut = code.IndexOf("AwareTekla.TeklaBevelGrooveFeature.LeaveOutNotWritten(writeBevels,bevelPlans,grooveWelds.Keys,operationById,supportedOrder,unsupported,failed);", StringComparison.Ordinal);
        Assert.True(leaveOut >= 0);
        Assert.True(leaveOut < code.IndexOf("if(failed.Count>0){appendBatchAborted(\"Batch was aborted because another supported record failed preflight.\")", StringComparison.Ordinal));
        Assert.Contains("bool writeBevels=AwareTekla.TeklaBevelGrooveFeature.WriterEnabled;", code);
        Assert.Contains("bevelPlans.Add(plan);", code);
        Assert.Contains("grooveWelds[id]=groove;", code);
    }

    [Fact]
    public void TheBakeScriptReadsNullAsAbsent()
    {
        // A fillet weld with `"groove": null` must reach the fillet branch, and a plate with
        // `"edgePreparations": null` is an ordinary plate.
        var code = BakeSceneScript.Code;

        Assert.Contains("(op.TryGetValue(\"groove\",out var grooveValue)&&grooveValue!=null)", code);
        Assert.Contains("el.TryGetValue(\"edgePreparations\",out var bevelsValue)&&bevelsValue!=null)", code);
        Assert.DoesNotContain("ContainsKey(\"groove\")", code);
        Assert.DoesNotContain("ContainsKey(\"edgePreparations\")", code);
    }

    // The arc rises 1e15 x 2 sin(0.000005 deg)^2 = 15.23 mm. A piece may turn 4 asin(sqrt(0.05 / 2e15)) =
    // 2e-8 rad of the arc's 1.745e-7, so there are nine, and then the slope.
    [Fact]
    public void AnEnormousRadiusIsSplitIntoAFewPieces()
    {
        var face = new PreparationFace(PreparationForm.J, 16, 89.99999, 1e15);

        var profile = face.Profile(PreparationFace.ArcDeviationMm);

        Assert.Equal(15.23, face.ArcHeightMm, 2);
        Assert.Equal(11, profile.Count);
        Assert.Equal(16, profile[10][0]);
        Assert.All(profile.Skip(1).Zip(profile, (after, before) => after[0] - before[0]), rise => Assert.True(rise > 0));
    }

    // One member, a bevelled plate, its groove weld and a fillet weld, as the script holds them.
    sealed class Work
    {
        readonly TeklaEdgePreparationPlan _plate;

        internal Work(params PlateHole[] holes) =>
            _plate = new TeklaEdgePreparationPlan("PL1", 20, Rectangle,
                new[] { Prepared(1, Face(12, 45), id: "PL1-prep-1") }, holes, false);

        internal Dictionary<string, IDictionary<string, object>> Operations { get; } = new()
        {
            ["W1"] = Json(("id", "W1"), ("kind", "weld"), ("weldType", "groove")),
            ["F1"] = Json(("id", "F1"), ("kind", "weld"), ("weldType", "fillet")),
        };

        internal List<Tuple<string, string>> Order { get; } = new()
        {
            Tuple.Create("M1", "member"),
            Tuple.Create("PL1", "plate"),
            Tuple.Create("PL1-prep-1", "edge-preparation"),
            Tuple.Create("W1", "weld"),
            Tuple.Create("F1", "weld"),
        };

        internal List<Dictionary<string, object>> Unsupported { get; } = new();
        internal List<Dictionary<string, object>> Failed { get; } = new();

        internal bool LeaveOut(bool writerEnabled) => TeklaBevelGrooveFeature.LeaveOutNotWritten(
            writerEnabled, new[] { _plate }, new[] { "W1" }, Operations, Order, Unsupported, Failed);
    }

    [Fact]
    public void TheCutPlateIsComparedByVolumeAndCorners()
    {
        var plan = Plan(Rectangle, Prepared(1, Face(12, 45)));
        var corners = new[] { P(288, 0, 10), P(288, 200, 10), P(300, 0, -2), P(300, 200, -2), P(0, 0, 10) };

        Assert.Null(plan.NativeDifference(1_185_600, corners));
        Assert.Contains("1185600 is expected", plan.NativeDifference(1_200_000, corners));
        Assert.Contains("has no corner at 288, 0, 10", plan.NativeDifference(1_185_600, corners.Skip(1).ToArray()));
    }

    [Fact]
    public void SolidVolumeTakesAnOpeningOff()
    {
        // A 10 x 20 x 30 block with a 2 x 4 opening right through: 6000 - 240.
        var faces = new[]
        {
            Flat(P(-1, 0, 0), Loop(P(0, 0, 0), P(0, 20, 0), P(0, 20, 30), P(0, 0, 30))),
            Flat(P(1, 0, 0), Loop(P(10, 0, 0), P(10, 20, 0), P(10, 20, 30), P(10, 0, 30))),
            Flat(P(0, -1, 0), Loop(P(0, 0, 0), P(10, 0, 0), P(10, 0, 30), P(0, 0, 30))),
            Flat(P(0, 1, 0), Loop(P(0, 20, 0), P(10, 20, 0), P(10, 20, 30), P(0, 20, 30))),
            Flat(P(0, 0, -1), Loop(P(0, 0, 0), P(10, 0, 0), P(10, 20, 0), P(0, 20, 0)),
                Loop(P(4, 8, 0), P(6, 8, 0), P(6, 12, 0), P(4, 12, 0))),
            Flat(P(0, 0, 1), Loop(P(0, 0, 30), P(10, 0, 30), P(10, 20, 30), P(0, 20, 30)),
                Loop(P(4, 8, 30), P(6, 8, 30), P(6, 12, 30), P(4, 12, 30))),
            Flat(P(1, 0, 0), Loop(P(4, 8, 0), P(4, 12, 0), P(4, 12, 30), P(4, 8, 30))),
            Flat(P(-1, 0, 0), Loop(P(6, 8, 0), P(6, 12, 0), P(6, 12, 30), P(6, 8, 30))),
            Flat(P(0, 1, 0), Loop(P(4, 8, 0), P(6, 8, 0), P(6, 8, 30), P(4, 8, 30))),
            Flat(P(0, -1, 0), Loop(P(4, 12, 0), P(6, 12, 0), P(6, 12, 30), P(4, 12, 30))),
        };

        Assert.Equal(5760, TeklaEdgePreparationPlan.SolidVolume(faces), 6);
    }

    static TeklaEdgePreparationPlan Plan(double[][] outline, params EdgePreparation[] preparations) =>
        new("PL1", 20, outline, preparations, Array.Empty<PlateHole>(), true);

    static EdgePreparation Prepared(int edge, PreparationFace? front = null, PreparationFace? back = null, string id = "prep-1") =>
        new(id, edge, front, back);

    static PreparationFace Face(double depth, double angle) => new(PreparationForm.Bevel, depth, angle, 0);

    static double[] P(double x, double y, double z) => new[] { x, y, z };

    static double[][] Loop(params double[][] points) => points;

    static SolidFacePolygon Flat(double[] normal, params double[][][] loops) => new(normal, loops);

    static double[][] Outline(params double[] values) =>
        Enumerable.Range(0, values.Length / 2).Select(i => new[] { values[2 * i], values[2 * i + 1] }).ToArray();

    static object Bevel(double depth, double angle) => Json(("form", "bevel"), ("depthMm", depth), ("angleDeg", angle));

    static object J(double depth, double angle, double radius) =>
        Json(("form", "j"), ("depthMm", depth), ("angleDeg", angle), ("radiusMm", radius));

    static IDictionary<string, object> Json(params (string Key, object Value)[] fields) =>
        fields.ToDictionary(field => field.Key, field => field.Value);

    static IDictionary<string, object> Record(params (string Key, object Value)[] fields) =>
        Json(new (string, object)[] { ("id", "prep-1") }.Concat(fields).ToArray());

    static object[] Case(string reason, params (string Key, object Value)[] fields) =>
        new object[] { reason, Record(fields) };

    static void AssertPoints(IReadOnlyList<double[]> actual, params double[][] expected)
    {
        Assert.Equal(expected.Length, actual.Count);
        Assert.All(expected, point => Assert.Contains(actual, candidate =>
            Enumerable.Range(0, 3).All(i => Math.Abs(candidate[i] - point[i]) < 1e-6)));
    }
}
