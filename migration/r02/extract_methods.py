"""Generate the AppApi ownership registry without executing the Python application."""

import argparse
import ast
import json
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
OWNERS = {
    ("watermark", "R4"): """
        add_watermark rename_watermark choose_watermark watermark_preview_source
    """,
    ("assets", "R5"): """
        add_files add_folder import_paths update_item_notes thumbnails clear_files
    """,
    ("desktop", "R5"): "choose_output open_output",
    ("compression", "R6"): "compression_estimate update_rule",
    ("grade", "R7"): "grade_preview grade_stage",
    ("desktop", "R8"): """
        bootstrap save_preset delete_preset rename_preset history update_preferences
        save_session save_template load_template
    """,
    ("doudian", "R9"): "read_doudian_workbench",
    ("uid", "R9"): "query_uid copy_uid",
    ("qianchuan", "R9"): "qianchuan qianchuan_batch_accounts",
    ("qianchuan", "R10"): """
        qianchuan_lookup_settings choose_qianchuan_product_file compare_qianchuan_plan_file
    """,
    ("liveclip", "R11"): "liveclip_status launch_liveclip",
    ("liveclip", "R13"): "open_liveclip_videos",
    ("qianchuan", "R15"): """
        read_qianchuan_product_view qianchuan_workbench_lookup qianchuan_background_window
        qianchuan_workbench_roi
    """,
    ("qianchuan", "R16"): "qianchuan_local_oauth qianchuan_background_session",
    ("qianchuan", "R17"): """
        qianchuan_existing_plan prepare_qianchuan_form qianchuan_workbench_receipt
        qianchuan_workbench_batch
    """,
    # These shared image entry points own routing in R4. Their compression branch belongs to R6.
    ("image_jobs", "R4"): "preview start_export progress stop_export retry_failed",
}


def render(source):
    owners = {}
    for assignment, names in OWNERS.items():
        for name in names.split():
            if name in owners:
                raise ValueError(f"Duplicate owner for {name}")
            owners[name] = assignment

    tree = ast.parse(source)
    api = next(node for node in tree.body if isinstance(node, ast.ClassDef) and node.name == "AppApi")
    methods = [
        node
        for node in api.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
        and not node.name.startswith("_")
    ]
    names = [method.name for method in methods]
    if len(names) != len(set(names)) or set(names) != owners.keys():
        raise ValueError(
            f"Registry mismatch: duplicate names={len(names) != len(set(names))}, "
            f"unassigned={sorted(set(names) - owners.keys())}, "
            f"removed={sorted(owners.keys() - set(names))}"
        )

    rows = []
    for method in methods:
        args = method.args
        positional = args.posonlyargs + args.args
        if not positional or positional[0].arg != "self" or args.vararg or args.kwarg or args.kwonlyargs:
            raise ValueError(f"Review positional bridge signature for {method.name}")
        params = positional[1:]
        domain, task = owners[method.name]
        rows.append({
            "name": method.name,
            "params": [arg.arg for arg in params],
            "required_args": len(params) - len(args.defaults),
            "domain": domain,
            "status": "not_migrated",
            "owner_task": task,
        })
    return json.dumps(rows, ensure_ascii=False, indent=2) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if methods.json is out of date")
    parser.add_argument("--migrate", choices=["bootstrap"], help="promote verified bootstrap, preserving other migration metadata")
    flags = parser.parse_args()
    output = ROOT / "crates" / "contracts" / "methods.json"
    registry = render((ROOT / "source" / "desktop.py").read_text(encoding="utf-8-sig"))
    generated = json.loads(registry)
    existing = json.loads(output.read_text(encoding="utf-8"))
    if len(generated) != len(existing):
        parser.error("registry signature count changed")
    for row, old in zip(generated, existing):
        for key in ("name", "params", "required_args", "domain", "owner_task"):
            if row[key] != old[key]:
                parser.error(f"registry signature changed: {old['name']} {key}")
        row["status"] = "migrated" if row["name"] == flags.migrate else old["status"]
        if "blocked_on" in old:
            row["blocked_on"] = old["blocked_on"]
    registry = json.dumps(generated, ensure_ascii=False, indent=2) + "\n"
    if flags.check:
        if output.read_text(encoding="utf-8") != registry:
            parser.exit(1, "methods.json is out of date; rerun extract_methods.py\n")
    else:
        output.write_text(registry, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
