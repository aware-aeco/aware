using System.Text.Json.Nodes;

namespace AwareRevit.Sidecar.Verbs;

internal static class ProjectInfo
{
    internal const string Verb = "project-info-get";

    internal static JsonObject BuildRequest(JsonNode? input) => new()
    {
        ["version"] = input?["version"]?.DeepClone(),
        ["host_pid"] = input?["host_pid"]?.DeepClone(),
        ["transaction"] = "none",
        ["code"] = Code,
    };

    internal static void NormalizeReceipt(JsonObject receipt, string verb)
    {
        if (verb != Verb) return;
        receipt["verb"] = verb;
        receipt.Remove("delivered_at");
    }

    public static async Task<int> RunAsync(JsonNode? input)
    {
        using var buffer = new StringWriter();
        var originalOut = Console.Out;
        Console.SetOut(buffer);
        int exit;
        try { exit = await Exec.RunAsync(BuildRequest(input)); }
        finally { Console.SetOut(originalOut); }

        var receipt = JsonNode.Parse(buffer.ToString())!.AsObject();
        NormalizeReceipt(receipt, Verb);
        Console.WriteLine(receipt.ToJsonString());
        return exit;
    }

    private static readonly string Code = BuildCode();

    private static string BuildCode()
    {
        using var source = typeof(ProjectInfo).Assembly.GetManifestResourceStream("ProjectInfoParameter.cs")
            ?? throw new InvalidOperationException("Missing ProjectInfoParameter.cs script resource");
        using var reader = new StreamReader(source);
        return reader.ReadToEnd() + "\n" + Body;
    }

    private const string Body = """
        Autodesk.Revit.DB.Document doc = ((Autodesk.Revit.UI.UIApplication)uiapp).ActiveUIDocument.Document;
        var project = doc.ProjectInformation;
        if (project == null)
            throw new InvalidOperationException("The active Revit document has no Project Information.");

        var parameters = new List<Dictionary<string, object?>>();
        foreach (var parameter in project.Parameters.Cast<Parameter>().OrderBy(p => p.Id.Value))
        {
            var definition = parameter.Definition;
            parameters.Add(ProjectInfoParameter.Map(definition.Name, parameter.StorageType.ToString(),
                parameter.HasValue,
                () => UnitUtils.IsMeasurableSpec(definition.GetDataType()) ? parameter.GetUnitTypeId().TypeId : null,
                parameter.IsShared, parameter.IsShared ? parameter.GUID.ToString("D") : null,
                () => parameter.AsString(), () => parameter.AsInteger(),
                () => parameter.AsDouble(), () => parameter.AsElementId().Value));
        }

        return new
        {
            documentTitle = doc.Title,
            documentPath = doc.PathName,
            fields = new
            {
                name = project.Name,
                number = project.Number,
                clientName = project.ClientName,
                buildingName = project.BuildingName,
                author = project.Author,
                organizationName = project.OrganizationName,
                organizationDescription = project.OrganizationDescription,
                address = project.Address,
                status = project.Status,
                issueDate = project.IssueDate,
            },
            parameters,
        };
        """;
}
