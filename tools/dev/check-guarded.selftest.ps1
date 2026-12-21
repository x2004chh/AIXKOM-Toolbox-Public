<#
.SYNOPSIS
check-guarded.ps1 的自测（L11c-2b0；L11d 同步 L11c-2b3：排除名单为空、必须给出获批媒体工具）。不运行 cargo，不访问红线目录。

  powershell -NoProfile -ExecutionPolicy Bypass -File tools/dev/check-guarded.selftest.ps1

点源 check-guarded.ps1 只取纯函数做断言；再以子进程黑盒验证运行前拒绝的路径（同卷 TEMP、缺少或不合格的获批媒体工具），
它们都在任何构建之前退出，不启动 cargo；同卷那一条只有同卷的纯断言先通过才会启动。任何一项失败则以 1 退出。
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$selfDir = $PSScriptRoot
$selfRepo = Split-Path -Parent (Split-Path -Parent $selfDir)
$guarded = Join-Path $selfDir 'check-guarded.ps1'

. $guarded

$script:assertCount = 0
$script:assertFailures = [Collections.Generic.List[string]]::new()

function Assert-True {
    param([bool]$Condition, [string]$Message)

    $script:assertCount++
    if (-not $Condition) {
        $script:assertFailures.Add($Message)
        Write-Host "FAIL: $Message"
    }
}

function Join-Sequence {
    param([AllowNull()] [object[]]$Items)

    return (@($Items) | ForEach-Object { [string]$_ }) -join [string][char]0x1F
}

function Assert-Sequence {
    param([object[]]$Expected, [object[]]$Actual, [string]$Message)

    $e = Join-Sequence $Expected
    $a = Join-Sequence $Actual
    if ($e -cne $a) {
        $Message = "$Message`n    预期：$(@($Expected) -join ' ')`n    实际：$(@($Actual) -join ' ')"
    }
    Assert-True ($e -ceq $a) $Message
}

function Get-Count {
    param([object[]]$Items, [string]$Value)

    return @(@($Items) | Where-Object { [string]$_ -ceq $Value }).Count
}

function Get-SkipTail {
    param([string[]]$Names)

    $tail = [Collections.Generic.List[string]]::new()
    foreach ($name in $Names) {
        $tail.Add('--skip')
        $tail.Add($name)
    }
    return , $tail.ToArray()
}

# ---------------------------------------------------------------------------
# 1. 排除名单（L11c-2b3 起为空）与夹具名
# ---------------------------------------------------------------------------
$names = [string[]](Get-GuardedSkipNames)
Assert-True ($names.Count -eq 0) "排除名应为空（L11c-2b3 删除全部具名排除），实际 $($names.Count) 项"
Assert-True ((Get-GuardedSkipNames) -is [string[]]) '空名单是 string[]，不是 $null'

# 扫描与 --skip 改写的逻辑仍在，用夹具名验证（这些名字不对应任何真实排除）。
$fixtureNames = [string[]]@('http_429', 'http_404', 'disconnect', 'slow_response', 'task_cancel')
$extra = 'p3b_writer::projected_interpiece_gap_exports_exact_pts_and_srt'
$scanNames = [string[]]($fixtureNames + $extra)
Assert-True ($scanNames.Count -eq 6) '夹具名 6 项（5 项 + 带模块路径的 1 项）'

# ---------------------------------------------------------------------------
# 2. 参数改写
# ---------------------------------------------------------------------------

# 前提：Windows PowerShell 调用函数时去掉 --。
function probe.exe { , $args }
$probed = [object[]](probe.exe clippy --workspace -- -D warnings)
Assert-Sequence @('clippy', '--workspace', '-D', 'warnings') $probed '前提：调用函数时 -- 被去掉'

$skipTail = Get-SkipTail $fixtureNames

