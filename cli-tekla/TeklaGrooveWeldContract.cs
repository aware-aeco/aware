using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;
using System.Text;

namespace AwareTekla;

/// <summary>
/// What the property mapping ASSUMES about Tekla. Reading a property back does not prove its
/// meaning, so a live session must measure the weld solid before
/// <see cref="TeklaBevelGrooveFeature.WriterEnabled"/> goes on. Correct a wrong assumption here only.
/// </summary>
public static class TeklaGrooveWeldAssumptions
{
    /// <summary>The arrow side goes to the `...Above` properties and the other side to `...Below`.</summary>
    public static readonly bool ArrowSideIsAbove = true;

    /// <summary>`Angle` on a V or U is the included angle; on a single bevel or J it is the one bevel angle.</summary>
    public static double NativeAngleDeg(string shape, double angleDeg) =>
        shape is "v" or "u" ? 2 * angleDeg : angleDeg;

    /// <summary>`Size` is the groove depth, and on a fillet the leg. `AdditionalSize` is the reinforcing leg.</summary>
    public static double NativeSizeMm(GrooveSide side) => side.IsGroove ? side.DepthMm : side.LegMm;

    /// <summary>`Placement` names the part that carries the bevel: AUTO 0, MAIN 1, SECONDARY 2.</summary>
    public static int NativePlacement(string? preparedPart) =>
        preparedPart == "main" ? 1 : preparedPart == "secondary" ? 2 : 0;
}

/// <summary>One side of a groove weld: a groove shape, or a fillet opposite a groove.</summary>
public sealed class GrooveSide
{
    GrooveSide(string shape) => Shape = shape;

    public string Shape { get; }
    public bool IsGroove => Shape != "fillet";
    public string? PreparedPart { get; private set; }
    public double DepthMm { get; private set; }
    public double LegMm { get; private set; }
    public double ReinforcingFilletMm { get; private set; }
    public string? Contour { get; private set; }
    public string? Finish { get; private set; }

    /// <summary>The sloped face on each prepared part; null on a square groove and on a fillet.</summary>
    public PreparationFace? Face { get; private set; }

    internal bool Prepares(string part) => Face != null && (PreparedPart == null || PreparedPart == part);

    internal static string? Read(object? raw, out GrooveSide? side)
    {
        side = null;
        if (raw is not IDictionary<string, object> record) return "must be an object";
        record.TryGetValue("shape", out var rawShape);
        var shape = rawShape as string;
        if (shape is not ("square" or "bevel" or "v" or "j" or "u" or "fillet"))
            return "shape must be `square`, `bevel`, `v`, `j`, `u` or `fillet`";
        var unknown = PreparationJson.UnknownField(record, "shape", "preparedPart", "depthMm", "angleDeg",
            "radiusMm", "legMm", "reinforcingFilletMm", "contour", "finish");
        if (unknown != null) return $"unknown field `{unknown}`";

        var sloped = shape is "bevel" or "v" or "j" or "u";
        var curved = shape is "j" or "u";
        var onePart = shape is "bevel" or "j";
        foreach (var (field, allowed) in new[]
        {
            ("preparedPart", onePart),
            ("depthMm", shape != "fillet"),
            ("angleDeg", sloped),
            ("radiusMm", curved),
            ("legMm", shape == "fillet"),
            ("reinforcingFilletMm", shape != "fillet"),
        })
            if (!allowed && PreparationJson.Optional(record, field) != null)
                return $"{field} is not allowed on a `{shape}` side";

        var result = new GrooveSide(shape);
        if (onePart)
        {
            record.TryGetValue("preparedPart", out var part);
            result.PreparedPart = part as string;
            if (result.PreparedPart is not ("main" or "secondary"))
                return "preparedPart must be `main` or `secondary`";
        }
        if (shape == "fillet")
        {
            if (!PreparationJson.TryNumber(record, "legMm", out var leg) || !(leg > 0))
                return "legMm must be a number above 0";
            result.LegMm = leg;
        }
        else
        {
            if (!PreparationJson.TryNumber(record, "depthMm", out var depth) || !(depth > 0))
                return "depthMm must be a number above 0";
            result.DepthMm = depth;
            if (sloped)
            {
                PreparationJson.TryNumber(record, "angleDeg", out var angle);
                PreparationJson.TryNumber(record, "radiusMm", out var radius);
                var form = curved ? PreparationForm.J : PreparationForm.Bevel;
                var problem = PreparationFace.Problem(form, depth, angle, radius);
                if (problem != null) return problem;
                result.Face = new PreparationFace(form, depth, angle, radius);
            }
            if (PreparationJson.Optional(record, "reinforcingFilletMm") != null)
            {
                if (!PreparationJson.TryNumber(record, "reinforcingFilletMm", out var fillet) || !(fillet > 0))
                    return "reinforcingFilletMm must be a number above 0";
                result.ReinforcingFilletMm = fillet;
            }
        }
        if (PreparationJson.Optional(record, "contour") is { } contour)
        {
            result.Contour = contour as string;
            if (result.Contour is not ("flush" or "convex" or "concave"))
                return "contour must be `flush`, `convex` or `concave`";
        }
        if (PreparationJson.Optional(record, "finish") is { } finish)
        {
            result.Finish = finish as string;
            if (result.Finish is not ("grind" or "machine" or "chip" or "finished" or "smooth"))
                return "finish must be `grind`, `machine`, `chip`, `finished` or `smooth`";
        }
        side = result;
        return null;
    }
}

/// <summary>One straight piece of the weld path, with unit directions.</summary>
public sealed class GrooveSegment
{
    internal GrooveSegment(double[] start, double[] end, double[] direction, double lengthMm, double[] across, double[] into)
    {
        Start = start;
        End = end;
        Direction = direction;
        LengthMm = lengthMm;
        Across = across;
        Into = into;
    }

