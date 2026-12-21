"""Isolated native WebView2 host for 1.3 multi-watermark browser QA.

Run this host, then native_multi_watermark.cjs with PLAYWRIGHT_MODULE set.
No user session, user images, or production API patching is involved.
"""
import hashlib
import json
import socket
import sys
import threading
import uuid
from datetime import datetime
from pathlib import Path

import webview
from PIL import Image, ImageChops, ImageDraw

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
from desktop import AppApi
from native_drop import bind_native_drop

QA_ROOT = PROJECT / 'build' / 'native-multi-watermark'
QA = QA_ROOT / (datetime.now().strftime('%Y%m%d-%H%M%S') + '-' + uuid.uuid4().hex[:6])
QA.mkdir(parents=True)
OUTPUT = QA / '输出'
folders = []
inputs = []
for number, name in enumerate(('货号A', '货号B')):
    folder = QA / '拖入的商品文件夹' / name
    folders.append(str(folder))
    for relative, size in [('主图.png', (640, 800)), ('子目录/详情.png', (800, 600))]:
        path = folder / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        image = Image.new('RGB', size, (80, 105, 125) if number == 0 else (130, 145, 105))
        draw = ImageDraw.Draw(image)
        draw.rectangle((12, 12, size[0]-13, 40), fill=(225, 225, 225))
        draw.text((22, 60), f'QA PRODUCT {name[-1]} / {size[0]}', fill='white', font_size=22)
        image.save(path)
        inputs.append({'path': str(path), 'root': str(folder), 'folder': name,
                       'relative_dir': str(Path(relative).parent) if '/' in relative else '',
                       'sha256': hashlib.sha256(path.read_bytes()).hexdigest(), 'size': size})

marks = []
for name, color, shape in [('红色三角', (230, 40, 50, 255), 'triangle'), ('蓝色矩形', (25, 75, 235, 255), 'rectangle')]:
    path = QA / (name + '.png')
    image = Image.new('RGBA', (240, 120))
    draw = ImageDraw.Draw(image)
    if shape == 'triangle':
        draw.polygon([(120, 0), (239, 119), (0, 119)], fill=color)
    else:
        draw.rectangle((0, 0, 239, 119), fill=color)
    image.save(path)
    marks.append({'name': name, 'path': str(path), 'shape': shape})


