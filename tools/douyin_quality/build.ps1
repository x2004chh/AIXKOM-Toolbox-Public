param(
    [Parameter(Mandatory=$true)][string]$Stage,
    [Parameter(Mandatory=$true)][string]$StudioSource
)
$ErrorActionPreference = 'Stop'
$Stage = [IO.Path]::GetFullPath($Stage)
$python = Join-Path $StudioSource '.recorder-venv\Scripts\python.exe'
$env:PYTHONDONTWRITEBYTECODE='1'
$env:PYTHONUTF8='1'
& $python -IB "$PSScriptRoot\prepare.py" $StudioSource $Stage
if ($LASTEXITCODE) {throw 'Recorder preparation failed'}
$builder = $python
& $builder -IB "$PSScriptRoot\portable_recorder.py" $Stage
if ($LASTEXITCODE) {throw 'Portable recorder preparation failed'}
$python = Join-Path $Stage 'private-env\Scripts\python.exe'
$policyBuild = Join-Path $Stage 'policy-build'
$manifest = Join-Path $PSScriptRoot '../../crates/record-policy/Cargo.toml'
foreach ($action in @('test','build')) {
    & cargo $action --manifest-path $manifest --target-dir $policyBuild --locked --offline --release --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) {throw 'Rust recording policy failed'}
}
Copy-Item "$policyBuild/x86_64-pc-windows-msvc/release/aixkom_record_policy.dll" "$Stage/native/"
$env:PYTHONPATH = Join-Path $Stage 'vendor\rlive-func\backend'
$env:PYINSTALLER_CONFIG_DIR = Join-Path $Stage 'cache'
$env:TEMP = Join-Path $Stage 'tmp'
$env:TMP = $env:TEMP
$env:RLIVE_DATA = Join-Path $Stage 'private-test'
$env:RLIVE_SAVE_DIR = Join-Path $Stage 'recordings'
New-Item -ItemType Directory -Path $env:TEMP -Force | Out-Null
Push-Location -LiteralPath $Stage
try {
    & $python -B "$PSScriptRoot\test_highest.py"
    if ($LASTEXITCODE) { throw 'Recorder selection tests failed' }
    & $python -B "$PSScriptRoot\test_room_match.py"
    if ($LASTEXITCODE) { throw 'Recorder room matching tests failed' }
    & $python -B "$PSScriptRoot\test_room_window.py"
    if ($LASTEXITCODE) { throw 'Recorder room window tests failed' }
    & $python -B "$PSScriptRoot\test_guard.py"
    if ($LASTEXITCODE) { throw 'Recorder quality guard tests failed' }
    & $python -B "$PSScriptRoot\test_sync_profile.py"
    if ($LASTEXITCODE) { throw 'Recorder profile sync tests failed' }
    & $python -B "$PSScriptRoot\test_login_check.py"
    if ($LASTEXITCODE) { throw 'Recorder login verification tests failed' }
    & $python -B -m PyInstaller --distpath dist --workpath build native/Aix.Recorder.spec
    if ($LASTEXITCODE) { throw 'Recorder packaging failed' }
    & $python -B -c "from pathlib import Path; import hashlib; root=Path('dist/Aix.Recorder'); h=hashlib.sha256(); files=sorted((f.relative_to(root).as_posix(),f) for f in root.rglob('*') if f.is_file()); [h.update(k.encode()+bytes(1)+hashlib.sha256(f.read_bytes()).digest()) for k,f in files];print('Recorder',len(files),h.hexdigest());Path('verified.sha256').write_text(h.hexdigest(),encoding='ascii')"
    if ($LASTEXITCODE) { throw 'Recorder digest failed' }
    & $builder -IB "$PSScriptRoot\portable_recorder.py" $Stage --verify
    if ($LASTEXITCODE) {throw 'Portable recorder audit failed'}
} finally {
    Pop-Location
}