    public double[] Start { get; }
    public double[] End { get; }
    public double[] Direction { get; }
    public double LengthMm { get; }

    /// <summary>From the main part to the secondary part.</summary>
    public double[] Across { get; }

    /// <summary>From the arrow side into the joint.</summary>
    public double[] Into { get; }
}

/// <summary>One validated `weldType: "groove"` operation.</summary>
public sealed class GrooveWeld
{
    /// <summary>
    /// How far a cosine may be from square. Directions written with four decimals pass, and are then made
    /// exactly square.
    /// </summary>
    const double DirectionTolerance = 1e-3;
    const int TailMaxBytes = 255;

    GrooveWeld(string id) => Id = id;

    public string Id { get; }
    public string MainId { get; private set; } = "";
    public string SecondaryId { get; private set; } = "";
    public bool Around { get; private set; }
    public bool Shop { get; private set; }

    /// <summary>The path to weld; an all-round path ends where it starts.</summary>
    public IReadOnlyList<double[]> Path { get; private set; } = Array.Empty<double[]>();

    public IReadOnlyList<GrooveSegment> Segments { get; private set; } = Array.Empty<GrooveSegment>();
    public bool IsClosed { get; private set; }
    public double JointThicknessMm { get; private set; }
    public bool IsComplete { get; private set; }
    public double RootOpeningMm { get; private set; }
    public GrooveSide? Arrow { get; private set; }
    public GrooveSide? Other { get; private set; }
    public IReadOnlyList<string> PreparationIds { get; private set; } = Array.Empty<string>();
    public string? BackingElementId { get; private set; }
    public bool BackingRemoved { get; private set; }
    public string Tail { get; private set; } = "";
    public object? Intermittent { get; private set; }

    /// <summary>What stays between the two grooves.</summary>
    public double RootFaceMm =>
        Math.Max(0, JointThicknessMm - (Arrow?.DepthMm ?? 0) - (Other?.DepthMm ?? 0));

    /// <summary>
    /// The weld's section as closed outlines of [across, depth] points: each groove, the root zone of a
    /// complete penetration weld, and each fillet. They meet without overlap.
    /// </summary>
    internal List<List<double[]>> SectionBodies()
    {
        var half = RootOpeningMm / 2;
        var bodies = new List<List<double[]>>();
        foreach (var isArrow in new[] { true, false })
        {
            var side = isArrow ? Arrow : Other;
            if (side == null) continue;
            var surface = isArrow ? 0 : JointThicknessMm;
            var outward = isArrow ? -1 : 1;
            var setback = side.Prepares("main") ? side.Face!.MaxSetbackMm : 0;
            if (side.IsGroove)
            {
                var body = Slope(side, "main");
                var secondary = Slope(side, "secondary");
                secondary.Reverse();
                body.AddRange(secondary);
                bodies.Add(body);

                List<double[]> Slope(GrooveSide groove, string part)
                {
                    var away = part == "main" ? -1 : 1;
                    var profile = groove.Prepares(part)
                        ? groove.Face!.Profile(PreparationFace.ArcDeviationMm)
                        : new[] { new[] { 0.0, 0 }, new[] { groove.DepthMm, 0 } };
                    return profile.Select(point => new[]
                    {
                        away * (half + point[1]), surface - outward * (groove.DepthMm - point[0]),
                    }).ToList();
                }
            }
            var leg = side.IsGroove ? side.ReinforcingFilletMm : side.LegMm;
            if (!(leg > 0)) continue;
            // A fillet lies on the secondary part and stands against the main part.
            var x = -half - setback;
            bodies.Add(new List<double[]>
            {
                new[] { x, surface }, new[] { x + leg, surface }, new[] { x, surface + outward * leg },
            });
        }
        if (IsComplete && RootFaceMm > 0)
        {
            double top = Arrow?.DepthMm ?? 0, bottom = top + RootFaceMm;
            bodies.Add(new List<double[]>
            {
                new[] { -half, top }, new[] { half, top }, new[] { half, bottom }, new[] { -half, bottom },
            });
        }
        return bodies;
    }

    /// <param name="operation">The weld operation as authored.</param>
    /// <param name="elementIds">Ids of every element in the scene.</param>
    /// <param name="preparationIds">Ids of every edge preparation in the scene.</param>
    /// <param name="weld">The weld, or null when the record is refused.</param>
    /// <param name="error">Why the record is refused, naming the weld; empty when it is sound.</param>
    public static bool TryRead(
        IDictionary<string, object> operation,
        ICollection<string> elementIds,
        ICollection<string> preparationIds,
        out GrooveWeld? weld,
        out string error)
    {
        var id = Text(operation, "id");
        var candidate = new GrooveWeld(id);
        var problem = candidate.Read(operation, elementIds, preparationIds);
        weld = problem == null ? candidate : null;
        error = problem == null ? "" : $"groove weld `{id}`: {problem}";
        return problem == null;
    }

    string? Read(IDictionary<string, object> operation, ICollection<string> elementIds, ICollection<string> preparationIds)
    {
        if (Text(operation, "weldType") != "groove") return "a `groove` object is allowed only with weldType `groove`";
        if (PreparationJson.Optional(operation, "sizeMm") != null) return "sizeMm is not used on a groove weld";
        MainId = Text(operation, "mainId");
        SecondaryId = Text(operation, "secondaryId");
        if (MainId.Length == 0) return "mainId is required";
        if (SecondaryId.Length == 0) return "secondaryId is required";
        if (MainId == SecondaryId) return "mainId and secondaryId must be different parts";
        if (!operation.TryGetValue("around", out var around) || around is not bool
            || !operation.TryGetValue("shop", out var shop) || shop is not bool)
            return "around and shop fields must be boolean";
        Around = (bool)around;
        Shop = (bool)shop;
        if (!operation.TryGetValue("groove", out var rawGroove) || rawGroove is not IDictionary<string, object> groove)
            return "groove must be an object";
        var unknown = PreparationJson.UnknownField(groove, "acrossDir", "intoDir", "jointThicknessMm", "penetration",
            "rootOpeningMm", "arrow", "other", "preparationIds", "backing", "tail", "intermittent");
        if (unknown != null) return $"unknown field `groove.{unknown}`";

        return ReadPath(operation, groove) ?? ReadSection(groove) ?? ReadLinks(groove, elementIds, preparationIds)
            ?? ReadIntermittent(operation, groove);
    }

