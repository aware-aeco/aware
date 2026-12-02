"""Exact reference for the M0 fixtures. Standard library only, in Item coordinates."""

from dataclasses import dataclass
from fractions import Fraction as Q
from itertools import combinations
from math import ceil


ORIGIN = (0, 0, 0)
AXES = ((1, 0, 0), (0, 1, 0), (0, 0, 1))
SPACING = Q(1)
MAX_PROBES = 20_000
MAX_BOUNDARIES = 128


def add(a, b):
    return tuple(x + y for x, y in zip(a, b))


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def scale(vector, factor):
    return tuple(x * factor for x in vector)


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return tuple(a[i - 2] * b[i - 1] - a[i - 1] * b[i - 2] for i in range(3))


def det(a, b):
    return a[0] * b[1] - a[1] * b[0]


def edges(ring):
    return zip(ring, ring[1:] + ring[:1])


def area2(ring):
    return sum(det(a, b) for a, b in edges(ring))


def rect(x0, y0, x1, y1):
    return ((x0, y0), (x1, y0), (x1, y1), (x0, y1))


@dataclass(frozen=True)
class Prism:
    outer: tuple
    low: Q
    high: Q
    holes: tuple = ()
    origin: tuple = ORIGIN
    axes: tuple = AXES

    def point(self, coordinates):
        point = self.origin
        for axis, value in zip(self.axes, coordinates):
            point = add(point, scale(axis, value))
        return point

    def vertices(self):
        return (self.point((*p, z)) for ring in (self.outer, *self.holes)
                for p in ring for z in (self.low, self.high))

    def planes(self):
        normal = self.axes[2]
        for z in (self.low, self.high):
            yield (*normal, -dot(normal, self.point((0, 0, z))))
        for ring in (self.outer, *self.holes):
            for a, b in edges(ring):
                p = self.point((*a, self.low))
                q = self.point((*b, self.low))
                n = cross(sub(q, p), normal)
                yield (*n, -dot(n, p))

    def volume(self):
        return Q(abs(area2(self.outer)) - sum(abs(area2(h)) for h in self.holes), 2) * (
            self.high - self.low
        )

    def intervals(self, xy):
        """Clip the local 2D line against all rings and the local normal slab."""
        origin = tuple(dot(sub((*xy, 0), self.origin), axis) for axis in self.axes)
        direction = tuple(axis[2] for axis in self.axes)
        events = set()
        if direction[2]:
            events.update(Q(z - origin[2], direction[2]) for z in (self.low, self.high))
        elif not self.low < origin[2] < self.high:
            return ()

        for ring in (self.outer, *self.holes):
            for a, b in edges(ring):
                edge = sub(b, a)
                denominator = det(direction, edge)
                if denominator:
                    delta = sub(a, origin[:2])
                    edge_parameter = Q(det(delta, direction), denominator)
                    if 0 <= edge_parameter <= 1:
                        events.add(Q(det(delta, edge), denominator))

        occupied = []
        events = sorted(events)
        for a, b in zip(events, events[1:]):
            u, v, w = add(origin, scale(direction, (a + b) / 2))
            if (self.low < w < self.high and inside((u, v), self.outer)
                    and not any(inside((u, v), hole) for hole in self.holes)):
                if occupied and occupied[-1][1] == a:
                    occupied[-1] = (occupied[-1][0], b)
                else:
                    occupied.append((a, b))
        return tuple(occupied)


def inside(point, ring):
    x, y = point
    crossings = sum((ay > y) != (by > y) and
                    x < ax + Q((y - ay) * (bx - ax), by - ay)
                    for (ax, ay), (bx, by) in edges(ring))
    return crossings % 2 == 1


def difference(intervals, cuts):
    for low, high in cuts:
        retained = []
        for a, b in intervals:
            if high <= a or b <= low:
                retained.append((a, b))
            else:
                if a < low:
                    retained.append((a, low))
                if high < b:
                    retained.append((high, b))
        intervals = tuple(retained)
    return intervals


def height_function(plane):
    a, b, c, d = plane
    return tuple(Q(-value, c) for value in (a, b, d))


