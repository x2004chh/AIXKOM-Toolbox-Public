"""Opt-in, executable-relative data for an offline portable distribution.

The marker selects only a fixed sibling directory. An old data root is used
solely for lexical path rebasing; this module never opens that old directory.
"""
from __future__ import annotations

import json
import os
import re
import sqlite3
import sys
import uuid
from dataclasses import dataclass
from contextlib import closing
from pathlib import Path, PurePosixPath, PureWindowsPath


MARKER_NAME = 'portable.json'
DATA_DIRECTORY = 'portable-data'
FORMAT = 'aixkom-toolbox-portable'
VERSION = 1
JSON_FILES = (
    'session.json', 'watermark_presets.json', 'watermarks.json', 'import_folders.json',
    'history.json', 'last_job.json', 'preferences.json', 'platform_rules.json',
)


class PortableDataError(ValueError):
    """Stop startup rather than silently use the installed user's real data."""


@dataclass(frozen=True)
class PortableConfig:
    root: Path
    marker: Path
    source_data_root: str | None = None


def _absolute_path(value):
    if not isinstance(value, str) or not value or '\x00' in value:
        return None
    if value.startswith(('\\\\?\\', '\\\\.\\')):
        return None
    if re.match(r'^[A-Za-z]:[\\/]', value) or value.startswith(('\\\\', '//')):
        path = PureWindowsPath(value)
    elif value.startswith('/'):
        path = PurePosixPath(value)
    else:
        return None
    if not path.is_absolute() or '..' in path.parts:
        return None
    if isinstance(path, PureWindowsPath) and any(':' in part for part in path.parts[1:]):
        return None
    return path


def _unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise PortableDataError('便携配置含重复字段，请重新解压完整迁移包。')
        result[key] = value
    return result


def portable_config(*, executable=None, frozen=None):
    """Return validated opt-in configuration, or None for an installed/dev run."""
    if frozen is None:
        frozen = bool(getattr(sys, 'frozen', False))
    if not frozen:
        return None
    executable = Path(executable if executable is not None else sys.executable)
    if not executable.is_absolute():
        raise PortableDataError('无法核实便携程序的位置，请直接运行解压目录内的程序。')
    base = executable.resolve().parent
    marker = base / MARKER_NAME
    if not marker.exists() and not marker.is_symlink():
        return None
    try:
        if marker.is_symlink() or not marker.is_file() or marker.resolve().parent != base or marker.stat().st_size > 16384:
            raise PortableDataError('便携配置文件无效，请重新解压完整迁移包。')
        data = json.loads(marker.read_text(encoding='utf-8-sig'), object_pairs_hook=_unique_object)
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise PortableDataError('无法读取便携配置，请重新解压完整迁移包。') from exc
    required = {'format', 'version', 'data_directory'}
    if (not isinstance(data, dict) or not required <= data.keys()
            or not data.keys() <= required | {'source_data_root'}
            or data.get('format') != FORMAT or type(data.get('version')) is not int
            or data.get('version') != VERSION or data.get('data_directory') != DATA_DIRECTORY):
        raise PortableDataError('不支持此便携配置；数据目录必须是程序旁的 portable-data。')
    source = data.get('source_data_root')
    if 'source_data_root' in data:
        parsed = _absolute_path(source)
        if parsed is None or len(parsed.parts) < 2:
            raise PortableDataError('便携配置中的原数据目录无效，请重新生成迁移包。')
    root = base / DATA_DIRECTORY
    try:
        if root.is_symlink() or root.resolve() != root or (root.exists() and not root.is_dir()):
            raise PortableDataError('便携数据目录不能指向解压目录以外的位置。')
    except OSError as exc:
        raise PortableDataError('无法核实便携数据目录，请重新解压完整迁移包。') from exc
    return PortableConfig(root=root, marker=marker, source_data_root=source)


def portable_data_root(*, executable=None, frozen=None):
    config = portable_config(executable=executable, frozen=frozen)
    return config.root if config else None


def rebase_paths(value, source_data_root, target_root):
    """Copy JSON values, remapping only absolute paths inside the recorded root."""
    source = _absolute_path(source_data_root)
    if source is None or len(source.parts) < 2:
        raise PortableDataError('原数据目录不是有效的绝对路径。')
    target = Path(target_root).resolve()

    def remap(text):
        path = _absolute_path(text)
        if path is None or type(path) is not type(source):
            return text
        try:
            relative = path.relative_to(source)
        except ValueError:
            return text
        destination = target.joinpath(*relative.parts)
        if not destination.resolve().is_relative_to(target):
            raise PortableDataError('迁移后的资源路径超出便携数据目录，请检查解压文件。')
        return str(destination)

    def visit(node):
        if isinstance(node, str):
            return remap(node)
        if isinstance(node, list):
            return [visit(child) for child in node]
        if isinstance(node, dict):
            result = {}
            for key, child in node.items():
                new_key = remap(key)
                if new_key in result:
                    raise PortableDataError('迁移后的资源路径发生冲突，请检查迁移包。')
                result[new_key] = visit(child)
            return result
        return node

    return visit(value)


