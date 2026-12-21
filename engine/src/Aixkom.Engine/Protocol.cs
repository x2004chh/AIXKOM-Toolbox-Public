namespace Aixkom.Engine;

public sealed class JobRequest
{
    public string Operation { get; set; } = "export";
    public string RulesPath { get; set; } = "";
    public string OutputDir { get; set; } = "";
    public string PreviewPath { get; set; } = "";
    public string CancelFile { get; set; } = "";
    public List<InputItem> Items { get; set; } = [];
    public List<string> RuleKeys { get; set; } = [];
    public List<TaskSelection>? OnlyTasks { get; set; }
    public ExportSettings Settings { get; set; } = new();
    public WatermarkSettings Watermark { get; set; } = new();
}
public sealed class TaskSelection
{
    public string Source { get; set; } = "";
    public string RuleKey { get; set; } = "";
    public bool CompressionOnly { get; set; }
    public string? WatermarkVariant { get; set; }
}
public sealed class InputItem
{
    public string Path { get; set; } = "";
    public long? OriginalSizeBytes { get; set; }
    public string RelativeDir { get; set; } = "";
    public string OutputGroup { get; set; } = "";
    public string Sku { get; set; } = "商品";
    public string FitMode { get; set; } = "";
}
public sealed class ExportSettings
{
    public string OutputMode { get; set; } = "platform";
    public string OutputLayout { get; set; } = "";
    public string WatermarkMode { get; set; } = "";
    public string CompressionTarget { get; set; } = "rules";
    public double TargetPercent { get; set; } = 100;
    public int TargetKb { get; set; }
    public int Width { get; set; }
    public int Height { get; set; }
    public string FitMode { get; set; } = "auto";
    public string Padding { get; set; } = "auto";
    public double UnifyRatio { get; set; }
    public string Anchor { get; set; } = "center";
}
public sealed class WatermarkSettings
{
    public bool Enabled { get; set; }
    public string Kind { get; set; } = "图片水印";
    public string ImagePath { get; set; } = "";
    public string Text { get; set; } = "AIXKOM";
    public string WatermarkName { get; set; } = "AIXKOM";
    public string Color { get; set; } = "保持原色";
    public bool Trim { get; set; } = true;
    public bool RemoveWhite { get; set; }
    public double WidthPercent { get; set; } = 30;
    public double? HeightPercent { get; set; }
    public int Opacity { get; set; } = 65;
    public int Margin { get; set; } = 4;
    public int Angle { get; set; }
    public string Position { get; set; } = "右下";
    public double XPercent { get; set; } = 50;
    public double YPercent { get; set; } = 50;
    public bool Tiled { get; set; }
}
