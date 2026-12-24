using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;

namespace AwareTekla;

/// <summary>
/// The one switch for writing bevels and groove welds. It stays off until a live Tekla session has
/// proved <see cref="TeklaGrooveWeldAssumptions"/>. No argument or environment variable turns it on;
/// while it is off both features are validated and then named as not written.
/// </summary>
public static class TeklaBevelGrooveFeature
{
    public const string NotWrittenCode = "tekla-bevel-groove-not-written";

    public static readonly bool WriterEnabled = false;

    public static Dictionary<string, object> NotWrittenPreparationRow(string plateId, string preparationId)
    {
        var row = Receipt(preparationId, "edge-preparation", "unsupported", NotWrittenCode,
            $"bevel `{preparationId}` on plate `{plateId}` is valid but the Tekla bake does not write bevels yet; the plate is placed with a square edge");
        row["parentId"] = plateId;
        return row;
    }

    public static Dictionary<string, object> NotWrittenMemberEndRow(string memberId, string preparationId)
    {
        var row = Receipt(preparationId, "edge-preparation", "unsupported", NotWrittenCode,
            $"end preparation `{preparationId}` on member `{memberId}` is valid but the Tekla bake does not write bevels yet; the member is placed with a square end");
        row["parentId"] = memberId;
        return row;
    }

    public static Dictionary<string, object> NotWrittenWeldRow(string weldId) =>
        Receipt(weldId, "weld", "unsupported", NotWrittenCode,
            $"groove weld `{weldId}` is valid but the Tekla bake does not write groove welds yet; no weld is placed instead");

    /// <summary>
    /// Names in `unsupported` what this bake does not write, and takes it out of the work lists: a bevel
    /// its plate's geometry does not allow and, while the writer is off, every other bevel and every
    /// groove weld. Only a `failed` record stops the batch; a record named here never does.
    /// </summary>
    /// <returns>Whether the batch may go on.</returns>
    public static bool LeaveOutNotWritten(
        bool writerEnabled,
        IEnumerable<TeklaEdgePreparationPlan> plates,
        IEnumerable<string> grooveWeldIds,
        IDictionary<string, IDictionary<string, object>> operationById,
        List<Tuple<string, string>> supportedOrder,
        List<Dictionary<string, object>> unsupported,
        IReadOnlyCollection<Dictionary<string, object>> failed)
    {
        if (failed.Count > 0) return false;
        var leftOut = new List<Dictionary<string, object>>();
        foreach (var plate in plates)
        {
            leftOut.AddRange(plate.LeftOutRows);
            if (!writerEnabled)
                leftOut.AddRange(plate.Kept.Select(bevel => NotWrittenPreparationRow(plate.PlateId, bevel.Id)));
        }
        if (!writerEnabled) leftOut.AddRange(grooveWeldIds.Select(NotWrittenWeldRow));

        return LeaveOut(leftOut, operationById, supportedOrder, unsupported, failed);
    }

    /// <summary>
    /// Names these records in `unsupported` and takes them out of the work lists. When a record has failed
    /// nothing moves: the batch stops, and the caller reports whatever is still in the work lists.
    /// </summary>
    /// <returns>Whether the batch may go on.</returns>
    public static bool LeaveOut(
        IReadOnlyCollection<Dictionary<string, object>> leftOut,
        IDictionary<string, IDictionary<string, object>> operationById,
        List<Tuple<string, string>> supportedOrder,
        List<Dictionary<string, object>> unsupported,
        IReadOnlyCollection<Dictionary<string, object>> failed)
    {
        if (failed.Count > 0) return false;
        unsupported.AddRange(leftOut);
        var leftOutIds = new HashSet<string>(leftOut.Select(row => (string)row["id"]), StringComparer.Ordinal);
        foreach (var id in leftOutIds) operationById.Remove(id);
        supportedOrder.RemoveAll(item => leftOutIds.Contains(item.Item1));
        return true;
    }

    internal static Dictionary<string, object> Receipt(
        string id, string kind, string status, string code, string message) =>
        new(StringComparer.Ordinal)
        {
            ["id"] = id,
            ["kind"] = kind,
            ["status"] = status,
            ["code"] = code,
            ["message"] = message,
        };
}

/// <summary>Strict readers shared by the edge preparation and groove weld records.</summary>
internal static class PreparationJson
{
    internal static bool TryNumber(IDictionary<string, object> record, string field, out double value)
    {
        value = double.NaN;
        return record.TryGetValue(field, out var raw) && TryNumber(raw, out value);
    }

    internal static bool TryNumber(object? raw, out double value)
    {
        value = double.NaN;
        if (raw is not (double or float or decimal or long or int or short or byte or ulong or uint or ushort or sbyte))
            return false;
        value = Convert.ToDouble(raw, CultureInfo.InvariantCulture);
        return !double.IsNaN(value) && !double.IsInfinity(value);
    }

    /// <summary>An optional field's value, or null when it is absent. JSON `null` means absent.</summary>
    internal static object? Optional(IDictionary<string, object> record, string field) =>
        record.TryGetValue(field, out var raw) ? raw : null;

    internal static string? UnknownField(IDictionary<string, object> record, params string[] allowed) =>
        record.Keys.FirstOrDefault(key => !allowed.Contains(key, StringComparer.Ordinal));

