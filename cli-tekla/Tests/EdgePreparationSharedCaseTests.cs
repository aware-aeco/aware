using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;
using Xunit;

namespace AwareTekla.Tests;

// Runs cli/src/render/edge_prep.cases.json, which cli/src/render/edge_prep/tests.rs runs too, so the
// Tekla bake accepts and refuses exactly the bevels and groove welds the viewer and `ifc write` do.
// member_end_prep.cases.json does the same for bevelled member ends, with member_tests.rs.
public sealed class EdgePreparationSharedCaseTests
{
    static readonly Dictionary<string, JsonNode> Documents =
        new[] { "edge_prep.cases.json", "member_end_prep.cases.json" }.ToDictionary(file => file, Load);

    public static IEnumerable<object[]> Names() =>
        from document in Documents
        from node in document.Value["cases"]!.AsArray()
        select new object[] { document.Key, (string)node!["name"]! };

    [Theory]
    [MemberData(nameof(Names))]
    public void TheTeklaReaderAgreesWithTheSharedCase(string file, string name)
    {
        var document = Documents[file];
        var expected = document["cases"]!.AsArray().Single(node => (string)node!["name"]! == name)!;
        var scene = Scene(document, expected);

        var problem = Read(scene, out var leftOut, out var members, out var fit, out var warnings);

        if ((string?)expected["refused"] is { } field)
        {
            Assert.True(problem != null, "the case was accepted");
            Assert.Contains(field, problem);
            return;
        }
        Assert.Null(problem);
        // A member end's case also states the code, and without `leftOut` that nothing is left out.
        if (expected["leftOut"] is JsonArray ids) Assert.Equal(Texts(ids), leftOut);
        else if (members.Count > 0)
            Assert.Equal(
                (expected["leftOut"] as JsonObject)?.Select(left => $"{left.Key}: {(string)left.Value!}").ToList() ?? new List<string>(),
                members.SelectMany(member => member.LeftOutRows).Select(row => $"{row["id"]}: {row["code"]}").ToList());
        if (expected["removedMm3"] is { } removed)
            Assert.Equal(removed.GetValue<double>(),
                members.Sum(member => member.Kept.Sum(kept => member.RemovedMm3(kept.Id))), 2);
        // A plate's volume is checked by the Rust reader alone; this contract has no body for it.
        if (members.Count > 0 && expected["volumeMm3"] is { } volume)
            Assert.InRange(members.Sum(member => member.BodyMm3()),
                volume.GetValue<double>() - 0.1, volume.GetValue<double>() + 0.1);
        if (expected["bevelLeftMm3"] is { } left)
            Assert.Equal(left.GetValue<double>(), members.Sum(member =>
                member.Kept.Sum(kept => member.RemovedMm3(kept.Id) - member.CutAwayMm3(kept.Id))), 2);
        // Only a Tekla profile has root fillets, so the Rust reader has no warning about them.
        if (expected["endWarnings"] is { } endWarnings)
            Assert.Equal(Texts(endWarnings),
                members.SelectMany(member => member.Warnings()).Select(row => (string)row["code"])
                    .Where(code => code != TeklaMemberEndPlan.RootFilletCode).ToList());
        if (expected["fit"] != null) Assert.Equal((string)expected["fit"]!, fit);
        if (expected["warnings"] != null) Assert.Equal(Texts(expected["warnings"]!), warnings);
    }