    string? ReadPath(IDictionary<string, object> operation, IDictionary<string, object> groove)
    {
        operation.TryGetValue("path", out var rawPath);
        var path = rawPath is IList list ? list.Cast<object?>().Select(PreparationJson.Vector).ToList() : null;
        if (path == null || path.Count < 2 || path.Any(point => point == null))
            return "path must hold at least two finite [x, y, z] points";
        var points = path.Select(point => point!).ToList();
        IsClosed = Length(Minus(points[points.Count - 1], points[0])) <= 1e-6;
        if (Around && !IsClosed)
        {
            points.Add(points[0]);
            IsClosed = true;
        }
        if (IsClosed && points.Count < 4) return "an all-round path needs at least three different points";

        var count = points.Count - 1;
        if (!ReadDirections(groove, "acrossDir", count, out var across))
            return $"groove.acrossDir must be one nonzero vector, or one for each of the {count} path segments";
        if (!ReadDirections(groove, "intoDir", count, out var into))
            return $"groove.intoDir must be one nonzero vector, or one for each of the {count} path segments";
        var segments = new List<GrooveSegment>();
        for (var i = 0; i < count; i++)
        {
            var step = Minus(points[i + 1], points[i]);
            var length = Length(step);
            if (!(length > 1e-6)) return $"path segment {i} has no length";
            if (double.IsInfinity(length)) return $"path segment {i} is too long to measure";
            var direction = Scale(step, 1 / length);
            if (Math.Abs(Dot(across[i], direction)) > DirectionTolerance
                || Math.Abs(Dot(into[i], direction)) > DirectionTolerance
                || Math.Abs(Dot(across[i], into[i])) > DirectionTolerance)
                return $"acrossDir, intoDir and path segment {i} must be perpendicular to each other";
            var squareInto = Unit(Without(into[i], direction));
            var squareAcross = Unit(Without(Without(across[i], direction), squareInto));
            segments.Add(new GrooveSegment(points[i], points[i + 1], direction, length, squareAcross, squareInto));
        }
        Path = points;
        Segments = segments;
        return TurnProblem(segments, IsClosed);
    }

    // Neighbouring segments must share one cross-section on their mitre plane; directions that do not
    // follow the path's turn describe a groove that tears open at the corner.
    static string? TurnProblem(List<GrooveSegment> segments, bool closed)
    {
        for (var i = 0; i < (closed ? segments.Count : segments.Count - 1); i++)
        {
            var next = (i + 1) % segments.Count;
            GrooveSegment before = segments[i], after = segments[next];
            var mitre = Minus(before.Direction, Scale(after.Direction, -1));
            if (Dot(mitre, before.Direction) <= DirectionTolerance)
                return $"groove.acrossDir cannot follow the path, which doubles back at the end of segment {i}";
            double[] OnMitre(double[] value, GrooveSegment segment) =>
                Minus(value, Scale(segment.Direction, Dot(value, mitre) / Dot(segment.Direction, mitre)));
            bool Follows(double[] first, double[] second) =>
                Length(Minus(OnMitre(first, before), OnMitre(second, after))) <= 4 * DirectionTolerance;
            if (!Follows(before.Across, after.Across) || !Follows(before.Into, after.Into)
                || Hand(before) * Hand(after) <= 0)
                return $"groove.acrossDir and groove.intoDir must turn with the path between segments {i} and {next}";
        }
        return null;
    }

