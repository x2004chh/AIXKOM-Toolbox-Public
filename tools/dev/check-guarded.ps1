<#
.SYNOPSIS
本机全量门禁：在 L11c-1 README §5 的防护下运行 tools/dev/check.ps1（不改它）。

.DESCRIPTION
必须提供本地媒体工具。
在 Windows PowerShell 5.1 中运行：

  powershell -NoProfile -ExecutionPolicy Bypass -File tools/dev/check-guarded.ps1 -MediaToolsDirectory <获批工具目录> [-Tag chk1] [-NoFailFast]

1. 一次性 TEMP/TMP = <TempRoot>\<Tag>（缺省 %USERPROFILE%\.aixb\<Tag>），事先必须不存在；
   与工作树同卷时在任何构建之前拒绝（同卷会多出 4 项与卷有关的失败）。
2. CARGO_TARGET_DIR = <工作树>\target，在点源 env.ps1（由 check.ps1 完成）之前设置，不信任继承值。
3. -MediaToolsDirectory 必填（L11c-2b3）：缺省、落在红线目录下（纯字符串判断，不访问）一律拒绝；
   必须是已存在的真实目录（非链接），其中 ffmpeg.exe、ffprobe.exe 是真实文件（非链接），长度与
   SHA-256 等于 packaging/rust/release-pins.json 的 pin。三个媒体变量由它推导：
   AIXKOM_L3_PHASE2_MEDIA_TOOLS = 目录，R11_FFMPEG / R11_FFPROBE = 目录下的两个文件。
4. 同进程定义函数 cargo.exe（函数优先于外部程序）：build/clippy/test/metadata 补 --offline --locked；
   test 追加 --exact 与 Get-GuardedSkipNames 的每一项 --skip（L11c-2b3 起为空）；补回 Windows PowerShell
   调用函数时去掉的 --；-NoFailFast 只对 test。
5. 日志逐行原样写到 -LogPath（UTF-8，不经 Out-File，不按宿主宽度折行；缺省 <TempRoot>\<Tag>.log），结束后扫描：
   排除名以 "test <名字> ..." 出现即判失败（名单为空时扫描恒为 ok）。
6. 记录系统 TEMP 顶层 .tmp* 与 lc-* 计数，结束时只删除本次的 <TempRoot>\<Tag>。

退出码：2 = 运行前拒绝（什么都没创建）；3 = 日志扫描发现排除名被执行；4 = 一次性 TEMP 删不掉；
否则为 check.ps1 的退出码。说明见 migration/l11c-2b0/README.md 与 migration/l11c-2b3/README.md。
#>
[CmdletBinding()]
param(
    # 一次性 TEMP 目录名：短 ASCII。缺省由时间生成（g + yyMMddHHmmss）。
    [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9_-]{0,23}$')]
    [string]$Tag,

    # 日志路径。缺省 <TempRoot>\<Tag>.log；不能在仓库、一次性 TEMP 或红线目录里，事先必须不存在。
    [string]$LogPath,

    # 必填（L11c-2b3）：获批媒体工具目录（含 ffmpeg.exe、ffprobe.exe，按 release-pins.json 核对）。
    # 缺省时退出 2；红线目录及其子目录一律拒绝。不用 [Parameter(Mandatory)]：-File 运行时它会交互提示。
    [string]$MediaToolsDirectory,

    # 只对 cargo test 加 --no-fail-fast。
    [switch]$NoFailFast,

    # 透传给 check.ps1。
    [switch]$SkipFrontend,
    [ValidateRange(0, 2147483647)]
    [int]$Jobs = 0,

    # 仅供测试（同卷负向用例）。缺省 %USERPROFILE%\.aixb。
    [string]$TempRoot
)

# ---------------------------------------------------------------------------
# 常量（以函数返回字面量：Windows PowerShell 的 $script: 按调用链动态解析，
# cargo.exe 函数在 check.ps1 中被调用时取不到本脚本的脚本作用域变量）
# ---------------------------------------------------------------------------

# 具名排除（与 --exact 一起使用，按完整测试名匹配）。L11c-2b3 起为空：原来的 32 项
# （migration/l10b-p3b/README.md 第 61–92 行 30 项、L11c-1 补充的
# p3b_writer::projected_interpiece_gap_exports_exact_pts_and_srt、L11c-2b1 §9 补充的
# port_renders_from_long_verbatim_scratch_and_staging_paths）都是因为测试会回落到红线目录里的工具；
# 测试改为只从环境变量取工具并按 pin 核对后全部恢复运行（migration/l11c-2b3/README.md）。
# 返回空的 string[]（不是 $null），调用方无需特判。
function Get-GuardedSkipNames {
    return , ([string[]]@())
}

