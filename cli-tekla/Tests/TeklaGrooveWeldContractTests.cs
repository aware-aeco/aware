using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace AwareTekla.Tests;

public sealed class TeklaGrooveWeldContractTests
{
    static readonly string[] Elements = { "PL1", "PL2", "BB1" };
    static readonly string[] Preparations = { "PL1-prep-1", "PL2-prep-1" };

    [Fact]
    public void AValidGrooveWeldIsNamedAsNotWritten()
    {
        var row = TeklaBevelGrooveFeature.NotWrittenWeldRow("W1");

        Assert.Equal("W1", row["id"]);
        Assert.Equal("weld", row["kind"]);
        Assert.Equal("unsupported", row["status"]);
        Assert.Equal("tekla-bevel-groove-not-written", row["code"]);
    }

    [Fact]
    public void EveryPropertyOfADoubleBevelIsMapped()
    {
        var plan = new TeklaGrooveWeldPlan(Read(W1()));
        var values = plan.Values;

        AssertSide(values.Above, type: 4, size: 12, angle: 45, opening: 3, rootFace: 2, contour: 1, finish: 1);
        AssertSide(values.Below, type: 4, size: 6, angle: 45, opening: 3, rootFace: 2);
        Assert.Equal(2, values.Placement);
        Assert.Equal(0, values.Preparation);
        Assert.Equal("WPS-12", values.ReferenceText);
        Assert.False(values.Around);
        Assert.True(values.Shop);
        Assert.Equal(new object[] { "penetration", "backing.elementId" }, plan.NotCarriedRows.Select(row => row["field"]));
        Assert.All(plan.NotCarriedRows, row => Assert.NotEqual("", row["reason"]));
        Assert.Empty(plan.Warnings());
    }

