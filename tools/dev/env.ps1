[CmdletBinding()]
param(
    [ValidateRange(1, 2147483647)]
    [int]$Jobs = [Math]::Max(1, [int]([Environment]::ProcessorCount / 4)),

    [switch]$SkipFrontend
)

(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$env:CARGO_BUILD_JOBS = [string]$Jobs

& {
    param($RepoRoot, $SkipFrontend)
    $ErrorActionPreference = 'Stop'

    $PSNativeCommandUseErrorActionPreference = $false

    function Add-ToolPaths {
        param([string[]]$Directories)

        $existing = $env:PATH -split ';' | Where-Object { $_ -and $_ -notin $Directories }
        $env:PATH = ($Directories + $existing) -join ';'
    }

    function Find-Tool {
        param([string]$Name)

        Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty Source
    }

    $vswhere = Find-Tool 'vswhere.exe'
    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if (-not $vswhere -and $programFilesX86) {
        $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
    }
    if (-not $vswhere -or -not (Test-Path -LiteralPath $vswhere -PathType Leaf)) {
        throw '找不到 vswhere.exe。请检查 Visual Studio Installer 是否可用。'
    }
    if (-not (Find-Tool 'vswhere.exe')) {
        Add-ToolPaths @(Split-Path -Parent $vswhere)
    }

    $vsComponents = 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
        'Microsoft.VisualStudio.Component.VC.CMake.Project'
    $vsPath = & $vswhere -latest -products '*' -version '[17.0,18.0)' -requires @vsComponents -property installationPath
    if ($LASTEXITCODE -ne 0 -or -not $vsPath) {
        throw '找不到具备 MSVC x64 工具以及 CMake/Ninja 组件的 Visual Studio 2022 或 Build Tools。'
    }

    $devShell = Join-Path $vsPath 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll'
    if (-not (Test-Path -LiteralPath $devShell -PathType Leaf)) {
        throw "找不到 VS 开发者 Shell 模块 $devShell"
    }
    if (($env:VSINSTALLDIR -replace '\\+$', '') -ne $vsPath.TrimEnd('\') -or
        $env:VSCMD_ARG_TGT_ARCH -ne 'x64' -or $env:VSCMD_ARG_HOST_ARCH -ne 'x64') {
        # The VS shell round-trips environment variables through a native code page.
        $savedCargoTarget = $env:CARGO_TARGET_DIR
        $savedAutoTarget = $env:AIXKOM_ENV_AUTO_TARGET_DIR
        try {
            Import-Module $devShell
            Enter-VsDevShell -VsInstallPath $vsPath -SkipAutomaticLocation -DevCmdArguments '-arch=amd64 -host_arch=amd64' |
                Out-Null
        }
        catch {
            throw "无法初始化 VS 2022 amd64 开发环境。$($_.Exception.Message)"
        }
        finally {
            $env:CARGO_TARGET_DIR = $savedCargoTarget
            $env:AIXKOM_ENV_AUTO_TARGET_DIR = $savedAutoTarget
        }
    }
    if ($env:VSCMD_ARG_TGT_ARCH -ne 'x64' -or $env:VSCMD_ARG_HOST_ARCH -ne 'x64') {
        throw 'VS 2022 开发环境未启用 x64 主机与目标架构。'
    }
    foreach ($tool in 'cl.exe', 'link.exe', 'rc.exe') {
        if (-not (Find-Tool $tool)) {
            throw "VS 开发环境缺少 $tool。请检查 MSVC x64 工具和 Windows SDK。"
        }
    }

    if (-not $SkipFrontend) {
        $localNode = 'E:\tools\node'
        if ((-not (Find-Tool 'node.exe') -or -not (Find-Tool 'npm.cmd')) -and
            (Test-Path -LiteralPath $localNode -PathType Container)) {
            Add-ToolPaths @($localNode)
        }
        foreach ($tool in 'node.exe', 'npm.cmd') {
            if (-not (Find-Tool $tool)) {
                throw "找不到 $tool。请将已有的 Node.js 和 npm 加入 PATH。"
            }
        }
        & node.exe (Join-Path $RepoRoot 'tools\dev\frontend-prereqs.cjs')
        if ($LASTEXITCODE -ne 0) {
            throw '前端浏览器测试所需的本地工具不可用。'
        }
    }

    $vsCmake = Join-Path $vsPath 'Common7\IDE\CommonExtensions\Microsoft\CMake'
    $cmakeBin = Join-Path $vsCmake 'CMake\bin'
    $ninjaBin = Join-Path $vsCmake 'Ninja'
    foreach ($toolPath in (Join-Path $cmakeBin 'cmake.exe'), (Join-Path $ninjaBin 'ninja.exe')) {
        if (-not (Test-Path -LiteralPath $toolPath -PathType Leaf)) {
            throw "找不到 VS 自带的构建工具 $toolPath"
        }
    }
    Add-ToolPaths @($cmakeBin, $ninjaBin)

    $toolchainFile = Join-Path $RepoRoot 'migration\r04\msvc-native.cmake'
    if (-not (Test-Path -LiteralPath $toolchainFile -PathType Leaf)) {
        throw "找不到 R4 CMake 工具链文件 $toolchainFile"
    }
    $env:CMAKE_GENERATOR = 'Ninja'
    $env:CMAKE_TOOLCHAIN_FILE = $toolchainFile

    $cargoHome = $env:CARGO_HOME
    if (-not $cargoHome) {
        $cargoHome = Join-Path $env:USERPROFILE '.cargo'
    }
    $cargoBin = Join-Path $cargoHome 'bin'
    if (Test-Path -LiteralPath $cargoBin -PathType Container) {
        Add-ToolPaths @($cargoBin)
    }

    $rustup = Find-Tool 'rustup.exe'
    if (-not $rustup -or -not (Find-Tool 'cargo.exe')) {
        throw '找不到 Rustup 或 Cargo。请检查 CARGO_HOME、用户 .cargo\bin 或 PATH。'
    }
    $env:RUSTUP_AUTO_INSTALL = '0'
    Push-Location -LiteralPath $RepoRoot
    try {
        foreach ($tool in 'cargo', 'cargo-fmt', 'cargo-clippy') {
            $null = & $rustup which $tool
            if ($LASTEXITCODE -ne 0) {
                throw "当前 Rust 工具链缺少 $tool。请检查仓库 rust-toolchain.toml 所需的本地工具链与组件。"
            }
        }
        $targets = & $rustup target list --installed
        if ($LASTEXITCODE -ne 0 -or $targets -notcontains 'x86_64-pc-windows-msvc') {
            throw '当前 Rust 工具链缺少 x86_64-pc-windows-msvc 目标。'
        }
    }
    finally {
        Pop-Location
    }

    $env:CARGO_NET_OFFLINE = 'true'
    if (-not $env:CARGO_TARGET_DIR) {
        $env:CARGO_TARGET_DIR = Join-Path $RepoRoot 'migration\r04\target'
        $env:AIXKOM_ENV_AUTO_TARGET_DIR = $env:CARGO_TARGET_DIR
    }

    # Windows paths cannot contain '?' (other than the \\?\ prefix) or U+FFFD.
    # Either one means a Chinese path went through an ANSI code page.
    function Assert-CleanPath {
        param([string]$Label, [string]$Path)

        $plain = $Path -replace '^\\\\\?\\', ''
        if ($plain.Contains([string][char]0xFFFD) -or $plain.Contains('?')) {
            throw "$Label 含乱码字符（U+FFFD 或 ?），疑似中文路径经 ANSI 代码页转传：$Path。请在同一个 Windows PowerShell 进程中用 -File 和真实路径运行，不要经 pwsh 或命令行参数转传中文路径。"
        }
    }
    Assert-CleanPath '仓库根目录' $RepoRoot
    if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot 'tools\dev\env.ps1') -PathType Leaf)) {
        throw "仓库根目录无效：$RepoRoot"
    }
    Assert-CleanPath 'CARGO_TARGET_DIR' $env:CARGO_TARGET_DIR

    function Get-NormalizedTargetPath {
        param([string]$Path)

        $plain = $Path -replace '^\\\\\?\\UNC\\', '\\' -replace '^\\\\\?\\', ''
        $fullPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($plain)
        return $fullPath.Replace('/', '\').TrimEnd('\')
    }

    $target = Get-NormalizedTargetPath $env:CARGO_TARGET_DIR
    $defaultTarget = Join-Path $RepoRoot 'migration\r04\target'
    $normalizedDefault = Get-NormalizedTargetPath $defaultTarget
    if ($target -ine $normalizedDefault) {
        $autoTarget = $env:AIXKOM_ENV_AUTO_TARGET_DIR
        if ($autoTarget -and $target -ieq (Get-NormalizedTargetPath $autoTarget)) {
            Write-Host "切换工作树，CARGO_TARGET_DIR 从 $env:CARGO_TARGET_DIR 改为 $defaultTarget"
            $env:CARGO_TARGET_DIR = $defaultTarget
            $env:AIXKOM_ENV_AUTO_TARGET_DIR = $defaultTarget
        }
        elseif ($target -imatch '^(?<Root>.+?\\)migration\\r04\\target(?:\\|$)') {
            $otherRoot = $Matches.Root
            if ((Get-NormalizedTargetPath $otherRoot) -ine (Get-NormalizedTargetPath $RepoRoot) -and
                (Test-Path -LiteralPath (Join-Path $otherRoot 'tools\dev\env.ps1') -PathType Leaf)) {
                throw "CARGO_TARGET_DIR 指向另一棵工作树 $otherRoot 的构建目录（$env:CARGO_TARGET_DIR），当前工作树为 $RepoRoot。请清除 CARGO_TARGET_DIR 后重新点源，或指定当前工作树或独立目录中的 target。"
            }
        }
    }

    $python = $env:RUST_ANYTHING_PYTHON
    if (-not $python) {
        $python = (Get-Command python.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    }
    if (-not (Test-Path -LiteralPath $python -PathType Leaf)) {
        throw "找不到 Python 解释器 $python。请将 RUST_ANYTHING_PYTHON 指向已有的 python.exe。"
    }
    $env:RUST_ANYTHING_PYTHON = (Resolve-Path -LiteralPath $python).Path
    $env:PYTHONUTF8 = '1'
    & $env:RUST_ANYTHING_PYTHON -X utf8 -B -I -c 'import PIL'
    if ($LASTEXITCODE -ne 0) {
        throw 'RUST_ANYTHING_PYTHON 指向的解释器无法导入 Pillow，请检查已有构建虚拟环境。'
    }
} (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) $SkipFrontend
