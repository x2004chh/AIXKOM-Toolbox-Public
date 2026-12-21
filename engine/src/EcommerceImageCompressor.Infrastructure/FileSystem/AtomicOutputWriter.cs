using EcommerceImageCompressor.Core.Abstractions;

namespace EcommerceImageCompressor.Infrastructure.FileSystem;

/// <summary>
/// Writes to a temporary file in the destination directory and exposes the
/// result only after the producer completes successfully.
/// </summary>
public sealed class AtomicOutputWriter(bool overwriteExisting = true) : IOutputWriter
{
    public ValueTask WriteAsync(
        string destinationPath,
        ReadOnlyMemory<byte> content,
        CancellationToken cancellationToken = default) => new(
        WriteAsync(
            destinationPath,
            async (stream, token) => await stream.WriteAsync(content, token).ConfigureAwait(false),
            cancellationToken));

    public async Task WriteAsync(
        string destinationPath,
        Func<Stream, CancellationToken, Task> producer,
        CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(destinationPath);
        ArgumentNullException.ThrowIfNull(producer);

        var destination = Path.GetFullPath(destinationPath);
        var directory = Path.GetDirectoryName(destination);
        var fileName = Path.GetFileName(destination);
        if (string.IsNullOrWhiteSpace(directory) || string.IsNullOrWhiteSpace(fileName))
        {
            throw new ArgumentException("Destination must include a file name.", nameof(destinationPath));
        }

        cancellationToken.ThrowIfCancellationRequested();
        Directory.CreateDirectory(directory);

        var temporaryPath = Path.Combine(directory, $".{fileName}.{Guid.NewGuid():N}.tmp");
        var committed = false;

        try
        {
            await using (var stream = new FileStream(
                temporaryPath,
                FileMode.CreateNew,
                FileAccess.Write,
                FileShare.None,
                bufferSize: 64 * 1024,
                options: FileOptions.Asynchronous | FileOptions.SequentialScan))
            {
                await producer(stream, cancellationToken).ConfigureAwait(false);
                cancellationToken.ThrowIfCancellationRequested();
                await stream.FlushAsync(cancellationToken).ConfigureAwait(false);
                stream.Flush(flushToDisk: true);
            }

            cancellationToken.ThrowIfCancellationRequested();
            File.Move(temporaryPath, destination, overwrite: overwriteExisting);
            committed = true;
        }
        finally
        {
            if (!committed && File.Exists(temporaryPath))
            {
                try
                {
                    File.Delete(temporaryPath);
                }
                catch (IOException)
                {
                    // Preserve the producer/commit exception. A later cleanup pass can
                    // identify these files by the hidden-name + .tmp convention.
                }
                catch (UnauthorizedAccessException)
                {
                    // Same reasoning as above: cleanup failure must not hide the cause.
                }
            }
        }
    }
}
