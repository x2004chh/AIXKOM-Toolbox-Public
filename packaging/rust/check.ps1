$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
# Keep the native environment value ASCII; the process CWD is the real Unicode root.
$env:CARGO_TARGET_DIR = 'target'
Set-Location -LiteralPath $repo
Write-Host "CARGO_TARGET_DIR=$env:CARGO_TARGET_DIR"
if ($env:CARGO_TARGET_DIR.Contains([char]0xfffd)) { throw 'Invalid Unicode target path.' }
# Same Windows PowerShell process; no pwsh environment/argument forwarding.
& (Join-Path $repo 'tools/dev/check.ps1')
exit $LASTEXITCODE
