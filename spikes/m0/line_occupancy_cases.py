"""Standalone M0 test driver. Run normally with the #872 wheel lock installed."""

from dataclasses import dataclass, replace
from math import isfinite
from pathlib import Path
from tempfile import TemporaryDirectory
from time import perf_counter

from OCP.Bnd import Bnd_Box
from OCP.BRep import BRep_Builder, BRep_Tool
from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut
from OCP.BRepBndLib import BRepBndLib
from OCP.BRepBuilderAPI import (BRepBuilderAPI_Copy, BRepBuilderAPI_MakeFace,
                               BRepBuilderAPI_MakePolygon, BRepBuilderAPI_MakeVertex,
                               BRepBuilderAPI_Transform)
from OCP.BRepCheck import BRepCheck_Analyzer
from OCP.BRepGProp import BRepGProp
from OCP.BRepPrimAPI import BRepPrimAPI_MakePrism
from OCP.GProp import GProp_GProps
from OCP.IFSelect import IFSelect_RetDone
from OCP.IntCurvesFace import IntCurvesFace_ShapeIntersector
from OCP.Precision import Precision
from OCP.STEPControl import STEPControl_AsIs, STEPControl_Reader, STEPControl_Writer
from OCP.TopAbs import (TopAbs_EDGE, TopAbs_FACE, TopAbs_IN, TopAbs_SHELL,
                        TopAbs_SOLID, TopAbs_VERTEX, TopAbs_WIRE)
from OCP.TopExp import TopExp
from OCP.TopoDS import TopoDS, TopoDS_Compound, TopoDS_Solid
from OCP.collections import IndexedMap_TopoDS_Shape_TopTools_ShapeMapHasher, List_TopoDS_Shape
from OCP.gp import gp_Dir, gp_Lin, gp_Pnt, gp_Trsf, gp_Vec

from line_occupancy import (AXES, ORIGIN, SPACING, Prism, Q, add, area2, build_reference,
                            rect, scale, sub)


EXTENT = 2 ** 14
POSITION = 1e-5
DEADLINE_MS = 30_000
TOPOLOGY = (TopAbs_SHELL, TopAbs_FACE, TopAbs_WIRE, TopAbs_EDGE, TopAbs_VERTEX)
SIDE = ((0, 1, 0), (0, 0, 1), (1, 0, 0))
# Rational right-handed frame at 36.87 degrees keeps all reference predicates exact.
TILT = ((Q(4, 5), 0, -Q(3, 5)), (0, 1, 0), (Q(3, 5), 0, Q(4, 5)))


@dataclass(frozen=True)
class Case:
    name: str
    target: Prism
    tools: tuple
    known_volume: int | None = None
    step: bool = False
    offset: tuple = ORIGIN
    axes: tuple = AXES
    wrong_pocket: Prism | None = None
    overcut: Prism | None = None


def box(x0, y0, z0, x1, y1, z1):
    return Prism(rect(x0, y0, x1, y1), z0, z1)


