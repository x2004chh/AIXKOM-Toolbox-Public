"""Verify the portable source changes and packaged frontend, without app data."""
from hashlib import sha256
from pathlib import Path
import json
import sys


def main():
    root = Path(__file__).resolve().parents[1]
    manifest = json.loads((root / "docs/build-r2/manifest.json").read_text(encoding="utf-8"))
    sources = manifest["source_changes"]
    assets = {"source/ui_dist/" + k: v for k, v in manifest["ui_dist"].items()}
    actual = {p.relative_to(root).as_posix() for p in (root / "source/ui_dist").rglob("*") if p.is_file()}
    issues = actual.symmetric_difference(assets)
    for rel, digest in {**sources, **assets}.items():
        path = root / rel
        if not path.resolve().is_relative_to(root) or not path.is_file() or sha256(path.read_bytes()).hexdigest() != digest:
            issues.add(rel)
    engine = "src-tauri/src/douyin/engine.rs"
    if engine not in issues and manifest["recorder_tree_sha256"] not in (root / engine).read_text(encoding="utf-8"):
        issues.add(engine)
    if issues:
        print("Portable snapshot mismatch:", *sorted(issues), sep="\n", file=sys.stderr)
        return 1
    print(manifest["local_build"], len(sources), "source files and", len(assets), "UI files OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
