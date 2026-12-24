using System;
using System.Collections;
using System.Collections.Generic;
using System.Linq;

namespace AwareTekla;

/// <summary>The straight plates a section is made of. The top flange is on the section's +d side.</summary>
public enum MemberPart
{
    TopFlange,
    BottomFlange,
    Web,
}

/// <summary>
/// One flange or web. `Low` and `High` are measured through its thickness towards the front face, the
/// span across it. A web is joined where a flange ends it.
/// </summary>
internal sealed class MemberSlab
{
    internal MemberSlab(MemberPart part, double front, double low, double high, double[] span, bool[] joined)
    {
        Part = part;
        Front = front;
        Low = low;
        High = high;
        Span = span;
        Joined = joined;
    }

    internal MemberPart Part { get; }
    /// <summary>The section axis through the thickness: 0 is w, 1 is d.</summary>
    internal int Through => Part == MemberPart.Web ? 0 : 1;
    internal int Across => 1 - Through;
    /// <summary>The sign of the front face on that axis: outer face of a flange, +w side of a web.</summary>
    internal double Front { get; }
    internal double Low { get; }
    internal double High { get; }
    internal double ThicknessMm => High - Low;
    internal double[] Span { get; }
    internal bool[] Joined { get; }
    internal string Words => MemberSection.Words(Part);
}

/// <summary>The flanges and web of a member's section, or why it has none that can be bevelled.</summary>
public sealed class MemberSection
{
    readonly List<MemberSlab> _slabs = new();

    MemberSection(string shape, string? problem)
    {
        Shape = shape;
        Problem = problem;
    }

    public string Shape { get; }
    public string? Problem { get; }
    internal IReadOnlyList<MemberSlab> Slabs => _slabs;

    internal MemberSlab? Find(MemberPart part) => _slabs.FirstOrDefault(slab => slab.Part == part);

    /// <summary>The thickness of one part, or null when the section does not have it.</summary>
    public double? ThicknessMm(MemberPart part) => Find(part)?.ThicknessMm;

    /// <summary>Reads the section of a member record.</summary>
    public static MemberSection FromMember(IDictionary<string, object> member)
    {
        if (PreparationJson.Optional(member, "xsection") is not IDictionary<string, object> xsection)
            return new MemberSection("", "the member has no `xsection`, so it has no flange or web");
        var shape = PreparationJson.Optional(xsection, "shape") as string ?? "";
        if (shape is not ("i" or "channel" or "tee"))
            return new MemberSection(shape, $"a member with section shape `{shape}` has no flange or web that can be bevelled");
        PreparationJson.TryNumber(xsection, "d", out var d);
        PreparationJson.TryNumber(xsection, "bf", out var bf);
        PreparationJson.TryNumber(xsection, "tw", out var tw);
        PreparationJson.TryNumber(xsection, "tf", out var tf);
        if (shape == "tee" && !FillsEnvelope(member, bf, d)) return Unsound(shape);
        return FromExtents(shape, -bf / 2, bf / 2, -d / 2, d / 2, tw, tf);
    }

    /// <summary>The section between the given outer faces. A channel has its web on the -w side.</summary>
    internal static MemberSection FromExtents(
        string shape, double wLow, double wHigh, double dLow, double dHigh, double tw, double tf)
    {
        var flanges = shape == "tee" ? 1 : 2;
        // Written so that a size that is not a number is refused too.
        if (!(tw > 0 && tf > 0 && tw < wHigh - wLow && flanges * tf < dHigh - dLow)) return Unsound(shape);
        var section = new MemberSection(shape, null);
        section._slabs.Add(new MemberSlab(
            MemberPart.TopFlange, 1, dHigh - tf, dHigh, new[] { wLow, wHigh }, new[] { false, false }));
        if (flanges == 2)
            section._slabs.Add(new MemberSlab(
                MemberPart.BottomFlange, -1, -dLow - tf, -dLow, new[] { wLow, wHigh }, new[] { false, false }));
        var low = shape == "channel" ? wLow : (wLow + wHigh - tw) / 2;
        section._slabs.Add(new MemberSlab(
            MemberPart.Web, 1, low, low + tw,
            new[] { flanges == 2 ? dLow + tf : dLow, dHigh - tf }, new[] { flanges == 2, true }));
        return section;
    }

    internal static string Words(MemberPart part) => part switch
    {
        MemberPart.TopFlange => "top flange",
        MemberPart.BottomFlange => "bottom flange",
        _ => "web",
    };

    internal static MemberSection Refused(string shape, string problem) => new(shape, problem);

    static MemberSection Unsound(string shape) =>
        Refused(shape, $"the `xsection` sizes do not make a section of shape `{shape}`");

    static bool FillsEnvelope(IDictionary<string, object> member, double bf, double d) =>
        PreparationJson.Optional(member, "section") is IDictionary<string, object> section
        && Same(section, "w", bf) && Same(section, "d", d);

    static bool Same(IDictionary<string, object> section, string field, double size) =>
        PreparationJson.TryNumber(section, field, out var given)
        && Math.Abs(given - size) <= Math.Max(1e-6, 1e-9 * size);
}

/// <summary>One validated `endPreparations` record. `Front` is a flange's outer face, or the web's +w side.</summary>
public sealed class EndPreparation
{
    /// <summary>The least cosine between a stated plane's normal and the way out of the member.</summary>
    const double LeastOutward = 1e-3;

    EndPreparation(
        string id, bool atStart, MemberPart part, PreparationFace? front, PreparationFace? back,
        double[]? planeOrigin, double[]? planeNormal)
    {
        Id = id;
        AtStart = atStart;
        Part = part;
        Front = front;
        Back = back;
        PlaneOrigin = planeOrigin;
        PlaneNormal = planeNormal;
    }

    public string Id { get; }
    /// <summary>Whether it is at the member's `from` end.</summary>
    public bool AtStart { get; }
    public MemberPart Part { get; }
    public PreparationFace? Front { get; }
    public PreparationFace? Back { get; }
    internal double[]? PlaneOrigin { get; }
    /// <summary>Of unit length, out of the member.</summary>
    internal double[]? PlaneNormal { get; }

    internal string EndName => AtStart ? "start" : "end";
    internal PreparationFace? Side(bool front) => front ? Front : Back;
    internal bool IsAt(bool atStart, MemberPart part) => AtStart == atStart && Part == part;

    /// <summary>
    /// Reads a member's records in order. Every malformed one, and every second one on the same end and
    /// part, adds its ID and what is wrong to <paramref name="errors"/>.
    /// </summary>
    public static List<EndPreparation> ReadAll(
        IEnumerable<IDictionary<string, object>> records,
        double[] from,
        double[] to,
        MemberSection section,
        out List<KeyValuePair<string, string>> errors)
    {
        var read = new List<EndPreparation>();
        errors = new List<KeyValuePair<string, string>>();
        foreach (var record in records)
        {
            var id = PreparationJson.Optional(record, "id") as string ?? "";
            var problem = Read(record, id, from, to, section, out var preparation);
            if (problem == null && read.Any(other => other.IsAt(preparation!.AtStart, preparation.Part)))
                problem = $"part: already has a preparation on the {MemberSection.Words(preparation!.Part)} at the {preparation.EndName}";
            if (problem == null) read.Add(preparation!);
            else errors.Add(new KeyValuePair<string, string>(id, $"end preparation `{id}`: {problem}"));
        }
        return read;
    }

    static string? Read(
        IDictionary<string, object> record,
        string id,
        double[] from,
        double[] to,
        MemberSection section,
        out EndPreparation? preparation)
    {
        preparation = null;
        var unknown = PreparationJson.UnknownField(record, "id", "end", "part", "front", "back", "rootFaceMm", "plane");
        if (unknown != null) return $"unknown field `{unknown}`";
        var end = PreparationJson.Optional(record, "end") as string;
        if (end is not ("start" or "end")) return "end must be `start` or `end`";
        MemberPart part;
        switch (PreparationJson.Optional(record, "part") as string)
        {
            case "topFlange": part = MemberPart.TopFlange; break;
            case "bottomFlange": part = MemberPart.BottomFlange; break;
            case "web": part = MemberPart.Web; break;
            default: return "part must be `topFlange`, `bottomFlange` or `web`";
        }
        var steel = part == MemberPart.Web ? "web" : "flange";
        var problem = EdgePreparation.ReadSides(record, section.ThicknessMm(part), steel, out var front, out var back);
        if (problem != null) return problem;

        double[]? origin = null, normal = null;
        if (PreparationJson.Optional(record, "plane") is { } rawPlane)
        {
            problem = ReadPlane(rawPlane, end, from, to, out origin, out normal);
            if (problem != null) return "plane: " + problem;
        }
        preparation = new EndPreparation(id, end == "start", part, front, back, origin, normal);
        return null;
    }

