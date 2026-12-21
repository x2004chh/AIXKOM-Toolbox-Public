using SkiaSharp;

namespace EcommerceImageCompressor.Imaging;

public static class SkiaBitmapCodec
{
    public static SKBitmap DecodeOriented(string path)
    {
        using var codec = SKCodec.Create(path)
            ?? throw new InvalidDataException($"无法解码图片：{path}");
        using var decoded = SKBitmap.Decode(codec)
            ?? throw new InvalidDataException($"无法解码图片像素：{path}");

        return ApplyOrientation(decoded, codec.EncodedOrigin);
    }

    private static SKBitmap ApplyOrientation(SKBitmap source, SKEncodedOrigin origin)
    {
        if (origin is SKEncodedOrigin.Default or SKEncodedOrigin.TopLeft)
        {
            return source.Copy();
        }

        var swapsDimensions = SkiaImageInspector.SwapsDimensions(origin);
        var output = new SKBitmap(
            swapsDimensions ? source.Height : source.Width,
            swapsDimensions ? source.Width : source.Height,
            SKColorType.Rgba8888,
            SKAlphaType.Premul);

        using var canvas = new SKCanvas(output);
        switch (origin)
        {
            case SKEncodedOrigin.TopRight:
                canvas.Translate(source.Width, 0);
                canvas.Scale(-1, 1);
                break;
            case SKEncodedOrigin.BottomRight:
                canvas.Translate(source.Width, source.Height);
                canvas.RotateDegrees(180);
                break;
            case SKEncodedOrigin.BottomLeft:
                canvas.Translate(0, source.Height);
                canvas.Scale(1, -1);
                break;
            case SKEncodedOrigin.RightTop:
                canvas.Translate(source.Height, 0);
                canvas.RotateDegrees(90);
                break;
            case SKEncodedOrigin.LeftBottom:
                canvas.Translate(0, source.Width);
                canvas.RotateDegrees(-90);
                break;
            case SKEncodedOrigin.LeftTop:
                canvas.RotateDegrees(90);
                canvas.Scale(1, -1);
                break;
            case SKEncodedOrigin.RightBottom:
                canvas.Translate(source.Height, source.Width);
                canvas.RotateDegrees(90);
                canvas.Scale(-1, 1);
                break;
        }

        using var paint = new SKPaint();
        canvas.DrawBitmap(
            source,
            new SKPoint(0, 0),
            new SKSamplingOptions(SKFilterMode.Linear, SKMipmapMode.None),
            paint);
        canvas.Flush();
        return output;
    }
}
