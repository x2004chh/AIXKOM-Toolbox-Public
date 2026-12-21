namespace EcommerceImageCompressor.Core.Domain;

public static class ImageTypes
{
    public const string Main1X1 = "1比1主图";
    public const string Main3X4 = "3比4主图";
    public const string Guide3X4 = "3比4导购图";
    public const string Long = "宝贝长图";
    public const string Search = "搜索推荐图";
    public const string Detail = "详情图";
    public const string Material = "材质细节图";
    public const string Usage = "使用指南图";
    public const string Sku = "SKU图";
    public const string White = "白底图";
    public const string WhiteCover = "白底首图";

    public static ImageTypeCategory CategoryOf(string? imageType) => imageType switch
    {
        Main1X1 or Main3X4 or Guide3X4 or Long or Search => ImageTypeCategory.Main,
        Detail or Material or Usage => ImageTypeCategory.Detail,
        Sku => ImageTypeCategory.Sku,
        White or WhiteCover => ImageTypeCategory.White,
        _ => ImageTypeCategory.Unknown,
    };

    public static bool Matches(string? assetType, string? ruleType)
    {
        if (string.Equals(assetType, ruleType, StringComparison.Ordinal))
        {
            return true;
        }

        var assetCategory = CategoryOf(assetType);
        return assetCategory != ImageTypeCategory.Unknown && assetCategory == CategoryOf(ruleType);
    }
}