    internal static double[]? Vector(object? raw)
    {
        if (raw is not IList list || list.Count != 3) return null;
        var values = new double[3];
        for (var i = 0; i < 3; i++)
            if (!TryNumber(list[i], out values[i]))
                return null;
        return values;
    }

    internal static string Text(double value) => value.ToString("0.###", CultureInfo.InvariantCulture);
}

public enum PreparationForm
{
    Bevel,
    J,
}

/// <summary>
/// One sloped face: a straight bevel or a J. `h` runs from the root face towards the bevelled face.
/// A plate edge and a groove weld side share it, so a weld and its bevel cannot use different rules.
/// </summary>
public sealed class PreparationFace
{
    /// <summary>Largest distance between an arc and the straight pieces that stand for it.</summary>
    public const double ArcDeviationMm = 0.05;
    const double DepthToleranceMm = 1e-6;

    /// <summary>The most pieces an arc is split into, whatever its radius.</summary>
    const double MostArcPieces = 512;

    readonly double _angle;
    // How far the J arc turns, from the plate plane to the slope.
    readonly double _sweep;

    public PreparationFace(PreparationForm form, double depthMm, double angleDeg, double radiusMm)
    {
        Form = form;
        DepthMm = depthMm;
        AngleDeg = angleDeg;
        RadiusMm = form == PreparationForm.J ? radiusMm : 0;
        _angle = angleDeg * Math.PI / 180;
        _sweep = Sweep(angleDeg);
    }

    public PreparationForm Form { get; }
    public double DepthMm { get; }
    public double AngleDeg { get; }
    public double RadiusMm { get; }

    /// <summary>Height at which the J arc turns into the slope; zero for a bevel.</summary>
    public double ArcHeightMm => ArcRise(RadiusMm, _sweep);

    public double MaxSetbackMm => SetbackAt(DepthMm);

    static double Sweep(double angleDeg) => (90 - angleDeg) * Math.PI / 180;

    /// <summary>`r(1 - cos turn)` from the half angle: `1 - cos` rounds to nothing on the flat arc of a huge radius.</summary>
    static double ArcRise(double radiusMm, double turn)
    {
        var half = Math.Sin(turn / 2);
        return radiusMm * (2 * half * half);
    }

    public double SetbackAt(double h)
    {
        if (h <= 0) return 0;
        if (h < ArcHeightMm) return Math.Sqrt(h * (2 * RadiusMm - h));
        return RadiusMm * Math.Sin(_sweep) + (h - ArcHeightMm) * Math.Tan(_angle);
    }

    /// <summary>The removed section as [h, setback] points, arcs split to the given deviation.</summary>
    public IReadOnlyList<double[]> Profile(double maxDeviationMm)
    {
        var points = new List<double[]> { new[] { 0.0, 0.0 } };
        if (Form == PreparationForm.J)
        {
            var step = 4 * Math.Asin(Math.Min(1, Math.Sqrt(maxDeviationMm / RadiusMm / 2)));
            var count = (int)Math.Max(1, Math.Min(MostArcPieces, Math.Ceiling(_sweep / step)));
            for (var i = 1; i <= count; i++)
            {
                var turn = _sweep * i / count;
                points.Add(new[] { ArcRise(RadiusMm, turn), RadiusMm * Math.Sin(turn) });
            }
        }
        if (DepthMm > points[points.Count - 1][0] + DepthToleranceMm)
            points.Add(new[] { DepthMm, MaxSetbackMm });
        return points;
    }

    /// <summary>The rule both records share, or null when the face is sound.</summary>
    internal static string? Problem(PreparationForm form, double depthMm, double angleDeg, double radiusMm)
    {
        if (!(depthMm > 0)) return "depthMm must be a number above 0";
        if (!(angleDeg > 0 && angleDeg < 90)) return "angleDeg must be a number above 0 and below 90";
        if (form != PreparationForm.J) return null;
        if (!(radiusMm > 0)) return "radiusMm must be a number above 0";
        var arcHeight = ArcRise(radiusMm, Sweep(angleDeg));
        return depthMm < arcHeight - DepthToleranceMm
            ? $"depthMm {PreparationJson.Text(depthMm)} is less than the {PreparationJson.Text(arcHeight)} the radius needs"
            : null;
    }
}

/// <summary>One validated `edgePreparations` record. `Front` is the +normal face of the plate.</summary>
public sealed class EdgePreparation
{
    public const double RootFaceToleranceMm = 0.01;

    public EdgePreparation(string id, int edge, PreparationFace? front, PreparationFace? back)
    {
        Id = id;
        Edge = edge;
        Front = front;
        Back = back;
    }

    public string Id { get; }
    public int Edge { get; }
    public PreparationFace? Front { get; }
    public PreparationFace? Back { get; }

    public static bool TryRead(
        IDictionary<string, object> record,
        int edgeCount,
        double thicknessMm,
        out EdgePreparation? preparation,
        out string error)
    {
        preparation = null;
        var id = record.TryGetValue("id", out var rawId) ? rawId as string ?? "" : "";
        error = Read(record, id, edgeCount, thicknessMm, out preparation) ?? "";
        if (error.Length > 0) error = $"edge preparation `{id}`: {error}";
        return error.Length == 0;
    }

