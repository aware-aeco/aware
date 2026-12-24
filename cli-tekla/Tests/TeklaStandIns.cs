using System;

// The few Tekla types the bake script uses before it first reads the model, so its preflight can be
// compiled and run without Tekla. See BakeScenePreflightTests. Nothing here imitates the model itself.

namespace Tekla.Structures
{
    public static class TeklaStructuresSettings
    {
        public static bool GetAdvancedOption(string name, ref string value) => false;
    }
}

namespace Tekla.Structures.Model
{
    public sealed class Model
    {
        public bool GetConnectionStatus() => true;
    }
}

namespace Tekla.Structures.Geometry3d
{
    public class Point
    {
        public Point(double x, double y, double z) => (X, Y, Z) = (x, y, z);

        public double X { get; set; }
        public double Y { get; set; }
        public double Z { get; set; }
    }

    public sealed class Vector : Point
    {
        public Vector(double x, double y, double z) : base(x, y, z)
        {
        }
    }

    public static class Distance
    {
        public static double PointToPoint(Point a, Point b)
        {
            double x = a.X - b.X, y = a.Y - b.Y, z = a.Z - b.Z;
            return Math.Sqrt(x * x + y * y + z * z);
        }
    }
}

namespace Tekla.Structures.Solid
{
    // The script imports this namespace, so it has to exist.
    public static class NamespaceMarker
    {
    }
}