    static double Hand(GrooveSegment segment)
    {
        double[] a = segment.Across, b = segment.Into;
        var cross = new[] { a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0] };
        return Dot(cross, segment.Direction);
    }

    string? ReadSection(IDictionary<string, object> groove)
    {
        if (!PreparationJson.TryNumber(groove, "jointThicknessMm", out var thickness) || !(thickness > 0))
            return "groove.jointThicknessMm must be a number above 0";
        JointThicknessMm = thickness;
        var penetration = Text(groove, "penetration");
        if (penetration != "complete" && penetration != "partial")
            return "groove.penetration must be `complete` or `partial`";
        IsComplete = penetration == "complete";
        if (!PreparationJson.TryNumber(groove, "rootOpeningMm", out var opening) || opening < 0)
            return "groove.rootOpeningMm must be a number of 0 or more";
        RootOpeningMm = opening;
        if (PreparationJson.Optional(groove, "arrow") is { } rawArrow)
        {
            var problem = GrooveSide.Read(rawArrow, out var arrow);
            if (problem != null) return "groove.arrow: " + problem;
            Arrow = arrow;
        }
        if (PreparationJson.Optional(groove, "other") is { } rawOther)
        {
            var problem = GrooveSide.Read(rawOther, out var other);
            if (problem != null) return "groove.other: " + problem;
            Other = other;
        }
        if (Arrow?.IsGroove != true && Other?.IsGroove != true)
            return "at least one of groove.arrow and groove.other must be a groove shape";
        var depth = (Arrow?.DepthMm ?? 0) + (Other?.DepthMm ?? 0);
        return depth > thickness + 1e-6
            ? $"arrow depth + other depth is {PreparationJson.Text(depth)}, more than jointThicknessMm {PreparationJson.Text(thickness)}"
            : null;
    }

    string? ReadLinks(IDictionary<string, object> groove, ICollection<string> elementIds, ICollection<string> preparationIds)
    {
        if (PreparationJson.Optional(groove, "preparationIds") is { } rawIds)
        {
            if (rawIds is not IList ids) return "groove.preparationIds must be an array";
            var linked = new List<string>();
            foreach (var raw in ids)
            {
                if (raw is not string id || !preparationIds.Contains(id))
                    return $"groove.preparationIds names `{raw}`, which is not an edge preparation in the scene";
                if (linked.Contains(id)) return $"groove.preparationIds names `{id}` twice";
                linked.Add(id);
            }
            PreparationIds = linked;
        }
        if (PreparationJson.Optional(groove, "backing") is { } rawBacking)
        {
            if (rawBacking is not IDictionary<string, object> backing) return "groove.backing must be an object";
            var unknown = PreparationJson.UnknownField(backing, "elementId", "removed");
            if (unknown != null) return $"unknown field `groove.backing.{unknown}`";
            if (PreparationJson.Optional(backing, "removed") is { } removed)
            {
                if (removed is not bool) return "groove.backing.removed must be boolean";
                BackingRemoved = (bool)removed;
            }
            if (PreparationJson.Optional(backing, "elementId") is { } rawElement)
            {
                if (rawElement is not string element || !elementIds.Contains(element))
                    return $"groove.backing.elementId names `{rawElement}`, which is not an element in the scene";
                BackingElementId = element;
            }
            else if (!BackingRemoved)
            {
                return "groove.backing.elementId is required unless removed is true";
            }
        }
        if (PreparationJson.Optional(groove, "tail") is { } tail)
        {
            if (tail is not string text) return "groove.tail must be a string";
            if (text.Length == 0) return "groove.tail must not be empty";
            if (Encoding.UTF8.GetByteCount(text) > TailMaxBytes || text.Any(char.IsControl))
                return $"groove.tail must be at most {TailMaxBytes} bytes without control characters";
            Tail = text;
        }
        return null;
    }

    string? ReadIntermittent(IDictionary<string, object> operation, IDictionary<string, object> groove)
    {
        var intermittent = PreparationJson.Optional(groove, "intermittent")
            ?? PreparationJson.Optional(operation, "intermittent");
        if (intermittent is not (null or bool or IDictionary<string, object>))
            return "groove.intermittent must be true, false or an object";
        if (intermittent is not (null or false)) Intermittent = intermittent;
        return null;
    }

    static bool ReadDirections(IDictionary<string, object> groove, string field, int count, out double[][] directions)
    {
        directions = Array.Empty<double[]>();
        if (!groove.TryGetValue(field, out var raw) || raw is not IList list) return false;
        var single = PreparationJson.Vector(raw);
        var vectors = single != null
            ? Enumerable.Repeat<double[]?>(single, count).ToList()
            : list.Cast<object?>().Select(PreparationJson.Vector).ToList();
        if (vectors.Count != count || vectors.Any(vector => vector == null || !(Length(vector) > 1e-9) || double.IsInfinity(Length(vector)))) return false;
        directions = vectors.Select(vector => Scale(vector!, 1 / Length(vector!))).ToArray();
        return true;
    }

    static string Text(IDictionary<string, object> record, string field) =>
        record.TryGetValue(field, out var value) ? value as string ?? "" : "";

    internal static double Dot(double[] a, double[] b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    internal static double Length(double[] a) => Math.Sqrt(Dot(a, a));
    internal static double[] Minus(double[] a, double[] b) => new[] { a[0] - b[0], a[1] - b[1], a[2] - b[2] };
    internal static double[] Scale(double[] a, double factor) => new[] { a[0] * factor, a[1] * factor, a[2] * factor };
    static double[] Unit(double[] a) => Scale(a, 1 / Length(a));
    static double[] Without(double[] a, double[] unit) => Minus(a, Scale(unit, Dot(a, unit)));
}

/// <summary>Where one bevelled plate stands: its plan and its frame, whose plane is the middle of the plate.</summary>
public sealed class PreparedPlatePlacement
{
    readonly double[] _origin, _u, _v, _normal;

    public PreparedPlatePlacement(TeklaEdgePreparationPlan plan, double[] origin, double[] u, double[] v, double[] normal)
    {
        Plan = plan;
        _origin = origin;
        _u = u;
        _v = v;
        _normal = normal;
    }

    public TeklaEdgePreparationPlan Plan { get; }
    internal double[] Normal => _normal;

    public double[] ToWorld(double[] local) => Combine(_origin, local[0], local[1], local[2]);

    public double[] ToLocal(double[] world)
    {
        var offset = GrooveWeld.Minus(world, _origin);
        return new[] { GrooveWeld.Dot(offset, _u), GrooveWeld.Dot(offset, _v), GrooveWeld.Dot(offset, _normal) };
    }

    internal double[] Direction(double[] uv) => Combine(new double[3], uv[0], uv[1], 0);

    double[] Combine(double[] start, double u, double v, double w) => new[]
    {
        start[0] + _u[0] * u + _v[0] * v + _normal[0] * w,
        start[1] + _u[1] * u + _v[1] * v + _normal[1] * w,
        start[2] + _u[2] * u + _v[2] * v + _normal[2] * w,
    };
}

/// <summary>
/// Compares a groove weld with the bevels it links to. The sloped faces are compared, not the depths:
/// a thicker plate standing proud of the path has a deeper bevel on the same slope.
/// </summary>
public sealed class GrooveFit
{
    const double ToleranceMm = 0.1;
    const double AngleToleranceDeg = 0.1;
    const double ParallelCosine = 1 - 1e-6;
    /// <summary>An edge turned more than 5 degrees from a path segment belongs to another joint.</summary>
    static readonly double SameRunCosine = Math.Cos(5 * Math.PI / 180);

    readonly GrooveWeld _weld;
    readonly List<string> _differences = new();
    readonly List<string> _unprepared = new();

    GrooveFit(GrooveWeld weld) => _weld = weld;

    /// <summary>`checked`, `differs` or `not-checked`.</summary>
    public string Status { get; private set; } = "not-checked";