    [Fact]
    public void AVIsWrittenWithItsIncludedAngle()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(Side("v", ("depthMm", 18), ("angleDeg", 30)))));

        AssertSide(plan.Values.Above, type: 3, size: 18, angle: 60, opening: 3, rootFace: 2);
        AssertSide(plan.Values.Below);
        Assert.Equal(0, plan.Values.Placement);
    }

    [Fact]
    public void AnOtherSideWeldLeavesTheArrowSideEmpty()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(other:
            Side("bevel", ("preparedPart", "main"), ("depthMm", 10), ("angleDeg", 40)))));

        AssertSide(plan.Values.Above);
        AssertSide(plan.Values.Below, type: 4, size: 10, angle: 40, opening: 3, rootFace: 10);
        Assert.Equal(1, plan.Values.Placement);
    }

    [Fact]
    public void AGrooveAndAFilletKeepTheirOwnSides()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(
            Side("bevel", ("preparedPart", "secondary"), ("depthMm", 15), ("angleDeg", 45)),
            Side("fillet", ("legMm", 8), ("contour", "concave"), ("finish", "smooth")))));

        AssertSide(plan.Values.Above, type: 4, size: 15, angle: 45, opening: 3, rootFace: 5);
        AssertSide(plan.Values.Below, type: 10, size: 8, contour: 3, finish: 5);
    }

    [Fact]
    public void CurvedGroovesNameTheirRadiusAsNotCarried()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(
            Side("u", ("depthMm", 10), ("angleDeg", 20), ("radiusMm", 6), ("contour", "convex"), ("finish", "machine")),
            Side("j", ("preparedPart", "main"), ("depthMm", 8), ("angleDeg", 20), ("radiusMm", 5), ("finish", "chip")))));

        AssertSide(plan.Values.Above, type: 7, size: 10, angle: 40, opening: 3, rootFace: 2, contour: 2, finish: 2);
        AssertSide(plan.Values.Below, type: 8, size: 8, angle: 20, opening: 3, rootFace: 2, finish: 3);
        Assert.Equal(6.0, NotCarried(plan, "arrow.radiusMm"));
        Assert.Equal(5.0, NotCarried(plan, "other.radiusMm"));
    }

    [Fact]
    public void ASecondPreparedPartIsNamedBecauseTeklaHasOnePlacement()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(
            Side("bevel", ("preparedPart", "main"), ("depthMm", 9), ("angleDeg", 45)),
            Side("bevel", ("preparedPart", "secondary"), ("depthMm", 9), ("angleDeg", 45)))));

        Assert.Equal(1, plan.Values.Placement);
        Assert.Equal("secondary", NotCarried(plan, "other.preparedPart"));
    }

    [Theory]
    [InlineData("bevel", "partial", 18, 5)]
    [InlineData("square", "partial", 19, 5)]
    [InlineData("bevel", "complete", 4, 0)]
    [InlineData("square", "complete", 2, 0)]
    [InlineData("v", "partial", 3, 0)]
    public void AReinforcingFilletIsNativeOnlyWherePenetrationIsPartial(string shape, string penetration, int type, double additional)
    {
        var fields = new List<(string, object)> { ("depthMm", 10), ("reinforcingFilletMm", 5) };
        if (shape != "square") fields.Add(("angleDeg", 45));
        if (shape == "bevel") fields.Add(("preparedPart", "main"));
        var plan = new TeklaGrooveWeldPlan(Read(Weld(Side(shape, fields.ToArray()), penetration: penetration)));

        Assert.Equal(type, plan.Values.Above.Type);
        Assert.Equal(additional, plan.Values.Above.AdditionalSizeMm);
        Assert.Equal(additional == 0, plan.NotCarriedRows.Any(row => (string)row["field"] == "arrow.reinforcingFilletMm"));
    }

    [Fact]
    public void ReadBackNamesEachPropertyThatDiffers()
    {
        var written = new TeklaGrooveWeldPlan(Read(W1())).Values;
        var actual = new TeklaGrooveWeldPlan(Read(W1())).Values;
        Assert.Empty(actual.DifferencesFrom(written));

        actual.Below.SizeMm = 5;
        actual.Preparation = 1;
        actual.ReferenceText = "";
        Assert.Equal(
            new[] { "SizeBelow is 5, not 6", "Preparation is 1, not 0", "ReferenceText is ``, not `WPS-12`" },
            actual.DifferencesFrom(written));
    }

    [Fact]
    public void ARemovedBackingNeedsNoElement()
    {
        var plan = new TeklaGrooveWeldPlan(Read(Changed(("backing", Json(("removed", true))))));

        Assert.Equal(true, NotCarried(plan, "backing.removed"));
        Assert.DoesNotContain(plan.NotCarriedRows, row => (string)row["field"] == "backing.elementId");
    }

    [Fact]
    public void AnIntermittentWeldIsNamed()
    {
        var pattern = Json(("lengthMm", 50), ("pitchMm", 150));

        Assert.Same(pattern, NotCarried(new TeklaGrooveWeldPlan(Read(Changed(("intermittent", pattern)))), "intermittent"));
        Assert.DoesNotContain(new TeklaGrooveWeldPlan(Read(Changed(("intermittent", false)))).NotCarriedRows,
            row => (string)row["field"] == "intermittent");
    }

    [Fact]
    public void AnEmptyRootAndAShortFilletAreWarned()
    {
        var closed = new TeklaGrooveWeldPlan(Read(Changed(("rootOpeningMm", 0))));
        Assert.Equal("groove-zero-volume", Assert.Single(closed.Warnings())["code"]);

        var shortFillet = new TeklaGrooveWeldPlan(Read(Weld(
            Side("bevel", ("preparedPart", "main"), ("depthMm", 15), ("angleDeg", 45)), Side("fillet", ("legMm", 3)))));
        Assert.Equal("fillet-leg-short", Assert.Single(shortFillet.Warnings())["code"]);
    }

    // The main part's bevel recedes 10 mm from a 3 mm opening, so the fillet has 13 mm to cross.
    [Theory]
    [InlineData(8, true)]
    [InlineData(13, true)]
    [InlineData(14, false)]
    public void AFilletOnTheMainPartsSlopeAlsoCrossesItsSetback(double leg, bool isShort)
    {
        var plan = new TeklaGrooveWeldPlan(Read(Weld(
            Side("bevel", ("preparedPart", "main"), ("depthMm", 10), ("angleDeg", 45), ("reinforcingFilletMm", leg)),
            penetration: "partial")));

        Assert.Equal(isShort, plan.Warnings().Any(row => (string)row["code"] == "fillet-leg-short"));
    }

    // Main bevel 10: 3 + 10 = 13. Secondary bevel 12: 3 + 12 = 15. V 10, both parts: 3 + 10 + 10 = 23.
    [Theory]
    [InlineData("bevel", "main", 10, 13, "the 13 mm to the secondary part's surface: the 3 mm root opening and the main part's 10 mm setback")]
    [InlineData("bevel", "secondary", 12, 15, "the 15 mm to the secondary part's surface: the 3 mm root opening and the secondary part's 12 mm setback")]
    [InlineData("v", null, 10, 23, "the 23 mm to the secondary part's surface: the 3 mm root opening")]
    public void AFilletIsShortUntilItReachesTheSecondaryPartsSurface(
        string shape, string? preparedPart, double depth, double reach, string distances)
    {
        foreach (var onArrow in new[] { true, false })
        {
            List<Dictionary<string, object>> Short(double leg)
            {
                var fields = new List<(string, object)> { ("depthMm", depth), ("angleDeg", 45), ("reinforcingFilletMm", leg) };
                if (preparedPart != null) fields.Add(("preparedPart", preparedPart));
                var side = Side(shape, fields.ToArray());
                var weld = Read(Weld(onArrow ? side : null, onArrow ? null : side, penetration: "partial"));
                return new TeklaGrooveWeldPlan(weld).Warnings()
                    .Where(row => (string)row["code"] == "fillet-leg-short").ToList();
            }

            Assert.Contains(distances, (string)Assert.Single(Short(reach))["message"]);
            Assert.Empty(Short(reach + 0.01));
        }
    }

    [Fact]
    public void DirectionsOfFourDecimalsAreMadeSquare()
    {
        var operation = Changed(("acrossDir", V(0.866, 0.5, 0)), ("preparationIds", new object[0]));
        operation["path"] = Path(V(0, 0, 0), V(-500, 866.0254, 0));

        var segment = Assert.Single(Read(operation).Segments);

        Assert.Equal(0, GrooveWeld.Dot(segment.Across, segment.Direction), 12);
        Assert.Equal(0.8660254, segment.Across[0], 6);
        Assert.Equal(0.5, segment.Across[1], 6);
        Assert.Equal(new double[] { 0, 0, -1 }, segment.Into);
    }

    public static IEnumerable<object[]> RefusedGrooves()
    {
        yield return Case("unknown field `groove.rootFaceMm`", ("rootFaceMm", 2));
        yield return Case("groove.jointThicknessMm must be a number above 0", ("jointThicknessMm", 0));
        yield return Case("groove.rootOpeningMm must be a number of 0 or more", ("rootOpeningMm", -1));
        yield return Case("groove.penetration must be `complete` or `partial`", ("penetration", "full"));
        yield return Case("arrow depth + other depth is 18, more than jointThicknessMm 17", ("jointThicknessMm", 17));
        yield return Case("acrossDir, intoDir and path segment 0 must be perpendicular to each other", ("acrossDir", V(-1, 0.1, 0)));
        yield return Case("groove.intoDir must be one nonzero vector, or one for each of the 1 path segments", ("intoDir", V(0, 0, 0)));
        // 1e200 squared is more than a number can hold, so these have no length to divide by.
        yield return Case("groove.acrossDir must be one nonzero vector, or one for each of the 1 path segments", ("acrossDir", V(1e200, 0, 0)));
        yield return Case("groove.intoDir must be one nonzero vector, or one for each of the 1 path segments", ("intoDir", V(0, 0, -1e200)));
        yield return Case("groove.arrow: preparedPart must be `main` or `secondary`",
            ("arrow", Side("bevel", ("depthMm", 12), ("angleDeg", 45))));
        yield return Case("groove.arrow: preparedPart is not allowed on a `v` side",
            ("arrow", Side("v", ("preparedPart", "main"), ("depthMm", 12), ("angleDeg", 45))));
        yield return Case("groove.arrow: angleDeg is not allowed on a `square` side",
            ("arrow", Side("square", ("depthMm", 12), ("angleDeg", 45))));
        yield return Case("groove.arrow: depthMm is not allowed on a `fillet` side",
            ("arrow", Side("fillet", ("legMm", 6), ("depthMm", 12))));
        yield return Case("groove.arrow: unknown field `size`", ("arrow", Side("square", ("depthMm", 12), ("size", 1))));
        // 6 x (1 - sin 30) = 3.
        yield return Case("groove.arrow: depthMm 2 is less than the 3 the radius needs",
            ("arrow", Side("u", ("depthMm", 2), ("angleDeg", 30), ("radiusMm", 6))));
        yield return Case("groove.preparationIds names `X`, which is not an edge preparation in the scene", ("preparationIds", new object[] { "X" }));
        yield return Case("groove.preparationIds names `PL1-prep-1` twice", ("preparationIds", new object[] { "PL1-prep-1", "PL1-prep-1" }));
        yield return Case("groove.backing.elementId is required unless removed is true", ("backing", Json(("removed", false))));
        yield return Case("groove.backing.elementId names `BB9`, which is not an element in the scene", ("backing", Json(("elementId", "BB9"))));
    }

    [Theory]
    [MemberData(nameof(RefusedGrooves))]
    public void AMalformedGrooveIsRefusedByNameAndReason(string reason, IDictionary<string, object> operation)
    {
        AssertRefused(reason, operation);
    }

    [Fact]
    public void AMalformedOperationIsRefusedByNameAndReason()
    {
        AssertRefused("at least one of groove.arrow and groove.other must be a groove shape", Weld());
        AssertRefused("at least one of groove.arrow and groove.other must be a groove shape", Weld(Side("fillet", ("legMm", 6))));
        AssertRefused("sizeMm is not used on a groove weld", With(W1(), "sizeMm", 6));
        AssertRefused("a `groove` object is allowed only with weldType `groove`", With(W1(), "weldType", "fillet"));
        AssertRefused("mainId and secondaryId must be different parts", With(W1(), "mainId", "PL1"));
        AssertRefused("around and shop fields must be boolean", With(W1(), "around", "no"));
        AssertRefused("groove must be an object", With(W1(), "groove", "bevel"));
        AssertRefused("path must hold at least two finite [x, y, z] points", With(W1(), "path", Path(V(0, 0, 0))));
        AssertRefused("path segment 1 has no length",
            With(W1(), "path", Path(V(301.5, 0, 10), V(301.5, 200, 10), V(301.5, 200, 10))));
        AssertRefused("an all-round path needs at least three different points", With(W1(), "around", true));
    }

    [Fact]
    public void AnAllRoundPathIsClosed()
    {
        var operation = Weld(Side("v", ("depthMm", 18), ("angleDeg", 30)));
        operation["around"] = true;
        operation["path"] = Path(V(0, 0, 0), V(100, 0, 0), V(100, 100, 0), V(0, 100, 0));
        ((IDictionary<string, object>)operation["groove"])["acrossDir"] =
            Path(V(0, 1, 0), V(-1, 0, 0), V(0, -1, 0), V(1, 0, 0));

        var weld = Read(operation);

        Assert.Equal(5, weld.Path.Count);
        Assert.Equal(4, weld.Segments.Count);
        Assert.True(weld.IsClosed);
    }

    [Fact]
    public void AWeldOnItsLinkedDoubleBevelIsChecked()
    {
        var fit = GrooveFit.Check(Read(W1()), new[] { DoubleBevelPlate() });

        Assert.Empty(fit.Differences);
        Assert.Equal("checked", fit.Status);
        Assert.Empty(fit.Warnings());
    }

    [Fact]
    public void APathOnTheEdgeIsHalfARootOpeningOff()
    {
        var fit = GrooveFit.Check(
            Read(With(W1(), "path", Path(V(300, 0, 10), V(300, 200, 10)))), new[] { DoubleBevelPlate() });

        Assert.Equal("differs", fit.Status);
        Assert.Equal(
            "bevel `PL1-prep-1` is 0 mm from the path, not half the root opening (1.5 mm)", Assert.Single(fit.Differences));
        Assert.Equal("groove-misfit", Assert.Single(fit.Warnings())["code"]);
    }

    [Fact]
    public void APathLongerThanTheBevelDiffers()
    {
        var fit = GrooveFit.Check(
            Read(With(W1(), "path", Path(V(301.5, 0, 10), V(301.5, 210, 10)))), new[] { DoubleBevelPlate() });

        Assert.Equal("bevel `PL1-prep-1` does not cover the full length of path segment 0", Assert.Single(fit.Differences));
    }

    // PL2 is 25 mm, PL1 is 20 mm with its top at the path. Whatever the height of PL2, its bevel must
    // reach the same root 18 mm below the path, so it is deeper by the amount it stands proud.
    [Theory]
    [InlineData(-12.5, 18)]
    [InlineData(-7.5, 23)]
    [InlineData(-10, 20.5)]
    public void AVBetweenTwoThicknessesIsCheckedByItsSlopes(double middleOfPl2, double depthOfPl2)
    {
        var fit = GrooveFit.Check(Butt(), new[] { ThickPlate(middleOfPl2, depthOfPl2, 30), ThinPlate() });

        Assert.Empty(fit.Differences);
        Assert.Equal("checked", fit.Status);
    }

    [Fact]
    public void AnAngleFiveDegreesOffDiffers()
    {
        var fit = GrooveFit.Check(Butt(), new[] { ThickPlate(-12.5, 18, 35), ThinPlate() });

        Assert.Equal("differs", fit.Status);
        Assert.Equal("bevel `PL2-prep-1` has an angle of 35 degrees, not 30", Assert.Single(fit.Differences));
    }

    [Fact]
    public void AWeldRoundAPlateCornerFollowsTheMitre()
    {
        var bottom = new EdgePreparation("PL1-prep-1", 0, Face(12, 45), null);
        var right = new EdgePreparation("PL2-prep-1", 1, Face(12, 45), null);
        var plate = Placed("PL1", 20, V3(0, 0, 0), bottom, right);
        var operation = Weld(Side("bevel", ("preparedPart", "secondary"), ("depthMm", 12), ("angleDeg", 45)));
        operation["path"] = Path(V(0, -1.5, 10), V(301.5, -1.5, 10), V(301.5, 200, 10));
        var groove = (IDictionary<string, object>)operation["groove"];
        groove["acrossDir"] = Path(V(0, 1, 0), V(-1, 0, 0));
        groove["preparationIds"] = new object[] { "PL1-prep-1", "PL2-prep-1" };

        var fit = GrooveFit.Check(Read(operation), new[] { plate });

        Assert.Empty(fit.Differences);
        Assert.Equal("checked", fit.Status);
    }

    [Fact]
    public void AMissingOrLeftOutBevelIsNotChecked()
    {
        var unlinked = GrooveFit.Check(Read(Changed(("preparationIds", new object[0]))), new[] { DoubleBevelPlate() });
        Assert.Equal("not-checked", unlinked.Status);
        Assert.Equal("groove-preparation-missing", Assert.Single(unlinked.Warnings())["code"]);

        // The 10 mm hole reaches u = 295, inside the 12 mm the bevel takes off the 300 mm edge.
        var bevel = new EdgePreparation("PL1-prep-1", 1, Face(12, 45), Face(6, 45));
        var leftOut = GrooveFit.Check(Read(W1()), new[]
        {
            Placed("PL1", 20, V3(0, 0, 0), new[] { PlateHole.FromPlate("H1", 290, 100, 10) }, bevel),
        });
        Assert.Equal("not-checked", leftOut.Status);
        Assert.Contains("`PL1-prep-1` was left out", (string)Assert.Single(leftOut.Warnings())["message"]);
    }

    // The plan's worked example: PL1 is 300 x 200 x 20 with its middle plane at z = 0.
    static IDictionary<string, object> W1()
    {
        var operation = Weld(
            Side("bevel", ("preparedPart", "secondary"), ("depthMm", 12), ("angleDeg", 45), ("contour", "flush"), ("finish", "grind")),
            Side("bevel", ("preparedPart", "secondary"), ("depthMm", 6), ("angleDeg", 45)));
        var groove = (IDictionary<string, object>)operation["groove"];
        groove["preparationIds"] = new object[] { "PL1-prep-1" };
        groove["backing"] = Json(("elementId", "BB1"), ("removed", false));
        groove["tail"] = "WPS-12";
        return operation;
    }

    static IDictionary<string, object> Weld(object? arrow = null, object? other = null, string penetration = "complete")
    {
        var groove = Json(
            ("acrossDir", V(-1, 0, 0)), ("intoDir", V(0, 0, -1)), ("jointThicknessMm", 20),
            ("penetration", penetration), ("rootOpeningMm", 3));
        if (arrow != null) groove["arrow"] = arrow;
        if (other != null) groove["other"] = other;
        return Json(
            ("id", "W1"), ("kind", "weld"), ("weldType", "groove"), ("mainId", "PL2"), ("secondaryId", "PL1"),
            ("path", Path(V(301.5, 0, 10), V(301.5, 200, 10))), ("around", false), ("shop", true), ("groove", groove));
    }

    static GrooveWeld Butt()
    {
        var operation = Weld(Side("v", ("depthMm", 18), ("angleDeg", 30)));
        operation["path"] = Path(V(0, 0, 0), V(0, 200, 0));
        var groove = (IDictionary<string, object>)operation["groove"];
        groove["acrossDir"] = V(1, 0, 0);
        groove["preparationIds"] = new object[] { "PL1-prep-1", "PL2-prep-1" };
        return Read(operation);
    }

    // Left of the path, with its bevelled edge at x = -1.5.
    static PreparedPlatePlacement ThickPlate(double middle, double depth, double angle) =>
        Placed("PL2", 25, V3(-301.5, 0, middle), new EdgePreparation("PL2-prep-1", 1, Face(depth, angle), null));

    // Right of the path, with its bevelled edge at x = 1.5.
    static PreparedPlatePlacement ThinPlate() =>
        Placed("PL1", 20, V3(1.5, 0, -10), new EdgePreparation("PL1-prep-1", 3, Face(18, 30), null));

    static PreparedPlatePlacement DoubleBevelPlate() =>
        Placed("PL1", 20, V3(0, 0, 0), new EdgePreparation("PL1-prep-1", 1, Face(12, 45), Face(6, 45)));

    static PreparedPlatePlacement Placed(string id, double thickness, double[] origin, params EdgePreparation[] preparations) =>
        Placed(id, thickness, origin, Array.Empty<PlateHole>(), preparations);

    static PreparedPlatePlacement Placed(
        string id, double thickness, double[] origin, PlateHole[] holes, params EdgePreparation[] preparations)
    {
        var outline = new[] { new[] { 0.0, 0 }, new[] { 300.0, 0 }, new[] { 300.0, 200 }, new[] { 0.0, 200 } };
        var plan = new TeklaEdgePreparationPlan(id, thickness, outline, preparations, holes, true);
        return new PreparedPlatePlacement(plan, origin, V3(1, 0, 0), V3(0, 1, 0), V3(0, 0, 1));
    }

    static PreparationFace Face(double depth, double angle) => new(PreparationForm.Bevel, depth, angle, 0);

    static GrooveWeld Read(IDictionary<string, object> operation)
    {
        var read = GrooveWeld.TryRead(operation, Elements, Preparations, out var weld, out var error);
        Assert.True(read, error);
        return weld!;
    }

    static void AssertRefused(string reason, IDictionary<string, object> operation)
    {
        Assert.False(GrooveWeld.TryRead(operation, Elements, Preparations, out var weld, out var error));
        Assert.Null(weld);
        Assert.Equal("groove weld `W1`: " + reason, error);
    }

    static void AssertSide(
        NativeWeldSide side, int type = 0, double size = 0, double angle = 0, double opening = 0,
        double rootFace = 0, int contour = 0, int finish = 0)
    {
        Assert.Equal(type, side.Type);
        Assert.Equal(size, side.SizeMm, 6);
        Assert.Equal(0, side.AdditionalSizeMm);
        Assert.Equal(angle, side.AngleDeg, 6);
        Assert.Equal(opening, side.RootOpeningMm, 6);
        Assert.Equal(rootFace, side.RootFaceMm, 6);
        Assert.Equal(contour, side.Contour);
        Assert.Equal(finish, side.Finish);
    }

    static object NotCarried(TeklaGrooveWeldPlan plan, string field) =>
        Assert.Single(plan.NotCarriedRows, row => (string)row["field"] == field)["value"];

    static object[] Case(string reason, params (string Key, object Value)[] fields) => new object[] { reason, Changed(fields) };

    // W1 with some fields of its `groove` object replaced.
    static IDictionary<string, object> Changed(params (string Key, object Value)[] fields)
    {
        var operation = W1();
        foreach (var (key, value) in fields) ((IDictionary<string, object>)operation["groove"])[key] = value;
        return operation;
    }

    static IDictionary<string, object> With(IDictionary<string, object> operation, string field, object value)
    {
        operation[field] = value;
        return operation;
    }

    static object Side(string shape, params (string Key, object Value)[] fields)
    {
        var side = Json(fields);
        side["shape"] = shape;
        return side;
    }

    static IDictionary<string, object> Json(params (string Key, object Value)[] fields) =>
        fields.ToDictionary(field => field.Key, field => field.Value);

    static object V(double x, double y, double z) => new object[] { x, y, z };

    static double[] V3(double x, double y, double z) => new[] { x, y, z };

    static object Path(params object[] points) => points;
}
