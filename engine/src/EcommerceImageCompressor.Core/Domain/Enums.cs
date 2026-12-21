namespace EcommerceImageCompressor.Core.Domain;

public enum OutputImageFormat
{
    Jpeg,
    Png,
}

public enum ProcessingMode
{
    Auto,
    Padding,
    SafeCrop,
    CenterCrop,
}

public enum FitMode
{
    Contain,
    Cover,
}

public enum PaddingStrategy
{
    SampledBackground,
    Solid,
    BlurredExtend,
    MirrorExtend,
}

public enum ImageAssetStatus
{
    Pending,
    Running,
    Done,
    Failed,
}

public enum ImageTypeCategory
{
    Unknown,
    Main,
    Detail,
    Sku,
    White,
}

public enum RatioCropStrategy
{
    Center,
    TopCenter,
    BottomCenter,
    CenterLeft,
    CenterRight,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// <summary>
/// Converts legacy snake-case values without allowing a new/unknown value to
/// prevent the application from starting. These fallbacks mirror the Python defaults.
/// </summary>
public static class LegacyEnumCodec
{
    public static OutputImageFormat ParseOutputFormat(string? value) =>
        string.Equals(value, "png", StringComparison.OrdinalIgnoreCase)
            ? OutputImageFormat.Png
            : OutputImageFormat.Jpeg;

    public static ProcessingMode ParseProcessingMode(string? value) => value?.Trim().ToLowerInvariant() switch
    {
        "padding" or "white_bg" => ProcessingMode.Padding,
        "safe_crop" => ProcessingMode.SafeCrop,
        "center_crop" => ProcessingMode.CenterCrop,
        _ => ProcessingMode.Auto,
    };

    public static FitMode ParseFitMode(string? value) => value?.Trim().ToLowerInvariant() switch
    {
        "cover" => FitMode.Cover,
        _ => FitMode.Contain,
    };

    public static PaddingStrategy ParsePaddingStrategy(string? value) => value?.Trim().ToLowerInvariant() switch
    {
        "solid" => PaddingStrategy.Solid,
        "blurred_extend" => PaddingStrategy.BlurredExtend,
        "mirror_extend" => PaddingStrategy.MirrorExtend,
        _ => PaddingStrategy.SampledBackground,
    };

    public static RatioCropStrategy ParseRatioCropStrategy(string? value) => value?.Trim().ToLowerInvariant() switch
    {
        "top_center" => RatioCropStrategy.TopCenter,
        "bottom_center" => RatioCropStrategy.BottomCenter,
        "center_left" => RatioCropStrategy.CenterLeft,
        "center_right" => RatioCropStrategy.CenterRight,
        "top_left" => RatioCropStrategy.TopLeft,
        "top_right" => RatioCropStrategy.TopRight,
        "bottom_left" => RatioCropStrategy.BottomLeft,
        "bottom_right" => RatioCropStrategy.BottomRight,
        _ => RatioCropStrategy.Center,
    };

    public static ImageAssetStatus ParseAssetStatus(string? value) => value?.Trim() switch
    {
        "处理中" => ImageAssetStatus.Running,
        "已生成" => ImageAssetStatus.Done,
        "失败" => ImageAssetStatus.Failed,
        _ => ImageAssetStatus.Pending,
    };

    public static string ToLegacyValue(this OutputImageFormat value) => value == OutputImageFormat.Png ? "png" : "jpg";

    public static string ToLegacyValue(this ProcessingMode value) => value switch
    {
        ProcessingMode.Padding => "padding",
        ProcessingMode.SafeCrop => "safe_crop",
        ProcessingMode.CenterCrop => "center_crop",
        _ => "auto",
    };

    public static string ToLegacyValue(this FitMode value) => value == FitMode.Cover ? "cover" : "contain";

    public static string ToLegacyValue(this PaddingStrategy value) => value switch
    {
        PaddingStrategy.Solid => "solid",
        PaddingStrategy.BlurredExtend => "blurred_extend",
        PaddingStrategy.MirrorExtend => "mirror_extend",
        _ => "sampled_bg",
    };
}