def subdivision(prisms, bounds):
    """Partition XY wherever any possible Z event can appear or change order."""
    x0, y0, x1, y1 = bounds
    planes = {p for prism in prisms for p in prism.planes()}
    heights = {height_function(p) for p in planes if p[2]}
    boundaries = {(a, b, d) for a, b, c, d in planes if not c}
    boundaries.update(sub(a, b) for a, b in combinations(heights, 2))
    boundaries.update(((1, 0, -x0), (1, 0, -x1), (0, 1, -y0), (0, 1, -y1)))

    def crosses_box(a, b, c):
        corners = [a * x + b * y + c for x in (x0, x1) for y in (y0, y1)]
        return min(corners) <= 0 <= max(corners)

    normalized = {tuple(Q(value, a or b) for value in (a, b, c))
                  for a, b, c in boundaries if (a or b) and crosses_box(a, b, c)}
    if len(normalized) > MAX_BOUNDARIES:
        raise ValueError(f"boundary budget exceeded: {len(normalized)}")
    graphs = sorted({(Q(-a, b), Q(-c, b)) for a, b, c in normalized if b})
    xs = {-c for a, b, c in normalized if not b}
    for (m, k), (n, j) in combinations(graphs, 2):
        if m != n:
            x = (j - k) / (m - n)
            if x0 < x < x1 and y0 <= m * x + k <= y1:
                xs.add(x)
    return sorted(xs), graphs, normalized


def ordinate(graph, x):
    return graph[0] * x + graph[1]


def cell_centroid(left, right, bottom, top):
    """Area and centroid of a trapezoid with vertical parallel sides."""
    corners = ((left, ordinate(bottom, left)), (right, ordinate(bottom, right)),
               (right, ordinate(top, right)), (left, ordinate(top, left)))
    weights = [det(a, b) for a, b in edges(corners)]
    twice_area = sum(weights)
    centroid = tuple(sum(w * (a[i] + b[i]) for w, (a, b) in zip(weights, edges(corners)))
                     / (3 * twice_area) for i in range(2))
    return twice_area / 2, centroid, corners


def build_reference(target, tools):
    tools = tuple(dict.fromkeys(tools))
    vertices = tuple(target.vertices())
    x0, y0 = (Q(min(p[i] for p in vertices)) - SPACING for i in range(2))
    x1, y1 = (Q(max(p[i] for p in vertices)) + SPACING for i in range(2))
    xs, graphs, boundaries = subdivision((target, *tools), (x0, y0, x1, y1))
    probes = {}

    def probe(xy):
        if xy not in probes:
            if len(probes) >= MAX_PROBES:
                raise ValueError(f"probe budget exceeded: {MAX_PROBES}")
            intervals = target.intervals(xy)
            for tool in tools:
                if not intervals:
                    break
                intervals = difference(intervals, tool.intervals(xy))
            probes[xy] = intervals
        return probes[xy]

    volume = Q(0)
    for left, right in zip(xs, xs[1:]):
        mid = (left + right) / 2
        ordered = sorted((g for g in graphs if y0 <= ordinate(g, mid) <= y1),
                         key=lambda g: ordinate(g, mid))
        for bottom, top in zip(ordered, ordered[1:]):
            area, centroid, corners = cell_centroid(left, right, bottom, top)
            # Event ordering is fixed in the cell, so total retained length is
            # affine in XY. Its value at the centroid integrates exactly.
            volume += area * sum(b - a for a, b in probe(centroid))
            for corner in set(corners):
                # One-sided vertex witnesses avoid lines coincident with faces.
                probe(add(scale(corner, Q(3, 4)), scale(centroid, Q(1, 4))))

    nx, ny = ceil((x1 - x0) / SPACING), ceil((y1 - y0) / SPACING)
    if nx * ny > MAX_PROBES:
        raise ValueError(f"regular grid budget exceeded: {nx * ny}")
    for i in range(nx):
        x = x0 + (x1 - x0) * Q(2 * i + 1, 2 * nx)
        for j in range(ny):
            y = y0 + (y1 - y0) * Q(2 * j + 1, 2 * ny)
            if all(a * x + b * y + c for a, b, c in boundaries):
                probe((x, y))
    return volume, probes