    static string? Read(
        IDictionary<string, object> record,
        string id,
        int edgeCount,
        double thicknessMm,
        out EdgePreparation? preparation)
    {
        preparation = null;
        var unknown = PreparationJson.UnknownField(record, "id", "edge", "front", "back", "rootFaceMm");
        if (unknown != null) return $"unknown field `{unknown}`";
        if (!PreparationJson.TryNumber(record, "edge", out var edge) || edge != Math.Floor(edge)
            || edge < 0 || edge >= edgeCount)
            return $"edge must be a whole number from 0 to {edgeCount - 1}";
        var problem = ReadSides(record, thicknessMm, "plate", out var front, out var back);
        if (problem == null) preparation = new EdgePreparation(id, (int)edge, front, back);
        return problem;
    }

    /// <summary>
    /// The two sides and the root face of one record. A null thickness, for a member end whose section
    /// gives none, checks everything but the sizes against it.
    /// </summary>
    internal static string? ReadSides(
        IDictionary<string, object> record,
        double? thicknessMm,
        string steel,
        out PreparationFace? front,
        out PreparationFace? back)
    {
        front = null;
        back = null;
        var rawFront = PreparationJson.Optional(record, "front");
        var rawBack = PreparationJson.Optional(record, "back");
        if (rawFront == null && rawBack == null)
            return "at least one of front and back is required";

        if (rawFront != null)
        {
            var problem = ReadFace(rawFront, out front);
            if (problem != null) return "front: " + problem;
        }
        if (rawBack != null)
        {
            var problem = ReadFace(rawBack, out back);
            if (problem != null) return "back: " + problem;
        }

        var depth = (front?.DepthMm ?? 0) + (back?.DepthMm ?? 0);
        if (thicknessMm is { } full && depth > full + 1e-6)
            return $"depth {PreparationJson.Text(depth)} is more than the {steel} thickness {PreparationJson.Text(full)}";
        if (PreparationJson.Optional(record, "rootFaceMm") != null)
        {
            if (!PreparationJson.TryNumber(record, "rootFaceMm", out var rootFace) || rootFace < 0)
                return "rootFaceMm must be a number of 0 or more";
            if (thicknessMm is { } whole && Math.Abs(depth + rootFace - whole) > RootFaceToleranceMm + 1e-9)
                return $"front depth + back depth + rootFaceMm is {PreparationJson.Text(depth + rootFace)}, not the {steel} thickness {PreparationJson.Text(whole)}";
        }
        return null;
    }

    static string? ReadFace(object? raw, out PreparationFace? face)
    {
        face = null;
        if (raw is not IDictionary<string, object> record) return "must be an object";
        var unknown = PreparationJson.UnknownField(record, "form", "depthMm", "angleDeg", "radiusMm");
        if (unknown != null) return $"unknown field `{unknown}`";
        record.TryGetValue("form", out var rawForm);
        PreparationForm form;
        if (rawForm as string == "bevel") form = PreparationForm.Bevel;
        else if (rawForm as string == "j") form = PreparationForm.J;
        else return "form must be `bevel` or `j`";
        if (form == PreparationForm.Bevel && PreparationJson.Optional(record, "radiusMm") != null)
            return "radiusMm is not allowed on a bevel";
        PreparationJson.TryNumber(record, "depthMm", out var depth);
        PreparationJson.TryNumber(record, "angleDeg", out var angle);
        PreparationJson.TryNumber(record, "radiusMm", out var radius);
        var problem = PreparationFace.Problem(form, depth, angle, radius);
        if (problem != null) return problem;
        face = new PreparationFace(form, depth, angle, radius);
        return null;
    }
}

/// <summary>A round hole through a plate, in the plate's own u-v plane. A slanted bolt hole sweeps a line.</summary>
public sealed class PlateHole
{
    const double TouchMm = 1e-6;

    PlateHole(string name, double[] from, double[] to, double radiusMm)
    {
        Name = name;
        From = from;
        To = to;
        RadiusMm = radiusMm;
    }

    public string Name { get; }
    internal double[] From { get; }
    internal double[] To { get; }
    internal double RadiusMm { get; }

    public static PlateHole FromPlate(string id, double u, double v, double diameterMm) =>
        new($"plate hole `{id}`", new[] { u, v }, new[] { u, v }, diameterMm / 2);

    /// <summary>
    /// A bolt's `holeEffects` entry. Centre and unit axis are in plate coordinates, with w from the
    /// mid-plane. Null when the hole passes beside the plate. A slanted hole gets its widest radius.
    /// </summary>
    public static PlateHole? FromBolt(string id, double[] centre, double[] axis, double diameterMm, double thicknessMm) =>
        Through($"bolt hole `{id}`", centre, axis, diameterMm, thicknessMm, null);

    /// <summary>A cylinder cut that runs `reachMm` along its unit axis from its centre. Null when it misses the steel or only touches its face.</summary>
    internal static PlateHole? FromCylinder(
        string id, double[] centre, double[] axis, double diameterMm, double thicknessMm, double reachMm) =>
        Through($"cylinder cut `{id}`", centre, axis, diameterMm, thicknessMm, reachMm);

    /// <summary>Whether the hole meets a zone of the same plane, given by its corners.</summary>
    internal bool Reaches(double[][] zone) =>
        TeklaEdgePreparationPlan.InsideOrOn(From, zone)
        || Enumerable.Range(0, zone.Length).Min(i =>
            TeklaEdgePreparationPlan.SegmentDistance(From, To, zone[i], zone[(i + 1) % zone.Length])) <= RadiusMm + TouchMm;

