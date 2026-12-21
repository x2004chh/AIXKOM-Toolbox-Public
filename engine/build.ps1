param([string]$DotnetPath = '')
$ErrorActionPreference = 'Stop'
if (-not $DotnetPath) {
    $installed = Get-Command dotnet -ErrorAction SilentlyContinue
    if ($installed) { $DotnetPath = $installed.Source }
    else { throw '请安装 .NET SDK 10.0.400，或通过 -DotnetPath 指定 dotnet.exe。' }
}
$env:DOTNET_CLI_HOME = Join-Path $PSScriptRoot '.dotnet-home'
$env:MSBUILDDISABLENODEREUSE = '1'
$project = Join-Path $PSScriptRoot 'src\Aixkom.Engine\Aixkom.Engine.csproj'
$destination = Join-Path $PSScriptRoot '..\runtime\engine'
Push-Location $PSScriptRoot
try {
    & $DotnetPath publish $project -c Release -r win-x64 --self-contained true -o $destination -p:BuildInParallel=false -p:UseSharedCompilation=false -m:1
    if ($LASTEXITCODE -ne 0) { throw "发布失败，退出码 $LASTEXITCODE。" }
} finally { Pop-Location }