    // `bevelTable` of the shared cases: every pair of box cuts on two bevels, at each end of each flange.
    [Fact]
    public void EveryPairOfCutsOnTwoBevelsOfTheSharedTableIsReportedAsItStates()
    {
        var document = Documents["member_end_prep.cases.json"];
        var table = document["bevelTable"]!;
        // Null is a side without a bevel.
        List<JsonNode?> Choices(string side) =>
            new JsonNode?[] { null }.Concat(table[side]!["boxes"]!.AsArray()).ToList();
        var wrong = new List<string>();
        var tried = 0;
        foreach (var front in Choices("front"))
        foreach (var back in Choices("back").Where(back => front != null || back != null))
        foreach (var end in new[] { "start", "end" })
        foreach (var part in new[] { "topFlange", "bottomFlange" })
        foreach (var backwards in new[] { false, true })
        {
            var record = new JsonObject { ["id"] = "A", ["end"] = end, ["part"] = part };
            var cuts = new List<JsonNode>();
            var left = 0.0;
            var sides = new[] { ("front", front), ("back", back) }.Where(side => side.Item2 != null).ToList();
            foreach (var (side, chosen) in sides)
            {
                record[side] = table[side]!["cut"]!.DeepClone();
                left += chosen!["left"]!.GetValue<double>() * table[side]!["volumeMm3"]!.GetValue<double>();
                if (chosen["box"] is { } box) cuts.Add(BoxCut(side, box, end == "end", part == "bottomFlange"));
            }
            if (backwards) cuts.Reverse();
            var scene = document["scenes"]!["joint"]!.DeepClone();
            scene["elements"]![0]!["endPreparations"] = new JsonArray(record);
            scene["operations"] = new JsonArray(cuts.ToArray());

            Assert.Null(Read(scene, out _, out var members, out _, out _));
            var member = Assert.Single(members);
            var takes = sides.Select(side => (string)side.Item2!["takes"]!).ToList();
            var expected = takes.All(takes => takes == "all") ? "end-not-cut"
                : takes.Any(takes => takes != "nothing") ? "bevel-partly-cut" : "made";
            var found = member.LeftOutRows.Count > 0 ? (string)member.LeftOutRows[0]["code"]
                : member.Warnings().Any(row => (string)row["code"] == "bevel-partly-cut") ? "bevel-partly-cut" : "made";
            // What is left of a bevel that is not made says nothing.
            var really = member.Kept.Sum(kept => member.RemovedMm3(kept.Id) - member.CutAwayMm3(kept.Id));
            tried++;
            if (found != expected || (found != "end-not-cut" && Math.Abs(really - left) > 0.01))
                wrong.Add($"{end} {part}, backwards {backwards}, front {front?["name"]}, back {back?["name"]}: " +
                    $"{found} with {really:F3} mm3, not {expected} with {left:F3} mm3");
        }
        Assert.Equal(504, tried);
        Assert.True(wrong.Count == 0, $"{wrong.Count} wrong:\n{string.Join("\n", wrong)}");
    }

    /// <summary>A box cut of the table, mirrored to the far end or to the bottom flange.</summary>
    static JsonNode BoxCut(string id, JsonNode box, bool atEnd, bool bottom)
    {
        double[] point = Numbers(box["point"]!), outward = Numbers(box["out"]!), half = Numbers(box["half"]!);
        if (atEnd) (point[0], outward[0]) = (3010 - point[0], -outward[0]);
        if (bottom) (point[2], outward[2]) = (-point[2], -outward[2]);
        double[] across = { 0, 1, 0 };
        JsonArray List(IEnumerable<double> values) => new(values.Select(value => (JsonNode)value).ToArray());
        return new JsonObject
        {
            ["id"] = id, ["kind"] = "boolean-cut", ["targetId"] = "B1",
            ["tool"] = new JsonObject
            {
                ["kind"] = "box",
                ["frame"] = new JsonObject
                {
                    ["origin"] = List(point.Zip(outward, (from, along) => from + along * half[2])),
                    ["uDir"] = List(across),
                    ["vDir"] = List(ConvexPiece.Cross(outward, across)),
                    ["normal"] = List(outward),
                },
                ["halfExtents"] = List(half),
            },
        };
    }

    /// <summary>Why the scene is refused, without the record's own name; null when it is sound.</summary>
    static string? Read(
        JsonNode scene, out List<string> leftOut, out List<TeklaMemberEndPlan> members, out string fit,
        out List<string> warnings)
    {
        leftOut = new List<string>();
        members = new List<TeklaMemberEndPlan>();
        fit = "";
        warnings = new List<string>();
        var elementIds = new List<string>();
        var preparationIds = new List<string>();
        var placements = new List<PreparedPlatePlacement>();
        foreach (var node in scene["elements"]!.AsArray())
        {
            var plate = node!;
            elementIds.Add((string)plate["id"]!);
            if (plate["endPreparations"] is JsonArray ends)
            {
                var member = ReadMember(scene, plate, out var memberProblem);
                if (member == null) return memberProblem;
                preparationIds.AddRange(ends.Select(end => (string)end!["id"]!));
                leftOut.AddRange(member.LeftOutRows.Select(row => (string)row["id"]));
                members.Add(member);
            }
            if (plate["edgePreparations"] is not JsonArray records) continue;
            var outline = plate["outline"]!.AsArray().Select(point => Numbers(point!)).ToList();
            var thickness = plate["thicknessMm"]!.GetValue<double>();
            var preparations = new List<EdgePreparation>();
            foreach (var record in records)
            {
                var id = (string)record!["id"]!;
                if (!EdgePreparation.TryRead(Program.JsonObjectToDictionary((JsonObject)record)!, outline.Count,
                        thickness, out var preparation, out var error))
                    return WithoutName(error, $"edge preparation `{id}`: ");
                preparationIds.Add(id);
                preparations.Add(preparation!);
            }
            var frame = plate["frame"]!;
            var plan = new TeklaEdgePreparationPlan((string)plate["id"]!, thickness, outline, preparations,
                BoltHoles(scene, (string)plate["id"]!, frame, thickness), false);
            leftOut.AddRange(plan.LeftOutRows.Select(row => (string)row["id"]));
            placements.Add(new PreparedPlatePlacement(plan, Numbers(frame["origin"]!), Numbers(frame["uDir"]!),
                Numbers(frame["vDir"]!), Numbers(frame["normal"]!)));
        }
        leftOut.Sort(StringComparer.Ordinal);
        // A lambda cannot use an out parameter.
        var prepared = members;
        foreach (var node in scene["operations"]!.AsArray().Where(node => (string?)node!["kind"] == "weld"))
        {
            if (!GrooveWeld.TryRead(Program.JsonObjectToDictionary((JsonObject)node!)!, elementIds, preparationIds,
                    out var weld, out var error))
                return WithoutName(error, "groove weld `W1`: ");
            var check = GrooveFit.Check(weld!, placements, members);
            fit = check.Status;
            warnings.AddRange(new TeklaGrooveWeldPlan(weld!).Warnings().Concat(check.Warnings())
                .Concat(prepared.Select(member => member.WebInTheWay(weld!)).Where(row => row != null).Select(row => row!))
                .Select(row => (string)row["code"]));
        }
        warnings.Sort(StringComparer.Ordinal);
        return null;
    }