def cases():
    host = box(0, 0, 0, 12, 10, 8)
    side = Prism(rect(3, 2, 7, 6), -2, 14, axes=SIDE)
    pocket = box(2, 2, 5, 5, 5, 10)
    split = box(5, -2, -2, 7, 12, 10)
    strip = replace(split, outer=rect(2, -2, 10, 12))
    small = box(4, 3, 6, 6, 5, 10)
    second = replace(side, outer=rect(5, 4, 9, 7))
    tilted = Prism(((0, 0), (6, 0), (6, 2), (3, 2), (3, 6), (0, 6)), -4, 12,
                   holes=(rect(1, 3, 2, 5),), origin=(3, 2, 4), axes=TILT)
    u = Prism(((0, 0), (12, 0), (12, 10), (9, 10), (9, 4), (3, 4), (3, 10), (0, 10)),
              0, 8, holes=(rect(4, 1, 7, 3),))
    c = Prism(((0, 0), (12, 0), (12, 3), (4, 3), (4, 7), (12, 7), (12, 10), (0, 10)),
              0, 8, holes=(rect(1, 4, 3, 6),))
    star = Prism(((0, 4), (4, 3), (5, 0), (7, 3), (12, 4), (8, 6),
                  (10, 10), (6, 8), (2, 10), (3, 6)), -1, 9, holes=(rect(5, 4, 7, 6),))
    return (
        Case("side-through", host, (side,), 768, step=True),
        Case("side-flush", host, (replace(side, low=0, high=12),), 768),
        Case("equal-volume-shifted-pocket", host, (pocket,), 933,
             wrong_pocket=replace(pocket, origin=(2, 0, 0))),
        Case("side-blind", host, (replace(side, high=4),), 896),
        Case("empty-consumed", host, (box(-2, -2, -2, 14, 12, 10),), 0),
        Case("unchanged-missed", host, (box(14, 2, 2, 16, 5, 6),), 960),
        Case("unchanged-tangent", host, (box(12, 2, 2, 16, 5, 6),), 960),
        Case("thin-retained-strip", host, (strip,), 320,
             overcut=replace(strip, outer=rect(-2, -2, 10, 12))),
        Case("minimum-pocket-2mm", host, (small,), 952),
        Case("enclosed-cavity", host, (box(3, 2, 2, 8, 7, 6),), 860, step=True),
        Case("split-two-solids", host, (split,), 800),
        Case("tilted-holed-L", host, (tilted,), step=True),
        Case("holed-U-target", u, (box(5, 1, 4, 8, 5, 10),)),
        Case("holed-C-target", c, (box(2, 5, 4, 6, 8, 10),)),
        Case("holed-star-tool", box(-2, -2, 0, 14, 12, 8), (star,)),
        Case("rotated-world-at-1km", host, (side,), 768,
             offset=(1_000_000, -1_000_000, 0), axes=TILT),
        Case("rotated-world-at-5km", host, (tilted,), offset=(5_000_000, 0, -5_000_000),
             axes=TILT, step=True),
        Case("overlap-side-first", host, (side, second), 672),
        Case("overlap-side-second", host, (second, side), 672),
        Case("64-redundant-tools", host, (side,) * 64, 768),
    )


def xyz(values):
    return tuple(map(float, values))


class Placement:
    def __init__(self, case):
        self.case = case
        # Rotate and anchor before ever rounding coordinates to double. The
        # world origin is carried separately from the operand coordinates.
        points = [self.rotate(p) for prism in (case.target, *case.tools) for p in prism.vertices()]
        self.anchor = tuple(Q(min(p[i] for p in points) + max(p[i] for p in points), 2)
                            for i in range(3))

    def rotate(self, point):
        return tuple(sum(axis[i] * value for axis, value in zip(self.case.axes, point))
                     for i in range(3))

    def point(self, point, recenter=True):
        rotated = self.rotate(point)
        return gp_Pnt(*xyz(sub(rotated, self.anchor) if recenter else add(rotated, self.case.offset)))


def require(condition, message):
    if not condition:
        raise ValueError(message)


def mapped(shape, kind):
    entries = IndexedMap_TopoDS_Shape_TopTools_ShapeMapHasher()
    TopExp.MapShapes_s(shape, kind, entries)
    return [entries.FindKey(i) for i in range(1, entries.Extent() + 1)]


def volume(shape):
    props = GProp_GProps()
    BRepGProp.VolumeProperties_s(shape, props, 1e-12, False, False)
    return props.Mass()


def checked_volume(actual, expected):
    target = float(expected)
    return isfinite(actual) and abs(actual - target) <= max(1e-9, 1e-9 * target)


