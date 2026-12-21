"""Local LightCraft editing backed by a lazily started, in-memory native session."""
from __future__ import annotations

import base64
import io
import json
import math
import os
from pathlib import Path
import queue
import subprocess
import tempfile
import threading
from uuid import uuid4

from PIL import Image, ImageOps


_BIPOLAR = [
    'light.contrast', 'light.highlights', 'light.shadows', 'light.whites', 'light.blacks',
    'color.vibrance', 'color.saturation', 'effects.texture', 'effects.clarity', 'effects.dehaze',
    'curve.shadows', 'curve.darks', 'curve.lights', 'curve.highlights',
]
_BANDS = ('red', 'orange', 'yellow', 'green', 'aqua', 'blue', 'purple', 'magenta')
_CONTROLS = {k: (-100, 100, 0) for k in _BIPOLAR}
_CONTROLS.update({f'mixer.{band}.{channel}': (-100, 100, 0)
                  for band in _BANDS for channel in ('hue', 'sat', 'lum')})
_CONTROLS.update({'light.exposure': (-5, 5, 0), 'wb.temp': (2000, 50000, 6500),
                  'wb.tint': (-150, 150, 0)})


def _number(name, value, low, high):
    if type(value) not in (int, float) or not math.isfinite(value) or not low <= value <= high:
        raise ValueError(f'参数 {name} 需要在 {low} 至 {high} 之间。')
    return round(value, 6)


def _local_edits(kind, entries):
    if not isinstance(entries, list) or len(entries) > 128:
        raise ValueError('局部调整列表无效，单张图片每类最多 128 项。')
    result = []
    for entry in entries:
        if not isinstance(entry, dict):
            raise ValueError('局部调整参数无效。')
        row = {k: _number(k, entry.get(k), 0, 1) for k in ('x', 'y')}
        if kind == 'masks':
            row.update({k: _number(k, entry.get(k, .2), .01, 1) for k in ('rx', 'ry')})
            row['feather'] = _number('feather', entry.get('feather', .3), 0, 1)
            row['exposure'] = _number('exposure', entry.get('exposure', .75), -4, 4)
        else:
            row['size'] = _number('size', entry.get('size', .03), .001, .3)
            row['mode'] = entry.get('mode', 'heal')
            if row['mode'] not in ('heal', 'clone', 'fill', 'remove'):
                raise ValueError('修复模式无效。')
            if 'sx' in entry or 'sy' in entry:
                row.update({k: _number(k, entry.get(k), 0, 1) for k in ('sx', 'sy')})
        if set(entry) - set(row):
            raise ValueError('局部调整包含未知参数。')
        result.append(row)
    return result


def normalize_settings(settings):
    """Return a canonical sparse snapshot; an absent control means native default."""
    if not isinstance(settings, dict):
        raise ValueError('调色参数需要是一个对象。')
    result = {}
    for key, value in settings.items():
        if key in ('spots', 'masks'):
            entries = _local_edits(key, value)
            if entries:
                result[key] = entries
        elif key in _CONTROLS:
            low, high, default = _CONTROLS[key]
            value = _number(key, value, low, high)
            if value != default:
                result[key] = value
        else:
            raise ValueError(f'未知调色参数：{key}')
    return result


class _Worker:
    def __init__(self, executable, config):
        self.seq = 0
        self.child = subprocess.Popen(
            [str(executable), 'mcp', '--compact'], cwd=config, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            env=dict(os.environ, LIGHTCRAFT_CONFIG_DIR=str(config)),
            creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0))
        self.replies = queue.Queue()
        self.scratch = tempfile.TemporaryDirectory(prefix='lc-session-', dir=config, ignore_cleanup_errors=True)
        self.reader = threading.Thread(target=self._read, name='LightCraft replies', daemon=True)
        self.reader.start()

    def _read(self):
        try:
            with self.child.stdout as stream:
                for line in stream:
                    self.replies.put(json.loads(line))
        except (ValueError, OSError):
            pass
        finally:
            self.replies.put(None)

    def _send(self, message):
        self.child.stdin.write(json.dumps(message, ensure_ascii=False).encode('utf-8') + b'\n')
        self.child.stdin.flush()

    def request(self, method, params, timeout=120):
        self.seq += 1
        self._send({'jsonrpc': '2.0', 'id': self.seq, 'method': method, 'params': params})
        while True:
            try:
                reply = self.replies.get(timeout=timeout)
            except queue.Empty:
                raise RuntimeError('调色引擎响应超时。') from None
            if reply is None:
                raise RuntimeError('调色引擎已退出，请重试。')
            if reply.get('id') == self.seq:
                if 'error' in reply:
                    raise RuntimeError('调色引擎出错：' + str(reply['error'].get('message', '未知错误')))
                return reply['result']

    def initialize(self):
        self.request('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {},
                                    'clientInfo': {'name': 'AIXKOM', 'version': '1'}}, timeout=30)
        self._send({'jsonrpc': '2.0', 'method': 'notifications/initialized'})

    def tool(self, name, args):
        result = self.request('tools/call', {'name': name, 'arguments': args})
        if result.get('isError'):
            details = next((p['text'] for p in result.get('content', []) if p.get('type') == 'text'), '')
            raise RuntimeError('调色处理失败：' + details[:450])
        return result

    def command(self, name, params):
        response = self.tool('command_run', {'id': name, 'params': params})
        return response.get('structuredContent')

    def close(self):
        if self.child.poll() is None:
            self.child.terminate()
        try:
            self.child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait(timeout=3)
        self.child.stdin.close()
        self.reader.join(timeout=2)
        self.scratch.cleanup()


