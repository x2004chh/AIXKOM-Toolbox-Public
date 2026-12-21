using EcommerceImageCompressor.Core.Abstractions;
using EcommerceImageCompressor.Core.Domain;

namespace EcommerceImageCompressor.Imaging;

/// <summary>
/// Phase-one analyzer. It deliberately reports the whole frame as the subject;
/// OpenCV analysis can replace it without changing Core or App contracts.
/// </summary>
public sealed class FallbackSubjectAnalyzer(IImageInspector inspector) : ISubjectAnalyzer
{
    public async ValueTask<SubjectAnalysis> AnalyzeAsync(
        string sourcePath,
        CancellationToken cancellationToken = default)
    {
        var metadata = await inspector.InspectAsync(sourcePath, cancellationToken);
        return new SubjectAnalysis
        {
            ImageSize = metadata.Size,
            SubjectBox = new IntRect(0, 0, metadata.Size.Width, metadata.Size.Height),
            BackgroundColor = new RgbColor(255, 255, 255),
            ForegroundRatio = 1d,
            MaskConfidence = 0.15d,
            TouchesTop = true,
            TouchesBottom = true,
            TouchesLeft = true,
            TouchesRight = true,
        };
    }
}
