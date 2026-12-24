using System;
using System.Collections.Generic;
using System.Linq;
using Xunit;

namespace AwareTekla.Tests;

// Expected numbers are worked out by hand from the section d 400, bf 180, tw 9, tf 14. The member is
// B1 from x = 10 to x = 3000, so its top flange is z 186 to 200 and y -90 to 90.
public sealed class TeklaMemberEndPreparationContractTests
{
    static readonly double[] From = P(10, 0, 0);
    static readonly double[] To = P(3000, 0, 0);

    // 0.5 x 12 x 12 tan 30 x 180 = 7482.46.
    const double SquareEndMm3 = 7482.46;

    [Fact]
    public void ASquareEndLosesTheTriangleOverTheFlangeWidth()
    {
        var plan = Plan(Record(("front", Bevel(12, 30)), ("rootFaceMm", 2.0)));

        Assert.Empty(plan.LeftOutRows);
        Assert.Equal(SquareEndMm3, plan.RemovedMm3("prep-1"), 1);
        var cutter = Assert.Single(plan.Cutters);
        Assert.Equal(("prep-1", "front"), (cutter.PreparationId, cutter.Side));
        // 180 mm of flange and 1 mm past each edge.
        Assert.Equal(182, cutter.LengthMm, 6);
        // The root line is 12 below the outer face; the slope meets that face 12 tan 30 = 6.9282 from the end.
        AssertPoints(cutter.Section, P(10, 0, 188), P(16.9282, 0, 200), P(16.9282, 0, 201), P(9, 0, 201), P(9, 0, 188));
    }

    [Theory]
    // Leaning into the member at the outer face: 0.5 x 12 x 12 (tan 40 - tan 10) x 180.
    [InlineData(10, 8589.5)]
    // Leaning out of it: 0.5 x 12 x 12 (tan 20 + tan 10) x 180.
    [InlineData(-10, 7002.3)]
    public void ATiltedEndIsMeasuredFromItsOwnPlane(double tiltDeg, double expectedMm3)
    {
        var plan = Plan(
            new[] { Record(("front", Bevel(12, 30)), ("plane", Plane(P(100, 0, 0), Out(tiltDeg)))) },
            BoxCut(tiltDeg));

        Assert.Empty(plan.LeftOutRows);
        Assert.InRange(plan.RemovedMm3("prep-1"), expectedMm3 - 0.1, expectedMm3 + 0.1);
    }

    [Fact]
    public void TheEndOfTheCutIsUsedAndNotTheStatedPlane()
    {
        // 0.4 mm is within the 0.5 mm that a stated plane may be off.
        var plan = Plan(
            new[] { Record(("front", Bevel(12, 30)), ("plane", Plane(P(100.4, 0, 0), P(-2, 0, 0)))) }, BoxCut(0));

        Assert.Contains(Assert.Single(plan.Cutters).Section, point => Near(point, P(100, 0, 188)));
    }

    [Theory]
    [InlineData(10.4, true)]
    [InlineData(10.6, false)]
    [InlineData(100, false)]
    public void APlaneThatNoCutMakesIsNamed(double x, bool made)
    {
        var plan = Plan(Record(("front", Bevel(12, 30)), ("plane", Plane(P(x, 0, 0), P(-1, 0, 0)))));

        Assert.Equal(made ? 1 : 0, plan.Kept.Count);
        if (made) return;
        var row = Assert.Single(plan.LeftOutRows);
        Assert.Equal("end-not-cut", row["code"]);
        Assert.Equal("prep-1", row["id"]);
        Assert.Equal("B1", row["parentId"]);
        Assert.Equal("edge-preparation", row["kind"]);
        Assert.Equal("unsupported", row["status"]);
        var message = (string)row["message"];
        Assert.Contains("`prep-1`", message);
        Assert.Contains("top flange at the start of member `B1`", message);
        Assert.Contains("the end is left square", message);
    }

