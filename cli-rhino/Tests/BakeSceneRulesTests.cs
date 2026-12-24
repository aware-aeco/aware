using System.Text.Json.Nodes;
using AwareRhino;
using Xunit;

namespace AwareRhino.Tests;

public class BakeSceneRulesTests
{
    const string Minimal = """
        {
          "meta":{"units":"mm","sourceId":"drop-a","sceneHash":"scene-a"},
          "elements":[
            {"id":"M1","kind":"member","from":[0,0,0],"to":[1000,0,0],"section":{"w":200,"d":300}}
          ],
          "operations":[],
          "referenceSystems":[]
        }
        """;

    /// <summary>A scene `extrusion` (wall, slab, footing; #3296 S3) is reported unsupported by name, never dropped.</summary>
    [Fact]
    public void AnExtrusionIsReportedUnsupportedByName()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[{"id":"M1","kind":"member","from":[0,0,0],"to":[1000,0,0],"section":{"w":200,"d":300}},
                         {"id":"S-1","kind":"extrusion","class":"slab"}],
             "operations":[],"referenceSystems":[]}
            """));
        Assert.True(pf.Ok);
        Assert.Single(pf.Supported);
        var row = pf.Unsupported.OfType<JsonObject>().Single(r => (string)r["id"] == "S-1");
        Assert.Equal("unsupported-kind", (string)row["code"]);
        Assert.Contains("extrusion (a wall, slab, footing or extruded shape) is not supported by the Rhino bake", (string)row["message"]);
    }
    [Fact]
    public void ValidMemberPassesAndUsesOneSupportedRow()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse(Minimal));
        Assert.True(pf.Ok);
        Assert.Equal("drop-a", pf.SourceId);
        Assert.Equal("scene-a", pf.SceneHash);
        Assert.Single(pf.Supported);
        Assert.Empty(pf.Unsupported);
    }

    [Theory]
    [InlineData("""{"meta":{"units":"ft","sourceId":"s","sceneHash":"h"},"elements":[]}""")]
    [InlineData("""{"meta":{"units":"mm","sourceId":"","sceneHash":"h"},"elements":[]}""")]
    [InlineData("""{"meta":{"units":"mm","sourceId":"s","sceneHash":""},"elements":[]}""")]
    [InlineData("""{"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},"elements":{}}""")]
    public void InvalidEnvelopeFailsBeforeDispatch(string json)
    {
        Assert.False(BakeSceneRules.Validate(JsonNode.Parse(json)).Ok);
    }

    [Theory]
    [InlineData("[0,0,0]", "[0,0,0]", 10, 10)]
    [InlineData("[0,0,0]", "[1,0,0]", 0, 10)]
    [InlineData("[0,0,0]", "[1,0,0]", 10, -1)]
    public void InvalidMemberGeometryFailsWholeBatch(string from, string to, double w, double d)
    {
        var json = """
            {"meta":{"sourceId":"s","sceneHash":"h"},"elements":[
              {"id":"bad","kind":"member","from":FROM_VALUE,"to":TO_VALUE,"section":{"w":W_VALUE,"d":D_VALUE}},
              {"id":"good","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1}}
            ]}
            """.Replace("FROM_VALUE", from).Replace("TO_VALUE", to)
               .Replace("W_VALUE", w.ToString(System.Globalization.CultureInfo.InvariantCulture))
               .Replace("D_VALUE", d.ToString(System.Globalization.CultureInfo.InvariantCulture));
        var scene = JsonNode.Parse(json);
        var pf = BakeSceneRules.Validate(scene);
        Assert.False(pf.Ok);
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "good"
                 && r["code"]!.GetValue<string>() == "batch-aborted");
    }

    [Fact]
    public void ReceiptAccountsForEveryUnsupportedNestedRecord()
    {
        var scene = JsonNode.Parse("""
            {
              "meta":{"sourceId":"s","sceneHash":"h"},
              "elements":[
                {"id":"M","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1}},
                {"id":"P","kind":"plate","holes":[{"id":"PH"}]}
              ],
              "operations":[
                {"id":"B","kind":"bolt-array","instances":[
                  {"id":"BI","holeEffects":[{"id":"BH"}]}
                ]}
              ],
              "referenceSystems":[
                {"id":"G","kind":"structural-grid","axes":[{"id":"GX"}],"levels":[{"id":"GL"}]}
              ]
            }
            """);
        var pf = BakeSceneRules.Validate(scene);
        Assert.True(pf.Ok);
        Assert.Single(pf.Supported);
        var rows = pf.Unsupported.OfType<JsonObject>().ToList();
        Assert.Equal(8, rows.Count);
        Assert.Contains(rows, r => r["id"]!.GetValue<string>() == "PH"
                                   && r["kind"]!.GetValue<string>() == "opening");
        Assert.Contains(rows, r => r["id"]!.GetValue<string>() == "BH"
                                   && r["kind"]!.GetValue<string>() == "opening");
        Assert.Contains(rows, r => r["id"]!.GetValue<string>() == "GX"
                                   && r["kind"]!.GetValue<string>() == "grid-axis");
    }

    [Fact]
    public void IdsAreUniqueAcrossTheEntireScene()
    {
        var scene = JsonNode.Parse("""
            {"meta":{"sourceId":"s","sceneHash":"h"},
             "elements":[{"id":"same","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1}}],
             "operations":[{"id":"same","kind":"weld"}]}
            """);
        var pf = BakeSceneRules.Validate(scene);
        Assert.False(pf.Ok);
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["code"]!.GetValue<string>() == "duplicate-id");
    }

    /// <summary>
    /// A rejected PARENT id does not take its nested collection down with it (#327). The children are
    /// records in their own right, so they still get their rows AND still enter the scene-wide id set
    /// — otherwise a duplicate hiding among them only surfaces after the parent is fixed. This is the
    /// rule #326 already applied one level lower, to a rejected bolt instance and its holeEffects.
    /// </summary>
    [Fact]
    public void NestedRecordsAreClassifiedEvenWhenTheParentIdIsRejected()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"dup","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1}},
               {"id":"dup","kind":"plate","holes":[{"id":"h-a"},{"id":"h-b"}]}],
             "referenceSystems":[
               {"id":" bad ","kind":"structural-grid","axes":[{"id":"ax-a"}],"levels":[{"id":"h-b"}]}]}
            """));

        Assert.False(pf.Ok);
        // The plate's own id collides with the member's, so the plate itself fails...
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "dup" && r["code"]!.GetValue<string>() == "duplicate-id");
        // ...and it contributes no row of its own.
        Assert.DoesNotContain(pf.Unsupported.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "dup");
        // ...but its holes are still classified, as are the axes under a malformed
        // reference-system id.
        Assert.Contains(pf.Unsupported.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "h-a" && r["kind"]!.GetValue<string>() == "opening");
        Assert.Contains(pf.Unsupported.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "ax-a" && r["kind"]!.GetValue<string>() == "grid-axis");
        // ...and the descendants still claim ids, so a duplicate BETWEEN two rejected
        // parents' subtrees is caught — which the old `continue` lost entirely.
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "h-b" && r["code"]!.GetValue<string>() == "duplicate-id");
    }

    /// <summary>A plate's bevelled edges are records of their own, reported by name like its holes.</summary>
    [Fact]
    public void EveryEdgePreparationIsReportedByName()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"M","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1},
                "edgePreparations":[{"id":"not-a-record"}]},
               {"id":"P","kind":"plate","holes":[{"id":"PH"}],
                "edgePreparations":[{"id":"PE0","edge":0},{"id":"PE1","edge":1}]}]}
            """));

        Assert.True(pf.Ok);
        var rows = pf.Unsupported.OfType<JsonObject>().ToList();
        Assert.Equal(new[] { "P", "PE0", "PE1", "PH" },
            rows.Select(r => r["id"]!.GetValue<string>()).OrderBy(x => x, StringComparer.Ordinal).ToArray());
        foreach (var id in new[] { "PE0", "PE1" })
            Assert.Contains(rows, r => r["id"]!.GetValue<string>() == id
                                       && r["kind"]!.GetValue<string>() == "edge-preparation"
                                       && r["code"]!.GetValue<string>() == "unsupported-parent");
    }

    [Fact]
    public void EdgePreparationsFollowTheHoleRules()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"dup","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1}},
               {"id":"dup","kind":"plate","holes":[{"id":"shared"}],
                "edgePreparations":[{"id":"e-a"},{"id":"shared"},"nope"]},
               {"id":"P2","kind":"plate","edgePreparations":{"id":"nope"}}]}
            """));

        Assert.False(pf.Ok);
        // The plate's own id is refused, and its bevels are still classified and still claim their ids.
        Assert.Contains(pf.Unsupported.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "e-a" && r["kind"]!.GetValue<string>() == "edge-preparation");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "shared" && r["code"]!.GetValue<string>() == "duplicate-id");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["kind"]!.GetValue<string>() == "edge-preparation" && r["code"]!.GetValue<string>() == "invalid-record");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "P2" && r["code"]!.GetValue<string>() == "invalid-collection");
    }

    /// <summary>A bevelled member is drawn with square ends, and each bevel says so by name.</summary>
    [Fact]
    public void ABevelledMemberIsDrawnSquareAndEveryBevelIsNamed()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"B1","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1},
                "endPreparations":[{"id":"B1-top","end":"start","part":"topFlange"},
                                   {"id":"B1-web","end":"end","part":"web"}]},
               {"id":"L1","kind":"line","endPreparations":[{"id":"L1-top"}]},
               {"id":"P","kind":"plate","endPreparations":[{"id":"not-a-record"}]}]}
            """));

        Assert.True(pf.Ok);
        Assert.Equal("B1", Assert.Single(pf.Supported.OfType<JsonObject>())["id"]!.GetValue<string>());
        var rows = pf.Unsupported.OfType<JsonObject>().ToList();
        Assert.Equal(new[] { "B1-top", "B1-web", "L1", "L1-top", "P" },
            rows.Select(r => r["id"]!.GetValue<string>()).OrderBy(x => x, StringComparer.Ordinal).ToArray());
        foreach (var id in new[] { "B1-top", "B1-web" })
        {
            var row = rows.Single(r => r["id"]!.GetValue<string>() == id);
            Assert.Equal("edge-preparation", row["kind"]!.GetValue<string>());
            Assert.Equal("unsupported-end-preparation", row["code"]!.GetValue<string>());
            Assert.Equal("B1", row["parentId"]!.GetValue<string>());
            Assert.Contains($"`{id}` on member `B1`", row["message"]!.GetValue<string>());
        }
        // This sink draws no `line`, so there it is the parent that is missing.
        Assert.Contains(rows, r => r["id"]!.GetValue<string>() == "L1-top"
                                   && r["code"]!.GetValue<string>() == "unsupported-parent");
    }

    [Fact]
    public void EndPreparationsFollowTheHoleRules()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"dup","kind":"plate","edgePreparations":[{"id":"shared"}]},
               {"id":"dup","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1},
                "endPreparations":[{"id":"e-a"},{"id":"shared"},"nope"]},
               {"id":"B2","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1},
                "endPreparations":{"id":"nope"}}]}
            """));

        Assert.False(pf.Ok);
        // The member's own id is refused, and its bevels are still classified and still claim their ids.
        Assert.Contains(pf.Unsupported.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "e-a" && r["kind"]!.GetValue<string>() == "edge-preparation");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "shared" && r["code"]!.GetValue<string>() == "duplicate-id");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["kind"]!.GetValue<string>() == "edge-preparation" && r["code"]!.GetValue<string>() == "invalid-record");
        Assert.Contains(pf.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "B2" && r["code"]!.GetValue<string>() == "invalid-collection");
    }

    [Fact]
    public void NullPreparationsMeanNone()
    {
        var pf = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[
               {"id":"B1","kind":"member","from":[0,0,0],"to":[1,0,0],"section":{"w":1,"d":1},
                "endPreparations":null},
               {"id":"P","kind":"plate","edgePreparations":null}]}
            """));

        Assert.True(pf.Ok);
        Assert.Empty(pf.Failed);

        // Any other collection must still be an array.
        var holes = BakeSceneRules.Validate(JsonNode.Parse("""
            {"meta":{"units":"mm","sourceId":"s","sceneHash":"h"},
             "elements":[{"id":"P","kind":"plate","holes":null}]}
            """));
        Assert.Contains(holes.Failed.OfType<JsonObject>(),
            r => r["id"]!.GetValue<string>() == "P" && r["code"]!.GetValue<string>() == "invalid-collection");
    }

    [Fact]
    public void OwnershipMarkerRetiresV1AndV2WhileNewHashIsRevisionBound()
    {
        var scene = JsonNode.Parse(Minimal)!;
        var hash = BakeSceneRules.ComputeMaterializationHash(scene, "8.31");
        Assert.Equal(64, hash.Length);
        Assert.Equal("AWARE_BAKE_V2:" + hash, BakeSceneRules.BuildMarker(hash));
        Assert.True(BakeSceneRules.IsOwnershipMarker("AWARE_BAKE_V1:" + hash));
        Assert.True(BakeSceneRules.IsOwnershipMarker("AWARE_BAKE_V2:" + hash));
        Assert.False(BakeSceneRules.IsOwnershipMarker("AWARE_BAKE_V1:" + new string('A', 64)));
        Assert.False(BakeSceneRules.IsOwnershipMarker("AWARE_BAKE_V3:" + hash));
        Assert.NotEqual(hash, BakeSceneRules.ComputeMaterializationHash(scene, "8.32"));

        var legacyPayload = scene.ToJsonString() + "\0rhino\0" + "8.31";
        var legacyHash = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(
            System.Text.Encoding.UTF8.GetBytes(legacyPayload))).ToLowerInvariant();
        Assert.NotEqual(legacyHash, hash);
    }

    static IReadOnlyList<BakeSceneRules.RhinoInstance> Instances =>
    [
        new("pipe-a", 101, "8.31", "A.3dm"),
        new("pipe-b", 202, "8.31", "B.3dm"),
        new("pipe-c", 303, "8.32", "C.3dm"),
    ];

    [Fact]
    public void ExactRhinoIdWinsAndHostPidMustAgree()
    {
        var exact = BakeSceneRules.ResolveTarget(Instances, "pipe-b", null, null);
        Assert.True(exact.Ok);
        Assert.Equal(202, exact.Instance!.Pid);

        var agrees = BakeSceneRules.ResolveTarget(Instances, "pipe-b", 202, "8.31");
        Assert.True(agrees.Ok);

        var mismatch = BakeSceneRules.ResolveTarget(Instances, "pipe-b", 101, null);
        Assert.False(mismatch.Ok);
    }

    [Fact]
    public void WriteTargetNeverGuesses()
    {
        Assert.False(BakeSceneRules.ResolveTarget(Instances, null, null, null).Ok);
        Assert.False(BakeSceneRules.ResolveTarget(Instances, null, null, "8.31").Ok);
        Assert.Equal(303, BakeSceneRules.ResolveTarget(Instances, null, 303, null).Instance!.Pid);
        Assert.True(BakeSceneRules.ResolveTarget([Instances[0]], null, null, null).Ok);
        Assert.False(BakeSceneRules.ResolveTarget([], null, null, null).Ok);
    }
}