    static string? ReadPlane(
        object raw, string end, double[] from, double[] to, out double[]? origin, out double[]? normal)
    {
        origin = null;
        normal = null;
        if (raw is not IDictionary<string, object> plane) return "must be an object";
        var unknown = PreparationJson.UnknownField(plane, "origin", "normal");
        if (unknown != null) return $"unknown field `{unknown}`";
        origin = PreparationJson.Vector(PreparationJson.Optional(plane, "origin"));
        if (origin == null) return "origin must be 3 finite numbers";
        var stated = PreparationJson.Vector(PreparationJson.Optional(plane, "normal"));
        if (stated == null) return "normal must be 3 finite numbers";
        var length = GrooveWeld.Length(stated);
        if (!(length > 1e-9)) return "normal must not have zero length";
        normal = GrooveWeld.Scale(stated, 1 / length);
        var outward = end == "start" ? GrooveWeld.Minus(from, to) : GrooveWeld.Minus(to, from);
        return GrooveWeld.Dot(normal, outward) <= LeastOutward * GrooveWeld.Length(outward)
            ? $"normal must point out of the member at its {end}"
            : null;
    }
}

/// <summary>
/// Decides which end preparations of one member can be made and describes the cuts. No Tekla reference,
/// so the tests run the same code as the bake. Member coordinates are [w, d, t], with t from `from`.
/// </summary>
public sealed class TeklaMemberEndPlan
{
    public const string EndNotCutCode = "end-not-cut";
    public const string WebInTheWayCode = "web-in-the-way";
    public const string ProfileDiffersCode = "profile-differs";
    public const string RootFilletCode = "root-fillet-left";
    public const string PartlyCutCode = "bevel-partly-cut";

    const double PlaneDistanceMm = 0.5;
    const double PlaneAngleDeg = 0.1;
    /// <summary>How far inside the steel a bevelled face is judged; less on a very shallow bevel.</summary>
    const double JustInsideMm = 0.01;
    const double TouchMm = 1e-6;
    /// <summary>A flange or web this short counts as used up.</summary>
    const double ShortestSlabMm = 1e-3;
    const double LeastRise = 1e-6;
    /// <summary>How far a cutter runs past the steel where it is free to do so.</summary>
    const double OverrunMm = 1;
    /// <summary>How far a square cutter end may miss a slanted one.</summary>
    const double SquareEndMm = 0.01;
    const double ProfileToleranceMm = 0.1;
    const double PointToleranceMm = 0.1;
    /// <summary>A bevel that box cuts take no more than this of is whole.</summary>
    const double LeastCutAwayMm3 = 1e-3;

    readonly double[] _from, _to;
    // The directions of w, d and t.
    readonly double[][] _axes;
    readonly double _length;
    readonly MemberSection _section;
    readonly List<IDictionary<string, object>> _cuts;
    readonly List<Bore> _bores;
    readonly List<EndPreparation> _all;
    readonly List<EndPreparation> _kept = new();
    readonly Dictionary<EndPreparation, RealEnd> _realEnds = new();
    readonly List<Dictionary<string, object>> _leftOut = new();

    // `forNativeCutters` also leaves out a bevel that a Tekla cutter cannot make exactly.
    public TeklaMemberEndPlan(
        string memberId,
        double[] from,
        double[] to,
        double[] rolledX,
        double[] rolledY,
        MemberSection section,
        IReadOnlyList<EndPreparation> preparations,
        IEnumerable<IDictionary<string, object>> operations,
        bool forNativeCutters)
    {
        MemberId = memberId;
        _from = from;
        _to = to;
        var run = GrooveWeld.Minus(to, from);
        _length = GrooveWeld.Length(run);
        _axes = new[] { rolledX, rolledY, GrooveWeld.Scale(run, 1 / _length) };
        _section = section;
        _all = preparations.ToList();
        var all = operations.ToList();
        _cuts = all.Where(operation => Text(operation, "kind") == "boolean-cut" && Text(operation, "targetId") == memberId)
            .ToList();
        _bores = Bores(all);
        foreach (var preparation in _all) Place(preparation);
        Resolve(forNativeCutters);
    }

    public string MemberId { get; }

    /// <summary>The preparations that are made, in scene order.</summary>
    public IReadOnlyList<EndPreparation> Kept => _kept;

    /// <summary>One `unsupported` receipt row for each preparation that cannot be made.</summary>
    public IReadOnlyList<Dictionary<string, object>> LeftOutRows => _leftOut;

    /// <summary>The rows of everything this bake does not make: what cannot be made and, while the writer is off, the rest.</summary>
    public IEnumerable<Dictionary<string, object>> RowsLeftOut(bool writerEnabled) => writerEnabled
        ? _leftOut
        : _leftOut.Concat(_kept.Select(one => TeklaBevelGrooveFeature.NotWrittenMemberEndRow(MemberId, one.Id)));

    internal EndPreparation? Find(string preparationId) => _all.FirstOrDefault(one => one.Id == preparationId);
    internal bool IsKept(EndPreparation preparation) => _kept.Contains(preparation);

    // ---- where the ends are ----

    /// <summary>A plane in member coordinates, its normal out of the member.</summary>
    sealed class EndPlane
    {
        internal EndPlane(double[] normal, double offset)
        {
            Normal = normal;
            Offset = offset;
        }

        internal double[] Normal { get; }
        internal double Offset { get; }
    }

    sealed class RealEnd
    {
        internal RealEnd(EndPlane plane, IReadOnlyList<MemberPart> covers, bool partlyCut)
        {
            Plane = plane;
            Covers = covers;
            PartlyCut = partlyCut;
        }

        internal EndPlane Plane { get; }
        /// <summary>The parts the box cuts end here; none at the member's own end.</summary>
        internal IReadOnlyList<MemberPart> Covers { get; }
        /// <summary>Whether a box cut takes a part of the bevel away.</summary>
        internal bool PartlyCut { get; }
    }

    /// <summary>The corners of a slab's end where a plane crosses it, in member coordinates.</summary>
    static double[][] EndCorners(MemberSlab slab, EndPlane plane)
    {
        var section = new EndSection(slab, plane);
        return new[]
        {
            (Y: slab.Low, Z: slab.Span[0]), (Y: slab.High, Z: slab.Span[0]),
            (Y: slab.High, Z: slab.Span[1]), (Y: slab.Low, Z: slab.Span[1]),
        }.Select(corner => section.Point(corner.Y, section.PlaneAt(corner.Y), corner.Z)).ToArray();
    }

    /// <summary>A box cut in member coordinates.</summary>
    sealed class BoxCut
    {
        readonly double[] _centre, _half;
        readonly double[][] _axes;

        internal BoxCut(double[] centre, double[][] axes, double[] half)
        {
            _centre = centre;
            _axes = axes;
            _half = half;
        }

        /// <summary>Its six faces as ends of the member.</summary>
        internal IEnumerable<EndPlane> Faces()
        {
            for (var index = 0; index < 3; index++)
                // The box's face looks into the steel that stays, the member's end out of it.
                foreach (var sign in new[] { -1, 1 })
                {
                    var normal = GrooveWeld.Scale(_axes[index], sign);
                    yield return new EndPlane(normal, GrooveWeld.Dot(normal, _centre) - _half[index]);
                }
        }

        /// <summary>
        /// Whether it goes no more than a limit past the bevelled face with these corners, on the side the
        /// outward direction points away from.
        /// </summary>
        internal bool StaysAt(double[][] corners, double[] outward, double limitMm) => Faces().Any(own =>
            GrooveWeld.Dot(own.Normal, outward) > TouchMm
            && corners.All(corner => GrooveWeld.Dot(own.Normal, corner) - own.Offset <= limitMm + TouchMm));

        /// <summary>What this box leaves of a piece, or null when it takes nothing.</summary>
        internal List<ConvexPiece>? Cut(ConvexPiece piece, out ConvexPiece taken)
        {
            var left = new List<ConvexPiece>();
            taken = piece;
            foreach (var face in Faces())
            {
                var (within, outside) = taken.Split(GrooveWeld.Scale(face.Normal, -1), -face.Offset);
                if (outside != null) left.Add(outside);
                if (within == null) return null;
                taken = within;
            }
            return left;
        }