    [Theory]
    // The box runs from y = -90 up to `side`; the flange ends at y = 90.
    [InlineData(10, 90, true)]
    [InlineData(10, 89.6, true)]
    [InlineData(10, 89, false)]
    [InlineData(10, 0, false)]
    // A notch: the flange in front of it stays.
    [InlineData(60, 90, false)]
    public void OnlyACutThatTakesTheWholeFlangeMakesItsEnd(double from, double side, bool made)
    {
        var plan = Plan(new[] { Record(("front", Bevel(12, 30)), ("plane", Plane(P(110, 0, 0), P(-1, 0, 0)))) },
            Box(P(from, -90, 186), P(110, side, 200)));

        Assert.Equal(made ? 1 : 0, plan.Kept.Count);
        if (made) return;
        var row = Assert.Single(plan.LeftOutRows);
        Assert.Equal("end-not-cut", row["code"]);
        Assert.Contains("the box cuts do not remove the whole top flange from the member's end up to its `plane`",
            (string)row["message"]);
    }

    [Theory]
    // The end cut stops at x = 60, where `plane` is. A box takes the top flange from x = 10 to `to` and
    // from y = `side` to 90. The bevel runs from x = 60 to 66.93.
    [InlineData(110, -90, false, false)]
    [InlineData(110, 0, true, true)]
    [InlineData(64, -90, true, true)]
    // No more than 0.5 mm goes, or the box only meets the end.
    [InlineData(60.4, -90, true, false)]
    [InlineData(110, 89.6, true, false)]
    [InlineData(60, -90, true, false)]
    public void ASecondCutTakesTheBevelOrAPartOfIt(double to, double side, bool made, bool warned)
    {
        var plan = EndCutAndCope(to, side);

        Assert.Equal(made ? 1 : 0, plan.Kept.Count);
        if (!made)
        {
            var row = Assert.Single(plan.LeftOutRows);
            Assert.Equal("end-not-cut", row["code"]);
            Assert.Contains("a box cut has removed the top flange where the bevel would be", (string)row["message"]);
        }
        Assert.Equal(warned ? 1 : 0, plan.Warnings().Count);
        if (!warned) return;
        var warning = plan.Warnings()[0];
        Assert.Equal("bevel-partly-cut", warning["code"]);
        Assert.Equal("warning", warning["status"]);
        Assert.Equal("a box cut removes a part of the bevel of end preparation `prep-1` on the top flange at the start of member `B1`",
            warning["message"]);
    }

    [Fact]
    public void OfTwoFacesNearTheStatedPlaneTheClosestIsTheEnd()
    {
        var plan = Plan(
            new[] { Record(("front", Bevel(12, 30)), ("plane", Plane(P(110.4, 0, 0), P(-1, 0, 0)))) },
            Box(P(10, -90, 186), P(110, 90, 200)), second: Box(P(10, -90, 186), P(110.3, 90, 200)));

        Assert.Contains(Assert.Single(plan.Cutters).Section, point => Near(point, P(110.3, 0, 188)));
    }

    /// <summary>The start bevel at x = 60, where a box ends the whole section, with a cope of the top flange.</summary>
    static TeklaMemberEndPlan EndCutAndCope(double to, double side) => Plan(
        new[] { Record(("front", Bevel(12, 30)), ("plane", Plane(P(60, 0, 0), P(-1, 0, 0)))) },
        Box(P(-90, -90, -200), P(60, 90, 200)), second: Box(P(10, side, 186), P(to, 90, 200)));

    [Theory]
    // At the top the leaning cut is 35 mm inside the member, at the bottom 35 mm outside it.
    [InlineData("topFlange", true)]
    [InlineData("bottomFlange", false)]
    public void ACutBeyondTheMembersEndMakesNoEnd(string part, bool made)
    {
        var plan = Plan(
            new[] { Record(("part", part), ("front", Bevel(12, 30)), ("plane", Plane(P(10, 0, 0), Out(10)))) },
            BoxCut(10, 10));

        Assert.Equal(made ? 1 : 0, plan.Kept.Count);
        if (!made) Assert.Equal("end-not-cut", Assert.Single(plan.LeftOutRows)["code"]);
    }

    [Theory]
    [InlineData(110, 90, false)]
    // The box only touches the end, or leaves part of the flange's width.
    [InlineData(10, 90, true)]
    [InlineData(110, 89, true)]
    [InlineData(110, 0, true)]
    public void AnEndThatABoxCutHasRemovedIsNotBevelled(double to, double side, bool made)
    {
        foreach (var record in new[]
        {
            Record(("front", Bevel(12, 30))),
            Record(("front", Bevel(12, 30)), ("plane", Plane(P(10, 0, 0), P(-1, 0, 0)))),
        })
        {
            var plan = Plan(new[] { record }, Box(P(-90, -90, -200), P(to, side, 200)));

            Assert.Equal(made ? 1 : 0, plan.Kept.Count);
            if (made) continue;
            var row = Assert.Single(plan.LeftOutRows);
            Assert.Equal("end-not-cut", row["code"]);
            Assert.Contains("a box cut has removed that end, and `plane` must say where the part ends now",
                (string)row["message"]);
        }
    }