def topology(shape):
    require(not shape.IsNull(), "null shape")
    solids = mapped(shape, TopAbs_SOLID)
    for kind in TOPOLOGY:
        require(len(mapped(shape, kind)) == sum(len(mapped(solid, kind)) for solid in solids),
                "stray or shared topology")
    if not solids:
        return 0.0
    require(BRepCheck_Analyzer(shape, True).IsValid(), "invalid BRep")
    for solid in solids:
        shells = mapped(solid, TopAbs_SHELL)
        signed = [volume(shell) for shell in shells]
        require(all(isfinite(v) and v != 0 for v in signed)
                and sum(v > 0 for v in signed) == 1 and sum(signed) > 0,
                "wrong shell orientation")
        for shell in shells:
            require(BRep_Tool.IsClosed_s(shell), "open shell")
            face_edges = [mapped(face, TopAbs_EDGE) for face in mapped(shell, TopAbs_FACE)]
            require(all(sum(any(edge.IsSame(member) for member in members) for members in face_edges) == 2
                        for edge in mapped(shell, TopAbs_EDGE)), "non-manifold shell")
    return volume(shape)


def assert_centred(shape):
    bounds = Bnd_Box()
    BRepBndLib.AddOptimal_s(shape, bounds, False, True)
    require(not bounds.IsVoid() and max(abs(v) for c in (bounds.CornerMin(), bounds.CornerMax()) for v in (c.X(), c.Y(), c.Z())) <= EXTENT, "uncentred operand")


def wire(points):
    polygon = BRepBuilderAPI_MakePolygon()
    for point in points:
        polygon.Add(point)
    polygon.Close()
    require(polygon.IsDone(), "ring construction failed")
    return polygon.Wire()


def make_prism(prism, placement, recenter=True):
    def ring_wire(ring, positive):
        if (area2(ring) > 0) != positive:
            ring = ring[::-1]
        return wire(placement.point(prism.point((*p, prism.low)), recenter) for p in ring)

    face = BRepBuilderAPI_MakeFace(ring_wire(prism.outer, True), True)
    for ring in prism.holes:
        face.Add(ring_wire(ring, False))
    require(face.IsDone() and BRepCheck_Analyzer(face.Face(), True).IsValid(), "invalid profile face")
    vector = placement.rotate(scale(prism.axes[2], prism.high - prism.low))
    result = BRepPrimAPI_MakePrism(face.Face(), gp_Vec(*xyz(vector)), True, True)
    require(result.IsDone(), "prism construction failed")
    shape = result.Shape()
    if recenter:
        require(checked_volume(topology(shape), prism.volume()), "operand volume disagrees with ring area")
    return shape


def cut_once(target, tool):
    operands, cutters = List_TopoDS_Shape(), List_TopoDS_Shape()
    a = BRepBuilderAPI_Copy(target).Shape()
    b = BRepBuilderAPI_Copy(tool).Shape()
    operands.Append(a)
    cutters.Append(b)
    operation = BRepAlgoAPI_Cut()
    operation.SetArguments(operands)
    operation.SetTools(cutters)
    operation.SetNonDestructive(True)
    operation.SetRunParallel(False)
    operation.SetFuzzyValue(0)
    require(operation.FuzzyValue() == Precision.Confusion_s() == 1e-7, "unexpected fuzzy floor")
    assert_centred(a)
    assert_centred(b)
    operation.Build()
    has_errors = getattr(operation, "HasErrors", lambda: False)
    require(operation.IsDone() and not has_errors(), "OCCT difference failed")
    shape = operation.Shape()
    topology(shape)
    return shape


def cut_all(target, tools):
    result = target
    for tool in tools:
        if not mapped(result, TopAbs_SOLID):
            break
        result = cut_once(result, tool)
    return result


def from_step(shape, path, expected):
    writer = STEPControl_Writer()
    require(writer.Transfer(shape, STEPControl_AsIs) == IFSelect_RetDone
            and writer.Write(str(path)) == IFSelect_RetDone, "STEP write failed")
    reader = STEPControl_Reader()
    require(reader.ReadFile(str(path)) == IFSelect_RetDone and reader.NbRootsForTransfer() == 1
            and reader.TransferRoots() == 1, "STEP read failed")
    imported = reader.OneShape()
    require(checked_volume(topology(imported), expected), "STEP operand volume mismatch")
    return imported