def _atomic_json(path, value):
    temporary = path.with_name(path.name + '.portable-' + uuid.uuid4().hex + '.tmp')
    try:
        temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding='utf-8')
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def initialize_portable_data(root, *, executable=None, frozen=None):
    """Rebase the portable copy after startup owns its single-instance lock.

    Explicit AppApi roots and self-tests bypass this function. No databases,
    browser profiles, encrypted authorization records, or external files are read.
    """
    config = portable_config(executable=executable, frozen=frozen)
    if config is None:
        return False
    root = Path(root).resolve()
    if root != config.root:
        raise PortableDataError('便携初始化目录与程序配置不一致，已停止启动。')
    changes = []
    for name in JSON_FILES:
        path = root / name
        if not path.exists() and not path.is_symlink():
            continue
        if path.is_symlink() or path.resolve().parent != root or not path.is_file():
            raise PortableDataError('便携数据文件位置无效：' + name)
        try:
            original = json.loads(path.read_text(encoding='utf-8-sig'))
        except (OSError, UnicodeError, json.JSONDecodeError) as exc:
            raise PortableDataError('便携数据文件无法读取：' + name) from exc
        relocated = rebase_paths(original, config.source_data_root or str(root), root)
        if relocated != original:
            changes.append((path, relocated))
    # Validate all resources before changing the portable copy. If interrupted
    # between atomic writes, the old marker permits the remaining rebases on retry.
    root.mkdir(parents=True, exist_ok=True)
    for path, relocated in changes:
        _atomic_json(path, relocated)
    if config.source_data_root != str(root):
        _atomic_json(config.marker, dict(format=FORMAT, version=VERSION, data_directory=DATA_DIRECTORY,
                                        source_data_root=str(root)))
    return bool(changes)


def check_portable_data(*, executable=None, frozen=None):
    """Offline package acceptance: inspect only the copied data, never a grant."""
    config = portable_config(executable=executable, frozen=frozen)
    if config is None:
        raise PortableDataError('便携验收仅支持带有效 portable.json 的打包程序。')
    migrated = initialize_portable_data(config.root, executable=executable, frozen=frozen)
    root = config.root
    issues = []
    session = dict(loaded_items=0, internal_images=0, existing_internal_images=0,
                   missing_internal_images=[], external_items=0, invalid_items=0)
    file = root / 'session.json'
    saved = json.loads(file.read_text(encoding='utf-8-sig')) if file.is_file() else {}
    items = saved.get('items', []) if isinstance(saved, dict) else None
    if not isinstance(items, list):
        issues.append('session.json 中的已载入图片清单无效。')
    else:
        session['loaded_items'] = len(items)
        for item in items:
            raw = item.get('path') if isinstance(item, dict) else None
            if not isinstance(raw, str) or not raw or _absolute_path(raw) is None:
                session['invalid_items'] += 1
                continue
            path = Path(raw)
            # Do not probe external files: only count the reference for the report.
            if not path.is_absolute() or not path.is_relative_to(root):
                session['external_items'] += 1
                continue
            session['internal_images'] += 1
            if not path.resolve().is_relative_to(root):
                session['invalid_items'] += 1
            elif path.is_file():
                session['existing_internal_images'] += 1
            else:
                session['missing_internal_images'].append(str(path.relative_to(root)))
        if session['missing_internal_images']:
            issues.append('迁移副本缺少部分已载入图片。')
        if session['external_items']:
            issues.append('已载入图片仍有外部路径引用，未访问外部原文件。')
        if session['invalid_items']:
            issues.append('已载入图片含无效或越界路径。')
    db_path = root / 'qianchuan.sqlite3'
    database = dict(present=db_path.is_file(), integrity_ok=False, tables={}, item_stages={})
    if not database['present']:
        issues.append('迁移副本缺少 qianchuan.sqlite3。')
    elif db_path.is_symlink() or db_path.resolve().parent != root:
        issues.append('迁移数据库指向便携目录之外。')
    elif (root / 'qianchuan.sqlite3-wal').exists() and (root / 'qianchuan.sqlite3-wal').stat().st_size:
        issues.append('迁移数据库仍有活动 WAL，请重新使用 SQLite 备份生成独立副本。')
    else:
        # The bundle carries a SQLite backup, not a copied live WAL. Immutable
        # read-only mode cannot create journals or modify the copied database.
        try:
            with closing(sqlite3.connect(db_path.as_uri() + '?mode=ro&immutable=1', uri=True)) as db:
                database['integrity_ok'] = db.execute('PRAGMA integrity_check').fetchall() == [('ok',)]
                tables = {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
                known = ('qc_workbench_batches', 'qc_workbench_batch_items', 'qc_workbench_receipts',
                         'qc_creations', 'qc_api_plan_groups', 'qc_excluded_products', 'qc_preferences',
                         'qc_product_styles')
                for table in known:
                    if table in tables:
                        database['tables'][table] = db.execute('SELECT count(*) FROM ' + table).fetchone()[0]
                if 'qc_workbench_batch_items' in tables:
                    database['item_stages'] = dict(db.execute('SELECT stage,count(*) FROM qc_workbench_batch_items GROUP BY stage'))
        except sqlite3.Error:
            issues.append('迁移数据库无法完成只读检查。')
        if not database['integrity_ok']:
            issues.append('迁移数据库完整性检查未通过。')
    private_present = ((root / '千川本机授权.db').exists()
                       or (root / '千川专用会话' / 'webview').exists())
    if private_present:
        issues.append('迁移副本仍含设备绑定的登录数据；验收没有读取其中内容。')
    return dict(ok=not issues, mode='portable-check', format=FORMAT, version=VERSION,
                data_root=str(root), path_migration_applied=migrated, session=session,
                database=database, private_login_data_present=private_present, issues=issues)