    [Fact]
    public void TheInnerFaceOfTheBottomFlangeIsCutWithoutTouchingTheWeb()
    {
        var plan = Plan(Record(("part", "bottomFlange"), ("back", Bevel(12, 30))));

        Assert.Equal(SquareEndMm3, plan.RemovedMm3("prep-1"), 1);
        var cutter = Assert.Single(plan.Cutters);
        Assert.Equal("back", cutter.Side);
        // The inner face is z = -186. The cutter stops on it, and the web starts there.
        AssertPoints(cutter.Section, P(10, 0, -198), P(16.9282, 0, -186), P(9, 0, -186), P(9, 0, -198));
        Assert.Equal(new[] { "web-in-the-way", "root-fillet-left" }, plan.Warnings().Select(row => (string)row["code"]));
    }

    [Fact]
    public void TheFarEndOfTheBottomFlangeIsBevelledOnItsOuterFace()
    {
        var plan = Plan(Record(("end", "end"), ("part", "bottomFlange"), ("front", Bevel(12, 30))));

        AssertPoints(Assert.Single(plan.Cutters).Section, P(3000, 0, -188), P(2993.0718, 0, -200),
            P(2993.0718, 0, -201), P(3001, 0, -201), P(3001, 0, -188));
        Assert.Empty(plan.Warnings());
    }

    [Fact]
    public void BothSidesOfAWebAreTwoCutsBetweenTheFlanges()
    {
        var plan = Plan(Record(("part", "web"), ("front", Bevel(3, 45)), ("back", Bevel(3, 45)), ("rootFaceMm", 3.0)));

        // Two triangles of 0.5 x 3 x 3 over the 400 - 2 x 14 = 372 mm between the flanges.
        Assert.Equal(3348, plan.RemovedMm3("prep-1"), 6);
        Assert.Equal(new[] { "front", "back" }, plan.Cutters.Select(cutter => cutter.Side));
        Assert.All(plan.Cutters, cutter => Assert.Equal(372, cutter.LengthMm, 6));
        // The +w side of the web is y = 4.5.
        AssertPoints(plan.Cutters[0].Section, P(10, 1.5, 0), P(13, 4.5, 0), P(13, 5.5, 0), P(9, 5.5, 0), P(9, 1.5, 0));
        Assert.Equal("root-fillet-left", Assert.Single(plan.Warnings())["code"]);
    }

    [Fact]
    public void AJTakesItsArcAndSlope()
    {
        var plan = Plan(Record(("front", J(12, 30, 6))));

        // The arc rises 6 (1 - cos 60) = 3: 36 (pi/6 - sin 120 / 4) = 11.0553. The slope goes from setback
        // 5.1962 to 10.3923 over 9 mm: 70.1481. Together 81.2034 x 180 = 14616.6. Straight pieces may miss
        // the arc by 0.05 mm over its 6.3 mm, which is 57 mm3 over the width.
        Assert.InRange(plan.RemovedMm3("prep-1"), 14616.6 - 57, 14616.7);
    }

    [Fact]
    public void ARolledMemberTurnsItsFlangesWithIt()
    {
        // `rot` 90 is right-handed about +x: the top flange turns from +z to -y.
        var plan = Plan(new[] { Record(("front", Bevel(12, 30))) }, rot: 90);

        AssertPoints(Assert.Single(plan.Cutters).Section, P(10, -188, 0), P(16.9282, -200, 0),
            P(16.9282, -201, 0), P(9, -201, 0), P(9, -188, 0));
    }

    [Fact]
    public void AColumnIsBevelledAtItsHead()
    {
        // A column's +d side is +y, so its top flange is y 186 to 200.
        var plan = Plan(new[] { Record(("end", "end"), ("front", Bevel(12, 30))) }, from: P(0, 0, 0), to: P(0, 0, 3000));

        AssertPoints(Assert.Single(plan.Cutters).Section, P(0, 188, 3000), P(0, 200, 2993.0718),
            P(0, 201, 2993.0718), P(0, 201, 3001), P(0, 188, 3001));
    }