        /// <summary>What this box takes of a piece, or null.</summary>
        internal ConvexPiece? Taken(ConvexPiece piece) => Cut(piece, out var taken) == null ? null : taken;
    }

    /// <summary>What all box cuts together leave of a piece, without parts no thicker than the tolerance.</summary>
    static List<ConvexPiece> LeftBy(IReadOnlyList<BoxCut> cuts, ConvexPiece piece, double toleranceMm)
    {
        var pieces = new List<ConvexPiece> { piece };
        foreach (var box in cuts)
            pieces = pieces.SelectMany(one =>
                box.Cut(one, out _)?.Where(part => part.WidthMm > toleranceMm) ?? new[] { one }).ToList();
        return pieces;
    }

    double[] Local(double[] world) => LocalDirection(GrooveWeld.Minus(world, _from));
    double[] LocalDirection(double[] world) => _axes.Select(axis => GrooveWeld.Dot(world, axis)).ToArray();

    double[] WorldDirection(double[] local) => Enumerable.Range(0, 3)
        .Select(i => _axes[0][i] * local[0] + _axes[1][i] * local[1] + _axes[2][i] * local[2]).ToArray();

    double[] World(double[] local)
    {
        var offset = WorldDirection(local);
        return new[] { _from[0] + offset[0], _from[1] + offset[1], _from[2] + offset[2] };
    }

    EndPlane SquareEnd(bool atStart) =>
        atStart ? new EndPlane(new[] { 0.0, 0, -1 }, 0) : new EndPlane(new[] { 0.0, 0, 1 }, _length);

    void Place(EndPreparation preparation)
    {
        if (_section.Problem != null)
        {
            LeaveOut(preparation, TeklaEdgePreparationPlan.NotPossibleCode, _section.Problem);
            return;
        }
        var slab = _section.Find(preparation.Part);
        if (slab == null)
        {
            LeaveOut(preparation, TeklaEdgePreparationPlan.NotPossibleCode,
                $"the section has no {MemberSection.Words(preparation.Part)}");
            return;
        }
        var problem = FindRealEnd(preparation, slab, out var real);
        if (problem != null)
        {
            LeaveOut(preparation, EndNotCutCode, problem);
            return;
        }
        _realEnds[preparation] = real!;
        _kept.Add(preparation);
    }

    // Returns why there is no steel to bevel. All box cuts of the member count together.
    string? FindRealEnd(EndPreparation preparation, MemberSlab slab, out RealEnd? real)
    {
        real = null;
        var cuts = BoxCuts().ToList();
        var problem = FindEndPlane(preparation, slab, cuts, out var plane, out var covers);
        if (problem != null) return problem;
        problem = FindBevelCut(preparation, slab, plane, cuts, out var partlyCut);
        if (problem == null) real = new RealEnd(plane, covers, partlyCut);
        return problem;
    }

    /// <summary>The corners of a bevelled face, moved into the steel: root, root, top, top.</summary>
    static double[][] BevelFace(EndSection section, List<double[]> curve, double inside)
    {
        double[] root = curve[0], top = curve[curve.Count - 1];
        return new[] { At(root, 0), At(root, 1), At(top, 1), At(top, 0) };

        double[] At(double[] point, int side) =>
            section.Point(point[0], point[1] + inside / section.Cos, section.Slab.Span[side]);
    }

    /// <summary>
    /// The box cuts that take more than this one bevel at a plane takes anyway. A box that makes the bevel
    /// too, or goes no more than the tolerance past it, is not one of them. A box can be one for the front
    /// bevel and not for the back one, so each side is asked by itself.
    /// </summary>
    static List<BoxCut> CutsBesides(
        EndSection section, List<double[]> curve, EndPlane plane, IEnumerable<BoxCut> cuts)
    {
        var corners = BevelFace(section, curve, 0);
        var across = ConvexPiece.Cross(
            GrooveWeld.Minus(corners[1], corners[0]), GrooveWeld.Minus(corners[3], corners[0]));
        var outward = GrooveWeld.Scale(across, GrooveWeld.Dot(across, plane.Normal) < 0 ? -1 : 1);
        var limit = Math.Min(PlaneDistanceMm, section.SetbackMm(curve[curve.Count - 1]) / 2);
        return cuts.Where(box => !box.StaysAt(corners, outward, limit)).ToList();
    }

    // Whether box cuts take a part of the bevel. Returns why there is no bevel when they take all of it. A
    // side whose slope has no face there is judged later, with its own cause.
    static string? FindBevelCut(
        EndPreparation preparation, MemberSlab slab, EndPlane plane, IReadOnlyList<BoxCut> cuts,
        out bool partlyCut)
    {
        partlyCut = false;
        var section = new EndSection(slab, plane);
        var left = false;
        foreach (var front in new[] { true, false })
        {
            if (preparation.Side(front) is not { } face) continue;
            if (section.Curve(face, front, out var curve) != null)
            {
                left = true;
                continue;
            }
            var others = CutsBesides(section, curve, plane, cuts);
            var depth = section.SetbackMm(curve[curve.Count - 1]);
            // Just inside the steel, where a box that only touches the bevelled face from outside is not.
            var corners = BevelFace(section, curve, Math.Min(JustInsideMm, depth / 100));
            var intoSteel = GrooveWeld.Minus(BevelFace(section, curve, PlaneDistanceMm)[0], corners[0]);
            var inner = ConvexPiece.Flat(corners);
            var tolerance = Math.Min(PlaneDistanceMm, inner.WidthMm / 2);
            // What is left of the bevelled face counts only with steel behind it that counts.
            if (!LeftBy(others, inner, tolerance)
                    .Any(part => LeftBy(others, part.Moved(intoSteel), tolerance).Count > 0))
            {
                partlyCut = true;
                continue;
            }
            left = true;
            // A box that goes no deeper than the tolerance takes nothing that counts.
            var deeper = ConvexPiece.Flat(BevelFace(section, curve, Math.Min(PlaneDistanceMm, depth / 2)));
            partlyCut |= others.Any(box => box.Taken(deeper) is { } taken && taken.WidthMm > tolerance);
        }
        return left ? null : $"a box cut has removed the {slab.Words} where the bevel would be";
    }

    /// <summary>
    /// The steel of a slab from the member's own end up to a plane. A cut takes steel away and never adds
    /// any, so a plane partly beyond the member ends nothing.
    /// </summary>
    ConvexPiece? Beyond(MemberSlab slab, EndPlane plane)
    {
        if (EndCorners(slab, plane).Any(point => point[2] < -PlaneDistanceMm || point[2] > _length + PlaneDistanceMm))
            return null;
        return ConvexPiece.Between(EndCorners(slab, SquareEnd(true)), EndCorners(slab, SquareEnd(false)))
            .Split(plane.Normal, plane.Offset).Above;
    }

