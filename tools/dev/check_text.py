"""Text encoding gate for the Rust migration tree.

Fails when a source, document or report file cannot be decoded as strict
UTF-8, contains the Unicode replacement character, or (for Markdown)
contains a run of three or more '?' characters, which is how CJK text looks
after passing through an ANSI code page. Build outputs and dependency
folders are skipped.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SELF = Path(__file__).resolve()
REPLACEMENT = chr(0xFFFD)
SCAN_DIRS = ("crates", "src-tauri", "migration", "tools", "docs", "packaging", "ui/src", "ui/tests")
SKIP_DIRS = {"target", "node_modules", ".rust-anything", "__pycache__", "out", "bridge", "gen", ".git"}
TEXT_SUFFIXES = {".md", ".rs", ".py", ".ps1", ".toml", ".json", ".js", ".jsx", ".mjs", ".cjs", ".ts", ".css", ".txt", ".yml", ".yaml", ".cmake"}
QUESTION_RUN = re.compile(r"\?{3,}")
MAX_BYTES = 8 * 1024 * 1024

KNOWN_REPLACEMENTS = {}


def iter_files():
    for name in SCAN_DIRS:
        base = ROOT / name
        if not base.is_dir():
            continue
        stack = [base]
        while stack:
            current = stack.pop()
            for entry in current.iterdir():
                if entry.is_dir():
                    if entry.name not in SKIP_DIRS:
                        stack.append(entry)
                elif entry.suffix.lower() in TEXT_SUFFIXES and entry.stat().st_size <= MAX_BYTES:
                    yield entry


def main() -> int:
    problems = []
    count = 0
    for path in iter_files():
        count += 1
        rel = path.relative_to(ROOT).as_posix()
        raw = path.read_bytes()
        try:
            text = raw.decode("utf-8-sig")
        except UnicodeDecodeError as exc:
            problems.append(f"{rel}: 不是有效的 UTF-8（偏移 {exc.start}）")
            continue
        found = text.count(REPLACEMENT)
        expected = KNOWN_REPLACEMENTS.get(rel, 0)
        if found != expected:
            problems.append(f"{rel}: 含 U+FFFD 替换字符 {found} 处（允许 {expected} 处）")
        if path.suffix.lower() == ".md" and path != SELF:
            runs = QUESTION_RUN.findall(text)
            if runs:
                problems.append(f"{rel}: 含连续 '?' {len(runs)} 处（疑似中文经 ANSI 代码页丢失）")
    for rel in KNOWN_REPLACEMENTS:
        if not (ROOT / rel).is_file():
            problems.append(f"{rel}: 已登记的例外文件不存在，请从 KNOWN_REPLACEMENTS 中删除")
    for line in problems:
        print(line)
    print(f"编码检查：扫描 {count} 个文件，问题 {len(problems)} 个")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