    public static IEnumerable<object[]> Shapes()
    {
        yield return new object[] { "topFlange", "section shape `double-angle`", Section("double-angle") };
        yield return new object[] { "web", "section shape `rhs`", Section("rhs") };
        yield return new object[] { "bottomFlange", "the section has no bottom flange", Section("tee") };
        yield return new object[] { "topFlange", "do not make a section of shape `i`", Section("i", tf: 200) };
        yield return new object[] { "topFlange", "has no `xsection`", Json(("id", "B1")) };
    }

    [Theory]
    [MemberData(nameof(Shapes))]
    public void ASectionWithoutThatPartIsLeftOutByName(string part, string reason, IDictionary<string, object> member)
    {
        var plan = Plan(new[] { Record(("part", part), ("front", Bevel(3, 30))) }, member: member);

        var row = Assert.Single(plan.LeftOutRows);
        Assert.Equal("edge-preparation-not-possible", row["code"]);
        Assert.Contains(reason, (string)row["message"]);
        Assert.Empty(plan.Kept);
    }

    public static IEnumerable<object[]> Malformed()
    {
        var front = ("front", Bevel(12, 30));
        yield return Case("unknown field `edge`", ("edge", 1.0), front);
        yield return Case("end must be `start` or `end`", ("end", "middle"), front);
        yield return Case("part must be `topFlange`, `bottomFlange` or `web`", ("part", "flange"), front);
        yield return Case("at least one of front and back is required");
        yield return Case("front: angleDeg must be", ("front", Bevel(12, 90)));
        yield return Case("depth 15 is more than the flange thickness 14", ("front", Bevel(15, 30)));
        yield return Case("depth 10 is more than the web thickness 9", ("part", "web"), ("front", Bevel(5, 30)), ("back", Bevel(5, 30)));
        yield return Case("not the flange thickness 14", front, ("rootFaceMm", 3.0));
        yield return Case("plane: must be an object", front, ("plane", 1.0));
        yield return Case("plane: unknown field `at`", front, ("plane", Json(("at", 1.0))));
        yield return Case("plane: origin must be 3 finite numbers", front, ("plane", Json(("normal", P(-1, 0, 0)))));
        yield return Case("plane: normal must not have zero length", front, ("plane", Plane(From, P(0, 0, 0))));
        yield return Case("plane: normal must point out of the member at its start", front, ("plane", Plane(From, P(1, 0, 0))));
    }

    [Theory]
    [MemberData(nameof(Malformed))]
    public void AMalformedRecordIsRefusedByNameAndReason(string reason, IDictionary<string, object> record)
    {
        var read = EndPreparation.ReadAll(new[] { record }, From, To, MemberSection.FromMember(Section("i")), out var errors);

        Assert.Empty(read);
        var error = Assert.Single(errors);
        Assert.Equal("prep-1", error.Key);
        Assert.StartsWith("end preparation `prep-1`: ", error.Value);
        Assert.Contains(reason, error.Value);
    }

    [Fact]
    public void ASecondRecordOnTheSameEndAndPartIsRefused()
    {
        var records = new[]
        {
            Record(("front", Bevel(12, 30))), Record(("id", "again"), ("back", Bevel(2, 30))),
            Record(("id", "other-end"), ("end", "end"), ("front", Bevel(12, 30))),
        };

        var read = EndPreparation.ReadAll(records, From, To, MemberSection.FromMember(Section("i")), out var errors);

        Assert.Equal(new[] { "prep-1", "other-end" }, read.Select(one => one.Id));
        Assert.Equal("end preparation `again`: part: already has a preparation on the top flange at the start",
            Assert.Single(errors).Value);
    }

    [Theory]
    // The bevel reaches x = 16.93 on the outer face; a hole of 22 mm at x = 20 starts at x = 9.
    [InlineData(20, false)]
    [InlineData(60, true)]
    public void ABoltHoleInTheRemovedSteelLeavesTheBevelOut(double x, bool made)
    {
        var bolts = Json(("id", "BA"), ("kind", "bolt-array"), ("instances", new object[]
        {
            Json(("id", "BI"), ("holeEffects", new object[]
            {
                Json(("id", "HE"), ("targetId", "B1"), ("center", P(x, 40, 193)), ("axis", P(0, 0, 1)), ("diameterMm", 22.0)),
            })),
        }));

        var plan = Plan(new[] { Record(("front", Bevel(12, 30))) }, bolts);

        AssertHole(plan, made, "bolt hole `HE`");
    }