    // The plane a slab really ends at, and the parts that the box cuts end there. The end's own plane is
    // used, not the stated one, so the bevel starts where the steel ends.
    string? FindEndPlane(
        EndPreparation preparation, MemberSlab slab, IReadOnlyList<BoxCut> cuts, out EndPlane plane,
        out IReadOnlyList<MemberPart> covers)
    {
        var origin = preparation.PlaneOrigin == null ? null : Local(preparation.PlaneOrigin);
        var normal = preparation.PlaneNormal == null ? null : LocalDirection(preparation.PlaneNormal);
        var outward = preparation.AtStart ? -1 : 1;
        var square = SquareEnd(preparation.AtStart);
        var atOwnEnd = origin == null || normal == null || FromStated(square) != null;
        plane = square;
        covers = Array.Empty<MemberPart>();
        if (atOwnEnd)
        {
            // Just inside the member, where a box that only touches the end from outside is not.
            var inside = new EndPlane(square.Normal, square.Offset - PlaneDistanceMm);
            // A box that makes either bevel does not end the member.
            var section = new EndSection(slab, square);
            var others = cuts.ToList();
            foreach (var front in new[] { true, false })
                if (preparation.Side(front) is { } face && section.Curve(face, front, out var curve) == null)
                    others = CutsBesides(section, curve, square, others);
            if (!IsGone(slab, ConvexPiece.Flat(EndCorners(slab, inside)), others)) return null;
        }
        var faces = (from box in cuts
                     from face in box.Faces()
                     let distance = FromStated(face)
                     where distance != null
                     let steel = Beyond(slab, face)
                     where steel != null && box.Taken(steel) != null
                     orderby distance
                     select face).ToList();
        if (faces.FirstOrDefault(face => Ends(slab, face)) is { } real)
        {
            plane = real;
            covers = _section.Slabs.Where(covered => Ends(covered, real)).Select(covered => covered.Part).ToList();
            return null;
        }
        if (atOwnEnd) return "a box cut has removed that end, and `plane` must say where the part ends now";
        return faces.Count == 0
            ? "its `plane` is neither the end of the member nor a face of a box cut there"
            : $"the box cuts do not remove the whole {slab.Words} from the member's end up to its `plane`";

        static bool IsGone(MemberSlab ended, ConvexPiece piece, IReadOnlyList<BoxCut> by) =>
            LeftBy(by, piece, Math.Min(PlaneDistanceMm, ended.ThicknessMm / 2)).Count == 0;

        bool Ends(MemberSlab ended, EndPlane face) => Beyond(ended, face) is { } steel && IsGone(ended, steel, cuts);

        // How far the stated plane is from this one, when it means this one.
        double? FromStated(EndPlane candidate)
        {
            if (origin == null || normal == null) return null;
            var cosine = Math.Max(-1, Math.Min(1, GrooveWeld.Dot(candidate.Normal, normal)));
            var distance = Math.Abs(GrooveWeld.Dot(candidate.Normal, origin) - candidate.Offset);
            return Math.Acos(cosine) * 180 / Math.PI <= PlaneAngleDeg + 1e-6
                && distance <= PlaneDistanceMm + TouchMm
                && candidate.Normal[2] * outward > TouchMm
                ? distance
                : null;
        }
    }

    IEnumerable<BoxCut> BoxCuts()
    {
        foreach (var cut in _cuts)
        {
            if (Tool(cut, "box") is not { } tool
                || PreparationJson.Optional(tool, "frame") is not IDictionary<string, object> frame
                || PreparationJson.Vector(PreparationJson.Optional(frame, "origin")) is not { } origin
                || Direction(PreparationJson.Optional(frame, "uDir")) is not { } u
                || Direction(PreparationJson.Optional(frame, "normal")) is not { } n
                || PreparationJson.Vector(PreparationJson.Optional(tool, "halfExtents")) is not { } half)
                continue;
            var v = new[] { n[1] * u[2] - n[2] * u[1], n[2] * u[0] - n[0] * u[2], n[0] * u[1] - n[1] * u[0] };
            yield return new BoxCut(Local(origin), new[] { u, v, n }.Select(LocalDirection).ToArray(), half);
        }
    }

    static string Text(IDictionary<string, object> record, string field) =>
        PreparationJson.Optional(record, field) as string ?? "";

    static IDictionary<string, object>? Tool(IDictionary<string, object> cut, string kind) =>
        PreparationJson.Optional(cut, "tool") is IDictionary<string, object> tool && Text(tool, "kind") == kind
            ? tool : null;

    static double[]? Direction(object? raw)
    {
        var vector = PreparationJson.Vector(raw);
        if (vector == null) return null;
        var length = GrooveWeld.Length(vector);
        return length > 1e-9 ? GrooveWeld.Scale(vector, 1 / length) : null;
    }

    // Where a slab ends: at its own preparation's plane, at a box cut that ends it too, or square.
    EndPlane PlaneOf(MemberSlab slab, bool atStart, IReadOnlyList<EndPreparation> active)
    {
        var here = active.Where(one => one.AtStart == atStart).ToList();
        var own = here.FirstOrDefault(one => one.Part == slab.Part)
            ?? here.FirstOrDefault(one => _realEnds[one].Covers.Contains(slab.Part));
        return own == null ? SquareEnd(atStart) : _realEnds[own].Plane;
    }

    // ---- one end in the section square to its root line ----

    /// <summary>
    /// A slab's end in the plane square to its root line: y runs through the thickness towards the front
    /// face, x into the member. The end may be sloped (tilt) and skewed (the direction of x).
    /// </summary>
    sealed class EndSection
    {
        readonly double _offset;

        internal EndSection(MemberSlab slab, EndPlane plane)
        {
            Slab = slab;
            var sin = plane.Normal[slab.Through] * slab.Front;
            double across = plane.Normal[slab.Across], along = plane.Normal[2];
            var flat = Math.Sqrt(across * across + along * along);
            // An end square to the slab keeps the stated depths to the last digit.
            (Cos, Sin) = Math.Abs(sin) < 1e-9 ? (1.0, 0.0) : (flat, sin);
            Inward = new[] { -across / flat, -along / flat };
            _offset = plane.Offset;
        }

        internal MemberSlab Slab { get; }
        /// <summary>The unit direction of x along the across axis and along the member.</summary>
        internal double[] Inward { get; }
        internal double Cos { get; }
        /// <summary>Positive when the end leans into the member towards the front face.</summary>
        internal double Sin { get; }

        internal double PlaneAt(double y) => (y * Sin - _offset) / Cos;

        /// <summary>How far the section point [y, x] is inside the end plane, square to it.</summary>
        internal double SetbackMm(double[] point) => (point[1] - PlaneAt(point[0])) * Cos;

        /// <summary>The section point at `z` on the across axis, in member coordinates.</summary>
        internal double[] Point(double y, double x, double z) => Local(y, z, (x - Inward[0] * z) / Inward[1]);

        internal double[] Direction(double y, double x) => Local(y, x * Inward[0], x * Inward[1]);

        /// <summary>The unit direction of the root line.</summary>
        internal double[] RootDirection => Local(0, Inward[1], -Inward[0]);

        /// <summary>Where the point at `x` and `z` is along the root line.</summary>
        internal double Along(double x, double z) => (z - x * Inward[0]) / Inward[1];

        /// <summary>The section point at a place along the root line, in member coordinates.</summary>
        internal double[] AlongRoot(double y, double x, double r) =>
            Local(y, r * Inward[1] + x * Inward[0], x * Inward[1] - r * Inward[0]);

        double[] Local(double y, double across, double t)
        {
            var point = new double[3];
            point[Slab.Through] = y * Slab.Front;
            point[Slab.Across] = across;
            point[2] = t;
            return point;
        }

        /// <summary>The root line's height, the way up from it to the bevelled face, that face and the other one.</summary>
        internal (double Root, double Up, double Limit, double Other) Levels(PreparationFace face, bool front) => front
            ? (Math.Max(Slab.High - face.DepthMm, Slab.Low), 1, Slab.High, Slab.Low)
            : (Math.Min(Slab.Low + face.DepthMm, Slab.High), -1, Slab.Low, Slab.High);

        /// <summary>The same slope measured along the end, which is longer than the thickness when it is tilted.</summary>
        internal PreparationFace AlongEnd(PreparationFace face) =>
            Cos == 1 ? face : new PreparationFace(face.Form, face.DepthMm / Cos, face.AngleDeg, face.RadiusMm);

        /// <summary>The point [y, x] at h along the end from the root line and s square to it.</summary>
        internal double[] OnSlope(PreparationFace face, bool front, double h, double s)
        {
            var (root, up, _, _) = Levels(face, front);
            return new[] { root + up * h * Cos - s * Sin, PlaneAt(root) + up * h * Sin + s * Cos };
        }

        /// <summary>
        /// The bevelled face as [y, x] points from its root line to the slab's face, where the slope is cut
        /// off or extended to; or why there is none.
        /// </summary>
        internal string? Curve(PreparationFace face, bool front, out List<double[]> curve)
        {
            curve = new List<double[]>();
            var (_, up, limit, other) = Levels(face, front);
            var slope = Math.Tan(face.AngleDeg * Math.PI / 180);
            var rise = Cos - up * slope * Sin;
            if (rise <= LeastRise)
                return $"on this sloped end its {(front ? "front" : "back")} face would never reach the surface of the {Slab.Words}";
            var stations = AlongEnd(face).Profile(PreparationFace.ArcDeviationMm);
            foreach (var station in stations)
            {
                var point = OnSlope(face, front, station[0], station[1]);
                if (curve.Count > 0 && Past(point) >= -TouchMm)
                {
                    var last = curve[curve.Count - 1];
                    var part = Math.Max(0, Math.Min(1, Past(last) / (Past(last) - Past(point))));
                    curve.Add(new[] { limit, last[1] + (point[1] - last[1]) * part });
                    break;
                }
                curve.Add(point);
            }
            var top = curve[curve.Count - 1];
            if (top[0] != limit)
            {
                var end = stations[stations.Count - 1];
                var more = -Past(top) / rise;
                curve.Add(new[] { limit, OnSlope(face, front, end[0] + more, end[1] + more * slope)[1] });
            }
            // Only a J, which starts square to a sloped end, can dip below its root line.
            foreach (var point in curve)
            {
                var beyond = (other - point[0]) * up;
                if (beyond > TouchMm)
                    return $"on this sloped end it would break through the other face of the {Slab.Words}";
                if (beyond > -TouchMm) point[0] = other;
            }
            return null;

            double Past(double[] point) => (point[0] - limit) * up;
        }

