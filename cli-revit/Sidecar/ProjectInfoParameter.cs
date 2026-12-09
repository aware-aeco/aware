using System;
using System.Collections.Generic;

// Also embedded as source in the read-only script executed by the add-in.
internal static class ProjectInfoParameter
{
    internal static Dictionary<string, object?> Map(string name, string storageType, bool hasValue,
        Func<string?> readUnit, bool isShared, string? guid, Func<string?> readString,
        Func<int> readInteger, Func<double> readDouble, Func<long> readElementId)
    {
        object? value = hasValue ? storageType switch
        {
            "String" => readString(),
            "Integer" => readInteger(),
            "Double" => readDouble(),
            "ElementId" => readElementId(),
            _ => null,
        } : null;
        var parameter = new Dictionary<string, object?>
        {
            ["name"] = name,
            ["storageType"] = storageType,
            ["value"] = value,
            ["isShared"] = isShared,
        };
        if (isShared) parameter["guid"] = guid;
        if (hasValue && storageType == "Double" && readUnit() is string unit)
            parameter["unitTypeId"] = unit;
        return parameter;
    }
}