    [Theory]
    // The cutter runs through the top flange, or stops in the middle of the web's height.
    [InlineData(250, false)]
    [InlineData(100, true)]
    // It ends on the flange's inner face, exactly or up to rounding, or inside the bevel.
    [InlineData(186, true)]
    [InlineData(186.0000005, true)]
    [InlineData(195, false)]
    public void ACylinderCutCountsOnlyWhereItReaches(double top, bool made)
    {
        var cut = Json(("id", "CUT"), ("kind", "boolean-cut"), ("targetId", "B1"), ("tool", Json(("kind", "cylinder"),
            ("axis", Json(("from", P(15, 40, 0)), ("to", P(15, 40, top)))), ("diameterMm", 10.0))));

        var plan = Plan(new[] { Record(("front", Bevel(12, 30))) }, cut);

        AssertHole(plan, made, "cylinder cut `CUT`");
    }

    static void AssertHole(TeklaMemberEndPlan plan, bool made, string name)
    {
        Assert.Equal(made ? 1 : 0, plan.Kept.Count);
        if (!made) Assert.Contains($"{name} reaches the steel it removes", (string)Assert.Single(plan.LeftOutRows)["message"]);
    }

    [Fact]
    public void WhileTheWriterIsOffEveryPreparationIsNamedOnce()
    {
        var plan = Plan(Record(("front", Bevel(12, 30))),
            Record(("id", "not-cut"), ("end", "end"), ("front", Bevel(12, 30)), ("plane", Plane(P(2900, 0, 0), P(1, 0, 0)))));

        Assert.Equal(new[] { "end-not-cut", "tekla-bevel-groove-not-written" },
            plan.RowsLeftOut(writerEnabled: false).Select(row => (string)row["code"]));
        Assert.Equal(new[] { "end-not-cut" }, plan.RowsLeftOut(writerEnabled: true).Select(row => (string)row["code"]));
        var row = plan.RowsLeftOut(writerEnabled: false).Last();
        Assert.Equal("prep-1", row["id"]);
        Assert.Equal("B1", row["parentId"]);
        Assert.Contains("the member is placed with a square end", (string)row["message"]);
    }

    [Fact]
    public void TheMatchingWeldIsCheckedAndRunsThroughTheWeb()
    {
        var weld = Weld();
        var plan = Plan(Record(("front", Bevel(12, 30)), ("rootFaceMm", 2.0)));

        var fit = GrooveFit.Check(weld, Array.Empty<PreparedPlatePlacement>(), new[] { plan });

        Assert.Empty(fit.Warnings());
        Assert.Equal("checked", fit.Status);
        // The 14 mm fillet lies below the flange and stands on x = 4. Past the member's end at x = 10 it
        // has legs of 8, so 32 mm2, over the 9 mm of web: 288 mm3.
        var row = plan.WebInTheWay(weld)!;
        Assert.Equal("web-in-the-way", row["code"]);
        Assert.Equal("W2", row["id"]);
        Assert.Contains("over 9.0 mm (288 mm3 of overlap)", (string)row["message"]);
    }

    [Fact]
    public void AWeldThatDoesNotMatchTheEndIsNamed()
    {
        var plan = Plan(Record(("front", Bevel(12, 45))));

        var fit = GrooveFit.Check(Weld(), Array.Empty<PreparedPlatePlacement>(), new[] { plan });

        Assert.Equal("differs", fit.Status);
        Assert.Contains("bevel `prep-1`", (string)fit.Warnings()[0]["message"]);
    }

    [Fact]
    public void AWeldToAnEndLeftOutIsNotChecked()
    {
        var plan = Plan(Record(("front", Bevel(12, 30)), ("plane", Plane(P(100, 0, 0), P(-1, 0, 0)))));

        var fit = GrooveFit.Check(Weld(), Array.Empty<PreparedPlatePlacement>(), new[] { plan });

        Assert.Equal("not-checked", fit.Status);
        Assert.Null(plan.WebInTheWay(Weld()));
    }

    [Fact]
    public void TheSameNativeProfileChangesNothing()
    {
        var native = Native(14, 9, 200, out var warnings);

        Assert.Empty(warnings);
        Assert.Empty(native.LeftOutRows);
        Assert.Equal(SquareEndMm3, native.RemovedMm3("prep-1"), 1);
    }