    static PlateHole? Through(
        string name, double[] centre, double[] axis, double diameterMm, double thicknessMm, double? reachMm)
    {
        var radius = diameterMm / 2;
        var half = thicknessMm / 2;
        double start, end;
        if (Math.Abs(axis[2]) < 1e-6)
        {
            if (Math.Abs(centre[2]) >= half + radius - TouchMm) return null;
            (start, end) = (-1e6, 1e6);
        }
        else
        {
            // Not limited: a limit on one of the three values would move the hole or change its width.
            (start, end) = ((-half - centre[2]) / axis[2], (half - centre[2]) / axis[2]);
            radius /= Math.Abs(axis[2]);
        }
        if (reachMm is { } reach)
        {
            (start, end) = (Math.Max(0, Math.Min(start, end)), Math.Min(reach, Math.Max(start, end)));
            if (end - start <= TouchMm) return null;
        }
        return new PlateHole(
            name,
            new[] { centre[0] + axis[0] * start, centre[1] + axis[1] * start },
            new[] { centre[0] + axis[0] * end, centre[1] + axis[1] * end },
            radius);
    }
}

/// <summary>
/// One cut of one bevel side: a constant section swept along the edge with square ends.
/// Points are [u, v, w] in the plate frame, w measured from the mid-plane.
/// </summary>
public sealed class TeklaBevelCutter
{
    internal TeklaBevelCutter(string preparationId, string side, double lengthMm, IReadOnlyList<double[]> section)
    {
        PreparationId = preparationId;
        Side = side;
        LengthMm = lengthMm;
        Section = section;
    }

    public string PreparationId { get; }
    public string Side { get; }
    public double LengthMm { get; }

    /// <summary>The section at the middle of the cutter's length.</summary>
    public IReadOnlyList<double[]> Section { get; }
}

/// <summary>One planar face of a native solid: its normal and its loops of points.</summary>
public sealed class SolidFacePolygon
{
    public SolidFacePolygon(double[] normal, IReadOnlyList<IReadOnlyList<double[]>> loops)
    {
        Normal = normal;
        Loops = loops;
    }

    public double[] Normal { get; }
    public IReadOnlyList<IReadOnlyList<double[]>> Loops { get; }
}

/// <summary>
/// Decides which bevels of one plate can be made and describes the result. No Tekla reference, so
/// the tests run the same code as the bake. Heights `z` run from the back face to the front face.
/// </summary>
public sealed class TeklaEdgePreparationPlan
{
    public const string NotPossibleCode = "edge-preparation-not-possible";

    /// <summary>An edge this short counts as used up.</summary>
    const double MinEdgeMm = 0.001;
    const double FineDeviationMm = 0.001;
    const double CollinearSine = 1e-6;
    /// <summary>How far a cutter runs past the steel where it is free to do so.</summary>
    const double OverrunMm = 1;
    const double PointToleranceMm = 0.1;

    readonly double[][] _points;
    readonly double[][] _along;
    readonly double[][] _inward;
    readonly double[] _length;
    // Turn at the start point of each edge: positive sine is an outward corner.
    readonly double[] _sine;
    readonly double[] _cosine;
    readonly IReadOnlyList<PlateHole> _holes;
    readonly Dictionary<int, EdgePreparation> _byEdge = new();
    readonly HashSet<int> _active;
    readonly List<Dictionary<string, object>> _leftOut = new();

    // `forNativeCutters` also leaves out a bevel that a Tekla cutter cannot make exactly.
    public TeklaEdgePreparationPlan(
        string plateId,
        double thicknessMm,
        IReadOnlyList<double[]> outline,
        IReadOnlyList<EdgePreparation> preparations,
        IReadOnlyList<PlateHole> holes,
        bool forNativeCutters)
    {
        PlateId = plateId;
        ThicknessMm = thicknessMm;
        _points = outline.ToArray();
        _holes = holes;
        var n = _points.Length;
        _along = new double[n][];
        _inward = new double[n][];
        _length = new double[n];
        _sine = new double[n];
        _cosine = new double[n];
        var orientation = SignedArea(_points) > 0 ? 1.0 : -1.0;
        for (var i = 0; i < n; i++)
        {
            var next = _points[(i + 1) % n];
            var du = next[0] - _points[i][0];
            var dv = next[1] - _points[i][1];
            _length[i] = Math.Sqrt(du * du + dv * dv);
            _along[i] = new[] { du / _length[i], dv / _length[i] };
            _inward[i] = new[] { -orientation * _along[i][1], orientation * _along[i][0] };
        }
        for (var i = 0; i < n; i++)
        {
            var before = _along[(i + n - 1) % n];
            _sine[i] = orientation * (before[0] * _along[i][1] - before[1] * _along[i][0]);
            _cosine[i] = before[0] * _along[i][0] + before[1] * _along[i][1];
        }
        foreach (var preparation in preparations) _byEdge.Add(preparation.Edge, preparation);
        _active = new HashSet<int>(_byEdge.Keys);
        Resolve(forNativeCutters);
    }

    public string PlateId { get; }
    public double ThicknessMm { get; }

    /// <summary>The bevels that are made, in edge order.</summary>
    public IReadOnlyList<EdgePreparation> Kept =>
        _active.OrderBy(edge => edge).Select(edge => _byEdge[edge]).ToList();

    /// <summary>One `unsupported` receipt row for each bevel that cannot be made.</summary>
    public IReadOnlyList<Dictionary<string, object>> LeftOutRows => _leftOut;

    public double SquareVolumeMm3 => Math.Abs(SignedArea(_points)) * ThicknessMm;

