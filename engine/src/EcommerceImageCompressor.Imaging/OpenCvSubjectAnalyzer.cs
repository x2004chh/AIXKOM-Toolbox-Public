using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;
using OpenCvSharp;

namespace EcommerceImageCompressor.Imaging;

/// <summary>
/// OpenCV implementation of the legacy Python subject-analysis algorithm.
/// Face detection is enabled when a Haar cascade can be resolved; all other
/// analysis remains available when the cascade model is absent.
/// </summary>
public sealed class OpenCvSubjectAnalyzer : ISubjectAnalyzer, IDisposable
{
    public const string CascadeFileName = "haarcascade_frontalface_default.xml";
    public const string CascadeEnvironmentVariable = "ECOM_IMAGE_HAAR_CASCADE";

    private readonly CascadeClassifier? _faceCascade;
    private readonly object _faceCascadeGate = new();
    private bool _disposed;

    public OpenCvSubjectAnalyzer(string? cascadePath = null)
    {
        FaceCascadePath = ResolveCascadePath(cascadePath);
        if (FaceCascadePath is null)
        {
            return;
        }

        try
        {
            var classifier = new CascadeClassifier(FaceCascadePath);
            if (classifier.Empty())
            {
                classifier.Dispose();
                return;
            }

            _faceCascade = classifier;
        }
        catch (OpenCVException)
        {
            _faceCascade = null;
        }
    }

    public string? FaceCascadePath { get; }

    public bool FaceCascadeAvailable => _faceCascade is not null;

    public async ValueTask<SubjectAnalysis> AnalyzeAsync(
        string sourcePath,
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        cancellationToken.ThrowIfCancellationRequested();

        if (!File.Exists(sourcePath))
        {
            throw new FileNotFoundException("图片文件不存在。", sourcePath);
        }

        var encoded = await File.ReadAllBytesAsync(sourcePath, cancellationToken).ConfigureAwait(false);
        cancellationToken.ThrowIfCancellationRequested();

        using var decoded = Cv2.ImDecode(encoded, ImreadModes.Unchanged);
        if (decoded.Empty())
        {
            throw new InvalidDataException($"无法解码图片：{sourcePath}");
        }

        using var normalized = NormalizeToEightBit(decoded);
        using var rgb = new Mat();
        using var alpha = new Mat();
        SplitRgbAndAlpha(normalized, rgb, alpha);

        cancellationToken.ThrowIfCancellationRequested();
        var backgroundColor = SampleBackground(rgb, cancellationToken);
        using var mask = EstimateMask(rgb, alpha, backgroundColor, cancellationToken);
        var subjectBox = LargestBoundingBox(mask, rgb.Width, rgb.Height);
        var faceBox = DetectFace(rgb);

        var foregroundRatio = Cv2.CountNonZero(mask) / Math.Max(1d, (double)mask.Rows * mask.Cols);
        var fullBodyScore = EstimateFullBodyScore(rgb.Width, rgb.Height, subjectBox, faceBox);

        return new SubjectAnalysis
        {
            ImageSize = new ImageSize(rgb.Width, rgb.Height),
            SubjectBox = subjectBox,
            BackgroundColor = backgroundColor,
            FaceBox = faceBox,
            ForegroundRatio = foregroundRatio,
            FullBodyScore = fullBodyScore,
            TouchesTop = subjectBox.Y <= (int)(rgb.Height * 0.05d),
            TouchesBottom = subjectBox.Y + subjectBox.Height >= (int)(rgb.Height * 0.95d),
            TouchesLeft = subjectBox.X <= (int)(rgb.Width * 0.04d),
            TouchesRight = subjectBox.X + subjectBox.Width >= (int)(rgb.Width * 0.96d),
            MaskConfidence = Math.Clamp(foregroundRatio * 1.8d, 0.15d, 1d),
        };
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _faceCascade?.Dispose();
        _disposed = true;
    }

    private static Mat NormalizeToEightBit(Mat decoded)
    {
        if (decoded.Depth() == MatType.CV_8U)
        {
            return decoded.Clone();
        }

        var normalized = new Mat();
        var scale = decoded.Depth() == MatType.CV_16U ? 1d / 257d : 255d;
        decoded.ConvertTo(normalized, MatType.MakeType(MatType.CV_8U, decoded.Channels()), scale);
        return normalized;
    }