        /// <summary>The whole end from the back face to the front face.</summary>
        internal string? Chain(EndPreparation? preparation, out List<double[]> chain)
        {
            chain = new List<double[]>();
            string? problem = null;
            var back = new List<double[]> { new[] { Slab.Low, PlaneAt(Slab.Low) } };
            var front = new List<double[]> { new[] { Slab.High, PlaneAt(Slab.High) } };
            if (preparation?.Back != null) problem = Curve(preparation.Back, false, out back);
            if (problem == null && preparation?.Front != null) problem = Curve(preparation.Front, true, out front);
            if (problem != null) return problem;
            back.Reverse();
            foreach (var point in back.Concat(front))
                if (chain.Count == 0 || Math.Abs(point[0] - chain[chain.Count - 1][0]) > TouchMm
                    || Math.Abs(point[1] - chain[chain.Count - 1][1]) > TouchMm)
                    chain.Add(point);
            return null;
        }
    }

    EndSection SectionOf(EndPreparation preparation) =>
        new(_section.Find(preparation.Part)!, _realEnds[preparation].Plane);

    // ---- what fits ----

    sealed class Bore
    {
        internal Bore(string name, double[] centre, double[] axis, double diameterMm, double reachMm, bool endless)
        {
            Name = name;
            Centre = centre;
            Axis = axis;
            DiameterMm = diameterMm;
            ReachMm = reachMm;
            Endless = endless;
        }

        string Name { get; }
        double[] Centre { get; }
        double[] Axis { get; }
        double DiameterMm { get; }
        /// <summary>How far a cylinder cut runs along its axis from its centre; a bolt hole goes right through.</summary>
        double ReachMm { get; }
        bool Endless { get; }

        internal PlateHole? Through(MemberSlab slab)
        {
            var centre = InSlab(Centre);
            centre[2] -= (slab.Low + slab.High) / 2;
            return Endless
                ? PlateHole.FromBolt(Name, centre, InSlab(Axis), DiameterMm, slab.ThicknessMm)
                : PlateHole.FromCylinder(Name, centre, InSlab(Axis), DiameterMm, slab.ThicknessMm, ReachMm);

            double[] InSlab(double[] value) => new[] { value[slab.Across], value[2], value[slab.Through] * slab.Front };
        }
    }

    List<Bore> Bores(IReadOnlyList<IDictionary<string, object>> operations)
    {
        var bores = new List<Bore>();
        foreach (var operation in operations.Where(operation => Text(operation, "kind") == "bolt-array"))
            foreach (var instance in Records(operation, "instances"))
                foreach (var effect in Records(instance, "holeEffects"))
                    if (Text(effect, "targetId") == MemberId
                        && PreparationJson.Vector(PreparationJson.Optional(effect, "center")) is { } centre
                        && Direction(PreparationJson.Optional(effect, "axis")) is { } axis
                        && PreparationJson.TryNumber(effect, "diameterMm", out var diameter))
                        bores.Add(new Bore(Text(effect, "id"), Local(centre), LocalDirection(axis), diameter, 0, true));
        foreach (var cut in _cuts)
            if (Tool(cut, "cylinder") is { } tool
                && PreparationJson.Optional(tool, "axis") is IDictionary<string, object> run
                && PreparationJson.Vector(PreparationJson.Optional(run, "from")) is { } from
                && PreparationJson.Vector(PreparationJson.Optional(run, "to")) is { } to
                && Direction(GrooveWeld.Minus(to, from)) is { } axis
                && PreparationJson.TryNumber(tool, "diameterMm", out var diameter))
                bores.Add(new Bore(Text(cut, "id"), Local(from), LocalDirection(axis), diameter,
                    GrooveWeld.Length(GrooveWeld.Minus(to, from)), false));
        return bores;
    }

    static IEnumerable<IDictionary<string, object>> Records(IDictionary<string, object> record, string field) =>
        (PreparationJson.Optional(record, field) as IList)?.OfType<IDictionary<string, object>>()
        ?? Enumerable.Empty<IDictionary<string, object>>();

    void LeaveOut(EndPreparation preparation, string code, string cause)
    {
        _kept.Remove(preparation);
        var row = TeklaBevelGrooveFeature.Receipt(preparation.Id, "edge-preparation", "unsupported", code,
            $"end preparation `{preparation.Id}` cannot be made on the {MemberSection.Words(preparation.Part)} at the {preparation.EndName} of member `{MemberId}`: {cause}; the end is left square");
        row["parentId"] = MemberId;
        _leftOut.Add(row);
    }

    // One kind of cause at a time, because every omission can make another preparation possible again.
    void Resolve(bool forNativeCutters)
    {
        while (_kept.Count > 0)
        {
            var gone = Causes(one => SectionOf(one).Chain(one, out _));
            if (gone.Count == 0) gone = UsedUp();
            if (gone.Count == 0)
                gone = Causes(one => ReachedHole(one) is { } hole ? $"{hole.Name} reaches the steel it removes" : null);
            if (gone.Count == 0 && forNativeCutters) gone = Causes(CutterProblem);
            if (gone.Count == 0) return;
            foreach (var item in gone) LeaveOut(item.Key, TeklaEdgePreparationPlan.NotPossibleCode, item.Value);
        }
    }

    List<KeyValuePair<EndPreparation, string>> Causes(Func<EndPreparation, string?> cause) =>
        (from one in _kept
         let found = cause(one)
         where found != null
         select new KeyValuePair<EndPreparation, string>(one, found!)).ToList();

    // The ends move straight along the root line, so the two sides of a slab decide for all of it.
    bool LeavesSteel(MemberSlab slab, IReadOnlyList<EndPreparation> active)
    {
        var chains = new List<double[]>[2];
        var sections = new EndSection[2];
        for (var end = 0; end < 2; end++)
        {
            var atStart = end == 0;
            sections[end] = new EndSection(slab, PlaneOf(slab, atStart, active));
            var own = active.FirstOrDefault(one => one.IsAt(atStart, slab.Part));
            if (sections[end].Chain(own, out chains[end]) != null) return false;
        }
        return slab.Span.All(z =>
        {
            var lines = Enumerable.Range(0, 2).Select(end => chains[end]
                .Select(point => new[] { point[0], sections[end].Point(point[0], point[1], z)[2] }).ToList()).ToList();
            List<double[]> start = lines[0], finish = lines[1];
            if (finish[0][1] - start[0][1] <= ShortestSlabMm
                || finish[finish.Count - 1][1] - start[start.Count - 1][1] <= ShortestSlabMm)
                return false;
            for (var i = 1; i < start.Count; i++)
                for (var j = 1; j < finish.Count; j++)
                    if (TeklaEdgePreparationPlan.SegmentDistance(start[i - 1], start[i], finish[j - 1], finish[j]) <= 1e-9)
                        return false;
            return true;
        });
    }

    // The preparations of the first slab that would be used up: those impossible on their own, else those
    // that are only possible without each other.
    List<KeyValuePair<EndPreparation, string>> UsedUp()
    {
        var gone = new List<KeyValuePair<EndPreparation, string>>();
        var slab = _section.Slabs.FirstOrDefault(candidate => !LeavesSteel(candidate, _kept));
        if (slab == null) return gone;
        var involved = _kept.Where(one => one.Part == slab.Part).ToList();
        if (involved.Count == 0) involved = _kept.ToList();
        var cause = $"it would leave no steel between the two ends of the {slab.Words}";
        foreach (var one in involved.Where(one => !LeavesSteel(slab, new[] { one })))
            gone.Add(new KeyValuePair<EndPreparation, string>(one, cause));
        if (gone.Count > 0) return gone;
        foreach (var one in involved)
        {
            var others = involved.Where(other => other != one).Select(other => $"`{other.Id}`").ToList();
            gone.Add(new KeyValuePair<EndPreparation, string>(one,
                others.Count == 0 ? cause : $"{cause} together with {string.Join(", ", others)}"));
        }
        return gone;
    }