    /// <summary>Plate volume with every kept bevel cut and no holes, with arcs split as the cutters split them.</summary>
    public double ExpectedVolumeMm3
    {
        get
        {
            var heights = Heights(_active, PreparationFace.ArcDeviationMm);
            double volume = 0;
            for (var i = 1; i < heights.Count; i++)
            {
                double low = heights[i - 1], high = heights[i];
                // The setbacks are straight between two heights, so the area is a parabola and Simpson is exact.
                volume += (high - low) / 6
                    * (SectionArea(low) + 4 * SectionArea((low + high) / 2) + SectionArea(high));
            }
            return volume;
        }
    }

    /// <summary>Corner points the cut plate must have, as [u, v, w] with w from the mid-plane.</summary>
    public IReadOnlyList<double[]> ExpectedPoints
    {
        get
        {
            var n = _points.Length;
            var result = new List<double[]>();
            foreach (var edge in _active)
                foreach (var z in FaceHeights(_byEdge[edge]))
                {
                    var setbacks = Setbacks(_active, z, CutterSetback);
                    if (Math.Abs(_sine[edge]) >= CollinearSine)
                        Add(EdgePoint(edge, StartShift(edge, setbacks), setbacks[edge]), z);
                    if (Math.Abs(_sine[(edge + 1) % n]) >= CollinearSine)
                        Add(EdgePoint(edge, _length[edge] + EndShift(edge, setbacks), setbacks[edge]), z);
                }
            return result;

            void Add(double[] point, double z)
            {
                var candidate = new[] { point[0], point[1], z - ThicknessMm / 2 };
                if (!result.Any(known => Distance(known, candidate) <= 1e-6)) result.Add(candidate);
            }
        }
    }

    /// <summary>The cuts that make the kept bevels: one for each side of each bevel.</summary>
    public IReadOnlyList<TeklaBevelCutter> Cutters
    {
        get
        {
            var cutters = new List<TeklaBevelCutter>();
            foreach (var preparation in Kept)
            {
                if (preparation.Front != null) cutters.Add(Cutter(preparation, preparation.Front, true));
                if (preparation.Back != null) cutters.Add(Cutter(preparation, preparation.Back, false));
            }
            return cutters;
        }
    }

    /// <summary>
    /// Compares a cut plate with the plan. Points are in the plate frame, volume in mm3. Null when they agree.
    /// </summary>
    public string? NativeDifference(double measuredVolumeMm3, IReadOnlyList<double[]> measuredPoints)
    {
        var expected = ExpectedVolumeMm3;
        var tolerance = Math.Max(1, 0.001 * (SquareVolumeMm3 - expected));
        if (Math.Abs(measuredVolumeMm3 - expected) > tolerance)
            return $"the cut plate `{PlateId}` measures {PreparationJson.Text(measuredVolumeMm3)} mm3 where {PreparationJson.Text(expected)} is expected";
        var missing = ExpectedPoints.FirstOrDefault(point =>
            !measuredPoints.Any(measured => Distance(point, measured) <= PointToleranceMm));
        return missing == null
            ? null
            : $"the cut plate `{PlateId}` has no corner at {string.Join(", ", missing.Select(PreparationJson.Text))} (plate frame)";
    }

    /// <summary>Volume of a closed solid from its planar faces: outer loop less inner loops on each face.</summary>
    public static double SolidVolume(IReadOnlyList<SolidFacePolygon> faces)
    {
        double[]? origin = null;
        double sum = 0;
        foreach (var face in faces)
        {
            var areas = face.Loops.Where(loop => loop.Count >= 3).Select(LoopArea).ToList();
            if (areas.Count == 0) continue;
            var point = face.Loops.First(loop => loop.Count >= 3)[0];
            origin ??= point;
            var length = Math.Sqrt(face.Normal.Sum(value => value * value));
            if (!(length > 0)) continue;
            var height = Enumerable.Range(0, 3).Sum(i => face.Normal[i] * (point[i] - origin[i])) / length;
            sum += height * (2 * areas.Max() - areas.Sum()) / 3;
        }
        return Math.Abs(sum);
    }

    /// <summary>
    /// How far the edge runs at height z, measured along the authored edge from its first point.
    /// </summary>
    internal double[] AlongRange(int edge, double z)
    {
        var setbacks = Setbacks(_active, z, ExactSetback);
        return new[] { StartShift(edge, setbacks), _length[edge] + EndShift(edge, setbacks) };
    }

    internal EdgePreparation? Find(string preparationId) =>
        _byEdge.Values.FirstOrDefault(preparation => preparation.Id == preparationId);

    internal bool IsKept(EdgePreparation preparation) => _active.Contains(preparation.Edge);

    internal double[] EdgeStart(int edge) => _points[edge];
    internal double[] EdgeAlong(int edge) => _along[edge];
    internal double[] EdgeInward(int edge) => _inward[edge];

    // A bevel that fails alone goes first, so it cannot take a sound neighbour with it. What then fails
    // only in company goes together. Every omission changes the mitres, so repeat until nothing changes.
    void Resolve(bool forNativeCutters)
    {
        foreach (var edge in _byEdge.Keys.OrderBy(edge => edge))
        {
            var alone = Causes(new HashSet<int> { edge }, forNativeCutters);
            if (alone.TryGetValue(edge, out var cause)) LeaveOut(edge, cause);
        }
        while (true)
        {
            var causes = Causes(_active, forNativeCutters);
            if (causes.Count == 0) return;
            foreach (var item in causes) LeaveOut(item.Key, item.Value);
        }
    }