# check.ps1 第 95 行：cargo.exe clippy @cargoScope --all-targets -- -D warnings
$got = Convert-GuardedCargoArgs -Arguments @('clippy', '--workspace', '--all-targets', '-D', 'warnings')
Assert-Sequence @('clippy', '--offline', '--locked', '--workspace', '--all-targets', '--', '-D', 'warnings') $got `
    'clippy：补 --offline --locked，在 -D 前补回 --'

# 第 123 行：test-doubles 包
$got = Convert-GuardedCargoArgs -Arguments @('clippy', '-p', 'aixkom-grade', '--features', 'test-doubles', '--all-targets', '-D', 'warnings')
Assert-Sequence @('clippy', '--offline', '--locked', '-p', 'aixkom-grade', '--features', 'test-doubles', '--all-targets', '--', '-D', 'warnings') $got `
    'clippy test-doubles：-- 补在第一个 -D 前'

# -NoFailFast 不影响 clippy
$got2 = Convert-GuardedCargoArgs -Arguments @('clippy', '--workspace', '--all-targets', '-D', 'warnings') -NoFailFast
Assert-True ((Get-Count $got2 '--no-fail-fast') -eq 0) 'clippy：-NoFailFast 不加 --no-fail-fast'

# 第 138 行：cargo.exe test @cargoScope -- --test-threads $Jobs（$Jobs 为 int）
$testArgs = @('test', '--workspace', '--test-threads', 3)
$got = Convert-GuardedCargoArgs -Arguments $testArgs
$expected = @('test', '--offline', '--locked', '--workspace', '--', '--test-threads', '3', '--exact')
Assert-Sequence $expected $got 'test：补 --offline --locked，在 --test-threads 前补回 --，追加 --exact（缺省名单为空，没有 --skip）'
Assert-True ((Get-Count $got '--skip') -eq 0) 'test：缺省名单为空，--skip 为 0 个'

$got = Convert-GuardedCargoArgs -Arguments $testArgs -SkipNames $fixtureNames
$expected = @('test', '--offline', '--locked', '--workspace', '--', '--test-threads', '3', '--exact') + $skipTail
Assert-Sequence $expected $got 'test -SkipNames：追加 --exact 与逐项 --skip（顺序同名单）'
Assert-True ((Get-Count $got '--skip') -eq $fixtureNames.Count) "test -SkipNames：--skip 恰 $($fixtureNames.Count) 个"

$got = Convert-GuardedCargoArgs -Arguments $testArgs -NoFailFast
$expected = @('test', '--offline', '--locked', '--no-fail-fast', '--workspace', '--', '--test-threads', '3', '--exact')
Assert-Sequence $expected $got 'test -NoFailFast：--no-fail-fast 在 cargo 一侧（-- 之前）'

# 第 102 行：metadata 已带 --offline
$got = Convert-GuardedCargoArgs -Arguments @('metadata', '--offline', '--no-deps', '--format-version', '1')
Assert-Sequence @('metadata', '--locked', '--offline', '--no-deps', '--format-version', '1') $got 'metadata：已有 --offline 只补 --locked'
Assert-True ((Get-Count $got '--') -eq 0) 'metadata：不加 --'

# 已带 --locked
$got = Convert-GuardedCargoArgs -Arguments @('build', '--release', '--locked', '-p', 'liveclip-asr-worker')
Assert-Sequence @('build', '--offline', '--release', '--locked', '-p', 'liveclip-asr-worker') $got 'build：已有 --locked 不重复'
$got = Convert-GuardedCargoArgs -Arguments @('build', '--frozen', '-p', 'x')
Assert-Sequence @('build', '--frozen', '-p', 'x') $got 'build：--frozen 已含 offline 与 locked'

# --offline --locked 只加一次（重复改写也不多加）
$once = Convert-GuardedCargoArgs -Arguments $testArgs -NoFailFast
$twice = Convert-GuardedCargoArgs -Arguments $once -NoFailFast
foreach ($flag in '--offline', '--locked', '--no-fail-fast', '--', '--exact') {
    Assert-True ((Get-Count $twice $flag) -eq 1) "重复改写后 $flag 仍只有 1 个"
}