    private static void SplitRgbAndAlpha(Mat source, Mat rgb, Mat alpha)
    {
        switch (source.Channels())
        {
            case 4:
                Cv2.CvtColor(source, rgb, ColorConversionCodes.BGRA2RGB);
                Cv2.ExtractChannel(source, alpha, 3);
                break;
            case 3:
                Cv2.CvtColor(source, rgb, ColorConversionCodes.BGR2RGB);
                alpha.Create(source.Rows, source.Cols, MatType.CV_8UC1);
                alpha.SetTo(Scalar.All(255));
                break;
            case 2:
                var channels = Cv2.Split(source);
                try
                {
                    Cv2.CvtColor(channels[0], rgb, ColorConversionCodes.GRAY2RGB);
                    channels[1].CopyTo(alpha);
                }
                finally
                {
                    foreach (var channel in channels)
                    {
                        channel.Dispose();
                    }
                }
                break;
            case 1:
                Cv2.CvtColor(source, rgb, ColorConversionCodes.GRAY2RGB);
                alpha.Create(source.Rows, source.Cols, MatType.CV_8UC1);
                alpha.SetTo(Scalar.All(255));
                break;
            default:
                throw new InvalidDataException($"不支持的图片通道数：{source.Channels()}");
        }
    }

    private static unsafe RgbColor SampleBackground(Mat rgb, CancellationToken cancellationToken)
    {
        var rows = rgb.Rows;
        var columns = rgb.Cols;
        var marginHeight = Math.Min(rows, Math.Max(4, rows / 20));
        var marginWidth = Math.Min(columns, Math.Max(4, columns / 20));
        var sampleCount = checked((marginHeight * columns * 2) + (marginWidth * rows * 2));
        var red = new byte[sampleCount];
        var green = new byte[sampleCount];
        var blue = new byte[sampleCount];
        var sampleIndex = 0;

        void AddRow(int row)
        {
            var pixels = (Vec3b*)rgb.Ptr(row).ToPointer();
            for (var column = 0; column < columns; column++)
            {
                red[sampleIndex] = pixels[column].Item0;
                green[sampleIndex] = pixels[column].Item1;
                blue[sampleIndex] = pixels[column].Item2;
                sampleIndex++;
            }
        }

        for (var row = 0; row < marginHeight; row++)
        {
            AddRow(row);
        }

        for (var row = rows - marginHeight; row < rows; row++)
        {
            AddRow(row);
        }

        for (var row = 0; row < rows; row++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var pixels = (Vec3b*)rgb.Ptr(row).ToPointer();
            for (var column = 0; column < marginWidth; column++)
            {
                red[sampleIndex] = pixels[column].Item0;
                green[sampleIndex] = pixels[column].Item1;
                blue[sampleIndex] = pixels[column].Item2;
                sampleIndex++;
            }

            for (var column = columns - marginWidth; column < columns; column++)
            {
                red[sampleIndex] = pixels[column].Item0;
                green[sampleIndex] = pixels[column].Item1;
                blue[sampleIndex] = pixels[column].Item2;
                sampleIndex++;
            }
        }

        return new RgbColor(Median(red), Median(green), Median(blue));
    }

    private static Mat EstimateMask(
        Mat rgb,
        Mat alpha,
        RgbColor background,
        CancellationToken cancellationToken)
    {
        var rawMask = new Mat(rgb.Rows, rgb.Cols, MatType.CV_8UC1);
        if (Cv2.Mean(alpha).Val0 < 250d)
        {
            Cv2.Threshold(alpha, rawMask, 15d, 255d, ThresholdTypes.Binary);
        }
        else
        {
            BuildColorDistanceMask(rgb, rawMask, background, cancellationToken);
        }

        using (rawMask)
        using (var kernel = Cv2.GetStructuringElement(MorphShapes.Rect, new Size(5, 5)))
        using (var closed = new Mat())
        using (var opened = new Mat())
        using (var blurred = new Mat())
        {
            Cv2.MorphologyEx(rawMask, closed, MorphTypes.Close, kernel, iterations: 2);
            Cv2.MorphologyEx(closed, opened, MorphTypes.Open, kernel, iterations: 1);
            Cv2.GaussianBlur(opened, blurred, new Size(0, 0), 1.1d);

            var result = new Mat();
            Cv2.Threshold(blurred, result, 40d, 255d, ThresholdTypes.Binary);
            return result;
        }
    }