    PlateHole? ReachedHole(EndPreparation preparation)
    {
        var section = SectionOf(preparation);
        var slab = section.Slab;
        section.Chain(preparation, out var chain);
        var zones = chain.Where(point => point[1] - section.PlaneAt(point[0]) > TouchMm).Select(point =>
        {
            var plane = section.PlaneAt(point[0]);
            return new[]
            {
                At(plane, slab.Span[0]), At(plane, slab.Span[1]), At(point[1], slab.Span[1]), At(point[1], slab.Span[0]),
            };

            double[] At(double x, double z) => new[] { z, section.Point(point[0], x, z)[2] };
        }).ToList();
        return _bores.Select(bore => bore.Through(slab))
            .FirstOrDefault(hole => hole != null && zones.Any(hole.Reaches));
    }

    string? CutterProblem(EndPreparation preparation)
    {
        var section = SectionOf(preparation);
        foreach (var front in new[] { true, false })
        {
            if (preparation.Side(front) is not { } face) continue;
            var ring = Ring(preparation, face, front);
            // Between two flanges the cutter must end exactly on them, along its whole section.
            var slant = Math.Abs(section.Inward[0] / section.Inward[1])
                * (ring.Max(point => point[1]) - ring.Min(point => point[1]));
            if (section.Slab.Joined.Contains(true) && slant > SquareEndMm)
                return "a Tekla cutter with square ends cannot follow this sloped end up to the flange";
        }
        return null;
    }

    // ---- the cuts ----

    /// <summary>The cuts that make the kept bevels, in world coordinates: one for each side of each bevel.</summary>
    public IReadOnlyList<TeklaBevelCutter> Cutters =>
        (from one in _kept
         from front in new[] { true, false }
         where one.Side(front) != null
         select Cutter(one, one.Side(front)!, front)).ToList();

    // Past the outer face the ring has 1 mm to spare. At a flange's inner face it stops exactly, so the
    // web is never cut from the flange.
    List<double[]> Ring(EndPreparation preparation, PreparationFace face, bool front)
    {
        var section = SectionOf(preparation);
        section.Curve(face, front, out var ring);
        var (root, up, limit, _) = section.Levels(face, front);
        var outside = Math.Min(section.PlaneAt(root), section.PlaneAt(limit)) - OverrunMm;
        var top = ring[ring.Count - 1];
        if (StopsAtFace(preparation, front)) ring.Add(new[] { limit, outside });
        else
        {
            ring.Add(new[] { limit + up * OverrunMm, top[1] });
            ring.Add(new[] { limit + up * OverrunMm, outside });
        }
        ring.Add(new[] { root, outside });
        return ring;
    }

    static bool StopsAtFace(EndPreparation preparation, bool front) => preparation.Part != MemberPart.Web && !front;

    TeklaBevelCutter Cutter(EndPreparation preparation, PreparationFace face, bool front)
    {
        var section = SectionOf(preparation);
        var slab = section.Slab;
        var ring = Ring(preparation, face, front);
        double least = ring.Min(point => point[1]), most = ring.Max(point => point[1]);
        var ways = new double[2][];
        for (var end = 0; end < 2; end++)
            ways[end] = new[] { section.Along(least, slab.Span[end]), section.Along(most, slab.Span[end]) };
        // Along the root line the span may run backwards.
        int first = ways[0][0] <= ways[1][0] ? 0 : 1, last = 1 - first;
        var low = slab.Joined[first] ? ways[first].Max() : ways[first].Min() - OverrunMm;
        var high = slab.Joined[last] ? ways[last].Min() : ways[last].Max() + OverrunMm;
        return new TeklaBevelCutter(preparation.Id, front ? "front" : "back", high - low,
            ring.Select(point => World(section.AlongRoot(point[0], point[1], (low + high) / 2))).ToList());
    }

    /// <summary>The steel one kept preparation takes off a member without other cuts there.</summary>
    public double RemovedMm3(string preparationId)
    {
        var preparation = _kept.First(one => one.Id == preparationId);
        return new[] { true, false }.Sum(front =>
            preparation.Side(front) is { } face ? RemovedMm3(preparation, face, front) : 0);
    }

    double RemovedMm3(EndPreparation preparation, PreparationFace face, bool front)
    {
        var section = SectionOf(preparation);
        section.Curve(face, front, out var ring);
        var limit = section.Levels(face, front).Limit;
        ring.Add(new[] { limit, section.PlaneAt(limit) });
        return Math.Abs(TeklaEdgePreparationPlan.SignedArea(ring)) * RootLengthMm(section);
    }

    /// <summary>The part of `RemovedMm3` that the member's box cuts take away already.</summary>
    internal double CutAwayMm3(string preparationId)
    {
        var preparation = _kept.First(one => one.Id == preparationId);
        var section = SectionOf(preparation);
        var cuts = BoxCuts().ToList();
        double sum = 0;
        foreach (var front in new[] { true, false })
        {
            if (preparation.Side(front) is not { } face) continue;
            section.Curve(face, front, out var curve);
            for (var i = 1; i < curve.Count; i++)
            {
                double[] a = curve[i - 1], b = curve[i];
                var ring = new[] { a, new[] { a[0], section.PlaneAt(a[0]) }, new[] { b[0], section.PlaneAt(b[0]) }, b };
                var sides = section.Slab.Span
                    .Select(z => ring.Select(point => section.Point(point[0], point[1], z)).ToArray()).ToArray();
                var steel = ConvexPiece.Between(sides[0], sides[1]);
                sum += steel.VolumeMm3 - LeftBy(cuts, steel, 0).Sum(part => part.VolumeMm3);
            }
        }
        return sum;
    }

    /// <summary>The member as the viewer draws it: every slab between its two ends, less the kept bevels.</summary>
    internal double BodyMm3()
    {
        return _section.Slabs.Sum(slab =>
            slab.ThicknessMm * (slab.Span[1] - slab.Span[0]) * (MiddleOf(slab, false) - MiddleOf(slab, true)))
            - _kept.Sum(one => RemovedMm3(one.Id));

        // An end is flat, so the length along the middle of the slab is its mean length.
        double MiddleOf(MemberSlab slab, bool atStart)
        {
            var section = new EndSection(slab, PlaneOf(slab, atStart, _kept));
            var y = (slab.Low + slab.High) / 2;
            return section.Point(y, section.PlaneAt(y), (slab.Span[0] + slab.Span[1]) / 2)[2];
        }
    }

    static double RootLengthMm(EndSection section) =>
        (section.Slab.Span[1] - section.Slab.Span[0]) / Math.Abs(section.Inward[1]);

    // ---- the native part ----

    /// <summary>
    /// The same preparations on the profile Tekla really has, placed from its real outer faces. Points are
    /// vertices of the uncut native solid in world coordinates. What the real profile does not allow is in
    /// `LeftOutRows` of the result; a preparation already left out here is not repeated there.
    /// </summary>
    public TeklaMemberEndPlan OnNativeProfile(
        string profile,
        double flangeThicknessMm,
        double webThicknessMm,
        IReadOnlyList<double[]> solidPoints,
        IEnumerable<IDictionary<string, object>> operations,
        out List<Dictionary<string, object>> warnings)
    {
        warnings = new List<Dictionary<string, object>>();
        var section = NativeSection(profile, flangeThicknessMm, webThicknessMm, solidPoints);
        var all = operations.ToList();
        var tooDeep = new List<KeyValuePair<EndPreparation, string>>();
        foreach (var one in _kept)
        {
            if (section.Find(one.Part) is not { } real) continue;
            var authored = _section.Find(one.Part)!;
            var depth = (one.Front?.DepthMm ?? 0) + (one.Back?.DepthMm ?? 0);
            if (depth > real.ThicknessMm + ProfileToleranceMm)
            {
                tooDeep.Add(new KeyValuePair<EndPreparation, string>(one,
                    $"depth {PreparationJson.Text(depth)} is more than the {PreparationJson.Text(real.ThicknessMm)} mm the {real.Words} of the Tekla profile `{profile}` has"));
                continue;
            }
            var differences = new List<string>();
            Compare("thickness", authored.ThicknessMm, real.ThicknessMm);
            // A flange's inner face follows from its outer one; a web has two free faces.
            Compare(one.Part == MemberPart.Web ? "+w face" : "outer face", authored.High, real.High);
            if (differences.Count == 0) continue;
            var row = TeklaBevelGrooveFeature.Receipt(one.Id, "edge-preparation", "warning", ProfileDiffersCode,
                $"the {real.Words} of member `{MemberId}` differs between `xsection` and the Tekla profile `{profile}`: {string.Join("; ", differences)}; end preparation `{one.Id}` is cut on the Tekla profile");
            row["parentId"] = MemberId;
            warnings.Add(row);

            void Compare(string name, double wanted, double found)
            {
                if (Math.Abs(wanted - found) > ProfileToleranceMm)
                    differences.Add($"{name} {PreparationJson.Text(wanted)} mm in `xsection`, {PreparationJson.Text(found)} mm in Tekla");
            }
        }
        var native = new TeklaMemberEndPlan(MemberId, _from, _to, _axes[0], _axes[1], section,
            _kept.Where(one => tooDeep.All(item => item.Key != one)).ToList(), all, true);
        // The weld fit asks for every preparation by ID, also for one that is not made.
        native._all.Clear();
        native._all.AddRange(_all);
        foreach (var item in tooDeep)
            native.LeaveOut(item.Key, TeklaEdgePreparationPlan.NotPossibleCode, item.Value);
        warnings.RemoveAll(row => native._kept.All(one => one.Id != (string)row["id"]));
        return native;
    }

