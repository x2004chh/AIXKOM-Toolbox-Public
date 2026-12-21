using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using SkiaSharp;

namespace EcommerceImageCompressor.Imaging;

public sealed class SkiaImageRenderer(Action<SKBitmap, SKRect>? compositeBeforeEncoding = null) : IImageRenderer
{
    private static readonly SKSamplingOptions HighQualitySampling =
        new(SKCubicResampler.Mitchell);

    private static readonly double[] JpegScaleSteps =
    [
        1d, 0.99d, 0.975d, 0.96d, 0.945d, 0.93d, 0.915d, 0.9d,
        0.875d, 0.85d, 0.825d, 0.8d, 0.775d, 0.75d, 0.72d, 0.7d, 0.68d,
    ];

    public ValueTask<RenderedImage> RenderAsync(
        RenderRequest request,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);
        cancellationToken.ThrowIfCancellationRequested();

        using var source = SkiaBitmapCodec.DecodeOriented(request.SourcePath);
        cancellationToken.ThrowIfCancellationRequested();

        var warnings = new List<string>();
        using var unified = CropToUnifiedRatio(source, request, warnings, out var cropRect);
        var workingSource = unified ?? source;
        var workingPlan = cropRect is { } appliedCrop
            ? request.Plan with { Analysis = TranslateAnalysis(request.Plan.Analysis, appliedCrop) }
            : request.Plan;
        var effectiveRequest = ResolveDetailTargetAfterUnify(workingSource, request);
        var targetSize = ResolveTargetSize(workingSource, effectiveRequest, warnings);
        var contentBounds = SKRect.Create(targetSize.Width, targetSize.Height);
        using var rendered = request.CompressionOnly
            ? ResizeBitmap(workingSource, targetSize.Width, targetSize.Height)
            : RenderRule(workingSource, targetSize, workingPlan, request.Rule, warnings, out contentBounds);
        // Keep all geometry and watermark composition in pixels until the final encode.
        compositeBeforeEncoding?.Invoke(rendered, contentBounds);
        using var whiteFlattened = request.Rule.RequireWhiteBackground
            ? FlattenOnWhite(rendered)
            : null;
        var encodeSource = whiteFlattened ?? rendered;

        cancellationToken.ThrowIfCancellationRequested();
        var encoded = Encode(
            encodeSource,
            request.Rule,
            request.TargetFileKb,
            allowResize: !request.CompressionOnly,
            warnings,
            cancellationToken,
            request.TargetBytes);
        var extension = request.Rule.OutputFormat == OutputImageFormat.Png ? ".png" : ".jpg";

