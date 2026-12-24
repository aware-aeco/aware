using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;
using Xunit;

namespace AwareTekla.Tests;

// Runs cli/src/render/edge_prep.cases.json, which cli/src/render/edge_prep/tests.rs runs too, so the
// Tekla bake accepts and refuses exactly the bevels and groove welds the viewer and `ifc write` do.
public sealed class EdgePreparationSharedCaseTests
{
    static readonly JsonNode Document = Load();

    public static IEnumerable<object[]> Names() =>
        Document["cases"]!.AsArray().Select(node => new object[] { (string)node!["name"]! });

    [Theory]
    [MemberData(nameof(Names))]
    public void TheTeklaReaderAgreesWithTheSharedCase(string name)
    {
        var expected = Document["cases"]!.AsArray().Single(node => (string)node!["name"]! == name)!;
        var scene = Scene(expected);

        var problem = Read(scene, out var leftOut, out var fit, out var warnings);

        if ((string?)expected["refused"] is { } field)
        {
            Assert.True(problem != null, "the case was accepted");
            Assert.Contains(field, problem);
            return;
        }
        Assert.Null(problem);
        if (expected["leftOut"] != null) Assert.Equal(Texts(expected["leftOut"]!), leftOut);
        if (expected["fit"] != null) Assert.Equal((string)expected["fit"]!, fit);
        if (expected["warnings"] != null) Assert.Equal(Texts(expected["warnings"]!), warnings);
    }

    /// <summary>Why the scene is refused, without the record's own name; null when it is sound.</summary>
    static string? Read(JsonNode scene, out List<string> leftOut, out string fit, out List<string> warnings)
    {
        leftOut = new List<string>();
        fit = "";
        warnings = new List<string>();
        var elementIds = new List<string>();
        var preparationIds = new List<string>();
        var placements = new List<PreparedPlatePlacement>();
        foreach (var node in scene["elements"]!.AsArray())
        {
            var plate = node!;
            elementIds.Add((string)plate["id"]!);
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
        foreach (var node in scene["operations"]!.AsArray().Where(node => (string?)node!["kind"] == "weld"))
        {
            if (!GrooveWeld.TryRead(Program.JsonObjectToDictionary((JsonObject)node!)!, elementIds, preparationIds,
                    out var weld, out var error))
                return WithoutName(error, "groove weld `W1`: ");
            var check = GrooveFit.Check(weld!, placements);
            fit = check.Status;
            warnings.AddRange(new TeklaGrooveWeldPlan(weld!).Warnings().Concat(check.Warnings())
                .Select(row => (string)row["code"]));
        }
        warnings.Sort(StringComparer.Ordinal);
        return null;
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

    static JsonNode Scene(JsonNode expected)
    {
        var scene = Document["scenes"]![(string)expected["scene"]!]!.DeepClone();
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

    static JsonNode Load()
    {
        using var cases = typeof(EdgePreparationSharedCaseTests).Assembly
            .GetManifestResourceStream("edge_prep.cases.json")!;
        return JsonNode.Parse(cases)!;
    }
}