    MemberSection NativeSection(
        string profile, double flangeThicknessMm, double webThicknessMm, IReadOnlyList<double[]> solidPoints)
    {
        if (!(flangeThicknessMm > 0) || !(webThicknessMm > 0) || solidPoints.Count == 0)
            return MemberSection.Refused(_section.Shape, $"Tekla gives no flange and web thickness for profile `{profile}`");
        var points = solidPoints.Select(Local).ToList();
        var section = MemberSection.FromExtents(_section.Shape,
            points.Min(point => point[0]), points.Max(point => point[0]),
            points.Min(point => point[1]), points.Max(point => point[1]), webThicknessMm, flangeThicknessMm);
        return section.Problem == null
            ? section
            : MemberSection.Refused(_section.Shape, $"the sizes of the Tekla profile `{profile}` do not make a section of shape `{_section.Shape}`");
    }

    /// <summary>
    /// Compares the native part before and after one preparation's cuts. A fault is a cut in the wrong
    /// place or of the wrong size. Less steel removed than expected is a warning only: a cope or another
    /// cut may have taken it already. A bevel that box cuts take a part of is compared with what they leave
    /// of it, by volume alone, because its corners may be gone.
    /// </summary>
    public string? NativeDifference(
        string preparationId,
        double volumeBeforeMm3,
        double volumeAfterMm3,
        IReadOnlyList<double[]> solidPoints,
        out Dictionary<string, object>? warning)
    {
        warning = null;
        var preparation = _kept.First(one => one.Id == preparationId);
        var section = SectionOf(preparation);
        var cutAway = CutAwayMm3(preparationId);
        var whole = cutAway <= LeastCutAwayMm3;
        var expected = whole ? RemovedMm3(preparationId) : Math.Max(0, RemovedMm3(preparationId) - cutAway);
        var removed = volumeBeforeMm3 - volumeAfterMm3;
        var tolerance = Math.Max(1, 0.001 * expected);
        var said = $"end preparation `{preparationId}` removed {PreparationJson.Text(removed)} mm3 from member `{MemberId}` where {PreparationJson.Text(expected)} is expected";
        var nothing = removed <= Math.Min(tolerance, expected / 2) && (whole || expected > tolerance);
        if (nothing || removed > expected + tolerance + RootFilletMm3(preparation, section))
            return said;

        var points = solidPoints.Select(Local).ToList();
        foreach (var front in new[] { true, false })
        {
            if (!whole || preparation.Side(front) is not { } face) continue;
            section.Curve(face, front, out var curve);
            foreach (var end in new[] { curve[0], curve[curve.Count - 1] })
            {
                double[] near = section.Point(end[0], end[1], section.Slab.Span[0]);
                double[] far = section.Point(end[0], end[1], section.Slab.Span[1]);
                if (!points.Any(point => DistanceToSegment(point, near, far) <= PointToleranceMm))
                    return $"the {(front ? "front" : "back")} bevel of end preparation `{preparationId}` has no corner on its {(end == curve[0] ? "root line" : "outer line")} in member `{MemberId}`";
            }
        }
        if (removed < expected - tolerance)
        {
            warning = TeklaBevelGrooveFeature.Receipt(preparationId, "edge-preparation", "warning", PartlyCutCode,
                said + "; another cut or a rounding of the profile meets it");
            warning["parentId"] = MemberId;
        }
        return null;
    }

    // A web cutter's spare 1 mm lies in the root fillet, so this is the most it can take there.
    double RootFilletMm3(EndPreparation preparation, EndSection section)
    {
        if (preparation.Part != MemberPart.Web) return 0;
        return new[] { true, false }.Sum(front =>
        {
            if (preparation.Side(front) is not { } face) return 0;
            section.Curve(face, front, out var curve);
            var top = curve[curve.Count - 1];
            return OverrunMm * (top[1] - section.PlaneAt(top[0]) + OverrunMm) * RootLengthMm(section);
        });
    }

    static double DistanceToSegment(double[] point, double[] a, double[] b)
    {
        var run = GrooveWeld.Minus(b, a);
        var part = GrooveWeld.Dot(GrooveWeld.Minus(point, a), run) / GrooveWeld.Dot(run, run);
        var nearest = GrooveWeld.Scale(run, Math.Max(0, Math.Min(1, part)));
        return GrooveWeld.Length(GrooveWeld.Minus(GrooveWeld.Minus(point, a), nearest));
    }

    // ---- what the reader should know ----

    /// <summary>
    /// Warnings for the bevels that are made: the web in their way, a part that a box cut takes, and steel
    /// left in the root fillet.
    /// </summary>
    public IReadOnlyList<Dictionary<string, object>> Warnings()
    {
        var rows = new List<Dictionary<string, object>>();
        foreach (var one in _kept)
        {
            var words = MemberSection.Words(one.Part);
            if (one.Part != MemberPart.Web && one.Back != null)
                Add(WebInTheWayCode,
                    $"end preparation `{one.Id}` bevels the inner face of the {words}, and the web crosses that face: the web is left uncut, so the bevel cannot be cut or welded there without an access hole");
            if (_realEnds[one].PartlyCut)
                Add(PartlyCutCode,
                    $"a box cut removes a part of the bevel of end preparation `{one.Id}` on the {words} at the {one.EndName} of member `{MemberId}`");
            if (one.Part == MemberPart.Web || one.Back != null)
                Add(RootFilletCode,
                    $"end preparation `{one.Id}` leaves the steel of the root fillet between web and flange of member `{MemberId}` beside its cut on the {words}");

            void Add(string code, string message)
            {
                var row = TeklaBevelGrooveFeature.Receipt(one.Id, "edge-preparation", "warning", code, message);
                row["parentId"] = MemberId;
                rows.Add(row);
            }
        }
        return rows;
    }