def verdict(shape, reference, placement):
    expected_volume, probes = reference
    try:
        actual = topology(shape)
    except ValueError as error:
        return f"topology: {error}"
    if not checked_volume(actual, expected_volume):
        return f"volume: {actual:.12g} vs {float(expected_volume):.12g}"
    if not mapped(shape, TopAbs_SOLID):
        return None if not any(probes.values()) else "occupancy: empty shape"

    intersector = IntCurvesFace_ShapeIntersector()
    intersector.Load(shape, Precision.Confusion_s())
    direction = gp_Dir(*xyz(placement.case.axes[2]))
    for (x, y), expected in probes.items():
        intersector.Perform(gp_Lin(placement.point((x, y, 0)), direction), -2 * EXTENT, 2 * EXTENT)
        if not intersector.IsDone():
            return f"intersection: failed at ({x}, {y})"
        count = intersector.NbPnt()
        if any(intersector.State(i) != TopAbs_IN for i in range(1, count + 1)):
            return f"boundary: ambiguous result crossing at ({x}, {y})"
        hits = sorted(intersector.WParameter(i) for i in range(1, count + 1))
        ends = [float(endpoint) for interval in expected for endpoint in interval]
        if (len(hits) != len(ends) or any(b - a <= POSITION for a, b in zip(hits, hits[1:]))
                or any(abs(a - b) > POSITION for a, b in zip(hits, ends))):
            return f"occupancy: ({x}, {y}) expected {ends}, observed {hits}"
    return None


def transform(shape, motion):
    result = BRepBuilderAPI_Transform(shape, motion, True)
    require(result.IsDone(), "mutation transform failed")
    return result.Shape()


def shifted(shape, vector):
    motion = gp_Trsf()
    motion.SetTranslation(gp_Vec(*xyz(vector)))
    return transform(shape, motion)


def compound(*shapes):
    builder, result = BRep_Builder(), TopoDS_Compound()
    builder.MakeCompound(result)
    for shape in shapes:
        builder.Add(result, shape)
    return result


def mutations(case, target, tool_shapes, result, placement, expected_volume):
    # Moving or scaling an empty set is an identity. Use the original solid
    # as the seed for those two corruptions of an expected empty result.
    seed = result if expected_volume else target
    yield ("shifted", shifted(seed, placement.rotate((0, 0, Q(3, 4)))),
           "occupancy:" if expected_volume else "volume:")
    motion = gp_Trsf()
    motion.SetScale(gp_Pnt(0, 0, 0), 1.125)
    yield "scaled", transform(seed, motion), "volume:"

    if expected_volume == case.target.volume():
        # There is no cut to omit in the unchanged controls.
        phantom = box(2, 2, 5, 5, 5, 10)
        yield "spurious-hole", cut_once(target, make_prism(phantom, placement)), "volume:"
    else:
        remaining = (shape for tool, shape in zip(case.tools, tool_shapes) if tool != case.tools[0])
        yield "missing-hole", cut_all(target, remaining), "volume:"

    triangle = wire(placement.point(p) for p in ((-2, -2, 0), (-1, -2, 0), (-1, -1, 0)))
    extra = BRepBuilderAPI_MakeFace(triangle, True)
    require(extra.IsDone(), "extra-face mutation failed")
    yield "extra-face", compound(result, extra.Face()), "topology:"

    if case.wrong_pocket:
        wrong = cut_once(target, make_prism(case.wrong_pocket, placement))
    elif expected_volume:
        wrong = shifted(result, placement.rotate((Q(3, 4), Q(1, 4), Q(1, 2))))
    else:
        # A nonempty valid solid cannot have zero volume.
        vertex = BRepBuilderAPI_MakeVertex(placement.point((1, 1, 1))).Vertex()
        wrong = compound(result, vertex)
    if expected_volume:
        require(checked_volume(topology(wrong), expected_volume), "wrong-place mutation changed volume")
        yield "equal-volume-wrong-place", wrong, "occupancy:"
    else:
        yield "zero-volume-stray-vertex", wrong, "topology:"

    if case.overcut:
        yield "retained-strip-removed", cut_once(target, make_prism(case.overcut, placement)), "volume:"
    if case.name == "enclosed-cavity":
        builder, inverted = BRep_Builder(), TopoDS_Solid()
        builder.MakeSolid(inverted)
        for shell in mapped(result, TopAbs_SHELL):
            builder.Add(inverted, shell.Reversed() if volume(shell) < 0 else shell)
        yield "inverted-cavity", inverted, "topology:"
    if 0 < expected_volume < case.target.volume():
        yield "incorrect-empty", compound(), "volume:"


