using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;
using System.Threading.Tasks;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Scripting;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Scripting;
using Microsoft.CodeAnalysis.Scripting.Hosting;
using Xunit;

namespace AwareTekla.Tests;

// Compiles and runs the bake script itself, from its first line to the statement that stops the batch,
// which stands before the first use of the model. TeklaStandIns.cs has the few Tekla types it needs so
// far. A type error, a call moved below that statement and a call that never runs all fail here.
public sealed class BakeScenePreflightTests
{
    const string LeftOutCode = "tekla-weld-participant-not-one-part";
    const string NotWrittenCode = "tekla-bevel-groove-not-written";

    static readonly Lazy<Script<object>> AsShipped = new(() => Compile(writerOn: false));
    static readonly Lazy<Script<object>> WithWriterOn = new(() => Compile(writerOn: true));

    public static IEnumerable<object[]> WeldsToNoSinglePart() =>
        from writerOn in new[] { false, true }
        from weldType in new[] { "fillet", "groove" }
        from field in new[] { "mainId", "secondaryId" }
        from part in new[] { ("DA1", "two parts"), ("MESH1", "kind `mesh`"), ("EXT1", "kind `extrusion`") }
        select new object[] { writerOn, weldType, field, part.Item1, part.Item2 };

    [Theory]
    [MemberData(nameof(WeldsToNoSinglePart))]
    public async Task AWeldToNoSinglePartIsLeftOutAndTheRestIsBaked(
        bool writerOn, string weldType, string field, string part, string reason)
    {
        var weld = Weld("LEFT", weldType, (field, part));

        var result = await Run(Scene(weld, Weld("F1", "fillet"), Weld("W1", "groove")), writerOn);

        Assert.True(result.Ok);
        Assert.Empty(result.Failed);
        var row = Row(result.Unsupported, "LEFT");
        Assert.Equal("weld", row["kind"]);
        Assert.Equal("unsupported", row["status"]);
        Assert.Equal(LeftOutCode, row["code"]);
        Assert.Contains("`LEFT`", (string)row["message"]);
        Assert.Contains($"`{field}` is `{part}`", (string)row["message"]);
        Assert.Contains(reason, (string)row["message"]);

        // With the writer off W1 is named as not written; with it on it is still to be inserted.
        Assert.Equal(writerOn ? new[] { "F1", "W1" } : new[] { "F1" }, result.Operations);
        Assert.Equal(new[] { "PL1", "PL2", "DA1" }.Concat(result.Operations), result.Order);
        Assert.Equal(new[] { "MESH1", "EXT1", "LEFT" }.Concat(writerOn ? new string[0] : new[] { "W1" }), Ids(result.Unsupported));
        Assert.Equal(new[] { "W1" }, result.Grooves);
    }

    [Fact]
    public async Task BothPartsAreNamedWhenNeitherIsOnePart()
    {
        var result = await Run(Scene(Weld("LEFT", "fillet", ("mainId", "DA1"), ("secondaryId", "MESH1"))));

        var row = Row(result.Unsupported, "LEFT");
        Assert.Contains("`mainId` is `DA1`", (string)row["message"]);
        Assert.Contains("`secondaryId` is `MESH1`", (string)row["message"]);
    }

    public static IEnumerable<object[]> MalformedWelds()
    {
        yield return Malformed("fillet", "path/size is invalid", weld => weld["path"] = JsonNode.Parse("[[0,0,0]]"));
        yield return Malformed("fillet", "path/size is invalid", weld => weld["sizeMm"] = 0);
        yield return Malformed("fillet", "around and shop fields must be boolean", weld => weld["around"] = "no");
        yield return Malformed("fillet", "the type must be fillet", weld => weld["weldType"] = "plug");
        yield return Malformed("fillet", "independently materialized part", weld => weld["mainId"] = "NOWHERE");
        yield return Malformed("groove", "path must hold", weld => weld["path"] = JsonNode.Parse("[[0,0,0]]"));
        yield return Malformed("groove", "around and shop fields must be boolean", weld => weld["shop"] = 1);
        yield return Malformed("groove", "groove.acrossDir must be one nonzero vector",
            weld => weld["groove"]!["acrossDir"] = JsonNode.Parse("[1e200,0,0]"));
        yield return Malformed("groove", "independently materialized part", weld => weld["mainId"] = "NOWHERE");

        static object[] Malformed(string weldType, string reason, Action<JsonObject> change)
        {
            // Every one of them is also welded to the double angle, which excuses nothing.
            var weld = Weld("BAD", weldType, ("secondaryId", "DA1"));
            change(weld);
            return new object[] { reason, weld.ToJsonString() };
        }
    }