    public IReadOnlyList<string> Differences => _differences;

    /// <summary>Sloped faces with no bevel behind them, where the weld may overlap uncut steel.</summary>
    public IReadOnlyList<string> Unprepared => _unprepared;

    public IReadOnlyList<Dictionary<string, object>> Warnings()
    {
        var rows = new List<Dictionary<string, object>>();
        if (_differences.Count > 0)
        {
            var row = TeklaBevelGrooveFeature.Receipt(_weld.Id, "weld", "warning", "groove-misfit",
                $"groove weld `{_weld.Id}` does not match its linked bevels: {string.Join("; ", _differences)}");
            row["differences"] = _differences.ToArray();
            rows.Add(row);
        }
        if (_unprepared.Count > 0)
            rows.Add(TeklaBevelGrooveFeature.Receipt(_weld.Id, "weld", "warning", "groove-preparation-missing",
                $"groove weld `{_weld.Id}` may overlap uncut steel: {string.Join("; ", _unprepared)}"));
        return rows;
    }

    public static GrooveFit Check(
        GrooveWeld weld,
        IEnumerable<PreparedPlatePlacement> plates,
        IEnumerable<TeklaMemberEndPlan>? members = null)
    {
        var fit = new GrooveFit(weld);
        fit.Run(plates.ToList(), members?.ToList() ?? new List<TeklaMemberEndPlan>());
        return fit;
    }

    void Run(List<PreparedPlatePlacement> plates, List<TeklaMemberEndPlan> members)
    {
        var links = new List<Link>();
        var leftOut = false;
        foreach (var id in _weld.PreparationIds)
        {
            var link = PlateLink.Find(plates, id) ?? MemberLink.Find(members, id);
            if (link == null)
            {
                leftOut = true;
                _unprepared.Add($"linked bevel `{id}` was left out");
                continue;
            }
            links.Add(link);
            if (!IsPart(link))
                _differences.Add($"bevel `{id}` is on {link.PartKind} `{link.PartId}`, which is neither part of the weld");
        }
        // The steel has a square edge there, so there is nothing left to compare.
        if (leftOut)
        {
            _differences.Clear();
            return;
        }

        var compared = false;
        var used = new HashSet<string>(StringComparer.Ordinal);
        var atJoint = new HashSet<string>(StringComparer.Ordinal);
        foreach (var isArrow in new[] { true, false })
        {
            var side = isArrow ? _weld.Arrow : _weld.Other;
            if (side == null) continue;
            foreach (var part in new[] { "main", "secondary" })
            {
                if (!side.Prepares(part)) continue;
                var partId = part == "main" ? _weld.MainId : _weld.SecondaryId;
                var candidates = links.Where(link => link.PartId == partId).ToList();
                if (candidates.Count == 0)
                {
                    _unprepared.Add($"the {(isArrow ? "arrow" : "other")} side slopes into {part} part `{partId}`, which has no linked bevel");
                    continue;
                }
                compared = true;
                for (var i = 0; i < _weld.Segments.Count; i++)
                {
                    Comparison? best = null;
                    foreach (var link in candidates)
                    {
                        var outward = part == "main" ? -1 : 1;
                        if (RunsAlong(link, _weld.Segments[i], outward)) atJoint.Add(link.PreparationId);
                        var comparison = Compare(link, side.Face!, i, isArrow, outward);
                        if (best == null || comparison.Rank < best.Rank) best = comparison;
                    }
                    used.Add(best!.FaceKey);
                    foreach (var difference in best.Differences)
                        if (!_differences.Contains(difference)) _differences.Add(difference);
                }
            }
        }
        foreach (var link in links)
        {
            if (!IsPart(link)) continue;
            // Partial penetration may leave a bevel open; complete penetration fills every one.
            if (!_weld.IsComplete && atJoint.Contains(link.PreparationId)) continue;
            if (link.Face(true) != null && !used.Contains(link.FaceKey(true)))
                _differences.Add($"the front bevel of `{link.PreparationId}` is not part of this weld");
            if (link.Face(false) != null && !used.Contains(link.FaceKey(false)))
                _differences.Add($"the back bevel of `{link.PreparationId}` is not part of this weld");
        }
        Status = _differences.Count > 0 ? "differs" : compared && _unprepared.Count == 0 ? "checked" : "not-checked";
    }

    bool IsPart(Link link) => link.PartId == _weld.MainId || link.PartId == _weld.SecondaryId;

    // Whether the bevel is meant for this segment at all, however far it is off in detail.
    static bool RunsAlong(Link link, GrooveSegment segment, int outward) =>
        Math.Abs(GrooveWeld.Dot(link.Along, segment.Direction)) >= SameRunCosine
        && GrooveWeld.Dot(link.Inward, segment.Across) * outward >= SameRunCosine;

