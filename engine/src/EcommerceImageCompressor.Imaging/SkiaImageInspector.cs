using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using SkiaSharp;

namespace EcommerceImageCompressor.Imaging;

public sealed class SkiaImageInspector : IImageInspector
{
    public ValueTask<ImageMetadata> InspectAsync(
        string sourcePath,
        CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        cancellationToken.ThrowIfCancellationRequested();

        var file = new FileInfo(sourcePath);
        if (!file.Exists)
        {
            throw new FileNotFoundException("图片文件不存在。", sourcePath);
        }

        using var codec = SKCodec.Create(sourcePath)
            ?? throw new InvalidDataException($"无法识别图片格式：{sourcePath}");

        var width = codec.Info.Width;
        var height = codec.Info.Height;
        if (SwapsDimensions(codec.EncodedOrigin))
        {
            (width, height) = (height, width);
        }

        var metadata = new ImageMetadata(
            new ImageSize(width, height),
            file.Length / 1024d,
            codec.EncodedFormat.ToString().ToLowerInvariant());

        return ValueTask.FromResult(metadata);
    }

    internal static bool SwapsDimensions(SKEncodedOrigin origin) => origin is
        SKEncodedOrigin.LeftTop or
        SKEncodedOrigin.RightTop or
        SKEncodedOrigin.RightBottom or
        SKEncodedOrigin.LeftBottom;
}