    /// <summary>One member's end preparations, or null and the first reason a record is refused.</summary>
    static TeklaMemberEndPlan? ReadMember(JsonNode scene, JsonNode element, out string? problem)
    {
        var member = Program.JsonObjectToDictionary((JsonObject)element)!;
        double[] start = Numbers(element["from"]!), end = Numbers(element["to"]!);
        var records = element["endPreparations"]!.AsArray()
            .Select(record => (IDictionary<string, object>)Program.JsonObjectToDictionary((JsonObject)record!)!).ToList();
        var section = MemberSection.FromMember(member);
        var preparations = EndPreparation.ReadAll(records, start, end, section, out var errors);
        problem = errors.Count > 0
            ? WithoutName(errors[0].Value, $"end preparation `{errors[0].Key}`: ")
            : null;
        if (problem != null) return null;

        var roll = new TeklaMemberRollContract().CreatePlan(start, end, element["rot"]?.GetValue<double>() ?? 0);
        return new TeklaMemberEndPlan((string)element["id"]!, start, end, roll.RolledX, roll.RolledY, section, preparations,
            scene["operations"]!.AsArray()
                .Select(operation => (IDictionary<string, object>)Program.JsonObjectToDictionary((JsonObject)operation!)!),
            false);
    }

    /// <summary>The scene's bolt holes through one plate, in that plate's frame, as the bake script reads them.</summary>
    static List<PlateHole> BoltHoles(JsonNode scene, string plateId, JsonNode frame, double thickness)
    {
        double[] origin = Numbers(frame["origin"]!);
        var axes = new[] { "uDir", "vDir", "normal" }.Select(name => Numbers(frame[name]!)).ToList();
        double[] InPlate(double[] value) => axes.Select(axis => GrooveWeld.Dot(value, axis)).ToArray();

        return scene["operations"]!.AsArray()
            .Where(operation => (string?)operation!["kind"] == "bolt-array")
            .SelectMany(operation => operation!["instances"]!.AsArray())
            .SelectMany(instance => instance!["holeEffects"]!.AsArray())
            .Where(effect => (string?)effect!["targetId"] == plateId)
            .Select(effect =>
            {
                var axis = Numbers(effect!["axis"]!);
                return PlateHole.FromBolt((string)effect["id"]!,
                    InPlate(GrooveWeld.Minus(Numbers(effect["center"]!), origin)),
                    InPlate(GrooveWeld.Scale(axis, 1 / GrooveWeld.Length(axis))),
                    effect["diameterMm"]!.GetValue<double>(), thickness);
            })
            .Where(hole => hole != null)
            .Select(hole => hole!)
            .ToList();
    }

    static string WithoutName(string error, string name)
    {
        Assert.StartsWith(name, error);
        return error.Substring(name.Length);
    }

    static JsonNode Scene(JsonNode document, JsonNode expected)
    {
        var scene = document["scenes"]![(string)expected["scene"]!]!.DeepClone();
        foreach (var change in expected["set"]!.AsObject())
        {
            var steps = change.Key.Split('/').Skip(1).ToList();
            var parent = scene;
            foreach (var step in steps.Take(steps.Count - 1))
                parent = (parent is JsonArray list ? list[int.Parse(step)] : parent[step])!;
            parent[steps[steps.Count - 1]] = change.Value?.DeepClone();
        }
        return scene;
    }

    static double[] Numbers(JsonNode list) => list.AsArray().Select(number => number!.GetValue<double>()).ToArray();

    static List<string> Texts(JsonNode list) => list.AsArray().Select(text => (string)text!).ToList();

    static JsonNode Load(string file)
    {
        using var cases = typeof(EdgePreparationSharedCaseTests).Assembly
            .GetManifestResourceStream(file)!;
        return JsonNode.Parse(cases)!;
    }
}