    private static unsafe void BuildColorDistanceMask(
        Mat rgb,
        Mat mask,
        RgbColor background,
        CancellationToken cancellationToken)
    {
        var rows = rgb.Rows;
        var columns = rgb.Cols;
        var distances = new float[checked(rows * columns)];
        var index = 0;
        for (var row = 0; row < rows; row++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var pixels = (Vec3b*)rgb.Ptr(row).ToPointer();
            for (var column = 0; column < columns; column++)
            {
                distances[index++] = ColorDistance(pixels[column], background);
            }
        }

        Array.Sort(distances);
        var threshold = Math.Max(18d, Percentile(distances, 0.70d));

        for (var row = 0; row < rows; row++)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var pixels = (Vec3b*)rgb.Ptr(row).ToPointer();
            var maskRow = (byte*)mask.Ptr(row).ToPointer();
            for (var column = 0; column < columns; column++)
            {
                maskRow[column] = ColorDistance(pixels[column], background) > threshold ? (byte)255 : (byte)0;
            }
        }
    }

    private static IntRect LargestBoundingBox(Mat mask, int width, int height)
    {
        Cv2.FindContours(
            mask,
            out Point[][] contours,
            out _,
            RetrievalModes.External,
            ContourApproximationModes.ApproxSimple);

        if (contours.Length == 0)
        {
            return new IntRect(0, 0, width, height);
        }

        var largest = contours.MaxBy(static contour => Cv2.ContourArea(contour))!;
        var rectangle = Cv2.BoundingRect(largest);
        if ((long)rectangle.Width * rectangle.Height < (long)width * height * 0.06d)
        {
            return new IntRect(0, 0, width, height);
        }

        return new IntRect(rectangle.X, rectangle.Y, rectangle.Width, rectangle.Height);
    }

    private IntRect? DetectFace(Mat rgb)
    {
        if (_faceCascade is null)
        {
            return null;
        }

        using var gray = new Mat();
        Cv2.CvtColor(rgb, gray, ColorConversionCodes.RGB2GRAY);
        var minimumSide = Math.Max(32, Math.Min(gray.Rows, gray.Cols) / 10);
        Rect[] faces;
        lock (_faceCascadeGate)
        {
            faces = _faceCascade.DetectMultiScale(
                gray,
                scaleFactor: 1.1d,
                minNeighbors: 5,
                flags: (HaarDetectionTypes)0,
                minSize: new Size(minimumSide, minimumSide));
        }

        if (faces.Length == 0)
        {
            return null;
        }

        var largest = faces.MaxBy(static face => (long)face.Width * face.Height);
        return new IntRect(largest.X, largest.Y, largest.Width, largest.Height);
    }

    private static double EstimateFullBodyScore(
        int width,
        int height,
        IntRect subject,
        IntRect? face)
    {
        var safeWidth = Math.Max(width, 1);
        var safeHeight = Math.Max(height, 1);
        var verticalSpan = subject.Height / (double)safeHeight;
        var topAligned = subject.Y <= height * 0.12d
            ? 1d
            : Math.Max(0d, 1d - (((double)subject.Y / safeHeight) - 0.12d) * 3d);
        var bottomAligned = subject.Y + subject.Height >= height * 0.88d
            ? 1d
            : Math.Max(0d, (double)(subject.Y + subject.Height) / safeHeight);
        var slender = Math.Max(0d, 1d - (((double)subject.Width / safeWidth) - 0.58d));
        var faceHint = face is { } faceRectangle && faceRectangle.Y < height * 0.28d ? 0.25d : 0d;
        var score = verticalSpan * 0.45d
            + topAligned * 0.2d
            + bottomAligned * 0.2d
            + slender * 0.15d
            + faceHint;
        return Math.Clamp(score, 0d, 1d);
    }

    private static float ColorDistance(Vec3b pixel, RgbColor background)
    {
        var red = pixel.Item0 - background.Red;
        var green = pixel.Item1 - background.Green;
        var blue = pixel.Item2 - background.Blue;
        return MathF.Sqrt((red * red) + (green * green) + (blue * blue));
    }

    private static double Percentile(float[] sortedValues, double percentile)
    {
        if (sortedValues.Length == 0)
        {
            return 0d;
        }

        var position = (sortedValues.Length - 1) * percentile;
        var lower = (int)Math.Floor(position);
        var upper = (int)Math.Ceiling(position);
        if (lower == upper)
        {
            return sortedValues[lower];
        }

        var fraction = position - lower;
        return sortedValues[lower] + ((sortedValues[upper] - sortedValues[lower]) * fraction);
    }

    private static byte Median(byte[] values)
    {
        Array.Sort(values);
        var middle = values.Length / 2;
        return values.Length % 2 == 1
            ? values[middle]
            : (byte)((values[middle - 1] + values[middle]) / 2);
    }

    private static string? ResolveCascadePath(string? explicitPath)
    {
        if (!string.IsNullOrWhiteSpace(explicitPath))
        {
            var fullPath = Path.GetFullPath(explicitPath);
            return File.Exists(fullPath) ? fullPath : null;
        }

        var environmentPath = Environment.GetEnvironmentVariable(CascadeEnvironmentVariable);
        var candidates = new[]
        {
            environmentPath,
            Path.Combine(AppContext.BaseDirectory, "Models", CascadeFileName),
            Path.Combine(AppContext.BaseDirectory, CascadeFileName),
        };

        return candidates
            .Where(static path => !string.IsNullOrWhiteSpace(path))
            .Select(static path => Path.GetFullPath(path!))
            .FirstOrDefault(File.Exists);
    }
}