    // `outward` is the way the bevel recedes along acrossDir: -1 on the main part, +1 on the secondary part.
    Comparison Compare(Link link, PreparationFace wanted, int index, bool isArrow, int outward)
    {
        var segment = _weld.Segments[index];
        var name = $"bevel `{link.PreparationId}`";
        var arrowNormal = -GrooveWeld.Dot(link.Normal, segment.Into);
        var front = (isArrow ? arrowNormal : -arrowNormal) > 0;
        var result = new Comparison(link.FaceKey(front));

        if (Math.Abs(GrooveWeld.Dot(link.Along, segment.Direction)) < ParallelCosine)
            return result.Stop(3, $"{name} does not run along path segment {index}");
        if (Math.Abs(arrowNormal) < ParallelCosine
            || GrooveWeld.Dot(link.Inward, segment.Across) * outward < ParallelCosine)
            return result.Stop(2, $"{name} does not face path segment {index}");
        var face = link.Face(front);
        if (face == null)
            return result.Stop(1, $"{name} is not on the {(isArrow ? "arrow" : "other")} side of the weld");

        var offset = GrooveWeld.Minus(link.Root(front), segment.Start);
        var gap = outward * GrooveWeld.Dot(offset, segment.Across);
        if (Math.Abs(gap - _weld.RootOpeningMm / 2) > ToleranceMm)
            result.Differences.Add($"{name} is {PreparationJson.Text(gap)} mm from the path, not half the root opening ({PreparationJson.Text(_weld.RootOpeningMm / 2)} mm)");
        var depth = GrooveWeld.Dot(offset, segment.Into);
        var wantedDepth = isArrow ? wanted.DepthMm : _weld.JointThicknessMm - wanted.DepthMm;
        if (Math.Abs(depth - wantedDepth) > ToleranceMm)
            result.Differences.Add($"{name} has its root {PreparationJson.Text(depth)} mm below the path, not {PreparationJson.Text(wantedDepth)} mm");
        if (face.Form != wanted.Form)
            result.Differences.Add($"{name} is a {(face.Form == PreparationForm.J ? "J" : "straight bevel")}, not a {(wanted.Form == PreparationForm.J ? "J" : "straight bevel")}");
        if (Math.Abs(face.AngleDeg - wanted.AngleDeg) > AngleToleranceDeg)
            result.Differences.Add($"{name} has an angle of {PreparationJson.Text(face.AngleDeg)} degrees, not {PreparationJson.Text(wanted.AngleDeg)}");
        if (face.Form == wanted.Form && Math.Abs(face.RadiusMm - wanted.RadiusMm) > ToleranceMm)
            result.Differences.Add($"{name} has a radius of {PreparationJson.Text(face.RadiusMm)} mm, not {PreparationJson.Text(wanted.RadiusMm)} mm");
        if (face.DepthMm < wanted.DepthMm - ToleranceMm)
            result.Differences.Add($"{name} is {PreparationJson.Text(face.DepthMm)} mm deep, less than the weld's {PreparationJson.Text(wanted.DepthMm)} mm");

        // The bevelled face gets shorter or longer with height where edges meet at a corner, and so does the
        // weld where its path turns, so both ends of the slope are compared.
        foreach (var h in new[] { 0, Math.Min(face.DepthMm, wanted.DepthMm) })
        {
            var range = link.RangeOn(segment, front, h);
            double first = range[0], second = range[1];
            var across = outward * (_weld.RootOpeningMm / 2 + wanted.SetbackAt(h));
            if (Math.Min(first, second) <= CornerShift(index, -1, across) + ToleranceMm
                && Math.Max(first, second) >= segment.LengthMm + CornerShift(index, 1, across) - ToleranceMm)
                continue;
            result.Differences.Add($"{name} does not cover the full length of path segment {index}");
            break;
        }
        return result;
    }

    // Where a line at this distance across the joint meets the same line of the neighbouring segment.
    double CornerShift(int index, int step, double across)
    {
        var count = _weld.Segments.Count;
        var neighbour = index + step;
        if (neighbour < 0 || neighbour >= count)
        {
            if (!_weld.IsClosed) return 0;
            neighbour = (neighbour + count) % count;
        }
        var segment = _weld.Segments[index];
        var other = _weld.Segments[neighbour];
        var turn = GrooveWeld.Dot(segment.Direction, other.Across);
        return Math.Abs(turn) < 1e-6 ? 0 : across * (1 - GrooveWeld.Dot(segment.Across, other.Across)) / turn;
    }

    /// <summary>One linked bevel in the world, on a plate edge or a member end.</summary>
    abstract class Link
    {
        protected Link(string partKind, string partId, string preparationId)
        {
            PartKind = partKind;
            PartId = partId;
            PreparationId = preparationId;
        }

        internal string PartKind { get; }
        internal string PartId { get; }
        internal string PreparationId { get; }
        /// <summary>Unit directions: along the root line, into the steel, and out of the front face.</summary>
        internal abstract double[] Along { get; }
        internal abstract double[] Inward { get; }
        internal abstract double[] Normal { get; }
        internal abstract PreparationFace? Face(bool front);
        /// <summary>A point on the root line.</summary>
        internal abstract double[] Root(bool front);
        /// <summary>Where the bevelled face starts and ends along the segment, at a height above its root line.</summary>
        internal abstract double[] RangeOn(GrooveSegment segment, bool front, double h);
        internal string FaceKey(bool front) => (front ? "front:" : "back:") + PreparationId;
    }

    sealed class PlateLink : Link
    {
        readonly PreparedPlatePlacement _plate;
        readonly EdgePreparation _preparation;

        PlateLink(PreparedPlatePlacement plate, EdgePreparation preparation)
            : base("plate", plate.Plan.PlateId, preparation.Id)
        {
            _plate = plate;
            _preparation = preparation;
        }

        /// <summary>The bevel with this ID, or null when no plate has it or it was left out.</summary>
        internal static Link? Find(IEnumerable<PreparedPlatePlacement> plates, string id)
        {
            foreach (var plate in plates)
                if (plate.Plan.Find(id) is { } preparation)
                    return plate.Plan.IsKept(preparation) ? new PlateLink(plate, preparation) : null;
            return null;
        }

        internal override double[] Along => _plate.Direction(_plate.Plan.EdgeAlong(_preparation.Edge));
        internal override double[] Inward => _plate.Direction(_plate.Plan.EdgeInward(_preparation.Edge));
        internal override double[] Normal => _plate.Normal;
        internal override PreparationFace? Face(bool front) => front ? _preparation.Front : _preparation.Back;

        internal override double[] Root(bool front)
        {
            var half = _plate.Plan.ThicknessMm / 2;
            var depth = Face(front)!.DepthMm;
            return OnEdge(front ? half - depth : depth - half);
        }