# 获批媒体工具的 pin 来源（相对工作树）。
function Get-GuardedPinsRelativePath { 'packaging\rust\release-pins.json' }

# 红线：用户数据与录像、正式数据目录。不读不写。
function Get-GuardedForbiddenRoots {
    @(
        'E:\LiveClipStudio'
        'E:\直播素材'
        'E:\直播回放下载'
        'C:\Users\SampleUser\AppData\Local\AIXKOM电商工具箱'
    )
}

# RC2136：TEMP 字节数 + 122 ≤ 200（migration/l11c-1/README.md §2），即 TEMP 最长 78 B。
function Get-GuardedMaxTempBytes { 78 }

# ---------------------------------------------------------------------------
# 纯函数
# ---------------------------------------------------------------------------

# 规范化为绝对路径：/ 改 \，去掉 \\?\ 前缀，解析 . 与 ..，去掉尾部斜杠（根除外）。
# 只接受绝对路径；E:foo 这类盘符相对路径拒绝。
function Get-GuardedNormalizedPath {
    param([string]$Path)

    if ([string]::IsNullOrWhiteSpace($Path)) {
        throw '路径为空。'
    }
    $plain = $Path.Trim().Replace('/', '\')
    $plain = $plain -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
    if ($plain -match '^[A-Za-z]:(?!\\)' -or -not [IO.Path]::IsPathRooted($plain) -or
        $plain -match '^\\(?!\\)') {
        throw "必须是带盘符或 UNC 的绝对路径：$Path"
    }
    $full = [IO.Path]::GetFullPath($plain)
    $root = [IO.Path]::GetPathRoot($full)
    if ($full.Length -gt $root.Length) {
        $full = $full.TrimEnd('\')
    }
    return $full
}

# $Path 是否等于 $Root 或在其下（先规范化，大小写不敏感）。
function Test-GuardedPathUnder {
    param([string]$Path, [string]$Root)

    $p = Get-GuardedNormalizedPath $Path
    $r = Get-GuardedNormalizedPath $Root
    if ($p.Equals($r, [StringComparison]::OrdinalIgnoreCase)) {
        return $true
    }
    return $p.StartsWith($r.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)
}

# 两个路径是否在同一卷（按规范化后的路径根比较，大小写不敏感）。
function Test-GuardedSameVolume {
    param([string]$PathA, [string]$PathB)

    $a = [IO.Path]::GetPathRoot((Get-GuardedNormalizedPath $PathA)).TrimEnd('\')
    $b = [IO.Path]::GetPathRoot((Get-GuardedNormalizedPath $PathB)).TrimEnd('\')
    return $a.Equals($b, [StringComparison]::OrdinalIgnoreCase)
}

# 返回 $Path 所在的红线根；不在任何红线下时返回 $null。
function Get-GuardedForbiddenHit {
    param([string]$Path)

    $canonical = Get-GuardedNormalizedPath $Path
    if ($canonical -match '^(.*?\\AppData\\Local\\AIXKOM电商工具箱)(?:\\|$)') {
        return $Matches[1]
    }
    foreach ($root in Get-GuardedForbiddenRoots) {
        if (Test-GuardedPathUnder $Path $root) {
            return $root
        }
    }
    return $null
}

# 参数改写（L11c-1 §5）。输入是 Windows PowerShell 传给函数的参数（已去掉 --），输出是交给真实
# cargo 的参数。
# - build/clippy/test/metadata：在子命令后补 --offline、--locked（已有则不加；--frozen 视为两者都有）。
# - 补回 --：已有则沿用；clippy 在第一个 -D 前，test 在第一个 --test-threads 前；test 都没有时补在末尾。
# - test：-NoFailFast 时在 cargo 一侧加 --no-fail-fast；测试一侧追加 --exact 与每项 --skip <名字>。
# - 其他子命令（fmt 等）原样透传。
function Convert-GuardedCargoArgs {
    param(
        [AllowEmptyCollection()]
        [AllowNull()]
        [object[]]$Arguments,

        [string[]]$SkipNames = (Get-GuardedSkipNames),

        [switch]$NoFailFast
    )

    $list = [Collections.Generic.List[string]]::new()
    foreach ($argument in @($Arguments)) {
        if ($null -ne $argument) {
            $list.Add([string]$argument)
        }
    }
    if ($list.Count -eq 0) {
        return , ([string[]]@())
    }
    $sub = $list[0]
    if ($sub -cnotin 'build', 'clippy', 'test', 'metadata') {
        return , $list.ToArray()
    }

    $separator = $list.IndexOf('--')
    if ($separator -lt 0) {
        $marker = $null
        if ($sub -ceq 'clippy') { $marker = '-D' }
        elseif ($sub -ceq 'test') { $marker = '--test-threads' }
        if ($marker) {
            $at = $list.IndexOf($marker)
            if ($at -ge 1) {
                $list.Insert($at, '--')
                $separator = $at
            }
        }
        if ($separator -lt 0 -and $sub -ceq 'test') {
            $list.Add('--')
            $separator = $list.Count - 1
        }
    }

    $cargoEnd = if ($separator -ge 0) { $separator } else { $list.Count }
    $cargoSide = $list.GetRange(0, $cargoEnd)
    $frozen = $cargoSide.Contains('--frozen')
    $insert = [Collections.Generic.List[string]]::new()
    foreach ($flag in '--offline', '--locked') {
        if (-not $frozen -and -not $cargoSide.Contains($flag)) {
            $insert.Add($flag)
        }
    }
    if ($NoFailFast -and $sub -ceq 'test' -and -not $cargoSide.Contains('--no-fail-fast')) {
        $insert.Add('--no-fail-fast')
    }
    $list.InsertRange(1, $insert)
    if ($separator -ge 0) {
        $separator += $insert.Count
    }

    if ($sub -ceq 'test') {
        $testSide = $list.GetRange($separator + 1, $list.Count - $separator - 1)
        if (-not $testSide.Contains('--exact')) {
            $list.Add('--exact')
        }
        foreach ($name in $SkipNames) {
            $list.Add('--skip')
            $list.Add($name)
        }
    }
    return , $list.ToArray()
}

# 运行计划（只做路径推导与规则判断，不访问文件系统）。Problems 非空即拒绝。
function Get-GuardedPlan {
    param(
        [string]$RepoRoot,
        [string]$TempRoot,
        [string]$Tag,
        [string]$LogPath,
        [string]$MediaToolsDirectory
    )

    $problems = [Collections.Generic.List[string]]::new()
    $plan = [ordered]@{
        RepoRoot = $null; TempRoot = $null; TempDir = $null; LogPath = $null; TargetDir = $null
        MediaToolsDirectory = $null; MediaTools = $null; Ffmpeg = $null; Ffprobe = $null
        Problems = $problems
    }
    try {
        $repo = Get-GuardedNormalizedPath $RepoRoot
    }
    catch {
        $problems.Add("工作树路径无效：$($_.Exception.Message)")
        return [pscustomobject]$plan
    }
    $plan.RepoRoot = $repo
    $plan.TargetDir = Join-Path $repo 'target'

    if ($Tag -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_-]{0,23}$') {
        $problems.Add("-Tag 只允许 1–24 个 ASCII 字母、数字、_ 或 -，且以字母或数字开头：'$Tag'")
        return [pscustomobject]$plan
    }

    try {
        $root = Get-GuardedNormalizedPath $TempRoot
    }
    catch {
        $problems.Add("TEMP 根无效：$($_.Exception.Message)")
        return [pscustomobject]$plan
    }
    $tempDir = Join-Path $root $Tag
    $plan.TempRoot = $root
    $plan.TempDir = $tempDir

    $hit = Get-GuardedForbiddenHit $tempDir
    if ($hit) {
        $problems.Add("一次性 TEMP $tempDir 落在红线目录 $hit 下。")
    }
    if (Test-GuardedSameVolume $tempDir $repo) {
        $volume = [IO.Path]::GetPathRoot($tempDir)
        $problems.Add("一次性 TEMP $tempDir 与工作树 $repo 同在 $volume 卷。" +
            "TEMP 与工作树同卷时会多出 4 项与卷有关的失败（liveclip_publication 容量采样等），" +
            '请改用其他卷上的 TEMP 根（缺省 %USERPROFILE%\.aixb）。')
    }
    elseif (Test-GuardedPathUnder $tempDir $repo) {
        $problems.Add("一次性 TEMP $tempDir 在工作树内。")
    }
    if ($tempDir -match '[^\x00-\x7F]') {
        $problems.Add("一次性 TEMP 必须是 ASCII 路径：$tempDir")
    }
    $tempBytes = [Text.Encoding]::UTF8.GetByteCount($tempDir)
    if ($tempBytes -gt (Get-GuardedMaxTempBytes)) {
        $problems.Add("一次性 TEMP 为 $tempBytes B，超过 RC2136 预算允许的 $(Get-GuardedMaxTempBytes) B" +
            '（TEMP + 122 ≤ 200，见 migration/l11c-1/README.md §2）：请缩短 TEMP 根或 -Tag。')
    }

    if (-not $LogPath) {
        $LogPath = Join-Path $root "$Tag.log"
    }
    try {
        $log = Get-GuardedNormalizedPath $LogPath
        $plan.LogPath = $log
        if (Test-GuardedPathUnder $log $repo) {
            $problems.Add("日志 $log 在工作树内。")
        }
        if (Test-GuardedPathUnder $log $tempDir) {
            $problems.Add("日志 $log 在一次性 TEMP 内，结束时会被删除。")
        }
        $hit = Get-GuardedForbiddenHit $log
        if ($hit) {
            $problems.Add("日志 $log 落在红线目录 $hit 下。")
        }
    }
    catch {
        $problems.Add("-LogPath 无效：$($_.Exception.Message)")
    }

    # L11c-2b3：必填。缺省时不再指向 no-media-tools，直接拒绝。
    if ([string]::IsNullOrWhiteSpace($MediaToolsDirectory)) {
        $problems.Add('缺少 -MediaToolsDirectory：请给出获批媒体工具目录（含 ffmpeg.exe、ffprobe.exe，' +
            '长度与 SHA-256 须等于 packaging/rust/release-pins.json），例如 -MediaToolsDirectory E:\aixkom-materials\recording-tools。')
    }
    else {
        try {
            $media = Get-GuardedNormalizedPath $MediaToolsDirectory
            $hit = Get-GuardedForbiddenHit $media
            if ($hit) {
                $problems.Add("-MediaToolsDirectory $media 落在红线目录 $hit 下，拒绝。")
            }
            else {
                $plan.MediaToolsDirectory = $media
                $plan.MediaTools = $media
                $plan.Ffmpeg = Join-Path $media 'ffmpeg.exe'
                $plan.Ffprobe = Join-Path $media 'ffprobe.exe'
            }
        }
        catch {
            $problems.Add("-MediaToolsDirectory 无效：$($_.Exception.Message)")
        }
    }
    return [pscustomobject]$plan
}

# 日志扫描：排除名以 "test <名字> ..."（libtest 的执行行）、"test <名字> has been running for over ..."
# （长时用例提示）或 "---- <名字> stdout ----"（失败输出段）出现即视为被执行。只出现在 --skip 参数里
# 不算。返回出现的名字（去重、按排除表顺序），逐项写入管道：无命中时调用方 @() 得到空数组。
function Find-GuardedExecutedSkips {
    param(
        [AllowEmptyCollection()]
        [AllowNull()]
        [object[]]$Lines,

        [string[]]$SkipNames = (Get-GuardedSkipNames)
    )

    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    # 失败名单里的名字一定被执行过；不依赖 "test <名字> ..." 那一行未被子进程输出打断。
    foreach ($name in @(Get-GuardedFailureListNames -Lines $Lines)) {
        [void]$seen.Add($name)
    }
    foreach ($line in @($Lines)) {
        $text = [string]$line
        if ($text -cmatch '^\s*test (\S+) \.\.\.(?:\s|$)') {
            [void]$seen.Add($Matches[1])
        }
        elseif ($text -cmatch '^\s*test (\S+) has been running for over ') {
            [void]$seen.Add($Matches[1])
        }
        elseif ($text -cmatch '^\s*---- (\S+) stdout ----\s*$') {
            [void]$seen.Add($Matches[1])
        }
    }
    return [string[]]@($SkipNames | Where-Object { $seen.Contains($_) } | Select-Object -Unique)
}

# Rust 合计：与 check.ps1 相同的 "test result:" 行，另记 filtered out。
function Get-GuardedRustTotals {
    param([AllowEmptyCollection()] [AllowNull()] [object[]]$Lines)

    $totals = [ordered]@{ Passed = 0; Failed = 0; Ignored = 0; Filtered = 0; Results = 0 }
    foreach ($line in @($Lines)) {
        if ([string]$line -match '^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; \d+ measured; (\d+) filtered out') {
            $totals.Passed += [int]$Matches[1]
            $totals.Failed += [int]$Matches[2]
            $totals.Ignored += [int]$Matches[3]
            $totals.Filtered += [int]$Matches[4]
            $totals.Results += 1
        }
    }
    return [pscustomobject]$totals
}

# 前端合计：node --test 的 TAP 汇总行（取最后一次出现）。没有前端输出时 Seen 为 false。
function Get-GuardedFrontendTotals {
    param([AllowEmptyCollection()] [AllowNull()] [object[]]$Lines)

    $totals = [ordered]@{ pass = 0; fail = 0; skipped = 0; cancelled = 0; todo = 0; Seen = $false }
    foreach ($line in @($Lines)) {
        if ([string]$line -match '^# (pass|fail|skipped|cancelled|todo) (\d+)$') {
            $totals[$Matches[1]] = [int]$Matches[2]
            $totals.Seen = $true
        }
    }
    return [pscustomobject]$totals
}

# libtest 每个目标末尾的失败名单："failures:" 之后紧跟逐行 "    <名字>"，到第一行不符合为止。
# 第一段 "failures:" 之后是空行与 "---- <名字> stdout ----"，不会被当作名单。返回去重后的名字。
function Get-GuardedFailureListNames {
    param([AllowEmptyCollection()] [AllowNull()] [object[]]$Lines)

    $names = [Collections.Generic.List[string]]::new()
    $inList = $false
    foreach ($line in @($Lines)) {
        $text = [string]$line
        if ($text.TrimEnd() -ceq 'failures:') {
            $inList = $true
            continue
        }
        if ($inList) {
            if ($text -cmatch '^    (\S+)\s*$') {
                if (-not $names.Contains($Matches[1])) { $names.Add($Matches[1]) }
                continue
            }
            $inList = $false
        }
    }
    return [string[]]$names.ToArray()
}

# 管道项转日志文本：Write-Host 经 6>&1 到达时是 InformationRecord，取 MessageData；其余转字符串。
# 不经 Out-File/Tee-Object 的格式化，因此不按宿主宽度折行（L11c-2b0 第一轮实测 Tee-Object 在约 120 列折行）。
function ConvertTo-GuardedLogText {
    param([AllowNull()] [object]$Item)

    if ($null -eq $Item) {
        return ''
    }
    if ($Item -is [Management.Automation.InformationRecord]) {
        return [string]$Item.MessageData
    }
    if ($Item -is [Management.Automation.ErrorRecord]) {
        return [string]$Item.Exception.Message
    }
    return [string]$Item
}

# 失败用例与失败目标（供回报）："test <名字> ... FAILED" 与失败名单的并集（前者可能被子进程输出打断），
# cargo 的 "error: test failed, to rerun pass ..." 与进程异常退出行。
function Get-GuardedFailures {
    param([AllowEmptyCollection()] [AllowNull()] [object[]]$Lines)

    $tests = [Collections.Generic.List[string]]::new()
    $targets = [Collections.Generic.List[string]]::new()
    foreach ($line in @($Lines)) {
        $text = [string]$line
        if ($text -cmatch '^\s*test (\S+) \.\.\. FAILED\s*$') {
            if (-not $tests.Contains($Matches[1])) { $tests.Add($Matches[1]) }
        }
        elseif ($text -match 'error: test failed, to rerun pass|process didn''t exit successfully') {
            $targets.Add($text.Trim())
        }
    }
    foreach ($name in @(Get-GuardedFailureListNames -Lines $Lines)) {
        if (-not $tests.Contains($name)) { $tests.Add($name) }
    }
    return [pscustomobject]@{ Tests = $tests.ToArray(); Targets = $targets.ToArray() }
}

# ---------------------------------------------------------------------------
# 点源（自测）到此为止：只定义函数，不运行。
# ---------------------------------------------------------------------------
if ($MyInvocation.InvocationName -eq '.') {
    return
}

# ---------------------------------------------------------------------------
# 运行
# ---------------------------------------------------------------------------
$ErrorActionPreference = 'Stop'

function Get-GuardedTempCounts {
    param([string]$Directory)

    if (-not $Directory -or -not [IO.Directory]::Exists($Directory)) {
        return [pscustomobject]@{ Tmp = -1; Lc = -1 }
    }
    $tmp = @([IO.Directory]::EnumerateFileSystemEntries($Directory, '.tmp*')).Count
    $lc = @([IO.Directory]::EnumerateFileSystemEntries($Directory, 'lc-*')).Count
    return [pscustomobject]@{ Tmp = $tmp; Lc = $lc }
}

function Get-GuardedFreeBytes {
    param([string]$Path)

    try {
        return ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($Path))).AvailableFreeSpace
    }
    catch {
        return -1
    }
}

# 只删除本次的一次性 TEMP。Directory.Delete 不进入链接（只删链接本身）；有界重试。
function Remove-GuardedTree {
    param([string]$Path)

    $last = $null
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        if (-not [IO.Directory]::Exists($Path)) {
            return $null
        }
        try {
            [IO.Directory]::Delete($Path, $true)
        }
        catch {
            $last = $_.Exception.Message
            Start-Sleep -Milliseconds 500
        }
    }
    if ([IO.Directory]::Exists($Path)) {
        return "无法删除 ${Path}：$last"
    }
    return $null
}

