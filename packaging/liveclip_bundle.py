"""Package the verified Windows LiveClip engine and its baseline offline models."""
import argparse
import hashlib
from pathlib import Path, PurePosixPath
import shutil
from zipfile import ZipFile


SHA256 = 'f7df0798f44264525313cb21a8c6e39299ba34922ed825889768088b42889fc6'
REQUIRED = (
    'app/直播切片工作台.exe', 'app/resources/app.asar', 'app/resources/recording-tools/ffmpeg.exe',
    'app/resources/LICENSE-HotClip.txt', 'models/whisper/ggml-model.bin',
)


def install(archive, destination):
    with archive.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != SHA256:
            raise ValueError('Expected the verified LiveClip Studio 1.8.3 Windows portable ZIP.')
    seen = set()
    with ZipFile(archive) as source:
        for entry in source.infolist():
            parts = PurePosixPath(entry.filename).parts
            if entry.is_dir() or len(parts) < 3 or parts[0] != 'LiveClipStudio' or parts[1] not in {'app', 'models', 'licenses'}:
                continue
            relative = parts[1:]
            key = '/'.join(relative)
            if any(part in {'.', '..'} or '\\' in part or ':' in part for part in relative) or key.casefold() in seen:
                raise ValueError(f'Unexpected ZIP entry: {entry.filename}')
            seen.add(key.casefold())
            target = destination.joinpath(*relative)
            target.parent.mkdir(parents=True, exist_ok=True)
            with source.open(entry) as original, target.open('wb') as output:
                shutil.copyfileobj(original, output)
    if not all((destination / name).is_file() for name in REQUIRED):
        raise ValueError('The LiveClip bundle is incomplete.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('archive', type=Path)
    parser.add_argument('destination', type=Path)
    args = parser.parse_args()
    install(args.archive, args.destination)