class LightCraftService:
    def __init__(self, exe_path, config_dir, proxy_edge=0):
        self.exe = Path(exe_path).resolve()
        self.config = Path(config_dir).resolve()
        self.proxy_edge = proxy_edge
        self._gate = threading.Lock()
        self._lifecycle = threading.Lock()
        self._worker = None
        self._closed = False
        self._clear_state()

    def _clear_state(self):
        self._photos = {}
        self._active = None
        self._settings = {}
        self._mask_ids = []
        self._editing = False
        self._active_alpha = None
        self._preview_alphas = {}

    def _get_worker(self):
        with self._lifecycle:
            if self._closed:
                raise RuntimeError('调色服务已关闭。')
            if self._worker is not None:
                return self._worker
            if not self.exe.is_file():
                raise FileNotFoundError('缺少 LightCraft 调色引擎，请重新解压完整工具箱。')
            self.config.mkdir(parents=True, exist_ok=True)
            worker = self._worker = _Worker(self.exe, self.config)
        worker.initialize()
        return worker

    def _discard(self):
        with self._lifecycle:
            worker, self._worker = self._worker, None
        if worker:
            worker.close()
        self._clear_state()

    def close(self):
        # Interrupt active decode/render as well as queued requests; a new caller cannot restart it.
        with self._lifecycle:
            self._closed = True
            worker, self._worker = self._worker, None
        if worker:
            worker.close()

    def _end_edit(self, worker):
        if self._editing:
            worker.command('develop.endInteraction', {})
            self._editing = False

    def _select(self, path):
        stat = path.stat()
        fingerprint = (stat.st_mtime_ns, stat.st_size)
        item = self._photos.get(path)
        if (item and fingerprint != item[0]) or (not item and len(self._photos) >= 32):
            # Bound the native decode cache and force re-import after external file replacement.
            self._discard()
            item = None
        worker = self._get_worker()
        if self._active == path:
            return worker
        self._end_edit(worker)
        self._active_alpha = None
        self._preview_alphas.clear()
        engine_path = path
        if item is None or item[2]:
            with Image.open(path) as source:
                alpha = 'A' in source.getbands() or 'transparency' in source.info
                proxy = self.proxy_edge and max(source.size) > self.proxy_edge and source.mode in ('RGB', 'RGBA', 'L', 'LA', 'P')
                if proxy or alpha:
                    icc = source.info.get('icc_profile')
                    if proxy:
                        # JPEG thumbnails use the decoder's power-of-two reduction before
                        # colour processing. Aspect, orientation and ICC survive the proxy.
                        source.thumbnail((self.proxy_edge, self.proxy_edge), Image.Resampling.LANCZOS)
                    oriented = ImageOps.exif_transpose(source)
                    if alpha:
                        oriented = oriented.convert('RGBA')
                        self._active_alpha = oriented.getchannel('A')
                    if item is None:
                        # Native import flattens alpha; preserve straight RGB and restore
                        # the matching alpha plane after rendering.
                        engine_path = Path(worker.scratch.name) / (uuid4().hex + '.png')
                        bitmap = oriented.convert('RGB') if oriented.mode != 'L' else oriented
                        bitmap.info.clear()
                        bitmap.save(engine_path, 'PNG', icc_profile=icc, compress_level=1)
        if not item:
            imported = worker.command('library.import', {'paths': [str(engine_path)], 'mode': 'add'})
            if imported.get('imported'):
                photo_id = imported['imported'][0]
            elif imported.get('duplicates'):
                photo_id = imported['duplicates'][0]['existing']
            else:
                raise ValueError('调色引擎无法读取图片：' + path.name)
            item = self._photos[path] = (fingerprint, photo_id, alpha)
        worker.command('library.select', {'ids': [item[1]]})
        worker.command('develop.reset', {})
        self._active, self._settings, self._mask_ids = path, {}, []
        return worker

    def _apply(self, worker, settings):
        if settings == self._settings:
            return
        if not self._editing:
            worker.command('develop.beginInteraction', {'label': '商品调色'})
            self._editing = True
        updates = {key: settings.get(key, default) for key, (_, _, default) in _CONTROLS.items()
                   if settings.get(key, default) != self._settings.get(key, default)}
        if updates:
            worker.command('develop.set', {'values': updates})
        masks, previous_masks = settings.get('masks', []), self._settings.get('masks', [])
        for mask_id in reversed(self._mask_ids[len(masks):]):
            worker.command('mask.delete', {'id': mask_id})
        del self._mask_ids[len(masks):]
        for index, mask in enumerate(masks):
            previous = previous_masks[index] if index < len(previous_masks) else {}
            if previous == mask:
                continue
            shape = {'kind': 'radial', 'rx': mask['rx'], 'ry': mask['ry'], 'feather': mask['feather']}
            if index == len(self._mask_ids):
                result = worker.command('mask.add', dict(shape, center=[mask['x'], mask['y']], name='局部曝光'))
                self._mask_ids.append(result['activeMask'])
            elif any(mask[k] != previous[k] for k in ('x', 'y', 'rx', 'ry', 'feather')):
                shape.update(center={'x': mask['x'], 'y': mask['y']}, angle=0, invert=False)
                worker.command('mask.update', {'id': self._mask_ids[index], 'shape': shape})
            if mask['exposure'] != previous.get('exposure'):
                worker.command('mask.adjust', {'id': self._mask_ids[index], 'values': {'exposure': mask['exposure']}})
        spots, old = settings.get('spots', []), self._settings.get('spots', [])
        first = next((i for i, (a,b) in enumerate(zip(spots, old)) if a != b), min(len(spots), len(old)))
        for index in range(len(old)-1, first-1, -1):
            worker.command('spot.delete', {'index': index})
        for spot in spots[first:]:
            params = {'mode': spot['mode'], 'points': [[spot['x'], spot['y']]], 'size': spot['size']}
            if 'sx' in spot:
                params['source'] = [spot['sx']-spot['x'], spot['sy']-spot['y']]
            worker.command('spot.add', params)
        self._settings = settings

    def _alpha(self, size):
        if self._active_alpha.size == size:
            return self._active_alpha
        if size not in self._preview_alphas:
            if len(self._preview_alphas) >= 3:
                self._preview_alphas.clear()
            self._preview_alphas[size] = self._active_alpha.resize(size, Image.Resampling.LANCZOS)
        return self._preview_alphas[size]

    def preview_bytes(self, path, settings, edge=768, high_quality=False):
        path, settings = Path(path).resolve(), normalize_settings(settings)
        edge = int(_number('预览长边', edge, 32, 4096))
        with self._gate:
            try:
                worker = self._select(path)
                self._apply(worker, settings)
                if high_quality:
                    self._end_edit(worker)
                alpha = self._photos[path][2]
                fmt = 'png' if alpha or high_quality else 'jpeg'
                response = worker.tool('render_preview', {'max_side': edge, 'format': fmt})
                image = next(i for i in response['content'] if i['type'] == 'image')
                data = base64.b64decode(image['data'])
                if alpha:
                    with Image.open(io.BytesIO(data)) as bitmap:
                        bitmap.putalpha(self._alpha(bitmap.size))
                        output = io.BytesIO()
                        bitmap.save(output, format='PNG', compress_level=1)
                        data = output.getvalue()
                return image['mimeType'], data
            except Exception:
                self._discard()
                raise

    def preview(self, path, settings, edge=768, high_quality=False):
        mime, data = self.preview_bytes(path, settings, edge, high_quality)
        return 'data:' + mime + ';base64,' + base64.b64encode(data).decode('ascii')

    def export_png(self, path, settings, destination):
        path, settings = Path(path).resolve(), normalize_settings(settings)
        target = Path(destination).resolve()
        if target == path or target.suffix.lower() != '.png':
            raise ValueError('需要单独的 PNG 输出路径。')
        target.parent.mkdir(parents=True, exist_ok=True)
        temporary = target.with_name(f'.aixkom-{uuid4().hex}.png')
        with self._gate:
            try:
                worker = self._select(path)
                self._apply(worker, settings)
                self._end_edit(worker)
                worker.command('app.export', {'path': str(temporary), 'format': 'png', 'longEdge': 0,
                                             'colorSpace': 'srgb', 'metadata': 'none'})
                if self._photos[path][2]:
                    with Image.open(temporary) as exported:
                        bitmap = exported.copy()
                    bitmap.putalpha(self._alpha(bitmap.size))
                    bitmap.save(temporary, format='PNG')
                os.replace(temporary, target)
                return target
            except Exception:
                self._discard()
                raise
            finally:
                temporary.unlink(missing_ok=True)