def run_case(case, scratch):
    started = perf_counter()
    placement = Placement(case)
    target = make_prism(case.target, placement)
    tools = tuple(make_prism(tool, placement) for tool in case.tools)
    if case.offset != ORIGIN:
        uncentred = make_prism(case.target, placement, recenter=False)
        try:
            cut_once(uncentred, tools[0])
        except ValueError as error:
            require(str(error) == "uncentred operand", str(error))
        else:
            raise ValueError("disabled re-centring seam did not trip")
    if case.step:
        target = from_step(target, scratch / "target.step", case.target.volume())
        tools = tuple(from_step(shape, scratch / f"tool-{i}.step", tool.volume())
                      for i, (shape, tool) in enumerate(zip(tools, case.tools)))
    result = cut_all(target, tools)
    kernel_ms = (perf_counter() - started) * 1000
    reference = build_reference(case.target, case.tools)
    volume_exact, probes = reference
    if case.known_volume is not None:
        require(volume_exact == case.known_volume,
                f"reference volume {volume_exact} vs closed form {case.known_volume}")
    issue = verdict(result, reference, placement)
    baseline_ms = (perf_counter() - started) * 1000
    require(issue is None, f"correct result rejected: {issue}")
    mutations_started = perf_counter()
    rejected = []
    for name, corrupted, expected_prefix in mutations(case, target, tools, result, placement, volume_exact):
        issue = verdict(corrupted, reference, placement)
        # A wrong shape can put a boundary exactly on an otherwise regular ray.
        if (not case.wrong_pocket and expected_prefix == "occupancy:"
                and issue and issue.startswith("boundary:")):
            expected_prefix = "boundary:"
        require(issue and issue.startswith(expected_prefix),
                f"{name}: expected rejection by {expected_prefix}, observed {issue}")
        rejected.append(f"{name}={issue.split(':', 1)[0]}")

    mutation_ms = (perf_counter() - mutations_started) * 1000
    print(f"{case.name}: {len(probes)} rays, oracle_ms={baseline_ms - kernel_ms:.1f}, "
          f"baseline_ms={baseline_ms:.1f}, mutations_ms={mutation_ms:.1f}; "
          + ", ".join(rejected), flush=True)
    require(baseline_ms < DEADLINE_MS, f"baseline exceeded {DEADLINE_MS} ms")
    return len(rejected)


def main():
    fixtures = cases()
    require(len(fixtures) == len({case.name for case in fixtures}) == 20, "expected 20 unique cases")
    failures = []
    rejected = 0
    print(f"Grid spacing <= {SPACING} mm, plus exact cell centroids and one-sided vertex witnesses", flush=True)
    with TemporaryDirectory(prefix="m0-occupancy-") as directory:
        for case in fixtures:
            try:
                rejected += run_case(case, Path(directory))
            except Exception as error:
                failures.append(case.name)
                print(f"FAIL {case.name}: {error}", flush=True)
    if failures:
        raise SystemExit(f"FAIL {len(failures)}/20 cases: {', '.join(failures)}")
    require(rejected == 119, f"expected 119 mutation rejections, observed {rejected}")
    print(f"PASS 20/20 correct results, {rejected} mutations rejected")


if __name__ == "__main__":
    main()