    [Fact]
    public void ADifferentNativeProfileIsNamedWithBothNumbersAndCutFromItsRealFace()
    {
        // The Tekla profile is 406 deep, so its outer face is z = 203 and the root line 191.
        var native = Native(14.5, 9, 203, out var warnings);

        var row = Assert.Single(warnings);
        Assert.Equal("profile-differs", row["code"]);
        Assert.Contains("thickness 14 mm in `xsection`, 14.5 mm in Tekla", (string)row["message"]);
        Assert.Contains("outer face 200 mm in `xsection`, 203 mm in Tekla", (string)row["message"]);
        Assert.Contains(Assert.Single(native.Cutters).Section, point => Near(point, P(10, 0, 191)));
    }

    [Theory]
    [InlineData(10, "depth 12 is more than the 10 mm the top flange of the Tekla profile `IPE400` has")]
    [InlineData(0, "Tekla gives no flange and web thickness for profile `IPE400`")]
    public void ANativeProfileThatCannotTakeTheBevelLeavesTheEndSquare(double flangeThickness, string reason)
    {
        var native = Native(flangeThickness, 9, 200, out var warnings);

        Assert.Empty(native.Kept);
        Assert.Empty(warnings);
        Assert.Contains(reason, (string)Assert.Single(native.LeftOutRows)["message"]);
    }

    [Fact]
    public void TheCutMemberIsComparedByVolumeAndCorners()
    {
        var plan = Plan(Record(("front", Bevel(12, 30))));
        var corners = new[] { P(10, -90, 188), P(10, 90, 188), P(16.9282, -90, 200), P(16.9282, 90, 200) };

        Assert.Null(plan.NativeDifference("prep-1", 100_000, 100_000 - SquareEndMm3, corners, out var warning));
        Assert.Null(warning);

        Assert.Contains("removed 0 mm3", plan.NativeDifference("prep-1", 100_000, 100_000, corners, out _));
        Assert.Contains("removed 9000 mm3", plan.NativeDifference("prep-1", 100_000, 91_000, corners, out _));
        Assert.Contains("no corner on its outer line",
            plan.NativeDifference("prep-1", 100_000, 100_000 - SquareEndMm3, corners.Take(2).ToArray(), out _));

        // A cope that took some of the steel already is no fault.
        Assert.Null(plan.NativeDifference("prep-1", 100_000, 95_000, corners, out warning));
        Assert.Equal("bevel-partly-cut", warning!["code"]);
    }

    // Whatever was removed, right or wrong: the receipt must not read as if it was checked.
    static void AssertVolumeNotChecked(TeklaMemberEndPlan plan, params double[] removedMm3)
    {
        Assert.Single(plan.Kept);
        foreach (var removed in removedMm3)
        {
            Assert.Null(plan.NativeDifference("prep-1", 100_000, 100_000 - removed, Array.Empty<double[]>(), out var row));
            Assert.Equal("bevel-volume-not-checked", row!["code"]);
            Assert.Equal("warning", row["status"]);
            Assert.Equal("B1", row["parentId"]);
            Assert.StartsWith("volume not checked: a box cut meets the bevel of end preparation `prep-1`", (string)row["message"]);
        }
    }

    [Fact]
    public void ASlopedJBevelThatACopeTakesHalfOfIsNotRejected()
    {
        // The whole J bevel takes 28487.16 off this end, and the cope has half of that already.
        var plan = SlopedJBevel(Box(P(0, 0, 150), P(400, 90, 250)));

        Assert.Equal(28487.16, plan.RemovedMm3("prep-1"), 1);
        AssertVolumeNotChecked(plan, 28487.16 / 2, 28487.16, 0);
    }

    [Fact]
    public void ACopeOverOnlyTheTopOfAJBevelMeetsItToo() =>
        // The curve ends at z = 191; the cope starts at 198, on the straight part.
        AssertVolumeNotChecked(
            Plan(new[] { Record(("front", J(12, 30, 6))) }, Box(P(0, 0, 198), P(400, 90, 250))), 0, 5000);

