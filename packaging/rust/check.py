"""Preserve Unicode target paths across legacy PowerShell launch environments."""
import os
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[2]
env = {**os.environ, 'CARGO_TARGET_DIR': 'target'}
shell = Path(os.environ['SystemRoot']) / 'System32/WindowsPowerShell/v1.0/powershell.exe'
with (root / 'migration/r14/check.log').open('w', encoding='utf-8') as log:
    result = subprocess.run(
        [str(shell), '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', str(root / 'packaging/rust/check.ps1')],
        cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
        creationflags=subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS,
    )
raise SystemExit(result.returncode)