    [Theory]
    [MemberData(nameof(MalformedWelds))]
    public async Task AMalformedWeldStillStopsTheBatch(string reason, string weld)
    {
        var result = await Run(Scene(JsonNode.Parse(weld)!.AsObject()));

        Assert.False(result.Ok);
        var row = Row(result.Failed, "BAD");
        Assert.Equal("invalid-operation", row["code"]);
        Assert.Contains(reason, (string)row["message"]);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(result.Unsupported));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task WithAFailureElsewhereEveryRecordIsReportedOnce(bool writerOn)
    {
        var bad = Weld("BAD", "fillet");
        bad["sizeMm"] = 0;

        var result = await Run(
            Scene(Weld("LEFT", "fillet", ("mainId", "MESH1")), Weld("LEFT-W", "groove", ("mainId", "DA1")), bad,
                Weld("F1", "fillet"), Weld("W1", "groove")), writerOn);

        Assert.False(result.Ok);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(result.Unsupported));
        Assert.Equal(new[] { "BAD", "PL1", "PL2", "DA1", "LEFT", "LEFT-W", "F1", "W1" }, Ids(result.Failed));
        Assert.Equal("invalid-operation", result.Failed[0]["code"]);
        Assert.All(result.Failed.Skip(1), row => Assert.Equal("batch-aborted", row["code"]));
    }

    [Fact]
    public async Task ABooleanCutOnADoubleAngleStillStopsTheBatch()
    {
        var cut = JsonNode.Parse("""
            { "id": "CUT", "kind": "boolean-cut", "targetId": "DA1",
              "tool": { "kind": "cylinder", "axis": { "from": [0,500,100], "to": [0,500,200] }, "diameterMm": 20 } }
            """)!.AsObject();

        var result = await Run(Scene(cut));

        Assert.False(result.Ok);
        Assert.Contains("a native connection to it is ambiguous", (string)result.Failed[0]["message"]);
    }

    [Theory]
    [InlineData("SHANK")]
    [InlineData("HEAD")]
    public async Task AWeldToAPartOfABoltArrayStillStopsTheBatch(string part)
    {
        Assert.True((await Run(BoltedScene())).Ok);

        foreach (var weldType in new[] { "fillet", "groove" })
        {
            var scene = BoltedScene();
            scene["operations"]!.AsArray().Add(Weld("BAD", weldType, ("mainId", part)));
            var result = await Run(scene);

            Assert.False(result.Ok);
            Assert.Equal("invalid-operation", Row(result.Failed, "BAD")["code"]);
        }
    }

    [Fact]
    public async Task ABevelAndAGrooveAreNamedAsNotWrittenWhileTheWriterIsOff()
    {
        var scene = Scene(Weld("W1", "groove"));
        scene["elements"]![0]!["edgePreparations"] = Bevel();

        var off = await Run(scene);
        Assert.True(off.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1" }, off.Order);
        Assert.Equal(new[] { "MESH1", "EXT1", "BEVEL", "W1" }, Ids(off.Unsupported));
        Assert.All(off.Unsupported.Skip(2), row => Assert.Equal(NotWrittenCode, row["code"]));

        var on = await Run(scene, writerOn: true);
        Assert.True(on.Ok);
        Assert.Equal(new[] { "PL1", "BEVEL", "PL2", "DA1", "W1" }, on.Order);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(on.Unsupported));
    }

    [Fact]
    public async Task ABevelThatMeetsAHoleIsLeftOutAndItsPlateStays()
    {
        // The hole reaches u = 295, inside the 12 mm the bevel takes off the 300 mm edge.
        var scene = Scene();
        scene["elements"]![0]!["edgePreparations"] = Bevel();
        scene["elements"]![0]!["holes"] = JsonNode.Parse("""[{ "id": "H1", "center": [290,100], "diameterMm": 10 }]""");

        var result = await Run(scene, writerOn: true);

        Assert.True(result.Ok);
        Assert.Equal(new[] { "PL1", "H1", "PL2", "DA1" }, result.Order);
        Assert.Equal("edge-preparation-not-possible", Row(result.Unsupported, "BEVEL")["code"]);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task NullMeansAbsent(bool writerOn)
    {
        var fillet = Weld("F1", "fillet");
        fillet["groove"] = null;
        var scene = Scene(fillet);
        scene["elements"]![0]!["edgePreparations"] = null;

        var result = await Run(scene, writerOn);

        Assert.True(result.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1", "F1" }, result.Order);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(result.Unsupported));
        Assert.Empty(result.Grooves);
    }

    [Fact]
    public async Task AMemberEndIsNamedAsNotWrittenWhileTheWriterIsOff()
    {
        // The groove weld names the member's bevel, so the script must know that ID.
        var weld = Weld("W1", "groove");
        weld["groove"]!["preparationIds"] = JsonNode.Parse("""["END"]""");
        var scene = Scene(weld);
        scene["elements"]!.AsArray().Add(Member(EndBevel()));

        var off = await Run(scene);
        Assert.True(off.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1", "M1" }, off.Order);
        Assert.Equal(new[] { "MESH1", "EXT1", "W1", "END" }, Ids(off.Unsupported));
        var row = Row(off.Unsupported, "END");
        Assert.Equal(NotWrittenCode, row["code"]);
        Assert.Equal("edge-preparation", row["kind"]);
        Assert.Equal("M1", row["parentId"]);

        var on = await Run(scene, writerOn: true);
        Assert.True(on.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1", "M1", "END", "W1" }, on.Order);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(on.Unsupported));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task AMemberEndThatCannotBeMadeIsLeftOutAndTheRestIsBaked(bool writerOn)
    {
        // The double angle has no flange, and no cut makes the plane 100 mm into M1.
        var scene = Scene(Weld("F1", "fillet"));
        scene["elements"]![2]!["endPreparations"] = EndBevel("DA1-END");
        var ends = EndBevel();
        ends[0]!["plane"] = JsonNode.Parse("""{ "origin": [100,1000,0], "normal": [-1,0,0] }""");
        scene["elements"]!.AsArray().Add(Member(ends));

        var result = await Run(scene, writerOn);

        Assert.True(result.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1", "M1", "F1" }, result.Order);
        Assert.Equal(new[] { "MESH1", "EXT1", "DA1-END", "END" }, Ids(result.Unsupported));
        Assert.Equal("edge-preparation-not-possible", Row(result.Unsupported, "DA1-END")["code"]);
        Assert.Equal("end-not-cut", Row(result.Unsupported, "END")["code"]);
    }

    [Theory]
    [InlineData("""[{ "id": "END", "end": "middle", "part": "topFlange", "front": { "form": "bevel", "depthMm": 12, "angleDeg": 30 } }]""",
        "END", "invalid-geometry", "end preparation `END`: end must be")]
    [InlineData("""[{ "id": "END", "end": "start", "part": "topFlange", "front": { "form": "bevel", "depthMm": 15, "angleDeg": 30 } }]""",
        "END", "invalid-geometry", "is more than the flange thickness 14")]
    [InlineData("{}", "M1", "invalid-collection", "member endPreparations must be an array")]
    [InlineData("[1]", "M1", "invalid-record", "member end preparation must be an object")]
    public async Task AMalformedMemberEndStopsTheBatch(string ends, string id, string code, string reason)
    {
        var scene = Scene();
        scene["elements"]!.AsArray().Add(Member(JsonNode.Parse(ends)!));

        var result = await Run(scene);

        Assert.False(result.Ok);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(result.Unsupported));
        var row = Row(result.Failed, id);
        Assert.Equal(code, row["code"]);
        Assert.Contains(reason, (string)row["message"]);
    }

    [Fact]
    public async Task NullEndPreparationsMeanNone()
    {
        var scene = Scene();
        scene["elements"]!.AsArray().Add(Member(null));

        var result = await Run(scene);

        Assert.True(result.Ok);
        Assert.Equal(new[] { "PL1", "PL2", "DA1", "M1" }, result.Order);
        Assert.Equal(new[] { "MESH1", "EXT1" }, Ids(result.Unsupported));
    }

    [Fact]
    public async Task ASceneWithoutTheNewFieldsKeepsItsReceipt()
    {
        // What 0.193.0 reports of this scene: every record placed, and nothing said about a bevel or a weld.
        var scene = BoltedScene();
        scene["operations"]!.AsArray().Add(Weld("F1", "fillet", ("mainId", "PL1"), ("secondaryId", "PL3")));

        var result = await Run(scene);

        Assert.True(result.Ok);
        Assert.Empty(result.Unsupported);
        Assert.Equal(new[] { "PL1", "PL3", "SHANK", "HEAD", "BA", "BI", "HE1", "HE2", "F1" }, result.Order);
        Assert.Equal(new[] { "BA", "F1" }, result.Operations);
    }

    [Fact]
    public async Task APlateDirectionTooLongToMeasureIsRefused()
    {
        var scene = Scene();
        scene["elements"]![0]!["frame"]!["uDir"] = JsonNode.Parse("[1e200,0,0]");

        var result = await Run(scene);

        Assert.False(result.Ok);
        Assert.Equal("invalid-geometry", Row(result.Failed, "PL1")["code"]);
    }

    static Script<object> Compile(bool writerOn)
    {
        const string shipped = "bool writeBevels=AwareTekla.TeklaBevelGrooveFeature.WriterEnabled;";
        var code = BakeSceneScript.Code;
        Assert.Contains(shipped, code);
        if (writerOn) code = code.Replace(shipped, "bool writeBevels=true;");

        var members = CSharpSyntaxTree.ParseText(code, new CSharpParseOptions(kind: SourceCodeKind.Script))
            .GetCompilationUnitRoot().Members;
        var stop = members.IndexOf(member => member is GlobalStatementSyntax { Statement: IfStatementSyntax }
            && member.ToString().Contains("another supported record failed preflight"));
        Assert.True(stop >= 0, "the statement that stops the batch is no longer a top-level one");
        // Nothing may stand between that statement and the part that reads the model.
        Assert.StartsWith("string expectedModelPath=", members[stop + 1].ToString());

        // The work lists are read before the statement that stops the batch, so a call moved below it is not run.
        var preflight = code.Substring(0, members[stop].SpanStart)
            + members[stop]
            + "\nreturn new{ok=true,failed,unsupported,order=supportedOrder.Select(item=>item.Item1).ToList()"
            + ",operations=operationById.Keys.ToList(),grooves=grooveWelds.Keys.ToList()};";
        var loader = new InteractiveAssemblyLoader();
        loader.RegisterDependency(typeof(ExecGlobals).Assembly);
        loader.RegisterDependency(typeof(global::Tekla.Structures.Model.Model).Assembly);
        var script = CSharpScript.Create<object>(
            preflight,
            Program.CreateScriptOptions(Array.Empty<MetadataReference>())
                .AddReferences(typeof(global::Tekla.Structures.Model.Model).Assembly),
            typeof(ExecGlobals),
            loader);
        var errors = script.Compile().Where(diagnostic => diagnostic.Severity == DiagnosticSeverity.Error).ToList();
        Assert.True(errors.Count == 0, "the preflight does not compile:\n" + string.Join("\n", errors));
        return script;
    }

    static async Task<Preflight> Run(JsonObject scene, bool writerOn = false)
    {
        var globals = new ExecGlobals
        {
            model = new global::Tekla.Structures.Model.Model(),
            args = new Dictionary<string, object?> { ["scene"] = Program.JsonObjectToDictionary(scene) },
        };
        var state = await (writerOn ? WithWriterOn : AsShipped).Value.RunAsync(globals);
        return new Preflight(state.ReturnValue);
    }

    /// <summary>What the script returned: its receipt when it stopped, its work lists when it went on.</summary>
    sealed class Preflight
    {
        readonly object _returned;

        public Preflight(object returned) => _returned = returned;

        public bool Ok => (bool)Value("ok")!;
        public List<Dictionary<string, object>> Failed => (List<Dictionary<string, object>>)Value("failed")!;
        public List<Dictionary<string, object>> Unsupported => (List<Dictionary<string, object>>)Value("unsupported")!;
        public List<string> Order => (List<string>)Value("order")!;
        public List<string> Operations => (List<string>)Value("operations")!;
        public List<string> Grooves => (List<string>)Value("grooves")!;

        object? Value(string name) => _returned.GetType().GetProperty(name)!.GetValue(_returned);
    }

    static Dictionary<string, object> Row(IEnumerable<Dictionary<string, object>> rows, string id) =>
        Assert.Single(rows.Where(row => (string)row["id"] == id));

    static IEnumerable<string> Ids(IEnumerable<Dictionary<string, object>> rows) => rows.Select(row => (string)row["id"]);

    /// <summary>Two plates 3 mm apart, a double angle, and two elements this bake does not place.</summary>
    static JsonObject Scene(params JsonObject[] operations)
    {
        var scene = JsonNode.Parse("""
            {
              "meta": { "name": "Preflight", "units": "mm", "up": "z", "sourceId": "SRC", "sceneHash": "HASH" },
              "elements": [
                { "id": "PL1", "kind": "plate",
                  "frame": { "origin": [0,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
                  "outline": [[0,0],[300,0],[300,200],[0,200]], "thicknessMm": 20 },
                { "id": "PL2", "kind": "plate",
                  "frame": { "origin": [303,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
                  "outline": [[0,0],[200,0],[200,200],[0,200]], "thicknessMm": 20 },
                { "id": "DA1", "kind": "member", "from": [0,500,0], "to": [0,500,3000], "profile": "2L100*100*10",
                  "xsection": { "shape": "double-angle", "d": 100, "b": 100, "t": 10, "gap": 10, "orientation": "llbb" } },
                { "id": "MESH1", "kind": "mesh" },
                { "id": "EXT1", "kind": "extrusion" }
              ],
              "operations": []
            }
            """)!.AsObject();
        foreach (var operation in operations) scene["operations"]!.AsArray().Add(operation);
        return scene;
    }

    /// <summary>One bolt through two plates that lie on each other.</summary>
    static JsonObject BoltedScene() => JsonNode.Parse("""
        {
          "meta": { "name": "Bolted", "units": "mm", "up": "z", "sourceId": "SRC", "sceneHash": "HASH" },
          "elements": [
            { "id": "PL1", "kind": "plate",
              "frame": { "origin": [0,0,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[300,0],[300,200],[0,200]], "thicknessMm": 20 },
            { "id": "PL3", "kind": "plate",
              "frame": { "origin": [0,0,-20], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "outline": [[0,0],[300,0],[300,200],[0,200]], "thicknessMm": 20 },
            { "id": "SHANK", "kind": "bolt-shank", "axis": { "from": [150,100,-40], "to": [150,100,20] }, "diameterMm": 8 },
            { "id": "HEAD", "kind": "bolt-head", "center": [150,100,14], "axis": [0,0,1], "acrossFlatsMm": 13, "thicknessMm": 5 }
          ],
          "operations": [
            { "id": "BA", "kind": "bolt-array", "partToBoltTo": "PL3", "partToBeBolted": "PL1",
              "frame": { "origin": [150,100,0], "uDir": [1,0,0], "vDir": [0,1,0], "normal": [0,0,1] },
              "uOffsetsMm": [0], "vOffsetsMm": [0], "diameterMm": 8, "standard": "A325N", "toleranceMm": 2,
              "boltType": "shop", "components": { "bolt": true, "nut": false, "washer": false },
              "instances": [
                { "id": "BI", "point": [150,100,0], "shankId": "SHANK", "headId": "HEAD", "nutIds": [], "washerIds": [],
                  "holeEffects": [
                    { "id": "HE1", "targetId": "PL1", "center": [150,100,0], "axis": [0,0,1], "diameterMm": 10 },
                    { "id": "HE2", "targetId": "PL3", "center": [150,100,0], "axis": [0,0,1], "diameterMm": 10 }
                  ] }
              ] }
          ]
        }
        """)!.AsObject();

    static JsonNode Bevel() => JsonNode.Parse(
        """[{ "id": "BEVEL", "edge": 1, "front": { "form": "bevel", "depthMm": 12, "angleDeg": 45 } }]""")!;

    static JsonNode EndBevel(string id = "END")
    {
        var ends = JsonNode.Parse("""
            [{ "id": "END", "end": "start", "part": "topFlange", "rootFaceMm": 2,
               "front": { "form": "bevel", "depthMm": 12, "angleDeg": 30 } }]
            """)!;
        ends[0]!["id"] = id;
        return ends;
    }

    /// <summary>An I-section along +x, 1 m beside the plates.</summary>
    static JsonNode Member(JsonNode? endPreparations)
    {
        var member = JsonNode.Parse("""
            { "id": "M1", "kind": "member", "from": [0,1000,0], "to": [3000,1000,0], "profile": "IPE400",
              "section": { "w": 180, "d": 400 },
              "xsection": { "shape": "i", "d": 400, "bf": 180, "tw": 9, "tf": 14 } }
            """)!;
        member["endPreparations"] = endPreparations;
        return member;
    }

    /// <summary>A sound weld between PL2 and PL1, less whatever is changed.</summary>
    static JsonObject Weld(string id, string weldType, params (string Field, string Part)[] parts)
    {
        var weld = JsonNode.Parse(weldType == "fillet"
            ? """
              { "kind": "weld", "mainId": "PL2", "secondaryId": "PL1", "weldType": "fillet", "sizeMm": 6,
                "path": [[303,0,10],[303,200,10]], "around": false, "shop": true }
              """
            : """
              { "kind": "weld", "mainId": "PL2", "secondaryId": "PL1", "weldType": "groove",
                "path": [[301.5,0,10],[301.5,200,10]], "around": false, "shop": true,
                "groove": { "acrossDir": [-1,0,0], "intoDir": [0,0,-1], "jointThicknessMm": 20,
                  "penetration": "partial", "rootOpeningMm": 3,
                  "arrow": { "shape": "bevel", "preparedPart": "secondary", "depthMm": 12, "angleDeg": 45 } } }
              """)!.AsObject();
        weld["id"] = id;
        foreach (var (field, part) in parts) weld[field] = part;
        return weld;
    }
}