        return ValueTask.FromResult(new RenderedImage(
            encoded.Data,
            extension,
            encoded.Size,
            encoded.Data.Length / 1024d,
            encoded.Quality,
            warnings,
            targetSize));
    }

    private static SKBitmap? CropToUnifiedRatio(
        SKBitmap source,
        RenderRequest request,
        ICollection<string> warnings,
        out SKRectI? appliedCrop)
    {
        appliedCrop = null;
        if (request.UnifyRatio is not > 0)
        {
            return null;
        }

        var targetRatio = request.UnifyRatio.Value;
        var sourceRatio = (double)source.Width / Math.Max(source.Height, 1);
        if (Math.Abs(sourceRatio - targetRatio) < 0.015d)
        {
            return null;
        }

        int cropWidth;
        int cropHeight;
        string axisLabel;
        if (sourceRatio > targetRatio)
        {
            cropWidth = Math.Min(source.Width, Math.Max(1, (int)Math.Round(source.Height * targetRatio)));
            cropHeight = source.Height;
            axisLabel = "左右裁切";
        }
        else
        {
            cropWidth = source.Width;
            cropHeight = Math.Min(source.Height, Math.Max(1, (int)Math.Round(source.Width / targetRatio)));
            axisLabel = "上下裁切";
        }

        var (horizontal, vertical) = Anchors(request.UnifyRatioStrategy);
        var left = AnchoredOffset(source.Width - cropWidth, horizontal);
        var top = AnchoredOffset(source.Height - cropHeight, vertical);
        var crop = new SKRectI(left, top, left + cropWidth, top + cropHeight);
        var output = new SKBitmap(cropWidth, cropHeight, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.DrawBitmap(
            source,
            new SKRect(crop.Left, crop.Top, crop.Right, crop.Bottom),
            new SKRect(0, 0, cropWidth, cropHeight),
            new SKSamplingOptions(SKFilterMode.Nearest, SKMipmapMode.None));
        canvas.Flush();

        var region = RatioStrategyLabel(request.UnifyRatioStrategy);
        warnings.Add($"已按参考图比例裁剪，裁剪区域：{region}，本次为{axisLabel}");
        appliedCrop = crop;
        return output;
    }

    private static (HorizontalAnchor Horizontal, VerticalAnchor Vertical) Anchors(RatioCropStrategy strategy) => strategy switch
    {
        RatioCropStrategy.TopCenter => (HorizontalAnchor.Center, VerticalAnchor.Top),
        RatioCropStrategy.BottomCenter => (HorizontalAnchor.Center, VerticalAnchor.Bottom),
        RatioCropStrategy.CenterLeft => (HorizontalAnchor.Left, VerticalAnchor.Center),
        RatioCropStrategy.CenterRight => (HorizontalAnchor.Right, VerticalAnchor.Center),
        RatioCropStrategy.TopLeft => (HorizontalAnchor.Left, VerticalAnchor.Top),
        RatioCropStrategy.TopRight => (HorizontalAnchor.Right, VerticalAnchor.Top),
        RatioCropStrategy.BottomLeft => (HorizontalAnchor.Left, VerticalAnchor.Bottom),
        RatioCropStrategy.BottomRight => (HorizontalAnchor.Right, VerticalAnchor.Bottom),
        _ => (HorizontalAnchor.Center, VerticalAnchor.Center),
    };

    private static int AnchoredOffset(int available, HorizontalAnchor anchor) => anchor switch
    {
        HorizontalAnchor.Left => 0,
        HorizontalAnchor.Right => Math.Max(0, available),
        _ => Math.Max(0, available) / 2,
    };

    private static int AnchoredOffset(int available, VerticalAnchor anchor) => anchor switch
    {
        VerticalAnchor.Top => 0,
        VerticalAnchor.Bottom => Math.Max(0, available),
        _ => Math.Max(0, available) / 2,
    };

    private static string RatioStrategyLabel(RatioCropStrategy strategy) => strategy switch
    {
        RatioCropStrategy.TopCenter => "顶部居中",
        RatioCropStrategy.BottomCenter => "底部居中",
        RatioCropStrategy.CenterLeft => "中部居左",
        RatioCropStrategy.CenterRight => "中部居右",
        RatioCropStrategy.TopLeft => "左上区域",
        RatioCropStrategy.TopRight => "右上区域",
        RatioCropStrategy.BottomLeft => "左下区域",
        RatioCropStrategy.BottomRight => "右下区域",
        _ => "中部居中",
    };

    private static SubjectAnalysis TranslateAnalysis(SubjectAnalysis analysis, SKRectI crop)
    {
        var newSize = new ImageSize(crop.Width, crop.Height);
        var subject = TranslateBox(analysis.SubjectBox, crop) ?? new IntRect(0, 0, crop.Width, crop.Height);
        var face = analysis.FaceBox is { } faceBox ? TranslateBox(faceBox, crop) : null;
        return analysis with
        {
            ImageSize = newSize,
            SubjectBox = subject,
            FaceBox = face,
            TouchesTop = subject.Y <= (int)(crop.Height * 0.05d),
            TouchesBottom = subject.Y + subject.Height >= (int)(crop.Height * 0.95d),
            TouchesLeft = subject.X <= (int)(crop.Width * 0.04d),
            TouchesRight = subject.X + subject.Width >= (int)(crop.Width * 0.96d),
        };
    }

    private static IntRect? TranslateBox(IntRect box, SKRectI crop)
    {
        if (box.Width <= 0 || box.Height <= 0)
        {
            return null;
        }

        var left = Math.Max(box.X, crop.Left);
        var top = Math.Max(box.Y, crop.Top);
        var right = Math.Min(box.X + box.Width, crop.Right);
        var bottom = Math.Min(box.Y + box.Height, crop.Bottom);
        return right <= left || bottom <= top
            ? null
            : new IntRect(left - crop.Left, top - crop.Top, right - left, bottom - top);
    }

    private static RenderRequest ResolveDetailTargetAfterUnify(SKBitmap source, RenderRequest request)
    {
        if (request.UnifyRatio is not > 0 || ImageTypes.CategoryOf(request.Rule.ImageType) != ImageTypeCategory.Detail)
        {
            return request;
        }

        var scale = Math.Min((double)request.TargetSize.Width / source.Width, (double)request.TargetSize.Height / source.Height);
        if (scale <= 0)
        {
            return request;
        }

        var fitted = new ImageSize(
            Math.Max(1, (int)Math.Round(source.Width * scale)),
            Math.Max(1, (int)Math.Round(source.Height * scale)));
        var compressionSize = request.CompressionOnly && request.CompressionSize == request.TargetSize
            ? fitted
            : request.CompressionSize;
        return request with { TargetSize = fitted, CompressionSize = compressionSize };
    }

    private static ImageSize ResolveTargetSize(
        SKBitmap source,
        RenderRequest request,
        ICollection<string> warnings)
    {
        if (!request.CompressionOnly)
        {
            return EnsurePositive(request.TargetSize);
        }

        var customWidth = request.CompressionWidth;
        var customHeight = request.CompressionHeight;
        if (customWidth is not > 0 && customHeight is not > 0 && request.CompressionSize is { } compatibilityBox)
        {
            customWidth = compatibilityBox.Width;
            customHeight = compatibilityBox.Height;
        }

        return customWidth is > 0 || customHeight is > 0
            ? ResolveCustomCompressionSize(source, request.TargetSize, request.Rule, customWidth, customHeight, warnings)
            : ResolveAutomaticCompressionSize(source, request.TargetSize, request.Rule, warnings);
    }

    private static ImageSize ResolveAutomaticCompressionSize(
        SKBitmap source,
        ImageSize bounds,
        ImageRule rule,
        ICollection<string> warnings)
    {
        bounds = EnsurePositive(bounds);
        var lowerScale = 0d;
        if (rule.MinSourceWidth > 0)
        {
            lowerScale = Math.Max(lowerScale, (double)rule.MinSourceWidth / source.Width);
        }

        if (rule.MinSourceHeight > 0)
        {
            lowerScale = Math.Max(lowerScale, (double)rule.MinSourceHeight / source.Height);
        }

        var upperScale = Math.Min((double)bounds.Width / source.Width, (double)bounds.Height / source.Height);
        if (upperScale <= 0)
        {
            return new ImageSize(source.Width, source.Height);
        }

        double scale;
        if (lowerScale <= upperScale)
        {
            scale = lowerScale <= 1d && 1d <= upperScale
                ? 1d
                : 1d > upperScale
                    ? upperScale
                    : lowerScale;
        }
        else
        {
            scale = upperScale;
            warnings.Add("保持原比例时无法同时满足最小像素要求，已优先限制在该规则尺寸范围内");
        }

        var size = ScaleSize(source, scale);
        if (size.Width < source.Width || size.Height < source.Height)
        {
            warnings.Add("已按该规则的像素范围等比缩小");
        }
        else if (size.Width > source.Width || size.Height > source.Height)
        {
            warnings.Add("已按该规则的最小像素要求等比放大");
        }

        return size;
    }

    private static ImageSize ResolveCustomCompressionSize(
        SKBitmap source,
        ImageSize bounds,
        ImageRule rule,
        int? customWidth,
        int? customHeight,
        ICollection<string> warnings)
    {
        bounds = EnsurePositive(bounds);
        var ratio = (double)source.Width / source.Height;
        var preferredWidth = customWidth.GetValueOrDefault();
        var preferredHeight = customHeight.GetValueOrDefault();

        if (preferredWidth > 0)
        {
            var clamped = Math.Clamp(preferredWidth, rule.MinSourceWidth > 0 ? rule.MinSourceWidth : 1, bounds.Width);
            if (clamped != preferredWidth)
            {
                warnings.Add("自定义宽度已按当前规则允许范围自动调整");
            }

            preferredWidth = clamped;
        }

        if (preferredHeight > 0)
        {
            var clamped = Math.Clamp(preferredHeight, rule.MinSourceHeight > 0 ? rule.MinSourceHeight : 1, bounds.Height);
            if (clamped != preferredHeight)
            {
                warnings.Add("自定义高度已按当前规则允许范围自动调整");
            }

            preferredHeight = clamped;
        }

        ImageSize target;
        if (preferredWidth > 0 && preferredHeight > 0)
        {
            var scale = Math.Min((double)preferredWidth / source.Width, (double)preferredHeight / source.Height);
            target = ScaleSize(source, scale);
        }
        else if (preferredWidth > 0)
        {
            target = new ImageSize(preferredWidth, Math.Max(1, (int)Math.Round(preferredWidth / ratio)));
        }
        else
        {
            target = new ImageSize(Math.Max(1, (int)Math.Round(preferredHeight * ratio)), preferredHeight);
        }

        if (target.Width > bounds.Width || target.Height > bounds.Height)
        {
            var scale = Math.Min((double)bounds.Width / target.Width, (double)bounds.Height / target.Height);
            target = ScaleSize(target, scale);
            warnings.Add("自定义像素超出当前规则上限，已等比限制到规则范围内");
        }

        if (rule.MinSourceWidth > 0 && target.Width < rule.MinSourceWidth)
        {
            var scale = (double)rule.MinSourceWidth / target.Width;
            var candidate = new ImageSize(rule.MinSourceWidth, Math.Max(1, (int)Math.Round(target.Height * scale)));
            if (candidate.Height <= bounds.Height)
            {
                target = candidate;
            }
            else
            {
                warnings.Add("保持原比例时无法同时满足自定义宽高和最小宽度要求");
            }
        }

        if (rule.MinSourceHeight > 0 && target.Height < rule.MinSourceHeight)
        {
            var scale = (double)rule.MinSourceHeight / target.Height;
            var candidate = new ImageSize(Math.Max(1, (int)Math.Round(target.Width * scale)), rule.MinSourceHeight);
            if (candidate.Width <= bounds.Width)
            {
                target = candidate;
            }
            else
            {
                warnings.Add("保持原比例时无法同时满足自定义宽高和最小高度要求");
            }
        }

        if (target.Width < source.Width || target.Height < source.Height)
        {
            warnings.Add("已按自定义像素与平台规则等比缩小");
        }
        else if (target.Width > source.Width || target.Height > source.Height)
        {
            warnings.Add("已按自定义像素与平台规则等比放大");
        }

        return target;
    }

    private static ImageSize ScaleSize(SKBitmap source, double scale) =>
        new(
            Math.Max(1, (int)Math.Round(source.Width * scale)),
            Math.Max(1, (int)Math.Round(source.Height * scale)));

    private static ImageSize ScaleSize(ImageSize source, double scale) =>
        new(
            Math.Max(1, (int)Math.Round(source.Width * scale)),
            Math.Max(1, (int)Math.Round(source.Height * scale)));

    private static SKBitmap FlattenOnWhite(SKBitmap source)
    {
        var output = new SKBitmap(source.Width, source.Height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.Clear(SKColors.White);
        canvas.DrawBitmap(
            source,
            new SKRect(0, 0, source.Width, source.Height),
            new SKRect(0, 0, source.Width, source.Height),
            new SKSamplingOptions(SKFilterMode.Nearest, SKMipmapMode.None));
        canvas.Flush();
        return output;
    }

    private static ImageSize EnsurePositive(ImageSize size)
    {
        if (size.Width <= 0 || size.Height <= 0)
        {
            throw new ArgumentOutOfRangeException(nameof(size), "目标尺寸必须大于零。");
        }

        return size;
    }

    private static SKBitmap RenderRule(
        SKBitmap source,
        ImageSize target,
        ProcessPlan plan,
        ImageRule rule,
        List<string> warnings,
        out SKRect contentBounds)
    {
        var mode = ResolveMode(source, target, plan.Mode, rule);
        if (mode == ProcessingMode.Padding)
        {
            var paddingStrategy = ResolvePaddingStrategy(source, target, plan.PaddingStrategy, rule);
            return RenderPadding(source, target, paddingStrategy, out contentBounds);
        }
        contentBounds = SKRect.Create(target.Width, target.Height);
        return mode == ProcessingMode.SafeCrop
            ? RenderSafeCrop(source, target, plan.Analysis, rule, warnings)
            : RenderCenterCrop(source, target);
    }

    private static PaddingStrategy ResolvePaddingStrategy(
        SKBitmap source,
        ImageSize target,
        PaddingStrategy requested,
        ImageRule rule)
    {
        var sourceRatio = (double)source.Width / source.Height;
        var ratioDelta = Math.Abs(sourceRatio - target.AspectRatio);
        if (Math.Abs(target.AspectRatio - 1d) < 0.02d && ratioDelta >= 0.015d)
        {
            return PaddingStrategy.Solid;
        }

        if (Math.Abs(target.AspectRatio - 0.75d) < 0.03d && ratioDelta >= 0.015d)
        {
            return PaddingStrategy.Solid;
        }

        return rule.RequireWhiteBackground ? PaddingStrategy.Solid : requested;
    }

    private static ProcessingMode ResolveMode(
        SKBitmap source,
        ImageSize target,
        ProcessingMode requested,
        ImageRule rule)
    {
        if (requested != ProcessingMode.Auto)
        {
            return requested;
        }

        var targetRatio = target.AspectRatio;
        var sourceRatio = (double)source.Width / source.Height;
        var ratioDelta = Math.Abs(targetRatio - sourceRatio);
        var isSquare = Math.Abs(targetRatio - 1d) < 0.015d;
        var isThreeFour = Math.Abs(targetRatio - 0.75d) < 0.015d;

        if (isSquare || (isThreeFour && ratioDelta >= 0.015d) || ratioDelta < 0.015d)
        {
            return ProcessingMode.Padding;
        }

        if (rule.FitMode == FitMode.Contain && rule.PreferPadding && targetRatio > sourceRatio)
        {
            return ProcessingMode.Padding;
        }

        return rule.SafeCrop && rule.UseSubjectDetection
            ? ProcessingMode.SafeCrop
            : ProcessingMode.CenterCrop;
    }

    private static SKBitmap RenderPadding(
        SKBitmap source,
        ImageSize target,
        PaddingStrategy strategy,
        out SKRect contentBounds)
    {
        var sourceRatio = (double)source.Width / source.Height;
        if (Math.Abs(sourceRatio - target.AspectRatio) < 0.015d)
        {
            contentBounds = SKRect.Create(target.Width, target.Height);
            return ResizeBitmap(source, target.Width, target.Height);
        }

        contentBounds = CalculateContainDestination(source.Width, source.Height, target.Width, target.Height);
        if (strategy == PaddingStrategy.MirrorExtend)
        {
            return RenderMirrorPadding(source, target, contentBounds);
        }

        var output = new SKBitmap(target.Width, target.Height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        if (strategy == PaddingStrategy.BlurredExtend)
        {
            using var cover = RenderCenterCrop(source, target);
            const int blurRadius = 24;
            const int blurPad = blurRadius * 3;
            using var extended = CreateClampedPadding(cover, blurPad);
            using var blur = SKImageFilter.CreateBlur(24, 24);
            using var paint = new SKPaint { ImageFilter = blur };
            canvas.DrawBitmap(
                extended,
                new SKPoint(-blurPad, -blurPad),
                HighQualitySampling,
                paint);
            canvas.DrawColor(new SKColor(255, 255, 255, 46), SKBlendMode.SrcOver);
        }
        else
        {
            // sampled_bg deliberately falls through to white: this is the legacy
            // renderer's real behavior, despite the older UI label.
            canvas.Clear(SKColors.White);
        }

        canvas.DrawBitmap(
            source,
            new SKRect(0, 0, source.Width, source.Height),
            contentBounds,
            HighQualitySampling);
        canvas.Flush();
        return output;
    }

    private static SKBitmap RenderMirrorPadding(SKBitmap source, ImageSize target, SKRect contentBounds)
    {
        var containedWidth = (int)contentBounds.Width;
        var containedHeight = (int)contentBounds.Height;
        var left = (int)contentBounds.Left;
        var top = (int)contentBounds.Top;

        using var contained = ResizeBitmap(source, containedWidth, containedHeight);
        var containedPixels = contained.Pixels;
        var outputPixels = new SKColor[target.Width * target.Height];
        for (var y = 0; y < target.Height; y++)
        {
            var sourceY = ReflectIndex(y - top, containedHeight);
            var sourceRow = sourceY * containedWidth;
            var outputRow = y * target.Width;
            for (var x = 0; x < target.Width; x++)
            {
                var sourceX = ReflectIndex(x - left, containedWidth);
                outputPixels[outputRow + x] = containedPixels[sourceRow + sourceX];
            }
        }

        var output = new SKBitmap(target.Width, target.Height, SKColorType.Rgba8888, SKAlphaType.Premul)
        {
            Pixels = outputPixels,
        };
        return output;
    }

    private static int ReflectIndex(int index, int length)
    {
        if (length <= 1)
        {
            return 0;
        }

        var period = 2 * (length - 1);
        var reflected = index % period;
        if (reflected < 0)
        {
            reflected += period;
        }

        return reflected < length ? reflected : period - reflected;
    }

    private static SKBitmap CreateClampedPadding(SKBitmap source, int padding)
    {
        var width = source.Width + (padding * 2);
        var height = source.Height + (padding * 2);
        var sourcePixels = source.Pixels;
        var pixels = new SKColor[width * height];
        for (var y = 0; y < height; y++)
        {
            var sourceY = Math.Clamp(y - padding, 0, source.Height - 1);
            var sourceRow = sourceY * source.Width;
            var outputRow = y * width;
            for (var x = 0; x < width; x++)
            {
                var sourceX = Math.Clamp(x - padding, 0, source.Width - 1);
                pixels[outputRow + x] = sourcePixels[sourceRow + sourceX];
            }
        }

        return new SKBitmap(width, height, SKColorType.Rgba8888, SKAlphaType.Premul)
        {
            Pixels = pixels,
        };
    }

    private static SKBitmap RenderSafeCrop(
        SKBitmap source,
        ImageSize target,
        SubjectAnalysis analysis,
        ImageRule rule,
        List<string> warnings)
    {
        var subject = NormalizeSubjectBox(analysis.SubjectBox, source.Width, source.Height);
        var marginX = (int)(subject.Width * (rule.PreserveGarmentShape ? 0.18d : 0.12d));
        var marginY = (int)(subject.Height * (rule.PreserveFullBody ? 0.20d : 0.12d));
        if (analysis.FaceBox is { } face && face.Height > 0)
        {
            marginY = Math.Max(marginY, (int)(face.Height * 1.4d));
        }

        var left = Math.Max(0, subject.X - marginX);
        var top = Math.Max(0, subject.Y - marginY);
        var right = Math.Min(source.Width, subject.X + subject.Width + marginX);
        var bottom = Math.Min(source.Height, subject.Y + subject.Height + marginY);
        var cropWidth = Math.Max(1, right - left);
        var cropHeight = Math.Max(1, bottom - top);
        var centerX = left + cropWidth / 2d;
        var centerY = top + cropHeight / 2d;

        if ((double)cropWidth / cropHeight > target.AspectRatio)
        {
            cropHeight = Math.Max(1, (int)(cropWidth / target.AspectRatio));
        }
        else
        {
            cropWidth = Math.Max(1, (int)(cropHeight * target.AspectRatio));
        }

        if (rule.PreserveFullBody)
        {
            cropHeight = Math.Min(source.Height, Math.Max(cropHeight, (int)(subject.Height * 1.08d)));
        }

        if (rule.PreserveGarmentShape)
        {
            cropWidth = Math.Min(source.Width, Math.Max(cropWidth, (int)(subject.Width * 1.08d)));
        }

        left = (int)Math.Round(centerX - cropWidth / 2d);
        top = (int)Math.Round(centerY - cropHeight / 2d);
        right = left + cropWidth;
        bottom = top + cropHeight;

        if (left < 0)
        {
            right -= left;
            left = 0;
        }

        if (top < 0)
        {
            bottom -= top;
            top = 0;
        }

        if (right > source.Width)
        {
            left -= right - source.Width;
            right = source.Width;
        }

        if (bottom > source.Height)
        {
            top -= bottom - source.Height;
            bottom = source.Height;
        }

        left = Math.Max(0, left);
        top = Math.Max(0, top);
        right = Math.Max(left + 1, Math.Min(source.Width, right));
        bottom = Math.Max(top + 1, Math.Min(source.Height, bottom));

        if (top > subject.Y || bottom < subject.Y + subject.Height)
        {
            warnings.Add("安全裁切存在截断主体风险");
        }

        if (rule.PreserveFullBody && bottom < subject.Y + subject.Height)
        {
            warnings.Add("检测到全身图，自动建议切回留白扩画布");
        }

        if (left == 0 && top == 0 && right == source.Width && bottom == source.Height &&
            target.Width == source.Width && target.Height == source.Height)
        {
            return source.Copy();
        }

        var output = new SKBitmap(target.Width, target.Height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.Clear(SKColors.White);
        canvas.DrawBitmap(
            source,
            new SKRect(left, top, right, bottom),
            new SKRect(0, 0, target.Width, target.Height),
            HighQualitySampling);
        canvas.Flush();
        return output;
    }

    private static IntRect NormalizeSubjectBox(IntRect subject, int sourceWidth, int sourceHeight)
    {
        if (subject.Width <= 0 || subject.Height <= 0)
        {
            return new IntRect(0, 0, sourceWidth, sourceHeight);
        }

        var x = Math.Clamp(subject.X, 0, Math.Max(0, sourceWidth - 1));
        var y = Math.Clamp(subject.Y, 0, Math.Max(0, sourceHeight - 1));
        var width = Math.Clamp(subject.Width, 1, sourceWidth - x);
        var height = Math.Clamp(subject.Height, 1, sourceHeight - y);
        return new IntRect(x, y, width, height);
    }

    private static SKBitmap RenderCenterCrop(SKBitmap source, ImageSize target)
    {
        if (source.Width == target.Width && source.Height == target.Height)
        {
            return source.Copy();
        }

        var output = new SKBitmap(target.Width, target.Height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.Clear(SKColors.White);
        canvas.DrawBitmap(
            source,
            CalculateCoverSource(source.Width, source.Height, target.Width, target.Height),
            new SKRect(0, 0, target.Width, target.Height),
            HighQualitySampling);
        canvas.Flush();
        return output;
    }

    private static SKBitmap ResizeContained(SKBitmap source, ImageSize target, bool preserveCanvasSize)
    {
        var destination = CalculateContainDestination(source.Width, source.Height, target.Width, target.Height);
        var width = preserveCanvasSize ? target.Width : Math.Max(1, (int)Math.Round(destination.Width));
        var height = preserveCanvasSize ? target.Height : Math.Max(1, (int)Math.Round(destination.Height));
        var output = new SKBitmap(width, height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.Clear(SKColors.Transparent);
        var targetRect = preserveCanvasSize
            ? destination
            : new SKRect(0, 0, width, height);
        canvas.DrawBitmap(
            source,
            new SKRect(0, 0, source.Width, source.Height),
            targetRect,
            HighQualitySampling);
        canvas.Flush();
        return output;
    }

    private static SKRect CalculateContainDestination(
        int sourceWidth,
        int sourceHeight,
        int targetWidth,
        int targetHeight)
    {
        var scale = Math.Min((double)targetWidth / sourceWidth, (double)targetHeight / sourceHeight);
        var width = Math.Max(1, (int)(sourceWidth * scale));
        var height = Math.Max(1, (int)(sourceHeight * scale));
        var left = (targetWidth - width) / 2;
        var top = (targetHeight - height) / 2;
        return new SKRect(left, top, left + width, top + height);
    }

    private static SKRect CalculateCoverSource(
        int sourceWidth,
        int sourceHeight,
        int targetWidth,
        int targetHeight)
    {
        var sourceRatio = (double)sourceWidth / sourceHeight;
        var targetRatio = (double)targetWidth / targetHeight;
        if (sourceRatio > targetRatio)
        {
            var cropWidth = (float)(sourceHeight * targetRatio);
            var left = (sourceWidth - cropWidth) / 2f;
            return new SKRect(left, 0, left + cropWidth, sourceHeight);
        }

        var cropHeight = (float)(sourceWidth / targetRatio);
        var top = (sourceHeight - cropHeight) / 2f;
        return new SKRect(0, top, sourceWidth, top + cropHeight);
    }

    private static EncodedResult Encode(
        SKBitmap bitmap,
        ImageRule rule,
        int? requestedTargetKb,
        bool allowResize,
        List<string> warnings,
        CancellationToken cancellationToken,
        long? requestedTargetBytes = null)
    {
        if (rule.OutputFormat == OutputImageFormat.Png)
        {
            using var image = SKImage.FromBitmap(bitmap);
            using var png = image.Encode(SKEncodedImageFormat.Png, 100)
                ?? throw new InvalidDataException("PNG 编码失败。");
            var bytes = png.ToArray();
            var pngLimit = requestedTargetBytes ?? (requestedTargetKb is null or 0 ? rule.MaxFileKb : requestedTargetKb) * 1024L;
            if (pngLimit is > 0 && bytes.Length > pngLimit.Value)
            {
                warnings.Add("PNG 压缩后仍超出目标大小限制");
            }

            return new EncodedResult(bytes, null, new ImageSize(bitmap.Width, bitmap.Height));
        }

        var hardLimitKb = requestedTargetKb is null or 0 ? rule.MaxFileKb : requestedTargetKb;
        var hardLimitBytes = requestedTargetBytes ?? hardLimitKb * 1024L;
        var preferredLimitKb = requestedTargetKb is > 0
            ? requestedTargetKb.Value
            : hardLimitKb is > 0
                ? Math.Min(
                    hardLimitKb.Value,
                    Math.Max(rule.MinFileKb ?? 0, (int)(hardLimitKb.Value * 0.92d)))
                : 0;
        var preferredLimitBytes = requestedTargetBytes ?? preferredLimitKb * 1024L;

        var initial = EncodeJpeg(bitmap, rule.QualityMax);
        if (hardLimitBytes is not > 0 || initial.Length <= hardLimitBytes.Value)
        {
            return new EncodedResult(
                initial,
                rule.QualityMax,
                new ImageSize(bitmap.Width, bitmap.Height));
        }

        byte[] last = initial;
        var lastQuality = rule.QualityMax;
        var lastScale = 1d;
        var minimumQuality = Math.Max(55, rule.QualityMin - 18);
        var scaleSteps = allowResize ? JpegScaleSteps : [1d];

        foreach (var scale in scaleSteps)
        {
            using var resized = scale < 1d
                ? ResizeBitmap(
                    bitmap,
                    Math.Max(1, (int)(bitmap.Width * scale)),
                    Math.Max(1, (int)(bitmap.Height * scale)))
                : null;
            var candidate = resized ?? bitmap;
            byte[]? hardLimitFallback = null;
            int? fallbackQuality = null;

            for (var quality = rule.QualityMax; quality >= minimumQuality; quality -= 2)
            {
                cancellationToken.ThrowIfCancellationRequested();
                var bytes = EncodeJpeg(candidate, quality);
                last = bytes;
                lastQuality = quality;
                lastScale = scale;

                if (bytes.Length <= hardLimitBytes.Value)
                {
                    hardLimitFallback ??= bytes;
                    fallbackQuality ??= quality;
                    if (preferredLimitBytes <= 0 || bytes.Length <= preferredLimitBytes)
                    {
                        AddJpegAdjustmentWarnings(warnings, scale, quality, rule.QualityMax);
                        return new EncodedResult(
                            bytes,
                            quality,
                            new ImageSize(candidate.Width, candidate.Height));
                    }
                }
            }

            if (hardLimitFallback is not null)
            {
                AddJpegAdjustmentWarnings(warnings, scale, fallbackQuality!.Value, rule.QualityMax);
                return new EncodedResult(
                    hardLimitFallback,
                    fallbackQuality,
                    new ImageSize(candidate.Width, candidate.Height));
            }
        }

        AddJpegAdjustmentWarnings(warnings, lastScale, lastQuality, rule.QualityMax);
        if (last.Length > hardLimitBytes.Value)
        {
            warnings.Add("压缩后仍超出目标大小限制");
        }

        if (rule.MinFileKb is not null && last.Length < rule.MinFileKb.Value * 1024L)
        {
            warnings.Add("文件大小低于建议下限，可能压缩过度");
        }

        return new EncodedResult(
            last,
            lastQuality,
            new ImageSize(
                Math.Max(1, (int)(bitmap.Width * lastScale)),
                Math.Max(1, (int)(bitmap.Height * lastScale))));
    }

    private static byte[] EncodeJpeg(SKBitmap bitmap, int quality)
    {
        using var image = SKImage.FromBitmap(bitmap);
        using var data = image.Encode(SKEncodedImageFormat.Jpeg, quality)
            ?? throw new InvalidDataException("JPEG 编码失败。");
        return data.ToArray();
    }

    private static void AddJpegAdjustmentWarnings(
        ICollection<string> warnings,
        double scale,
        int quality,
        int qualityMax)
    {
        if (scale < 1d)
        {
            warnings.Add("为满足平台上限已轻微缩小尺寸");
        }

        if (quality < qualityMax)
        {
            warnings.Add("已按平台大小上限自动压缩到接近安全范围");
        }
    }

    private static SKBitmap ResizeBitmap(SKBitmap source, int width, int height)
    {
        if (source.Width == width && source.Height == height)
        {
            return source.Copy();
        }

        var output = new SKBitmap(width, height, SKColorType.Rgba8888, SKAlphaType.Premul);
        using var canvas = new SKCanvas(output);
        canvas.Clear(SKColors.Transparent);
        canvas.DrawBitmap(
            source,
            new SKRect(0, 0, source.Width, source.Height),
            new SKRect(0, 0, width, height),
            HighQualitySampling);
        canvas.Flush();
        return output;
    }

    private readonly record struct EncodedResult(byte[] Data, int? Quality, ImageSize Size);

    private enum HorizontalAnchor
    {
        Left,
        Center,
        Right,
    }

    private enum VerticalAnchor
    {
        Top,
        Center,
        Bottom,
    }
}
