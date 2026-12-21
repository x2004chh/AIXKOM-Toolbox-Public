[CmdletBinding()]
param(
    [switch]$SkipFrontend,

    [ValidatePattern('^[A-Za-z0-9_][A-Za-z0-9_-]*$')]
    [string]$Package,

    [ValidateRange(1, 2147483647)]
    [int]$Jobs = [Math]::Max(1, [int]([Environment]::ProcessorCount / 4))
)

(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$env:CARGO_BUILD_JOBS = [string]$Jobs
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$results = [ordered]@{
    '环境' = '未运行'
    '编码' = '未运行'
    'fmt' = '未运行'
    'clippy' = '未运行'
    'clippy(test-doubles)' = '未运行'
    'Rust' = '未运行'
    'npm ci' = '未运行'
    '前端' = '未运行'
}
$failed = $false
if ($SkipFrontend) {
    $results['npm ci'] = '跳过'
    $results['前端'] = '跳过'
}

function Get-FrontendInputHash {
    $files = 'ui/package.json', 'ui/package-lock.json'
    (Get-FileHash -LiteralPath $files -Algorithm SHA256).Hash -join ' '
}

function Test-FrontendDependencies {
    param([string]$Stamp, [string]$InputHash)

    $installedLock = 'ui/node_modules/.package-lock.json'
    if (-not (Test-Path -LiteralPath $Stamp -PathType Leaf) -or
        -not (Test-Path -LiteralPath $installedLock -PathType Leaf)) {
        return $false
    }

    $expectedStamp = "$InputHash $((Get-FileHash -LiteralPath $installedLock).Hash)"
    if (([string](Get-Content -LiteralPath $Stamp -Raw)).Trim() -ne $expectedStamp) {
        return $false
    }

    $installed = Get-Content -LiteralPath $installedLock -Raw -Encoding UTF8 | ConvertFrom-Json
    foreach ($packageEntry in $installed.packages.PSObject.Properties) {
        $manifest = Join-Path (Join-Path 'ui' $packageEntry.Name) 'package.json'
        if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) {
            return $false
        }
        try {
            $version = (Get-Content -LiteralPath $manifest -Raw -Encoding UTF8 | ConvertFrom-Json).version
        }
        catch {
            return $false
        }
        if ($version -ne $packageEntry.Value.version) {
            return $false
        }
    }
    return $true
}