# 已有 --（例如以字符串 '--' 传入）就沿用
$got = Convert-GuardedCargoArgs -Arguments @('test', '-p', 'x', '--', '--test-threads', '2')
Assert-Sequence @('test', '--offline', '--locked', '-p', 'x', '--', '--test-threads', '2', '--exact') $got 'test：已有 -- 时不再补'

# test 没有 --test-threads：-- 补在末尾
$got = Convert-GuardedCargoArgs -Arguments @('test', '-p', 'x')
Assert-Sequence @('test', '--offline', '--locked', '-p', 'x', '--', '--exact') $got 'test：无 --test-threads 时 -- 补在末尾'
$got = Convert-GuardedCargoArgs -Arguments @('test', '-p', 'x') -SkipNames $fixtureNames
Assert-Sequence (@('test', '--offline', '--locked', '-p', 'x', '--', '--exact') + $skipTail) $got 'test：无 --test-threads 且有名单时，--exact 与 --skip 都在 -- 之后'

# 其他子命令原样透传（含 -NoFailFast）
foreach ($case in @(
        , @('fmt', '--all', '--check')
        , @('fmt', '--package', 'aixkom-grade', '--check')
        , @('tree', '-e', 'no-dev', '-D', 'x')
        , @('rustc', '--release', '--', '-W', 'linker-messages'))) {
    $got = Convert-GuardedCargoArgs -Arguments $case -NoFailFast
    Assert-Sequence $case $got "$($case[0])：原样透传"
}
$got = Convert-GuardedCargoArgs -Arguments @()
Assert-True (@($got).Count -eq 0) '空参数：返回空'

# 子命令区分大小写（cargo 本身也区分）
$got = Convert-GuardedCargoArgs -Arguments @('Test', '-p', 'x')
Assert-Sequence @('Test', '-p', 'x') $got '子命令大小写不同则不改写'

# ---------------------------------------------------------------------------
# 3. 路径规则（纯函数，不访问文件系统）
# ---------------------------------------------------------------------------
$fakeRepo = 'E:\wt\l11g'
$mediaOk = 'D:\approved\recording-tools'   # 纯字符串判断，不访问文件系统
$good = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'chk1' -MediaToolsDirectory $mediaOk
Assert-True ($good.Problems.Count -eq 0) "C: 上的 TEMP 根应放行：$($good.Problems -join '；')"
Assert-True ($good.TempDir -ceq 'C:\Users\SampleUser\.aixb\chk1') 'TempDir = <TempRoot>\<Tag>'
Assert-True ($good.LogPath -ceq 'C:\Users\SampleUser\.aixb\chk1.log') '缺省日志 = <TempRoot>\<Tag>.log'
Assert-True ($good.TargetDir -ceq 'E:\wt\l11g\target') 'CARGO_TARGET_DIR = <工作树>\target'
Assert-True ($good.MediaToolsDirectory -ceq $mediaOk -and $good.MediaTools -ceq $mediaOk -and
    $good.Ffmpeg -ceq "$mediaOk\ffmpeg.exe" -and $good.Ffprobe -ceq "$mediaOk\ffprobe.exe") '媒体工具三项由 -MediaToolsDirectory 推导'
