namespace EcommerceImageCompressor.Core.Domain;

public readonly record struct ImageSize(int Width, int Height)
{
    public double AspectRatio => Height <= 0 ? 1d : (double)Width / Height;
    public long Pixels => Math.Max(0L, (long)Width * Height);
}

public readonly record struct IntRect(int X, int Y, int Width, int Height);

public readonly record struct RgbColor(byte Red, byte Green, byte Blue);

public sealed record NamingDefaults
{
    public string Template { get; init; } = "{sku}_{folder}_{index:02d}.{ext}";
    public int StartIndex { get; init; } = 1;
}

public sealed record RuleCatalog
{
    public string Version { get; init; } = "1.0.0";
    public NamingDefaults NamingDefaults { get; init; } = new();
    public IReadOnlyList<PlatformDefinition> Platforms { get; init; } = [];

    public IReadOnlyList<ImageRule> AllRules => Platforms.SelectMany(static platform => platform.Rules).ToArray();
}

public sealed record PlatformDefinition
{
    public string Code { get; init; } = string.Empty;
    public string Name { get; init; } = string.Empty;
    public bool Enabled { get; init; } = true;
    public IReadOnlyList<ImageRule> Rules { get; init; } = [];
}

public sealed record ImageRule
{
    public string PlatformCode { get; init; } = string.Empty;
    public string PlatformName { get; init; } = string.Empty;
    public bool Enabled { get; init; } = true;
    public string FolderName { get; init; } = string.Empty;
    public string ImageType { get; init; } = string.Empty;
    public int Width { get; init; }
    public int Height { get; init; }
    public string Ratio { get; init; } = string.Empty;
    public OutputImageFormat OutputFormat { get; init; } = OutputImageFormat.Jpeg;
    public int? MaxFileKb { get; init; }
    public int? MinFileKb { get; init; }
    public int QualityMin { get; init; } = 72;
    public int QualityMax { get; init; } = 95;
    public bool RequireWhiteBackground { get; init; }
    public bool AllowAlpha { get; init; }
    public bool UseSubjectDetection { get; init; }
    public bool PreferPadding { get; init; } = true;
    public FitMode FitMode { get; init; } = FitMode.Contain;
    public PaddingStrategy PaddingStrategy { get; init; } = PaddingStrategy.SampledBackground;
    public bool SafeCrop { get; init; } = true;
    public bool PreserveFullBody { get; init; }
    public bool PreserveGarmentShape { get; init; }
    public string NamingTemplate { get; init; } = "{sku}_{folder}_{index:02d}.{ext}";
    public int StartIndex { get; init; } = 1;
    public int MinSourceWidth { get; init; }
    public int MinSourceHeight { get; init; }
    public string Notes { get; init; } = string.Empty;
    public int SortOrder { get; init; }

    public string RuleId => $"{PlatformCode}:{ImageType}:{FolderName}:{Width}x{Height}";
    public ImageSize Size => new(Width, Height);
    public double AspectRatio => Height <= 0 ? 1d : (double)Width / Height;
}

public sealed record AppSettings
{
    public string OutputRoot { get; init; } = string.Empty;
    public string Theme { get; init; } = "light";
    public string NamingTemplate { get; init; } = "{sku}_{folder}_{index:02d}.{ext}";
    public int WindowWidth { get; init; } = 1560;
    public int WindowHeight { get; init; } = 980;
    public string RecentInputDirectory { get; init; } = string.Empty;
    public IReadOnlyList<string> LastPlatforms { get; init; } = [];
    public int ManualTargetFileKb { get; init; }
}

public sealed record ImageAsset
{
    public string AssetId { get; init; } = string.Empty;
    public string Path { get; init; } = string.Empty;
    public ImageSize Size { get; init; }
    public double FileSizeKb { get; init; }
    public string SuggestedType { get; init; } = ImageTypes.Main3X4;
    public string AssignedType { get; init; } = ImageTypes.Main3X4;
    public ProcessingMode ProcessingMode { get; init; } = ProcessingMode.Auto;
    public ImageAssetStatus Status { get; init; } = ImageAssetStatus.Pending;
    public string Notes { get; init; } = string.Empty;
    public IReadOnlyList<string> Warnings { get; init; } = [];
    public bool IsChecked { get; init; } = true;

    public double AspectRatio => Size.AspectRatio;
}