class TestApi(AppApi):
    def inspect_test_outputs(self, results):
        """Independently check PNG pixels and source hashes, not just bridge metadata."""
        checked = []
        for result in results:
            output = Path(result['path']).resolve()
            if not output.is_relative_to(OUTPUT.resolve()):
                raise AssertionError('Output escaped isolated test directory')
            entry = next(e for e in inputs if e['path'] == result['source'])
            source = Path(entry['path'])
            if hashlib.sha256(source.read_bytes()).hexdigest() != entry['sha256']:
                raise AssertionError('Original was changed')
            with Image.open(source) as original, Image.open(output) as exported:
                if exported.format != 'PNG' or exported.size != original.size:
                    raise AssertionError('Output format/dimensions changed')
                original, exported = original.convert('RGBA'), exported.convert('RGBA')
                changed = ImageChops.difference(original, exported).convert('RGB').getbbox()
                if not changed:
                    raise AssertionError('Watermark did not alter output pixels')
                top = (0, 0, original.width, original.height // 5)
                if ImageChops.difference(original.crop(top), exported.crop(top)).convert('RGB').getbbox():
                    raise AssertionError('Unmarked top region differs from original')
                pixels = list(exported.getdata())
                black_values = [r < 45 and g < 45 and b < 45 for r, g, b, _ in pixels]
                blue_values = [b > 180 and r < 90 and g < 120 for r, g, b, _ in pixels]
                black, blue = sum(black_values), sum(blue_values)
                expected_triangle = result['watermark_name'] == '红色三角'
                if expected_triangle and not (black > 100 and blue == 0):
                    raise AssertionError(f'Wrong recolored triangle pixels: {black}/{blue}')
                if not expected_triangle and not (blue > 100 and black == 0):
                    raise AssertionError(f'Wrong rectangle pixels: {black}/{blue}')
                mask = Image.new('L', exported.size)
                mask.putdata([255 if value else 0 for value in (black_values if expected_triangle else blue_values)])
                actual_box = mask.getbbox()
                mark_width = round(original.width * (.25 if expected_triangle else .4))
                mark_height = round(original.height * (.12 if expected_triangle else .24))
                inset = round(min(original.size) * .04)
                left = inset if expected_triangle else original.width-mark_width-inset
                top_mark = (original.height-mark_height)//2
                expected_box = (left, top_mark, left+mark_width, top_mark+mark_height)
                if any(abs(a-b)>3 for a, b in zip(actual_box, expected_box)):
                    raise AssertionError(f'Independent watermark geometry not applied: {actual_box} vs {expected_box}')
                center = (left+mark_width//2, top_mark+mark_height//2)
                if not expected_triangle:
                    before = original.getpixel(center)
                    alpha = round(255*.7)
                    expected_rgb = tuple(round((v*alpha+old*(255-alpha))/255) for v, old in zip((25,75,235), before[:3]))
                    if any(abs(a-b)>1 for a,b in zip(exported.getpixel(center)[:3], expected_rgb)):
                        raise AssertionError('Independent 70% opacity was not applied')
                checked.append({'path': str(output), 'source': str(source), 'watermark_name': result['watermark_name'],
                                'png_size': exported.size, 'changed_bbox': changed, 'black_pixels': black,
                                'blue_pixels': blue, 'actual_mark_bbox':actual_box, 'expected_mark_bbox':expected_box,
                                'center_pixel':exported.getpixel(center), 'sha256': hashlib.sha256(output.read_bytes()).hexdigest()})
        return {'ok': True, 'checked': checked}

    def finish_test(self):
        closing = threading.Timer(0.3, self._window.destroy)
        closing.daemon = True
        closing.start()
        return {'ok': True}


api = TestApi(data_root=QA / 'settings')
for mark in marks:
    imported = api._import_watermarks([mark['path']], mark['name'])
    mark['id'] = imported['selected_id']
api.save_session({'tool': 'watermark', 'watermark': {
    'kind': '图片水印', 'watermark_id': marks[0]['id'], 'watermark_name': marks[0]['name'],
    'color': '保持原色', 'position': '居中', 'width_percent': 40, 'height_percent': None,
    'opacity': 100, 'angle': 0, 'tiled': False, 'trim': True, 'remove_white': False,
    'output_format': '无损 PNG（原尺寸）'}, 'watermark_batch': {'enabled': False, 'ids': []}})
api._output = str(OUTPUT)
api._save()

for candidate in range(9261, 9301):
    with socket.socket() as listener:
        try:
            listener.bind(('127.0.0.1', candidate))
            port = candidate
            break
        except OSError:
            continue
else:
    raise RuntimeError('No isolated QA debug port available')
webview.settings['REMOTE_DEBUGGING_PORT'] = port
window = webview.create_window('AIXKOM isolated multi-watermark QA', str(PROJECT / 'source/ui_dist/index.html'),
                               js_api=api, width=1440, height=900, hidden=True)
api._window = window


def loaded():
    bind_native_drop(window)
    window.evaluate_js("window.__nativeDrops=[];window.addEventListener('aixkom-files-dropped',e=>window.__nativeDrops.push(e.detail.paths));window.__nativeDropReady=true")


window.events.loaded += loaded
connection = {'port': port, 'qa': str(QA), 'folders': folders, 'inputs': inputs, 'watermarks': marks}
(QA_ROOT / 'connection.json').write_text(json.dumps(connection, ensure_ascii=False, indent=2), encoding='utf-8')
print(f'http://127.0.0.1:{port}', flush=True)
timeout = threading.Timer(240, window.destroy)
timeout.daemon = True
timeout.start()
webview.start(gui='edgechromium', storage_path=str(QA / 'webview'))
timeout.cancel()