foreach ($missing in $null, '', '   ') {
    $plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'chk1' -MediaToolsDirectory $missing
    $hit = @($plan.Problems | Where-Object { $_ -like '缺少 -MediaToolsDirectory*' }).Count -eq 1
    Assert-True ($hit -and -not $plan.MediaToolsDirectory -and -not $plan.MediaTools -and -not $plan.Ffmpeg -and -not $plan.Ffprobe) `
        "缺省媒体目录被拒绝（L11c-2b3），不再指向 no-media-tools：'$missing'"
}

$sameVolume = @(
    @('E:\wt\l11g', 'E:\aixneg'),
    @('E:\wt\l11g', 'e:\tmp'),
    @('e:\wt\l11g', 'E:/tmp/'),
    @('E:\wt\l11g', 'E:\wt\l11g\tmp'),
    @('E:\wt\l11g', 'C:\..\E:\x')
)
foreach ($pair in $sameVolume[0..3]) {
    $plan = Get-GuardedPlan -RepoRoot $pair[0] -TempRoot $pair[1] -Tag 'neg'
    Assert-True (@($plan.Problems | Where-Object { $_ -like '*同在*卷*' }).Count -eq 1) "同卷拒绝：TEMP 根 $($pair[1])，工作树 $($pair[0])"
}
Assert-True (-not (Test-GuardedSameVolume 'C:\Users\SampleUser\.aixb\x' 'E:\wt')) 'C: 与 E: 不同卷'
Assert-True (Test-GuardedSameVolume '\\?\E:\a' 'e:\b') '\\?\ 前缀与大小写不影响同卷判断'
$realPlan = Get-GuardedPlan -RepoRoot $selfRepo -TempRoot ([IO.Path]::GetPathRoot($selfRepo) + 'aixneg') -Tag 'neg'
$sameVolumeOk = @($realPlan.Problems | Where-Object { $_ -like '*同在*卷*' }).Count -eq 1
Assert-True $sameVolumeOk '本工作树：同卷 TEMP 根被拒绝'

$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot ('C:\' + ('a' * 80)) -Tag 'x'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*RC2136*' }).Count -eq 1) 'TEMP 超过 78 B 被拒绝'
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot ('C:\' + ('a' * 73)) -Tag 'x' -MediaToolsDirectory $mediaOk
Assert-True ($plan.Problems.Count -eq 0) "TEMP 恰 78 B 放行：$($plan.Problems -join '；')"
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\临时' -Tag 'x'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*ASCII*' }).Count -eq 1) '非 ASCII TEMP 被拒绝'
foreach ($badTag in 'a b', '中文', '-x', 'a\b', '..', ('a' * 25), '') {
    $plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag $badTag
    Assert-True ($plan.Problems.Count -gt 0) "不合法的 -Tag '$badTag' 被拒绝"
}
foreach ($badRoot in 'relative\dir', 'E:relative', '\rooted-no-drive') {
    $plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot $badRoot -Tag 'x'
    Assert-True ($plan.Problems.Count -gt 0) "非绝对 TEMP 根 '$badRoot' 被拒绝"
}

# 日志位置
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -LogPath 'E:\wt\l11g\migration\x.log'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*工作树内*' }).Count -eq 1) '日志在仓库内被拒绝'
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -LogPath 'C:\Users\SampleUser\.aixb\X\a.log'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*一次性 TEMP 内*' }).Count -eq 1) '日志在一次性 TEMP 内被拒绝（大小写不敏感）'
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -LogPath 'E:\直播素材\a.log'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*红线*' }).Count -eq 1) '日志在红线目录被拒绝'
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -LogPath 'D:\logs\x.log' -MediaToolsDirectory $mediaOk
Assert-True ($plan.Problems.Count -eq 0) '仓库与红线之外的日志放行'

# -MediaToolsDirectory：四个红线目录及其子目录，含大小写、尾部斜杠、/、..、.、\\?\ 与尾部点变体
$forbidden = [string[]](Get-GuardedForbiddenRoots)
Assert-True ($forbidden.Count -eq 4) '红线目录 4 个'
foreach ($root in $forbidden) {
    $leaf = Split-Path -Leaf $root
    $variants = @(
        $root
        "$root\"
        "$root\\"
        $root.ToUpperInvariant()
        $root.ToLowerInvariant()
        $root.Replace('\', '/')
        "$root/"
        "$root\bin"
        "$root\app\resources\recording-tools"
        "$root\sub\.."
        "$root\.\bin"
        "$root\sub\..\..\$leaf\x"
        (Join-Path (Split-Path -Parent $root) "other\..\$leaf")
        "\\?\$root\bin"
        "$root."
        " $root "
    )
    foreach ($variant in $variants) {
        $plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -MediaToolsDirectory $variant
        $hit = @($plan.Problems | Where-Object { $_ -like '*-MediaToolsDirectory*红线*' }).Count -eq 1
        Assert-True ($hit -and -not $plan.MediaToolsDirectory -and $plan.Ffmpeg -ne "$variant\ffmpeg.exe") "红线媒体目录被拒绝：'$variant'"
    }
}
foreach ($allowed in 'E:\LiveClipStudio2', 'E:\LiveClipStudioX\bin', 'E:\直播素材备份', 'D:\approved\recording-tools',
    'C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱-rust-dev\tools', 'E:\other\LiveClipStudio') {
    $plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -MediaToolsDirectory $allowed
    Assert-True ($plan.Problems.Count -eq 0 -and $plan.MediaTools -ceq $allowed -and
        $plan.Ffmpeg -ceq "$allowed\ffmpeg.exe" -and $plan.Ffprobe -ceq "$allowed\ffprobe.exe") "红线之外的媒体目录放行：'$allowed'"
}
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\.aixb' -Tag 'x' -MediaToolsDirectory 'tools'
Assert-True (@($plan.Problems | Where-Object { $_ -like '*-MediaToolsDirectory 无效*' }).Count -eq 1) '相对媒体目录被拒绝'

# TEMP 根落在红线目录
$plan = Get-GuardedPlan -RepoRoot $fakeRepo -TempRoot 'C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱\t' -Tag 'x' -MediaToolsDirectory $mediaOk
# 缺省日志 <TempRoot>\x.log 也在红线下，会另报一条日志问题；这里只断言 TEMP 那一条。
Assert-True (@($plan.Problems | Where-Object { $_ -like '一次性 TEMP *红线*' }).Count -eq 1) 'TEMP 根在正式数据目录下被拒绝'
Assert-True (@($plan.Problems | Where-Object { $_ -like '日志 *红线*' }).Count -eq 1) 'TEMP 根在正式数据目录下：缺省日志同样被拒绝'

# ---------------------------------------------------------------------------
# 4. 日志扫描
# ---------------------------------------------------------------------------
$cmdLine = "[check-guarded] C:\Users\SampleUser\.cargo\bin\cargo.exe test --offline --locked --workspace -- --test-threads 3 --exact $((Get-SkipTail $scanNames) -join ' ')"
$found = @(Find-GuardedExecutedSkips -Lines @($cmdLine, '     Running tests\frozen_e2e.rs (target\debug\deps\frozen_e2e-0123.exe)', 'running 3 tests') -SkipNames $scanNames)
Assert-True ($found.Count -eq 0) '只在 --skip 参数中出现不算执行'

$found = @(Find-GuardedExecutedSkips -Lines @($cmdLine, "test $extra ... ok") -SkipNames $scanNames)
Assert-Sequence @($extra) $found "合成日志 'test $extra ... ok' 判为被执行"

$found = @(Find-GuardedExecutedSkips -Lines @(
        'test http_429 ... FAILED',
        '    test http_404 ... ignored',
        'test disconnect has been running for over 60 seconds',
        '---- slow_response stdout ----',
        'test task_cancel ...',
        'test http_4290 ... ok',
        'test other::http_429 ... ok',
        'test HTTP_429 ... ok',
        'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.01s',
        'note: test http_429 ... ok was skipped',
        '',
        $null) -SkipNames $scanNames)
Assert-Sequence @('http_429', 'http_404', 'disconnect', 'slow_response', 'task_cancel') $found `
    '执行行、长时提示与失败输出段判为执行；近似名、其他模块同名、大小写不同与行中引用不算'

$found = @(Find-GuardedExecutedSkips -Lines @() -SkipNames $scanNames)
Assert-True ($found.Count -eq 0) '空日志：无命中'

# L11c-2b3：缺省（空）名单时，无论日志里有什么，扫描都无命中
$found = @(Find-GuardedExecutedSkips -Lines @('test http_429 ... ok', "test $extra ... ok", 'failures:', "    $extra", '---- slow_response stdout ----'))
Assert-True ($found.Count -eq 0) '缺省（空）名单：扫描恒无命中'

# 合计
$rust = Get-GuardedRustTotals -Lines @(
    'test result: ok. 206 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out; finished in 9.10s',
    'test result: FAILED. 10 passed; 5 failed; 1 ignored; 0 measured; 31 filtered out; finished in 1.00s',
    'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s')
Assert-True ($rust.Passed -eq 216 -and $rust.Failed -eq 5 -and $rust.Ignored -eq 4 -and $rust.Filtered -eq 31 -and $rust.Results -eq 3) 'Rust 合计与 check.ps1 同一正则'
$frontend = Get-GuardedFrontendTotals -Lines @('# tests 146', '# pass 146', '# fail 0', '# skipped 0', '# todo 0', '# cancelled 0')
Assert-True ($frontend.Seen -and $frontend.pass -eq 146 -and $frontend.fail -eq 0) '前端 TAP 合计'
$failures = Get-GuardedFailures -Lines @('test a::b ... FAILED', 'test a::b ... FAILED', 'test c ... ok',
    'error: test failed, to rerun pass `-p media-process --test l10b_storage`')
Assert-Sequence @('a::b') $failures.Tests '失败用例去重'
Assert-True ($failures.Targets.Count -eq 1) '失败目标行'

# 失败名单（第一轮实测形态："test x ... " 被子进程输出打断，FAILED 单独成行；只有末尾名单完整）
$runLog = @(
    'test liveclip_host::a::one ... ',
    'child process stderr noise',
    'FAILED',
    'test liveclip_host::b::two ... FAILED',
    '',
    'failures:',
    '',
    '---- liveclip_host::b::two stdout ----',
    '    indented_line_inside_stdout',
    '',
    'failures:',
    '    liveclip_host::a::one',
    '    liveclip_host::b::two',
    '',
    'test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s',
    '    stray_indented_line')
$list = @(Get-GuardedFailureListNames -Lines $runLog)
Assert-Sequence @('liveclip_host::a::one', 'liveclip_host::b::two') $list '失败名单：只取 failures: 之后紧跟的缩进名'
$failures = Get-GuardedFailures -Lines $runLog
Assert-Sequence @('liveclip_host::b::two', 'liveclip_host::a::one') $failures.Tests '失败用例 = FAILED 行 ∪ 失败名单（被打断的那项也找回）'
Assert-True (@(Get-GuardedFailureListNames -Lines @()).Count -eq 0) '失败名单：空日志无命中'

$found = @(Find-GuardedExecutedSkips -Lines @('failures:', "    $extra", '') -SkipNames $scanNames)
Assert-Sequence @($extra) $found '排除名出现在失败名单中判为执行'
$found = @(Find-GuardedExecutedSkips -Lines @("    $extra", 'failures: none', "    $extra") -SkipNames $scanNames)
Assert-True ($found.Count -eq 0) '不紧跟 failures: 的缩进名不算执行'

# 日志文本不折行（第一轮实测 Tee-Object 在约 120 列折行）
$long = ('长' * 150) + ('x' * 150)
$records = @(& { Write-Host $long; Write-Host '' } 6>&1)
Assert-True ($records.Count -eq 2 -and $records[0] -is [Management.Automation.InformationRecord]) '前提：Write-Host 经 6>&1 到达为 InformationRecord'
Assert-True ((ConvertTo-GuardedLogText $records[0]) -ceq $long) '日志文本：InformationRecord 取原文，300 字符不折行'
Assert-True ((ConvertTo-GuardedLogText $records[1]) -ceq '') '日志文本：空 Write-Host 为空行'
Assert-True ((ConvertTo-GuardedLogText $long) -ceq $long) '日志文本：字符串原样'
Assert-True ((ConvertTo-GuardedLogText $null) -ceq '' -and (ConvertTo-GuardedLogText 3) -ceq '3') '日志文本：$null 为空，数字转字符串'

# ---------------------------------------------------------------------------
# 5. 端到端：同卷 TEMP 在任何构建之前拒绝（退出码 2，不创建目录）
# ---------------------------------------------------------------------------
if ($script:assertFailures.Count -eq 0 -and $sameVolumeOk) {
    $negativeRoot = [IO.Path]::GetPathRoot($selfRepo) + ('aixst-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
    $negativeTag = 'st' + (Get-Random -Maximum 99999)
    Assert-True (-not (Test-Path -LiteralPath $negativeRoot)) "负向 TEMP 根 $negativeRoot 事先不存在"
    $output = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guarded -Tag $negativeTag -TempRoot $negativeRoot -MediaToolsDirectory $mediaOk 2>&1 |
        ForEach-Object { [string]$_ }
    $code = $LASTEXITCODE
    Assert-True ($code -eq 2) "同卷负向：退出码应为 2，实际 $code"
    Assert-True (@($output | Where-Object { $_ -like '*同在*卷*' }).Count -ge 1) '同卷负向：输出说明同卷原因'
    Assert-True (@($output | Where-Object { $_ -like '*cargo*' -or $_ -like '*vswhere*' }).Count -eq 0) '同卷负向：没有走到环境或 cargo'
    Assert-True (-not (Test-Path -LiteralPath $negativeRoot)) '同卷负向：没有创建 TEMP 根'
}
else {
    Assert-True $false '前面的断言失败，跳过端到端同卷负向'
}

# ---------------------------------------------------------------------------
# 6. 获批媒体工具（L11c-2b3）：pin 文件本身，以及缺省、目录不存在、文件缺失、长度不符的拒绝路径
#    pin 预检写在 check-guarded.ps1 的运行段里，不是函数，所以这里以子进程黑盒验证（退出码 2，
#    什么都不创建，不启动 cargo）；路径规则、红线与缺省拒绝的纯函数断言见第 3 节。
# ---------------------------------------------------------------------------
$pinsPath = Join-Path $selfRepo (Get-GuardedPinsRelativePath)
Assert-True (Test-Path -LiteralPath $pinsPath -PathType Leaf) "pin 文件存在：$pinsPath"
$pinByKind = @{}
if (Test-Path -LiteralPath $pinsPath -PathType Leaf) {
    $pins = Get-Content -LiteralPath $pinsPath -Raw -Encoding UTF8 | ConvertFrom-Json
    foreach ($kind in 'ffmpeg', 'ffprobe') {
        $pin = @($pins.artifacts | Where-Object { $_.kind -ceq $kind })
        $complete = $pin.Count -eq 1 -and [string]$pin[0].sha256 -match '^[0-9A-Fa-f]{64}$' -and [string]$pin[0].bytes -match '^\d+$'
        Assert-True $complete "pin：kind=$kind 唯一，且有 64 位十六进制 SHA-256 与长度"
        if ($complete) { $pinByKind[$kind] = $pin[0] }
    }
}

function Invoke-GuardedNegative {
    param([string[]]$GuardedArgs)

    $captured = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $guarded @GuardedArgs 2>&1 | ForEach-Object { [string]$_ })
    return [pscustomobject]@{ Code = $LASTEXITCODE; Output = $captured }
}

function Assert-GuardedRefused {
    param([object]$Result, [string]$Pattern, [int]$MinLines, [string]$Case, [string]$Tag)

    Assert-True ($Result.Code -eq 2) "${Case}：退出码应为 2，实际 $($Result.Code)"
    Assert-True (@($Result.Output | Where-Object { $_ -like $Pattern }).Count -ge $MinLines) "${Case}：输出含 $Pattern 至少 $MinLines 行"
    Assert-True (@($Result.Output | Where-Object { $_ -like '*cargo*' -or $_ -like '*vswhere*' }).Count -eq 0) "${Case}：没有走到环境或 cargo"
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $script:userRoot $Tag))) "${Case}：没有创建一次性 TEMP"
}