function Write-GuardedRefusal {
    param([string[]]$Problems)

    Write-Host 'check-guarded 拒绝运行（未创建任何目录，未启动构建）：'
    foreach ($problem in $Problems) {
        Write-Host "  - $problem"
    }
}

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$checkScript = Join-Path $PSScriptRoot 'check.ps1'
if (-not $Tag) {
    $Tag = 'g' + (Get-Date -Format 'yyMMddHHmmss')
}
if (-not $TempRoot) {
    if (-not $env:USERPROFILE) {
        Write-GuardedRefusal @('USERPROFILE 未设置，无法推导缺省 TEMP 根。')
        exit 2
    }
    $TempRoot = Join-Path $env:USERPROFILE '.aixb'
}

$plan = Get-GuardedPlan -RepoRoot $repoRoot -TempRoot $TempRoot -Tag $Tag -LogPath $LogPath `
    -MediaToolsDirectory $MediaToolsDirectory
$problems = [Collections.Generic.List[string]]::new()
foreach ($problem in $plan.Problems) {
    $problems.Add($problem)
}

# 需要访问文件系统的前置检查（仍不创建任何东西；红线路径在纯检查中已拒绝，不会走到这里）。
if ($problems.Count -eq 0) {
    if (-not (Test-Path -LiteralPath $checkScript -PathType Leaf)) {
        $problems.Add("找不到 $checkScript")
    }
    if (Test-Path -LiteralPath $plan.TempDir) {
        $problems.Add("一次性 TEMP $($plan.TempDir) 已存在（另一轮运行或残留），不触碰；换一个 -Tag。")
    }
    if (Test-Path -LiteralPath $plan.LogPath) {
        $problems.Add("日志 $($plan.LogPath) 已存在，不覆盖；换一个 -Tag 或 -LogPath。")
    }
    $logParent = Split-Path -Parent $plan.LogPath
    $logInRoot = $logParent.Equals($plan.TempRoot, [StringComparison]::OrdinalIgnoreCase)
    if (-not $logInRoot -and -not (Test-Path -LiteralPath $logParent -PathType Container)) {
        $problems.Add("日志所在目录 $logParent 不存在。")
    }
    $item = Get-Item -LiteralPath $plan.MediaToolsDirectory -Force -ErrorAction SilentlyContinue
    if (-not $item -or -not $item.PSIsContainer) {
        $problems.Add("-MediaToolsDirectory $($plan.MediaToolsDirectory) 不是已有目录。")
    }
    elseif ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        $problems.Add("-MediaToolsDirectory $($plan.MediaToolsDirectory) 是链接；请直接给出真实目录。")
    }
}

# 获批工具预检（L11c-2b3）：前面全部通过才读 pin、才对目录下两个文件算 SHA-256。
if ($problems.Count -eq 0) {
    $pinsPath = Join-Path $plan.RepoRoot (Get-GuardedPinsRelativePath)
    $pins = $null
    try {
        $pins = Get-Content -LiteralPath $pinsPath -Raw -Encoding UTF8 | ConvertFrom-Json
    }
    catch {
        $problems.Add("无法读取 ${pinsPath}：$($_.Exception.Message)")
    }
    foreach ($tool in @(@{ Kind = 'ffmpeg'; Path = $plan.Ffmpeg }, @{ Kind = 'ffprobe'; Path = $plan.Ffprobe })) {
        if (-not $pins) { break }
        $pin = @($pins.artifacts | Where-Object { $_.kind -ceq $tool.Kind })
        if ($pin.Count -ne 1 -or [string]$pin[0].sha256 -notmatch '^[0-9A-Fa-f]{64}$' -or
            [string]$pin[0].bytes -notmatch '^\d+$') {
            $problems.Add("$pinsPath 中 kind=$($tool.Kind) 的 pin 不是唯一且完整的一项。")
            continue
        }
        $expectedBytes = [int64]$pin[0].bytes
        $expectedHash = ([string]$pin[0].sha256).ToUpperInvariant()
        $file = Get-Item -LiteralPath $tool.Path -Force -ErrorAction SilentlyContinue
        if (-not $file -or $file.PSIsContainer) {
            $problems.Add("$($tool.Path) 不是已有文件。")
            continue
        }
        if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            $problems.Add("$($tool.Path) 是链接；请直接给出真实文件。")
            continue
        }
        if ($file.Length -ne $expectedBytes) {
            $problems.Add("$($tool.Path) 长度 $($file.Length) B，与 pin $expectedBytes B 不符。")
            continue
        }
        $actualHash = (Get-FileHash -LiteralPath $tool.Path -Algorithm SHA256).Hash.ToUpperInvariant()
        if ($actualHash -cne $expectedHash) {
            $problems.Add("$($tool.Path) SHA-256 $actualHash 与 pin $expectedHash 不符。")
        }
    }
}
if ($problems.Count -gt 0) {
    Write-GuardedRefusal $problems
    exit 2
}

$userTemp = [Environment]::GetEnvironmentVariable('TEMP', 'User')
$systemTemp = if ($userTemp) { [Environment]::ExpandEnvironmentVariables($userTemp) } else { $env:TEMP }
$countsBefore = Get-GuardedTempCounts $systemTemp
$freeBefore = Get-GuardedFreeBytes $plan.TempRoot
$rootExisted = Test-Path -LiteralPath $plan.TempRoot

[void](New-Item -ItemType Directory -Path $plan.TempDir -Force)

# 环境：CARGO_TARGET_DIR 在 check.ps1 点源 env.ps1 之前设置；去掉 env.ps1 的自动 target 记账，
# 否则继承值与之相等时 env.ps1 会切回 migration\r04\target。
$env:TEMP = $plan.TempDir
$env:TMP = $plan.TempDir
Remove-Item Env:AIXKOM_ENV_AUTO_TARGET_DIR -ErrorAction SilentlyContinue
$env:CARGO_TARGET_DIR = $plan.TargetDir
$env:AIXKOM_L3_PHASE2_MEDIA_TOOLS = $plan.MediaTools
$env:R11_FFMPEG = $plan.Ffmpeg
$env:R11_FFPROBE = $plan.Ffprobe

$global:AixkomCheckGuarded = @{
    TargetDir = $plan.TargetDir
    NoFailFast = [bool]$NoFailFast
    SkipNames = [string[]](Get-GuardedSkipNames)
    RealCargo = $null
}

# 函数优先于外部程序：check.ps1 的 "& cargo.exe ..." 调到这里。状态放在 $global:，原因见文件头部常量处。
function cargo.exe {
    $ErrorActionPreference = 'Continue'
    $state = $global:AixkomCheckGuarded
    if (-not $state) {
        throw 'check-guarded：cargo.exe 包装缺少运行状态。'
    }
    $target = $env:CARGO_TARGET_DIR
    if (-not $target -or -not $target.TrimEnd('\').Equals($state.TargetDir, [StringComparison]::OrdinalIgnoreCase)) {
        throw "check-guarded：CARGO_TARGET_DIR 变成了 '$target'，应为 $($state.TargetDir)，拒绝运行 cargo。"
    }
    if (-not $state.RealCargo) {
        $state.RealCargo = Get-Command 'cargo.exe' -CommandType Application -ErrorAction Stop |
            Select-Object -First 1 -ExpandProperty Source
    }
    $converted = Convert-GuardedCargoArgs -Arguments $args -SkipNames $state.SkipNames -NoFailFast:$state.NoFailFast
    Write-Host "[check-guarded] $($state.RealCargo) $($converted -join ' ')"
    $previousEncoding = $null
    try {
        $previousEncoding = [Console]::OutputEncoding
        [Console]::OutputEncoding = [Text.Encoding]::UTF8
    }
    catch {
        $previousEncoding = $null
    }
    try {
        if ($converted.Count -gt 0 -and $converted[0] -ceq 'metadata') {
            # check.ps1 把输出当 JSON 解析：stderr 不并入。
            & $state.RealCargo @converted
        }
        else {
            & $state.RealCargo @converted 2>&1 | ForEach-Object {
                if ($_ -is [Management.Automation.ErrorRecord]) { $_.Exception.Message } else { $_ }
            }
        }
    }
    finally {
        if ($previousEncoding) {
            try { [Console]::OutputEncoding = $previousEncoding } catch { }
        }
    }
}

# 日志：逐行写入并回显，不用 Tee-Object（其 Out-File 格式化按宿主宽度折行，会把长用例名拆成两行）。
$logWriter = [IO.StreamWriter]::new($plan.LogPath, $false, [Text.UTF8Encoding]::new($true))
$logWriter.AutoFlush = $true
function Write-GuardedLog {
    param([AllowEmptyString()] [string]$Text)

    Write-Host $Text
    if ($logWriter) {
        $logWriter.WriteLine($Text)
    }
}

Write-GuardedLog "[check-guarded] tag=$Tag TEMP=$($plan.TempDir) CARGO_TARGET_DIR=$($plan.TargetDir)"
Write-GuardedLog "[check-guarded] 媒体工具=$($plan.MediaTools) R11_FFMPEG=$($plan.Ffmpeg) R11_FFPROBE=$($plan.Ffprobe)"
Write-GuardedLog "[check-guarded] 日志=$($plan.LogPath) NoFailFast=$([bool]$NoFailFast) 系统 TEMP=$systemTemp"

$checkParams = @{}
if ($SkipFrontend) { $checkParams.SkipFrontend = $true }
if ($Jobs -gt 0) { $checkParams.Jobs = $Jobs }

$started = Get-Date
$checkExit = $null
$runError = $null
try {
    # 只并入信息流（Write-Host）。不并入错误流：check.ps1 为 Stop，Windows PowerShell 会把被重定向的
    # 原生 stderr 变成终止错误。cargo 的 stderr 在 cargo.exe 函数内并入。
    & $checkScript @checkParams 6>&1 | ForEach-Object { Write-GuardedLog (ConvertTo-GuardedLogText $_) }
    $checkExit = $LASTEXITCODE
}
catch {
    $runError = $_.Exception.Message
    Write-GuardedLog "[check-guarded] check.ps1 异常：$runError"
}
finally {
    $logWriter.Dispose()
    $logWriter = $null
}
$elapsed = (Get-Date) - $started

$lines = @()
if (Test-Path -LiteralPath $plan.LogPath -PathType Leaf) {
    $lines = @(Get-Content -LiteralPath $plan.LogPath -Encoding UTF8)
}
$leaks = @(Find-GuardedExecutedSkips -Lines $lines -SkipNames (Get-GuardedSkipNames))
$rust = Get-GuardedRustTotals -Lines $lines
$frontend = Get-GuardedFrontendTotals -Lines $lines
$failures = Get-GuardedFailures -Lines $lines
$checkSummary = @($lines | Where-Object { [string]$_ -like '检查汇总 |*' } | Select-Object -Last 1)

# 清理：先列出一次性 TEMP 顶层残留，再只删除它。
$residual = @(Get-ChildItem -LiteralPath $plan.TempDir -Force -ErrorAction SilentlyContinue)
Write-Host "[check-guarded] 一次性 TEMP 顶层残留 $($residual.Count) 项："
foreach ($entry in $residual) {
    $kind = if ($entry.PSIsContainer) { '目录' } else { "文件 $($entry.Length) B" }
    Write-Host "  $($entry.Name)（$kind）"
}
$cleanupError = Remove-GuardedTree $plan.TempDir
$rootRemoved = $false
if (-not $cleanupError -and (Test-Path -LiteralPath $plan.TempRoot -PathType Container)) {
    if (@(Get-ChildItem -LiteralPath $plan.TempRoot -Force).Count -eq 0) {
        Remove-Item -LiteralPath $plan.TempRoot -Force
        $rootRemoved = $true
    }
}
$countsAfter = Get-GuardedTempCounts $systemTemp
$freeAfter = Get-GuardedFreeBytes $plan.TempRoot

if ($failures.Tests.Count -gt 0) {
    Write-Host "[check-guarded] 失败用例 $($failures.Tests.Count) 项："
    foreach ($name in $failures.Tests) { Write-Host "  $name" }
}
if ($failures.Targets.Count -gt 0) {
    Write-Host '[check-guarded] 失败目标：'
    foreach ($text in $failures.Targets) { Write-Host "  $text" }
}
if ($leaks.Count -gt 0) {
    Write-Host "[check-guarded] 日志扫描失败：$($leaks.Count) 项具名排除被执行："
    foreach ($name in $leaks) { Write-Host "  $name" }
}
if ($checkSummary.Count -gt 0) {
    Write-Host "[check-guarded] $($checkSummary[0])"
}
if ($cleanupError) {
    Write-Host "[check-guarded] 清理失败：$cleanupError"
}

$scan = if ($leaks.Count -gt 0) { "FAIL($($leaks -join ','))" } else { 'ok' }
$frontendText = if ($frontend.Seen) {
    "$($frontend.pass)/$($frontend.fail)/$($frontend.skipped + $frontend.todo + $frontend.cancelled)"
}
else {
    'none'
}
$cleanup = if ($cleanupError) { 'FAIL' } elseif ($rootRemoved) { 'ok(+root)' } else { 'ok' }
$exitText = if ($null -ne $checkExit) { $checkExit } else { "error($runError)" }
$gib = { param($bytes) if ($bytes -lt 0) { '?' } else { '{0:N2}' -f ($bytes / 1GB) } }
$summaryLine = ("check-guarded summary | tag=$Tag | check.exit=$exitText | " +
    "rust=$($rust.Passed)/$($rust.Failed)/$($rust.Ignored) filtered=$($rust.Filtered) results=$($rust.Results) | " +
    "frontend=$frontendText | skip-scan=$scan | " +
    "temp.tmp=$($countsBefore.Tmp)->$($countsAfter.Tmp) temp.lc=$($countsBefore.Lc)->$($countsAfter.Lc) | " +
    "free.GiB=$(& $gib $freeBefore)->$(& $gib $freeAfter) | cleanup=$cleanup | " +
    "elapsed=$([math]::Round($elapsed.TotalMinutes, 1))min | log=$($plan.LogPath)")
Write-Host $summaryLine
# 汇总行也追加到日志末尾（扫描已在上面完成，不受影响）。
try {
    [IO.File]::AppendAllText($plan.LogPath, $summaryLine + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
}
catch {
    Write-Host "[check-guarded] 汇总行未能追加到日志：$($_.Exception.Message)"
}

Remove-Variable -Name AixkomCheckGuarded -Scope Global -ErrorAction SilentlyContinue
if ($leaks.Count -gt 0) {
    exit 3
}
if ($cleanupError) {
    exit 4
}
if ($null -eq $checkExit) {
    exit 1
}
exit $checkExit