    [Fact]
    public void ABoxCutAlsoCountsOnTheNativeProfile()
    {
        AssertVolumeNotChecked(Native(14, 9, 200, out _, Box(P(0, 0, 150), P(110, 90, 250))), SquareEndMm3, 0);
        Assert.Contains("removed 0 mm3",
            Native(14, 9, 200, out _).NativeDifference("prep-1", 100_000, 100_000, Array.Empty<double[]>(), out _));
    }

    [Fact]
    public void ABevelOnAnEndThatABoxCutMakesIsStillCompared()
    {
        // The box ends the member where the bevel starts and takes nothing of it.
        var plan = SlopedJBevel();

        Assert.Contains("removed 0 mm3",
            plan.NativeDifference("prep-1", 100_000, 100_000, Array.Empty<double[]>(), out var warning));
        Assert.Null(warning);
        Assert.Contains("where 28487.1",
            plan.NativeDifference("prep-1", 100_000, 60_000, Array.Empty<double[]>(), out warning));
        Assert.Null(warning);
    }

    /// <summary>A J bevel on a top flange whose end leans 30 degrees into the member.</summary>
    static TeklaMemberEndPlan SlopedJBevel(IDictionary<string, object>? second = null) => Plan(
        new[] { Record(("front", J(12, 30, 6)), ("plane", Plane(P(100, 0, 0), Out(30)))) }, BoxCut(30), second: second);

    [Fact]
    public void TheVolumeOfABevelThatACopeTakesHalfOfIsNotChecked() =>
        AssertVolumeNotChecked(EndCutAndCope(110, 0), SquareEndMm3 / 2, SquareEndMm3, 0);

    [Fact]
    public void TheVolumeOfABevelThatABoxCutHasAlreadyMadeIsNotChecked()
    {
        // The box's face runs from (10, 188) to (16.928, 200), as the bevel's own.
        double sin = 0.5, cos = Math.Sqrt(3) / 2;
        var cut = Json(("id", "CUT"), ("kind", "boolean-cut"), ("targetId", "B1"), ("tool", Json(
            ("kind", "box"),
            ("frame", Json(
                ("origin", P(10 + 6 * sin / cos - 20 * cos, 0, 194 + 20 * sin)),
                ("uDir", P(sin, 0, cos)),
                ("vDir", P(0, 1, 0)),
                ("normal", P(-cos, 0, sin)))),
            ("halfExtents", P(20, 100, 20)))));
        var plan = Plan(new[] { Record(("front", Bevel(12, 30))) }, cut);

        AssertVolumeNotChecked(plan, 0, 1000);
        Assert.DoesNotContain(plan.Warnings(), row => (string)row["code"] == "bevel-partly-cut");
    }

    /// <summary>The plan on a Tekla profile 180 wide that reaches `half` to either side in depth.</summary>
    static TeklaMemberEndPlan Native(double flangeThickness, double webThickness, double half, out List<Dictionary<string, object>> warnings,
        params IDictionary<string, object>[] operations)
    {
        var corners = (from x in new[] { 10.0, 3000 }
                       from y in new[] { -90.0, 90 }
                       from z in new[] { -half, half }
                       select P(x, y, z)).ToList();
        return Plan(Record(("front", Bevel(12, 30)))).OnNativeProfile("IPE400", flangeThickness, webThickness, corners,
            operations, out warnings);
    }

    static TeklaMemberEndPlan Plan(params IDictionary<string, object>[] records) => Plan(records, null);

    static TeklaMemberEndPlan Plan(
        IDictionary<string, object>[] records,
        IDictionary<string, object>? operation = null,
        double rot = 0,
        double[]? from = null,
        double[]? to = null,
        IDictionary<string, object>? member = null,
        IDictionary<string, object>? second = null)
    {
        double[] start = from ?? From, end = to ?? To;
        var section = MemberSection.FromMember(member ?? Section("i"));
        var preparations = EndPreparation.ReadAll(records, start, end, section, out var errors);
        Assert.Empty(errors);
        var roll = new TeklaMemberRollContract().CreatePlan(start, end, rot);
        return new TeklaMemberEndPlan("B1", start, end, roll.RolledX, roll.RolledY, section, preparations,
            new[] { operation, second }.OfType<IDictionary<string, object>>(), true);
    }

    static IDictionary<string, object> Section(string shape, double tf = 14) => Json(
        ("id", "B1"),
        ("section", Json(("w", 180.0), ("d", 400.0))),
        ("xsection", Json(("shape", shape), ("d", 400.0), ("bf", 180.0), ("tw", 9.0), ("tf", tf))));

