using EcommerceImageCompressor.Core.Domain;

namespace EcommerceImageCompressor.Core.Classification;

public sealed class ImageClassifier
{
    // Order is behavioral: "detail" intentionally maps to material detail before detail.
    private static readonly (string ImageType, string[] Keywords)[] KeywordRules =
    [
        (ImageTypes.White, ["白底", "white", "首图白底", "白底首图"]),
        (ImageTypes.Sku, ["sku", "属性", "颜色", "色卡", "尺码", "规格"]),
        (ImageTypes.Material, ["细节", "detail", "fabric", "材质", "面料", "走线"]),
        (ImageTypes.Usage, ["使用", "指南", "洗护", "说明", "guide"]),
        (ImageTypes.Search, ["搜索", "推荐", "feed", "封面"]),
        (ImageTypes.Detail, ["详情", "detail", "介绍"]),
        (ImageTypes.Long, ["长图", "long"]),
        (ImageTypes.Guide3X4, ["导购", "上身", "模特", "look", "穿搭"]),
    ];

    public string Classify(string path, int width, int height)
    {
        var filename = Path.GetFileNameWithoutExtension(path).ToLowerInvariant();
        foreach (var (imageType, keywords) in KeywordRules)
        {
            if (keywords.Any(keyword => filename.Contains(keyword, StringComparison.OrdinalIgnoreCase)))
            {
                return imageType;
            }
        }

        var aspect = height == 0 ? 1d : (double)width / height;
        if (aspect is >= 0.95 and <= 1.05)
        {
            return ImageTypes.Main1X1;
        }

        if (aspect is >= 0.72 and <= 0.78)
        {
            return ImageTypes.Main3X4;
        }

        if (aspect is >= 0.64 and <= 0.69)
        {
            return ImageTypes.Long;
        }

        return aspect < 0.72 ? ImageTypes.Guide3X4 : ImageTypes.Detail;
    }
}