public sealed record SubjectAnalysis
{
    public ImageSize ImageSize { get; init; }
    public IntRect SubjectBox { get; init; }
    public RgbColor BackgroundColor { get; init; } = new(255, 255, 255);
    public IntRect? FaceBox { get; init; }
    public double ForegroundRatio { get; init; } = 1d;
    public double FullBodyScore { get; init; }
    public bool TouchesTop { get; init; }
    public bool TouchesBottom { get; init; }
    public bool TouchesLeft { get; init; }
    public bool TouchesRight { get; init; }
    public double MaskConfidence { get; init; }
}

public sealed record ProcessPlan
{
    public ProcessingMode Mode { get; init; } = ProcessingMode.Auto;
    public PaddingStrategy PaddingStrategy { get; init; } = PaddingStrategy.SampledBackground;
    public IReadOnlyList<string> Labels { get; init; } = [];
    public IReadOnlyList<string> Warnings { get; init; } = [];
    public SubjectAnalysis Analysis { get; init; } = new();
}

public sealed record GenerationRequest
{
    public string Sku { get; init; } = string.Empty;
    public string OutputRoot { get; init; } = string.Empty;
    public IReadOnlyList<string> SelectedPlatforms { get; init; } = [];
    public IReadOnlyList<ImageAsset> Assets { get; init; } = [];
    public IReadOnlyList<ImageRule> Rules { get; init; } = [];
    public int? TargetFileKb { get; init; }
    public bool DirectRuleMode { get; init; } = true;
    public bool IncludeCompressionOnly { get; init; }
    public bool CompressionOnlyMode { get; init; }
    public int? CompressionWidth { get; init; }
    public int? CompressionHeight { get; init; }
    public double? UnifyRatio { get; init; }
    public string UnifyRatioLabel { get; init; } = string.Empty;
    public RatioCropStrategy UnifyRatioStrategy { get; init; } = RatioCropStrategy.Center;
}

public sealed record ScheduledTask
{
    public required ImageAsset Asset { get; init; }
    public required ImageRule Rule { get; init; }
    public required string OutputPath { get; init; }
    public int Index { get; init; }
    public int? TargetFileKb { get; init; }
    public bool CompressionOnly { get; init; }
    public int? CompressionWidth { get; init; }
    public int? CompressionHeight { get; init; }
    public double? UnifyRatio { get; init; }
    public string UnifyRatioLabel { get; init; } = string.Empty;
    public RatioCropStrategy UnifyRatioStrategy { get; init; } = RatioCropStrategy.Center;
}

public sealed record GenerationPlan
{
    public IReadOnlyList<ScheduledTask> Tasks { get; init; } = [];
    public IReadOnlyList<string> Warnings { get; init; } = [];
}

public sealed record GeneratedArtifact
{
    public ScheduledTask? Task { get; init; }
    public bool Success { get; init; }
    public bool Canceled { get; init; }
    public string OutputPath { get; init; } = string.Empty;
    public IReadOnlyList<string> ProcessLabels { get; init; } = [];
    public IReadOnlyList<string> Warnings { get; init; } = [];
    public double FileSizeKb { get; init; }
    public string ErrorMessage { get; init; } = string.Empty;
}

public sealed record GenerationSummary
{
    public int Total { get; init; }
    public int Succeeded { get; init; }
    public int Failed { get; init; }
    public int Canceled { get; init; }
    public int Warnings { get; init; }
    public IReadOnlyList<GeneratedArtifact> Artifacts { get; init; } = [];
}

public sealed record ImageMetadata(ImageSize Size, double FileSizeKb, string? Format = null);

public sealed record RenderRequest(
    string SourcePath,
    ImageSize TargetSize,
    ProcessPlan Plan,
    ImageRule Rule,
    int? TargetFileKb = null,
    bool CompressionOnly = false,
    ImageSize? CompressionSize = null,
    double? UnifyRatio = null,
    string UnifyRatioLabel = "",
    RatioCropStrategy UnifyRatioStrategy = RatioCropStrategy.Center,
    int? CompressionWidth = null,
    int? CompressionHeight = null,
    long? TargetBytes = null);

public sealed record RenderedImage(
    ReadOnlyMemory<byte> Data,
    string Extension,
    ImageSize Size,
    double FileSizeKb,
    int? QualityUsed = null,
    IReadOnlyList<string>? Warnings = null,
    ImageSize? IntendedSize = null);