    /// <summary>The way out of the start, turned in the xz plane so the end leans in at the top flange.</summary>
    static double[] Out(double tiltDeg)
    {
        var angle = tiltDeg * Math.PI / 180;
        return P(-Math.Cos(angle), 0, Math.Sin(angle));
    }

    /// <summary>A box cut between two opposite corners.</summary>
    static IDictionary<string, object> Box(double[] low, double[] high) =>
        Json(("id", "CUT"), ("kind", "boolean-cut"), ("targetId", "B1"), ("tool", Json(
            ("kind", "box"),
            ("frame", Json(
                ("origin", P((low[0] + high[0]) / 2, (low[1] + high[1]) / 2, (low[2] + high[2]) / 2)),
                ("uDir", P(1, 0, 0)),
                ("vDir", P(0, 1, 0)),
                ("normal", P(0, 0, 1)))),
            ("halfExtents", P((high[0] - low[0]) / 2, (high[1] - low[1]) / 2, (high[2] - low[2]) / 2)))));

    /// <summary>A box over the whole start of the member whose face goes through [x, 0, 0].</summary>
    static IDictionary<string, object> BoxCut(double tiltDeg, double x = 100)
    {
        var outward = Out(tiltDeg);
        return Json(("id", "CUT"), ("kind", "boolean-cut"), ("targetId", "B1"), ("tool", Json(
            ("kind", "box"),
            ("frame", Json(
                ("origin", P(x + 100 * outward[0], 0, 100 * outward[2])),
                ("uDir", outward),
                ("vDir", P(outward[2], 0, -outward[0])),
                ("normal", P(0, 1, 0)))),
            ("halfExtents", P(100, 300, 150)))));
    }

    /// <summary>The top flange weld of B1 to a column whose face is x = 4, with a fillet under the flange.</summary>
    static GrooveWeld Weld()
    {
        var operation = Json(("id", "W2"), ("kind", "weld"), ("weldType", "groove"), ("mainId", "C1"), ("secondaryId", "B1"),
            ("path", new object[] { P(7, -90, 200), P(7, 90, 200) }), ("around", false), ("shop", false),
            ("groove", Json(
                ("acrossDir", P(1, 0, 0)), ("intoDir", P(0, 0, -1)), ("jointThicknessMm", 14.0),
                ("penetration", "complete"), ("rootOpeningMm", 6.0),
                ("arrow", Json(("shape", "bevel"), ("preparedPart", "secondary"), ("depthMm", 12.0), ("angleDeg", 30.0))),
                ("other", Json(("shape", "fillet"), ("legMm", 14.0))),
                ("preparationIds", new object[] { "prep-1" }))));
        Assert.True(GrooveWeld.TryRead(operation, new[] { "C1", "B1" }, new[] { "prep-1" }, out var weld, out var error), error);
        return weld!;
    }

    static double[] P(double x, double y, double z) => new[] { x, y, z };

    static object Plane(double[] origin, double[] normal) => Json(("origin", origin), ("normal", normal));

    static object Bevel(double depth, double angle) => Json(("form", "bevel"), ("depthMm", depth), ("angleDeg", angle));

    static object J(double depth, double angle, double radius) =>
        Json(("form", "j"), ("depthMm", depth), ("angleDeg", angle), ("radiusMm", radius));

    static IDictionary<string, object> Json(params (string Key, object Value)[] fields) =>
        fields.ToDictionary(field => field.Key, field => field.Value);

    /// <summary>`prep-1` on the top flange at the start, with these fields added or replaced.</summary>
    static IDictionary<string, object> Record(params (string Key, object Value)[] fields)
    {
        var record = Json(("id", "prep-1"), ("end", "start"), ("part", "topFlange"));
        foreach (var (key, value) in fields) record[key] = value;
        return record;
    }

    static object[] Case(string reason, params (string Key, object Value)[] fields) =>
        new object[] { reason, Record(fields) };

    static bool Near(double[] actual, double[] expected) =>
        Enumerable.Range(0, 3).All(i => Math.Abs(actual[i] - expected[i]) < 1e-4);

    static void AssertPoints(IReadOnlyList<double[]> actual, params double[][] expected)
    {
        Assert.Equal(expected.Length, actual.Count);
        Assert.All(expected, point => Assert.Contains(actual, candidate => Near(candidate, point)));
    }
}
