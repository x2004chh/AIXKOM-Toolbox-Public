[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$LightCraftDirectory,
    # runtime/liveclip source tree with only the external artifacts, each checked against
    # packaging/rust/release-pins.json before and after copying. That file holds the three
    # externals (L11b-2r, migration/l11b-2r/README.md), so this tree holds bin/ffmpeg.exe,
    # bin/ffprobe.exe and models/whisper/ggml-model.bin, and a bin/liveclip-asr-worker.exe is
    # rejected (the worker is built from HEAD in the disposable copy and pinned there,
    # migration/l11c-2/README.md). Should the file omit the speech pair again (the schema 2
    # fallback, migration/l11b-2/README.md) it must hold exactly bin/ffmpeg.exe and
    # bin/ffprobe.exe: a worker, anything under models/ or any other entry is rejected and no
    # worker is built.
    [Parameter(Mandatory=$true)][string]$LiveclipRuntimeDirectory,
    # git.exe used for status, rev-parse and `git archive HEAD`. Defaults to `git` on PATH; there is
    # no guess from environment variables, and the build fails when neither is available.
    [string]$Git
)
$ErrorActionPreference = 'Stop'
if ($Git) {
    if (-not (Test-Path -LiteralPath $Git -PathType Leaf)) { throw "-Git $Git is not a file." }
    $Git = (Resolve-Path -LiteralPath $Git).ProviderPath
} else {
    $found = Get-Command git -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $found) { throw 'git was not found on PATH; pass -Git <path to git.exe>.' }
    $Git = $found.Source
}
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Push-Location -LiteralPath $repo
try {
    # Set before dot-sourcing env.ps1: its migration/r04/target default triggers RC2136
    # (turbojpeg-sys 1.2.0 CMake, "missing '=' in EXSTYLE") in an empty target directory.
    # /target/ is ignored by .gitignore. archive.py builds in the disposable HEAD copy's own
    # target and never trusts this inherited value.
    $env:CARGO_TARGET_DIR = Join-Path $repo 'target'
    . (Join-Path $repo 'tools/dev/env.ps1') -SkipFrontend
    & $env:RUST_ANYTHING_PYTHON -X utf8 -B (Join-Path $PSScriptRoot 'archive.py') `
        --lightcraft $LightCraftDirectory --liveclip-runtime $LiveclipRuntimeDirectory --git $Git
    if ($LASTEXITCODE -ne 0) { throw 'Rust release-liveclip ZIP build or extracted self-test failed.' }
} finally { Pop-Location }