        internal override double[] RangeOn(GrooveSegment segment, bool front, double h)
        {
            var depth = Face(front)!.DepthMm;
            var edgeBase = GrooveWeld.Dot(GrooveWeld.Minus(OnEdge(0), segment.Start), segment.Direction);
            var parallel = GrooveWeld.Dot(Along, segment.Direction);
            return _plate.Plan.AlongRange(_preparation.Edge, front ? _plate.Plan.ThicknessMm - depth + h : depth - h)
                .Select(along => edgeBase + parallel * along).ToArray();
        }

        double[] OnEdge(double w)
        {
            var start = _plate.Plan.EdgeStart(_preparation.Edge);
            return _plate.ToWorld(new[] { start[0], start[1], w });
        }
    }

    sealed class MemberLink : Link
    {
        readonly TeklaMemberEndPlan _member;
        readonly EndPreparation _preparation;

        MemberLink(TeklaMemberEndPlan member, EndPreparation preparation)
            : base("member", member.MemberId, preparation.Id)
        {
            _member = member;
            _preparation = preparation;
            (Along, Inward, Normal) = member.Directions(preparation);
        }

        /// <summary>The bevel with this ID, or null when no member has it or it was left out.</summary>
        internal static Link? Find(IEnumerable<TeklaMemberEndPlan> members, string id)
        {
            foreach (var member in members)
                if (member.Find(id) is { } preparation)
                    return member.IsKept(preparation) ? new MemberLink(member, preparation) : null;
            return null;
        }

        internal override double[] Along { get; }
        internal override double[] Inward { get; }
        internal override double[] Normal { get; }
        internal override PreparationFace? Face(bool front) => _member.FaceAlongEnd(_preparation, front);
        internal override double[] Root(bool front) => _member.SlopeLine(_preparation, front, 0)[0];

        internal override double[] RangeOn(GrooveSegment segment, bool front, double h) =>
            _member.SlopeLine(_preparation, front, h)
                .Select(point => GrooveWeld.Dot(GrooveWeld.Minus(point, segment.Start), segment.Direction)).ToArray();
    }

    sealed class Comparison
    {
        int _missed;

        internal Comparison(string faceKey) => FaceKey = faceKey;

        internal string FaceKey { get; }
        internal List<string> Differences { get; } = new();

        /// <summary>Smaller is closer; a bevel that is not at this joint at all ranks behind any measured one.</summary>
        internal int Rank => _missed * 100 + Differences.Count;

        internal Comparison Stop(int missed, string difference)
        {
            _missed = missed;
            Differences.Add(difference);
            return this;
        }
    }
}

/// <summary>The weld properties of one side, as plain numbers. Type, contour and finish are the Tekla enum values.</summary>
public sealed class NativeWeldSide
{
    public int Type { get; set; }
    public double SizeMm { get; set; }
    public double AdditionalSizeMm { get; set; }
    public double AngleDeg { get; set; }
    public double RootOpeningMm { get; set; }
    public double RootFaceMm { get; set; }
    public int Contour { get; set; }
    public int Finish { get; set; }
}

/// <summary>Every property the bake writes on, and reads back from, one native polygon weld.</summary>
public sealed class NativeWeldValues
{
    public NativeWeldSide Above { get; set; } = new();
    public NativeWeldSide Below { get; set; } = new();
    public int Placement { get; set; }
    public int Preparation { get; set; }
    public string ReferenceText { get; set; } = "";
    public bool Around { get; set; }
    public bool Shop { get; set; }

    /// <summary>Names each property that differs from what was written; empty when all agree.</summary>
    public IReadOnlyList<string> DifferencesFrom(NativeWeldValues written)
    {
        var differences = new List<string>();
        Compare("Above", Above, written.Above);
        Compare("Below", Below, written.Below);
        Whole("Placement", Placement, written.Placement);
        Whole("Preparation", Preparation, written.Preparation);
        Text("ReferenceText", ReferenceText, written.ReferenceText);
        Text("AroundWeld", Around.ToString(), written.Around.ToString());
        Text("ShopWeld", Shop.ToString(), written.Shop.ToString());
        return differences;

        void Compare(string suffix, NativeWeldSide actual, NativeWeldSide expected)
        {
            Whole("Type" + suffix, actual.Type, expected.Type);
            Number("Size" + suffix, actual.SizeMm, expected.SizeMm);
            Number("AdditionalSize" + suffix, actual.AdditionalSizeMm, expected.AdditionalSizeMm);
            Number("Angle" + suffix, actual.AngleDeg, expected.AngleDeg);
            Number("RootOpening" + suffix, actual.RootOpeningMm, expected.RootOpeningMm);
            Number("RootFace" + suffix, actual.RootFaceMm, expected.RootFaceMm);
            Whole("Contour" + suffix, actual.Contour, expected.Contour);
            Whole("Finish" + suffix, actual.Finish, expected.Finish);
        }

        void Whole(string name, int actual, int expected)
        {
            if (actual != expected) differences.Add($"{name} is {actual}, not {expected}");
        }

        void Number(string name, double actual, double expected)
        {
            if (!(Math.Abs(actual - expected) <= 0.01))
                differences.Add($"{name} is {PreparationJson.Text(actual)}, not {PreparationJson.Text(expected)}");
        }

        void Text(string name, string? actual, string expected)
        {
            if (!string.Equals(actual ?? "", expected, StringComparison.Ordinal))
                differences.Add($"{name} is `{actual}`, not `{expected}`");
        }
    }
}

/// <summary>
/// Turns a groove weld into native polygon weld properties and names every value Tekla has no place
/// for. No Tekla reference: the tests run the mapping the bake runs.
/// </summary>
public sealed class TeklaGrooveWeldPlan
{
    const int Fillet = 10;
    const int PartialBevelPlusFillet = 18;
    const int PartialSquarePlusFillet = 19;

    readonly GrooveWeld _weld;
    readonly List<Dictionary<string, object>> _notCarried = new();