    /// <summary>A warning when a weld that names one of this member's flange preparations runs through the web.</summary>
    public Dictionary<string, object>? WebInTheWay(GrooveWeld weld)
    {
        const double leastCrossingMm = 0.1, leastOverlapMm2 = 1e-3;
        if (!_kept.Any(one => one.Part != MemberPart.Web && weld.PreparationIds.Contains(one.Id))) return null;
        var web = _section.Find(MemberPart.Web)!;
        var ends = new[] { PlaneOf(web, true, _kept), PlaneOf(web, false, _kept) };
        var bodies = weld.SectionBodies();
        double crossing = 0, volume = 0;
        foreach (var segment in weld.Segments)
        {
            var run = LocalDirection(segment.Direction);
            if (Math.Abs(run[0]) < 0.5) continue;
            var start = Local(segment.Start);
            double one = (web.Low - start[0]) / run[0], other = (web.High - start[0]) / run[0];
            var from = Math.Max(0, Math.Min(one, other));
            var to = Math.Min(segment.LengthMm, Math.Max(one, other));
            if (to - from <= leastCrossingMm) continue;
            var middle = GrooveWeld.Minus(start, GrooveWeld.Scale(run, -(from + to) / 2));
            var across = LocalDirection(segment.Across);
            var into = LocalDirection(segment.Into);
            var area = bodies.Sum(body =>
            {
                var ring = Clip(body, point => point[1] - web.Span[0]);
                ring = Clip(ring, point => web.Span[1] - point[1]);
                foreach (var end in ends) ring = Clip(ring, point => end.Offset - GrooveWeld.Dot(end.Normal, point));
                return ring.Count < 3 ? 0 : Math.Abs(TeklaEdgePreparationPlan.SignedArea(ring));
            });
            if (area <= leastOverlapMm2) continue;
            crossing += to - from;
            volume += area * (to - from);

            List<double[]> Clip(List<double[]> ring, Func<double[], double> inside) =>
                TeklaEdgePreparationPlan.ClipWhere(ring, point => inside(new[]
                {
                    middle[0] + across[0] * point[0] + into[0] * point[1],
                    middle[1] + across[1] * point[0] + into[1] * point[1],
                    middle[2] + across[2] * point[0] + into[2] * point[1],
                }));
        }
        if (!(volume > 0)) return null;
        var invariant = System.Globalization.CultureInfo.InvariantCulture;
        return TeklaBevelGrooveFeature.Receipt(weld.Id, "weld", "warning", WebInTheWayCode,
            $"the weld runs through the web of member `{MemberId}` over {crossing.ToString("0.0", invariant)} mm ({volume.ToString("0", invariant)} mm3 of overlap): it needs an access hole, a backing bar, or a separate weld on each side of the web");
    }

    // ---- for the weld fit ----

    /// <summary>Unit directions of a prepared end in the world: along its root line, into the member square to the end, and along the end towards the front face.</summary>
    internal (double[] Along, double[] Inward, double[] Up) Directions(EndPreparation preparation)
    {
        var section = SectionOf(preparation);
        return (WorldDirection(section.RootDirection), WorldDirection(section.Direction(-section.Sin, section.Cos)),
            WorldDirection(section.Direction(section.Cos, section.Sin)));
    }

    /// <summary>A bevelled face as a weld sees it: its depth measured along the end.</summary>
    internal PreparationFace? FaceAlongEnd(EndPreparation preparation, bool front) =>
        preparation.Side(front) is { } face ? SectionOf(preparation).AlongEnd(face) : null;

    /// <summary>The two ends of the line at `h` above a bevelled face's root line, in the world.</summary>
    internal double[][] SlopeLine(EndPreparation preparation, bool front, double h)
    {
        var section = SectionOf(preparation);
        var face = preparation.Side(front)!;
        var point = section.OnSlope(face, front, h, section.AlongEnd(face).SetbackAt(h));
        return section.Slab.Span.Select(z => World(section.Point(point[0], point[1], z))).ToArray();
    }
}

/// <summary>A convex piece of steel: the faces of a solid, or the one face of a flat polygon.</summary>
sealed class ConvexPiece
{
    const double TouchMm = 1e-6;

    readonly List<double[][]> _faces;

    ConvexPiece(List<double[][]> faces) => _faces = faces;

    internal static ConvexPiece Flat(params double[][] corners) => new(new List<double[][]> { corners });

    internal ConvexPiece Moved(double[] by) => new(_faces.Select(face =>
        face.Select(point => new[] { point[0] + by[0], point[1] + by[1], point[2] + by[2] }).ToArray()).ToList());

    /// <summary>The solid between two flat rings with the same number of corners.</summary>
    internal static ConvexPiece Between(double[][] near, double[][] far)
    {
        var faces = new List<double[][]> { near, far };
        for (var i = 0; i < near.Length; i++)
        {
            var next = (i + 1) % near.Length;
            faces.Add(new[] { near[i], near[next], far[next], far[i] });
        }
        return new ConvexPiece(faces);
    }

    /// <summary>The parts below and above the plane `normal · p = offset`. A flat piece in the plane is below.</summary>
    internal (ConvexPiece? Below, ConvexPiece? Above) Split(double[] normal, double offset)
    {
        var (low, high) = Extent(normal);
        if (high - offset <= TouchMm) return (this, null);
        if (low - offset >= -TouchMm) return (null, this);
        return (Part(normal, offset), Part(GrooveWeld.Scale(normal, -1), -offset));
    }

    // The part below a plane that crosses the piece.
    ConvexPiece Part(double[] normal, double offset)
    {
        var faces = new List<double[][]>();
        var onPlane = new List<double[]>();
        foreach (var face in _faces)
        {
            var kept = new List<double[]>();
            for (var i = 0; i < face.Length; i++)
            {
                double[] point = face[i], next = face[(i + 1) % face.Length];
                double here = Height(point), there = Height(next);
                if (here <= 0) kept.Add(point);
                if (here == 0) onPlane.Add(point);
                if (here * there >= 0) continue;
                var crossing = GrooveWeld.Minus(point, GrooveWeld.Scale(GrooveWeld.Minus(point, next), here / (here - there)));
                kept.Add(crossing);
                onPlane.Add(crossing);
            }
            if (kept.Count >= 3) faces.Add(kept.ToArray());
        }
        if (_faces.Count > 1 && RingAround(onPlane, normal) is { } cap) faces.Add(cap);
        return new ConvexPiece(faces);

        double Height(double[] point)
        {
            var height = GrooveWeld.Dot(normal, point) - offset;
            return Math.Abs(height) <= TouchMm ? 0 : height;
        }
    }

    /// <summary>Its least extent square to one of its faces, or to one of the edges of a flat piece.</summary>
    internal double WidthMm
    {
        get
        {
            var directions = _faces.Count > 1 ? _faces.Select(face => Unit(TwiceArea(face))) : EdgeNormals(_faces[0]);
            return directions.Where(direction => direction != null).Select(direction =>
            {
                var (low, high) = Extent(direction!);
                return high - low;
            }).DefaultIfEmpty(0).Min();
        }
    }

    internal double VolumeMm3
    {
        get
        {
            var points = _faces.SelectMany(face => face).ToList();
            var middle = Middle(points);
            return _faces.Sum(face =>
                Math.Abs(GrooveWeld.Dot(TwiceArea(face), GrooveWeld.Minus(face[0], middle)))) / 6;
        }
    }

    (double Low, double High) Extent(double[] direction)
    {
        var places = _faces.SelectMany(face => face).Select(point => GrooveWeld.Dot(direction, point)).ToList();
        return (places.Min(), places.Max());
    }

    static IEnumerable<double[]?> EdgeNormals(double[][] face)
    {
        var normal = Unit(TwiceArea(face));
        if (normal == null) yield break;
        for (var i = 0; i < face.Length; i++)
            if (Unit(GrooveWeld.Minus(face[(i + 1) % face.Length], face[i])) is { } edge)
                yield return Unit(Cross(normal, edge));
    }

    // Along the normal of a flat ring.
    static double[] TwiceArea(double[][] ring)
    {
        var sum = new double[3];
        for (var i = 1; i < ring.Length; i++)
            sum = GrooveWeld.Minus(sum,
                Cross(GrooveWeld.Minus(ring[i], ring[0]), GrooveWeld.Minus(ring[i - 1], ring[0])));
        return sum;
    }

    /// <summary>The corners of a convex face, given in any order, as a ring around its normal.</summary>
    static double[][]? RingAround(List<double[]> points, double[] normal)
    {
        var corners = new List<double[]>();
        foreach (var point in points)
            if (corners.All(known => GrooveWeld.Length(GrooveWeld.Minus(known, point)) > TouchMm))
                corners.Add(point);
        if (corners.Count < 3) return null;
        var middle = Middle(corners);
        if (Unit(GrooveWeld.Minus(corners[0], middle)) is not { } u) return null;
        var v = Cross(normal, u);
        return corners.OrderBy(point =>
        {
            var arm = GrooveWeld.Minus(point, middle);
            return Math.Atan2(GrooveWeld.Dot(arm, v), GrooveWeld.Dot(arm, u));
        }).ToArray();
    }

    static double[] Middle(List<double[]> points) =>
        Enumerable.Range(0, 3).Select(axis => points.Average(point => point[axis])).ToArray();

    static double[]? Unit(double[] vector)
    {
        var length = GrooveWeld.Length(vector);
        return length > 1e-9 ? GrooveWeld.Scale(vector, 1 / length) : null;
    }

    internal static double[] Cross(double[] a, double[] b) => new[]
    {
        a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0],
    };
}