    void LeaveOut(int edge, string cause)
    {
        _active.Remove(edge);
        var id = _byEdge[edge].Id;
        var row = TeklaBevelGrooveFeature.Receipt(id, "edge-preparation", "unsupported", NotPossibleCode,
            $"bevel `{id}` on plate `{PlateId}`, edge {edge}, is left out: {cause}; the edge stays square");
        row["parentId"] = PlateId;
        _leftOut.Add(row);
    }

    SortedDictionary<int, string> Causes(HashSet<int> active, bool forNativeCutters)
    {
        var causes = new SortedDictionary<int, string>();
        foreach (var z in Heights(active, FineDeviationMm))
        {
            var setbacks = Setbacks(active, z, ExactSetback);
            if (!AddUsedUpEdges(active, setbacks, causes)) AddBrokenOutline(active, setbacks, causes);
        }
        foreach (var edge in active)
        {
            if (causes.ContainsKey(edge)) continue;
            var hole = ReachedHole(active, edge);
            if (hole != null) causes[edge] = $"{hole.Name} reaches the steel it removes";
        }
        if (forNativeCutters)
            foreach (var edge in active)
            {
                if (causes.ContainsKey(edge)) continue;
                var problem = CutterProblem(active, edge);
                if (problem != null) causes[edge] = problem;
            }
        return causes;
    }

    bool AddUsedUpEdges(HashSet<int> active, double[] setbacks, SortedDictionary<int, string> causes)
    {
        var n = _points.Length;
        var found = false;
        for (var edge = 0; edge < n; edge++)
        {
            var change = EndShift(edge, setbacks) - StartShift(edge, setbacks);
            if (change >= -1e-9 || _length[edge] + change > MinEdgeMm) continue;
            found = true;
            int before = (edge + n - 1) % n, after = (edge + 1) % n;
            var culprits = new List<int>();
            // Each neighbour takes setback / sine off this edge, and its own setback takes the cotangents.
            if (active.Contains(before) && !Collinear(edge) && setbacks[before] / _sine[edge] > 1e-12)
                culprits.Add(before);
            if (active.Contains(after) && !Collinear(after) && setbacks[after] / _sine[after] > 1e-12)
                culprits.Add(after);
            if (active.Contains(edge) && setbacks[edge] * (Cotangent(edge) + Cotangent(after)) < -1e-12)
                culprits.Add(edge);
            foreach (var culprit in culprits)
                if (!causes.ContainsKey(culprit))
                    causes[culprit] = culprits.Count > 1
                        ? $"edge {edge} would be used up by the bevels that meet it"
                        : $"edge {edge} would be used up";
        }
        return found;
    }

    void AddBrokenOutline(HashSet<int> active, double[] setbacks, SortedDictionary<int, string> causes)
    {
        var section = Section(setbacks, out var owners);
        var count = section.Count;
        var bad = new HashSet<int>();
        for (var i = 0; i < count; i++)
        {
            if (!InsideOrOn(section[i], _points)) bad.Add(owners[i]);
            for (var j = i + 2; j < count; j++)
            {
                if (i == 0 && j == count - 1) continue;
                if (SegmentDistance(section[i], section[i + 1], section[j], section[(j + 1) % count]) > 1e-9) continue;
                bad.Add(owners[i]);
                bad.Add(owners[j]);
            }
        }
        if (bad.Count == 0) return;
        var n = _points.Length;
        var culprits = active.Where(bad.Contains).ToList();
        if (culprits.Count == 0)
            culprits = active.Where(edge => bad.Contains((edge + 1) % n) || bad.Contains((edge + n - 1) % n)).ToList();
        if (culprits.Count == 0) culprits = active.ToList();
        foreach (var culprit in culprits)
            if (!causes.ContainsKey(culprit))
                causes[culprit] = "the remaining plate outline would cross itself or leave the original outline";
    }

    PlateHole? ReachedHole(HashSet<int> active, int edge)
    {
        var faces = new List<double>();
        if (_byEdge[edge].Front != null) faces.Add(ThicknessMm);
        if (_byEdge[edge].Back != null) faces.Add(0);
        foreach (var z in faces)
        {
            var setbacks = Setbacks(active, z, ExactSetback);
            var removed = new[]
            {
                _points[edge],
                _points[(edge + 1) % _points.Length],
                EdgePoint(edge, _length[edge] + EndShift(edge, setbacks), setbacks[edge]),
                EdgePoint(edge, StartShift(edge, setbacks), setbacks[edge]),
            };
            var reached = _holes.FirstOrDefault(hole => hole.Reaches(removed));
            if (reached != null) return reached;
        }
        return null;
    }

