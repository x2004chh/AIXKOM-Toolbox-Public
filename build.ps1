param(
    [string]$Python = 'python',
    [string]$Node = 'node',
    [string]$Dotnet = 'dotnet'
)
$ErrorActionPreference = 'Stop'
$projectRoot = $PSScriptRoot
Push-Location $projectRoot
try {
    Push-Location 'ui'
    try {
        & $Node 'node_modules/vite/bin/vite.js' build
        if ($LASTEXITCODE -ne 0) { throw 'UI build failed' }
    } finally { Pop-Location }
    & $Dotnet publish 'engine/src/Aixkom.Engine/Aixkom.Engine.csproj' -c Release -r win-x64 --self-contained true -o 'runtime/engine'
    if ($LASTEXITCODE -ne 0) { throw 'Engine publish failed' }
    & $Python -m unittest discover -s tests -p 'test_*.py'
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed' }
    & $Python 'build_release.py'
    if ($LASTEXITCODE -ne 0) { throw 'Desktop packaging failed' }
    & $Python 'packaging/windows_archive.py'
    if ($LASTEXITCODE -ne 0) { throw 'Archive verification failed' }
} finally { Pop-Location }