$step = '环境'
Push-Location -LiteralPath $repoRoot
try {
    # PowerShell 7 can turn native exit codes into exceptions. Handle the codes below.
    $PSNativeCommandUseErrorActionPreference = $false

    . (Join-Path $PSScriptRoot 'env.ps1') -Jobs $Jobs -SkipFrontend:$SkipFrontend
    $results[$step] = '通过'

    $step = '编码'
    & $env:RUST_ANYTHING_PYTHON -X utf8 -B -I (Join-Path $PSScriptRoot 'check_text.py')
    $results[$step] = if ($LASTEXITCODE -eq 0) { '通过' } else { '失败' }

    $fmtScope = @('--all')
    $cargoScope = @('--workspace')
    if ($Package) {
        $fmtScope = @('--package', $Package)
        $cargoScope = @('--package', $Package)
    }

    $step = 'fmt'
    & cargo.exe fmt @fmtScope --check
    $results[$step] = if ($LASTEXITCODE -eq 0) { '通过' } else { '失败' }

    $step = 'clippy'
    & cargo.exe clippy @cargoScope --all-targets -- -D warnings
    $results[$step] = if ($LASTEXITCODE -eq 0) { '通过' } else { '失败' }

    $step = 'clippy(test-doubles)'
    $previousOutputEncoding = [Console]::OutputEncoding
    try {
        [Console]::OutputEncoding = [Text.Encoding]::UTF8
        $metadataJson = & cargo.exe metadata --offline --no-deps --format-version 1
        if ($LASTEXITCODE -ne 0) {
            throw "cargo metadata 失败（退出码 $LASTEXITCODE）。"
        }
    }
    finally {
        [Console]::OutputEncoding = $previousOutputEncoding
    }
    $metadata = ($metadataJson -join "`n") | ConvertFrom-Json
    $testDoublePackages = @($metadata.packages | Where-Object {
        $_.id -cin $metadata.workspace_members -and
        $_.features.PSObject.Properties.Name -ccontains 'test-doubles' -and
        (-not $Package -or $_.name -ceq $Package)
    } | Sort-Object -Property name | Select-Object -ExpandProperty name)

    if ($testDoublePackages.Count -eq 0) {
        $results[$step] = if ($Package) { '跳过' } else { '跳过（无包）' }
    }
    else {
        $failedPackages = [Collections.Generic.List[string]]::new()
        foreach ($packageName in $testDoublePackages) {
            & cargo.exe clippy -p $packageName --features test-doubles --all-targets -- -D warnings
            if ($LASTEXITCODE -ne 0) {
                $failedPackages.Add($packageName)
            }
        }
        $results[$step] = if ($failedPackages.Count -eq 0) {
            "通过（$($testDoublePackages.Count) 个包）"
        }
        else {
            "失败（$($failedPackages -join '、')）"
        }
    }

    $step = 'Rust'
    $rust = @{ Passed = 0; Failed = 0; Ignored = 0 }
    & cargo.exe test @cargoScope -- --test-threads $Jobs | ForEach-Object {
        Write-Host $_
        if ($_ -match '^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;') {
            $rust.Passed += [int]$Matches[1]
            $rust.Failed += [int]$Matches[2]
            $rust.Ignored += [int]$Matches[3]
        }
    }
    $status = if ($LASTEXITCODE -eq 0) { '通过' } else { '失败' }
    $results[$step] = "$status（$($rust.Passed) 通过，$($rust.Failed) 失败，$($rust.Ignored) 忽略）"

    if (-not $SkipFrontend) {
        $step = 'npm ci'
        $stamp = 'ui/node_modules/.aixkom-check-lock'
        $inputHash = Get-FrontendInputHash
        if (Test-FrontendDependencies -Stamp $stamp -InputHash $inputHash) {
            $results[$step] = '已同步'
        }
        else {
            & npm.cmd --prefix ui ci --legacy-peer-deps --offline --no-audit --include=dev
            if ($LASTEXITCODE -eq 0) {
                if ((Get-FrontendInputHash) -ne $inputHash) {
                    throw '前端锁文件或清单在安装期间发生变化，请重新运行检查。'
                }
                $installedHash = (Get-FileHash -LiteralPath 'ui/node_modules/.package-lock.json').Hash
                Set-Content -LiteralPath $stamp -Value "$inputHash $installedHash" -Encoding ASCII
                $results[$step] = '通过'
            }
            else {
                $results[$step] = '失败'
                $results['前端'] = '跳过'
                Write-Host '前端离线安装失败，请检查 npm 输出及本地缓存。'
            }
        }

        if ($results[$step] -ne '失败') {
            $step = '前端'
            $testFiles = @(Get-ChildItem -LiteralPath 'ui/tests' -Filter '*.test.mjs' -File |
                Sort-Object Name | Select-Object -ExpandProperty FullName)
            if ($testFiles.Count -eq 0) {
                throw 'ui/tests 下找不到 *.test.mjs 测试文件。'
            }
            $frontend = @{ pass = 0; fail = 0; skipped = 0; cancelled = 0; todo = 0 }
            & node.exe --test --test-reporter=tap --test-concurrency=$Jobs @testFiles | ForEach-Object {
                Write-Host $_
                if ($_ -match '^# (pass|fail|skipped|cancelled|todo) (\d+)$') {
                    $frontend[$Matches[1]] = [int]$Matches[2]
                }
            }
            $status = if ($LASTEXITCODE -eq 0) { '通过' } else { '失败' }
            $notRun = $frontend.skipped + $frontend.todo + $frontend.cancelled
            $results[$step] = "$status（$($frontend.pass) 通过，$($frontend.fail) 失败，$notRun 未执行）"
        }
    }
}
catch {
    $failed = $true
    $results[$step] = '失败'
    Write-Host $_.Exception.Message
}
finally {
    Pop-Location
    $failed = $failed -or [bool]($results.Values -match '^失败')
    $summary = foreach ($key in $results.Keys) { "$key $($results[$key])" }
    Write-Host ('检查汇总 | ' + ($summary -join ' | '))
}

if ($failed) {
    exit 1
}
exit 0