    string? CutterProblem(HashSet<int> active, int edge)
    {
        var next = (edge + 1) % _points.Length;
        if (!SquareEndFits(edge, active.Contains((edge + _points.Length - 1) % _points.Length))
            || !SquareEndFits(next, active.Contains(next)))
            return "it ends at an inward corner that a Tekla cutter with square ends cannot follow exactly";
        foreach (var face in new[] { _byEdge[edge].Front, _byEdge[edge].Back })
        {
            if (face == null) continue;
            var setback = face.MaxSetbackMm;
            var low = -EndOverrun(edge, setback);
            var high = _length[edge] + EndOverrun(next, setback);
            var local = _points.Select(point =>
            {
                double du = point[0] - _points[edge][0], dv = point[1] - _points[edge][1];
                return new[]
                {
                    du * _along[edge][0] + dv * _along[edge][1],
                    du * _inward[edge][0] + dv * _inward[edge][1],
                };
            }).ToList();
            var touched = Math.Abs(SignedArea(Clip(local, low, high, -OverrunMm, setback)));
            var wanted = setback * _length[edge] + setback * setback / 2 * (StripSlope(edge) + StripSlope(next));
            if (Math.Abs(touched - wanted) > 0.01)
                return "a Tekla cutter that runs past the end of the edge would cut other steel of the plate";
        }
        return null;
    }

    // Outward corners leave room to run past. A straight joint ends square by definition, and so does an
    // inward right angle as long as the neighbour keeps its line.
    bool SquareEndFits(int corner, bool neighbourBevelled) =>
        _sine[corner] > 0 || Collinear(corner)
        || (Math.Abs(_cosine[corner]) <= CollinearSine && !neighbourBevelled);

    // How much longer the removed strip gets for each mm away from the edge, at an outward corner.
    double StripSlope(int corner) =>
        Collinear(corner) || _sine[corner] < 0 ? 0 : _cosine[corner] / _sine[corner];

    double EndOverrun(int corner, double setback) =>
        Collinear(corner) || _sine[corner] < 0 ? 0 : Math.Max(0, StripSlope(corner)) * setback + OverrunMm;

    TeklaBevelCutter Cutter(EdgePreparation preparation, PreparationFace face, bool front)
    {
        var edge = preparation.Edge;
        var low = -EndOverrun(edge, face.MaxSetbackMm);
        var high = _length[edge] + EndOverrun((edge + 1) % _points.Length, face.MaxSetbackMm);
        var middle = (low + high) / 2;
        var section = new List<double[]>();
        Add(-OverrunMm, 0);
        foreach (var point in face.Profile(PreparationFace.ArcDeviationMm)) Add(point[1], point[0]);
        Add(face.MaxSetbackMm, face.DepthMm + OverrunMm);
        Add(-OverrunMm, face.DepthMm + OverrunMm);
        return new TeklaBevelCutter(preparation.Id, front ? "front" : "back", high - low, section);

        void Add(double inward, double h)
        {
            var point = EdgePoint(edge, middle, inward);
            var fromMiddle = ThicknessMm / 2 - face.DepthMm + h;
            section.Add(new[] { point[0], point[1], front ? fromMiddle : -fromMiddle });
        }
    }

    List<double> Heights(HashSet<int> active, double deviation)
    {
        var heights = new List<double> { 0, ThicknessMm };
        foreach (var edge in active)
        {
            var preparation = _byEdge[edge];
            if (preparation.Front != null)
                heights.AddRange(preparation.Front.Profile(deviation)
                    .Select(point => ThicknessMm - preparation.Front.DepthMm + point[0]));
            if (preparation.Back != null)
                heights.AddRange(preparation.Back.Profile(deviation)
                    .Select(point => preparation.Back.DepthMm - point[0]));
        }
        return heights.Select(z => Math.Min(ThicknessMm, Math.Max(0, z))).Distinct().OrderBy(z => z).ToList();
    }

    IEnumerable<double> FaceHeights(EdgePreparation preparation)
    {
        if (preparation.Front != null)
        {
            yield return ThicknessMm;
            yield return ThicknessMm - preparation.Front.DepthMm;
        }
        if (preparation.Back != null)
        {
            yield return 0;
            yield return preparation.Back.DepthMm;
        }
    }

    double[] Setbacks(HashSet<int> active, double z, Func<PreparationFace, double, double> setback)
    {
        var result = new double[_points.Length];
        foreach (var edge in active)
        {
            var preparation = _byEdge[edge];
            var front = preparation.Front == null
                ? 0 : setback(preparation.Front, z - (ThicknessMm - preparation.Front.DepthMm));
            var back = preparation.Back == null ? 0 : setback(preparation.Back, preparation.Back.DepthMm - z);
            result[edge] = Math.Max(front, back);
        }
        return result;
    }

    static double ExactSetback(PreparationFace face, double h) => face.SetbackAt(h);

    // The cutter replaces an arc by straight pieces, so the expected body does the same.
    static double CutterSetback(PreparationFace face, double h)
    {
        if (h <= 0) return 0;
        var profile = face.Profile(PreparationFace.ArcDeviationMm);
        for (var i = 1; i < profile.Count; i++)
            if (h <= profile[i][0])
                return profile[i - 1][1] + (profile[i][1] - profile[i - 1][1])
                    * (h - profile[i - 1][0]) / (profile[i][0] - profile[i - 1][0]);
        return profile[profile.Count - 1][1];
    }

    bool Collinear(int corner) => Math.Abs(_sine[corner]) < CollinearSine;

    double Cotangent(int corner) => Collinear(corner) ? 0 : _cosine[corner] / _sine[corner];

    // Where the edge starts and ends along its own line once it and its neighbours have moved inward.
    double StartShift(int edge, double[] setbacks)
    {
        if (Collinear(edge)) return 0;
        var before = setbacks[(edge + _points.Length - 1) % _points.Length];
        return (before - setbacks[edge] * _cosine[edge]) / _sine[edge];
    }