$script:userRoot = if ($env:USERPROFILE) { Join-Path $env:USERPROFILE '.aixb' } else { $null }
$stWork = Join-Path ([IO.Path]::GetTempPath()) ('aixst-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$canRun = [bool]($script:userRoot -and $pinByKind.Count -eq 2 -and
    -not (Test-GuardedSameVolume $script:userRoot $selfRepo) -and
    -not (Get-GuardedForbiddenHit $stWork) -and
    -not (Test-Path -LiteralPath $stWork))
Assert-True $canRun '第 6 节前提：有 pin 与 USERPROFILE，默认 TEMP 根与工作树不同卷，临时目录不在红线下'
if ($canRun) {
    try {
        $tag = 'st' + (Get-Random -Maximum 99999)
        Assert-GuardedRefused (Invoke-GuardedNegative @('-Tag', $tag)) '*缺少 -MediaToolsDirectory*' 1 '缺省媒体目录' $tag

        $tag = 'st' + (Get-Random -Maximum 99999)
        Assert-GuardedRefused (Invoke-GuardedNegative @('-Tag', $tag, '-MediaToolsDirectory', $stWork)) '*不是已有目录*' 1 '媒体目录不存在' $tag

        [void](New-Item -ItemType Directory -Path $stWork)
        $tag = 'st' + (Get-Random -Maximum 99999)
        Assert-GuardedRefused (Invoke-GuardedNegative @('-Tag', $tag, '-MediaToolsDirectory', $stWork)) '*不是已有文件*' 2 '媒体目录里没有 ffmpeg.exe 与 ffprobe.exe' $tag

        foreach ($exe in 'ffmpeg.exe', 'ffprobe.exe') {
            [IO.File]::WriteAllBytes((Join-Path $stWork $exe), [byte[]](1, 2, 3))
        }
        $tag = 'st' + (Get-Random -Maximum 99999)
        $result = Invoke-GuardedNegative @('-Tag', $tag, '-MediaToolsDirectory', $stWork)
        Assert-GuardedRefused $result '*长度 3 B，与 pin * B 不符*' 2 '假工具长度与 pin 不符' $tag
        foreach ($kind in 'ffmpeg', 'ffprobe') {
            $needle = "*$kind.exe 长度 3 B，与 pin $($pinByKind[$kind].bytes) B 不符*"
            Assert-True (@($result.Output | Where-Object { $_ -like $needle }).Count -eq 1) "假工具：$kind 的长度与 pin $($pinByKind[$kind].bytes) B 逐项比对"
        }
    }
    finally {
        # 只清理本节自己创建的 aixst-* 目录；与 check-guarded.ps1 的 Remove-GuardedTree 一样用 Directory.Delete（不进入链接）。
        if ((Split-Path -Leaf $stWork) -clike 'aixst-*' -and [IO.Directory]::Exists($stWork)) {
            [IO.Directory]::Delete($stWork, $true)
        }
    }
    Assert-True (-not [IO.Directory]::Exists($stWork)) '第 6 节：临时目录已清理'
}

Write-Host "check-guarded selftest: $($script:assertCount) 项断言，$($script:assertFailures.Count) 项失败"
if ($script:assertFailures.Count -gt 0) {
    exit 1
}
exit 0
