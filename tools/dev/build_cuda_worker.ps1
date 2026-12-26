# Build into an empty staging directory only. Never update a live installation.
param(
    [Parameter(Mandatory=$true)][string]$RuntimeSource,
    [Parameter(Mandatory=$true)][string]$Stage
)
$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $RuntimeSource).Path
$stagePath = [IO.Path]::GetFullPath($Stage)
if (Test-Path -LiteralPath $stagePath) { throw 'Use a new staging directory' }
$root = (Resolve-Path "$PSScriptRoot/../..").Path
Push-Location $root
try {
    $target = "$stagePath/target"
    & cargo build --offline --locked --release -p liveclip-cuda-worker --target x86_64-pc-windows-msvc --target-dir $target -j 2
    if ($LASTEXITCODE) { throw 'CUDA worker build failed' }
    $gpu = New-Item -ItemType Directory "$stagePath/gpu"
    foreach ($name in 'cublas64_13.dll','cublasLt64_13.dll','cudart64_13.dll') {
        Copy-Item -LiteralPath "$source/$name" -Destination $gpu
    }
    $native = if (Test-Path "$source/runtimes/cuda/win-x64") {"$source/runtimes/cuda/win-x64"} else {$source}
    foreach ($name in 'whisper.dll','ggml-base-whisper.dll','ggml-cpu-whisper.dll','ggml-cuda-whisper.dll','ggml-whisper.dll') {
        Copy-Item -LiteralPath "$native/$name" -Destination $gpu
    }
    Copy-Item "$target/x86_64-pc-windows-msvc/release/liveclip-cuda-worker.exe" -Destination $gpu
    $sha = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
    try {
        [string[]]$names = Get-ChildItem -LiteralPath $gpu -File -Name
        [Array]::Sort($names,[StringComparer]::Ordinal)
        foreach ($name in $names) {
            $sha.AppendData([Text.Encoding]::UTF8.GetBytes($name))
            $sha.AppendData([byte[]]@(0))
            $sha.AppendData([Convert]::FromHexString((Get-FileHash -LiteralPath "$gpu/$name").Hash))
        }
        $digest = [Convert]::ToHexString($sha.GetHashAndReset()).ToLowerInvariant()
        [IO.File]::WriteAllText("$stagePath/verified.sha256",$digest)
        Write-Output "GPU tree $digest"
        if (!(Select-String -LiteralPath "$root/src-tauri/src/liveclip_host/speech/gpu.rs" -Pattern $digest -SimpleMatch -Quiet)) {
            Write-Warning 'Different build. Verify fixture and review the GPU pin before packaging.'
        }
    } finally { $sha.Dispose() }
} finally { Pop-Location }