    public TeklaGrooveWeldPlan(GrooveWeld weld)
    {
        _weld = weld;
        var arrow = Side("arrow", weld.Arrow);
        var other = Side("other", weld.Other);
        var above = TeklaGrooveWeldAssumptions.ArrowSideIsAbove;
        string? arrowPart = weld.Arrow?.PreparedPart, otherPart = weld.Other?.PreparedPart;
        Values = new NativeWeldValues
        {
            Above = above ? arrow : other,
            Below = above ? other : arrow,
            Placement = TeklaGrooveWeldAssumptions.NativePlacement(arrowPart ?? otherPart),
            // PREPARATION_NONE: the scene's own bevel is the cut. Any other value cuts the edge twice.
            Preparation = 0,
            ReferenceText = weld.Tail,
            Around = weld.Around,
            Shop = weld.Shop,
        };
        if (arrowPart != null && otherPart != null && arrowPart != otherPart)
            NotCarried("other.preparedPart", otherPart, "Tekla has one placement for both sides, and it names the arrow side's prepared part");
        NotCarried("penetration", weld.IsComplete ? "complete" : "partial", "a Tekla weld has no penetration property; the groove depths are carried");
        if (weld.BackingElementId != null)
            NotCarried("backing.elementId", weld.BackingElementId, "a Tekla weld cannot name a backing bar; the bar itself is its own part");
        if (weld.BackingRemoved)
            NotCarried("backing.removed", true, "a Tekla weld has no property for a removed backing");
        if (weld.Intermittent != null)
            NotCarried("intermittent", weld.Intermittent, "the weld is written as continuous");
    }

    public NativeWeldValues Values { get; }

    /// <summary>[{ field, value, reason }] for the weld's receipt row.</summary>
    public IReadOnlyList<Dictionary<string, object>> NotCarriedRows => _notCarried;

    public IReadOnlyList<Dictionary<string, object>> Warnings()
    {
        var rows = new List<Dictionary<string, object>>();
        if (_weld.RootOpeningMm <= 0)
        {
            var empty = new List<string>();
            if (_weld.Arrow?.Shape == "square") empty.Add("square groove on the arrow side");
            if (_weld.Other?.Shape == "square") empty.Add("square groove on the other side");
            if (_weld.IsComplete && _weld.RootFaceMm > 1e-6) empty.Add("root zone");
            if (empty.Count > 0)
                rows.Add(TeklaBevelGrooveFeature.Receipt(_weld.Id, "weld", "warning", "groove-zero-volume",
                    $"groove weld `{_weld.Id}` has no volume in its {string.Join(" and ", empty)}, because rootOpeningMm is 0"));
        }
        foreach (var (name, side) in new[] { ("arrow", _weld.Arrow), ("other", _weld.Other) })
        {
            if (side == null) continue;
            var leg = side.LegMm + side.ReinforcingFilletMm;
            // On its face the fillet starts where the main part's surface ends, at the top of any slope, and
            // the secondary part's surface starts at the top of that part's slope. The leg has both to cross.
            var gap = _weld.RootOpeningMm;
            var crossed = $"the {PreparationJson.Text(gap)} mm root opening";
            foreach (var part in new[] { "main", "secondary" })
            {
                if (!side.Prepares(part)) continue;
                gap += side.Face!.MaxSetbackMm;
                crossed += $" and the {part} part's {PreparationJson.Text(side.Face!.MaxSetbackMm)} mm setback";
            }
            if (!(leg > 0) || leg > gap + 1e-6) continue;
            rows.Add(TeklaBevelGrooveFeature.Receipt(_weld.Id, "weld", "warning", "fillet-leg-short",
                $"groove weld `{_weld.Id}` has a {PreparationJson.Text(leg)} mm fillet leg on the {name} side that does not reach past the {PreparationJson.Text(gap)} mm to the secondary part's surface: {crossed}"));
        }
        return rows;
    }

    NativeWeldSide Side(string name, GrooveSide? side)
    {
        var native = new NativeWeldSide();
        if (side == null) return native;
        native.Contour = side.Contour switch { "flush" => 1, "convex" => 2, "concave" => 3, _ => 0 };
        native.Finish = side.Finish switch
        {
            "grind" => 1,
            "machine" => 2,
            "chip" => 3,
            "finished" => 4,
            "smooth" => 5,
            _ => 0,
        };
        native.SizeMm = TeklaGrooveWeldAssumptions.NativeSizeMm(side);
        if (!side.IsGroove)
        {
            native.Type = Fillet;
            return native;
        }
        native.Type = side.Shape switch { "square" => 2, "v" => 3, "bevel" => 4, "u" => 7, _ => 8 };
        native.AngleDeg = side.Face == null ? 0 : TeklaGrooveWeldAssumptions.NativeAngleDeg(side.Shape, side.Face.AngleDeg);
        native.RootOpeningMm = _weld.RootOpeningMm;
        native.RootFaceMm = _weld.RootFaceMm;
        if (side.Face != null && side.Face.Form == PreparationForm.J)
            NotCarried(name + ".radiusMm", side.Face.RadiusMm, "a Tekla weld has no groove radius property");
        if (side.ReinforcingFilletMm > 0)
        {
            // Types 18 and 19 say "partial penetration", so a complete weld must not use them.
            if (!_weld.IsComplete && side.Shape is "bevel" or "square")
            {
                native.Type = side.Shape == "bevel" ? PartialBevelPlusFillet : PartialSquarePlusFillet;
                native.AdditionalSizeMm = side.ReinforcingFilletMm;
            }
            else
            {
                NotCarried(name + ".reinforcingFilletMm", side.ReinforcingFilletMm,
                    "Tekla has a groove with a reinforcing fillet only for a partial penetration bevel or square groove");
            }
        }
        return native;
    }

    void NotCarried(string field, object value, string reason) =>
        _notCarried.Add(new Dictionary<string, object>(StringComparer.Ordinal)
        {
            ["field"] = field,
            ["value"] = value,
            ["reason"] = reason,
        });
}