    double EndShift(int edge, double[] setbacks)
    {
        var next = (edge + 1) % _points.Length;
        if (Collinear(next)) return 0;
        return (setbacks[edge] * _cosine[next] - setbacks[next]) / _sine[next];
    }

    double[] EdgePoint(int edge, double along, double inward) => new[]
    {
        _points[edge][0] + _along[edge][0] * along + _inward[edge][0] * inward,
        _points[edge][1] + _along[edge][1] * along + _inward[edge][1] * inward,
    };

    // The owner of a point is the edge that starts there; a step between two collinear edges belongs to the first.
    List<double[]> Section(double[] setbacks, out List<int> owners)
    {
        var section = new List<double[]>();
        owners = new List<int>();
        for (var edge = 0; edge < _points.Length; edge++)
        {
            section.Add(EdgePoint(edge, StartShift(edge, setbacks), setbacks[edge]));
            owners.Add(edge);
            var next = (edge + 1) % _points.Length;
            if (!Collinear(next) || Math.Abs(setbacks[edge] - setbacks[next]) <= 1e-9) continue;
            section.Add(EdgePoint(edge, _length[edge], setbacks[edge]));
            owners.Add(edge);
        }
        return section;
    }

    double SectionArea(double z) => Math.Abs(SignedArea(Section(Setbacks(_active, z, CutterSetback), out _)));

    internal static double SignedArea(IReadOnlyList<double[]> points)
    {
        double twice = 0;
        for (var i = 0; i < points.Count; i++)
        {
            var next = points[(i + 1) % points.Count];
            twice += (points[i][0] - points[0][0]) * (next[1] - points[0][1])
                   - (next[0] - points[0][0]) * (points[i][1] - points[0][1]);
        }
        return twice / 2;
    }

    static double LoopArea(IReadOnlyList<double[]> loop)
    {
        double x = 0, y = 0, z = 0;
        for (var i = 1; i + 1 < loop.Count; i++)
        {
            double ax = loop[i][0] - loop[0][0], ay = loop[i][1] - loop[0][1], az = loop[i][2] - loop[0][2];
            double bx = loop[i + 1][0] - loop[0][0], by = loop[i + 1][1] - loop[0][1], bz = loop[i + 1][2] - loop[0][2];
            x += ay * bz - az * by;
            y += az * bx - ax * bz;
            z += ax * by - ay * bx;
        }
        return Math.Sqrt(x * x + y * y + z * z) / 2;
    }

    // Sutherland-Hodgman against a box: right by area for a concave outline too, which is all that is asked of it.
    static List<double[]> Clip(List<double[]> polygon, double minX, double maxX, double minY, double maxY)
    {
        polygon = ClipAxis(polygon, 0, minX, 1);
        polygon = ClipAxis(polygon, 0, maxX, -1);
        polygon = ClipAxis(polygon, 1, minY, 1);
        return ClipAxis(polygon, 1, maxY, -1);
    }

    static List<double[]> ClipAxis(List<double[]> polygon, int axis, double limit, int keep) =>
        ClipWhere(polygon, point => keep * (point[axis] - limit));

    /// <summary>The part of a polygon where a linear function is not negative.</summary>
    internal static List<double[]> ClipWhere(List<double[]> polygon, Func<double[], double> inside)
    {
        var result = new List<double[]>();
        for (var i = 0; i < polygon.Count; i++)
        {
            var a = polygon[i];
            var b = polygon[(i + 1) % polygon.Count];
            double da = inside(a), db = inside(b);
            if (da >= 0) result.Add(a);
            if ((da > 0 && db < 0) || (da < 0 && db > 0))
            {
                var t = da / (da - db);
                result.Add(new[] { a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t });
            }
        }
        return result;
    }

    internal static bool InsideOrOn(double[] point, IReadOnlyList<double[]> polygon)
    {
        var inside = false;
        for (var i = 0; i < polygon.Count; i++)
        {
            var a = polygon[i];
            var b = polygon[(i + 1) % polygon.Count];
            if (PointDistance(point, a, b) <= 1e-6) return true;
            if ((a[1] > point[1]) != (b[1] > point[1])
                && point[0] < (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0])
                inside = !inside;
        }
        return inside;
    }

    static double PointDistance(double[] point, double[] a, double[] b)
    {
        double dx = b[0] - a[0], dy = b[1] - a[1];
        var square = dx * dx + dy * dy;
        var t = square <= 1e-18
            ? 0
            : Math.Max(0, Math.Min(1, ((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / square));
        return Distance(point, new[] { a[0] + dx * t, a[1] + dy * t });
    }

    internal static double SegmentDistance(double[] a, double[] b, double[] c, double[] d)
    {
        double ac = Side(a, b, c), ad = Side(a, b, d), ca = Side(c, d, a), cb = Side(c, d, b);
        if (((ac > 0 && ad < 0) || (ac < 0 && ad > 0)) && ((ca > 0 && cb < 0) || (ca < 0 && cb > 0))) return 0;
        return Math.Min(
            Math.Min(PointDistance(a, c, d), PointDistance(b, c, d)),
            Math.Min(PointDistance(c, a, b), PointDistance(d, a, b)));
    }

    static double Side(double[] a, double[] b, double[] p) =>
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);

    static double Distance(double[] a, double[] b)
    {
        double sum = 0;
        for (var i = 0; i < a.Length; i++) sum += (a[i] - b[i]) * (a[i] - b[i]);
        return Math.Sqrt(sum);
    }
}
