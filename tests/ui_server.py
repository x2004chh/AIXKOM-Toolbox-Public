"""Test-only localhost harness for exercising the built UI against the real bridge."""
import json
import random
import sys
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from PIL import Image, ImageDraw

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
from desktop import AppApi

VERSION = sys.argv[1] if len(sys.argv) > 1 else 'v11'
QA = PROJECT / 'build' / ('ui-qa-' + VERSION)
INPUT = QA / '商品素材'
INPUT.mkdir(parents=True, exist_ok=True)
for name, size, background in [('浅色主图.jpg', (1000, 1000), '#dadada'), ('竖版主图.png', (900, 1200), '#38414d')]:
    path = INPUT / name
    if not path.exists():
        im = Image.new('RGB', size, background)
        d = ImageDraw.Draw(im)
        w, h = size
        d.polygon([(w*.32,h*.25),(w*.42,h*.2),(w*.58,h*.2),(w*.68,h*.25),(w*.8,h*.43),(w*.67,h*.5),(w*.64,h*.8),(w*.36,h*.8),(w*.33,h*.5),(w*.2,h*.43)], fill='#9a9eaa')
        d.ellipse((w*.44,h*.2,w*.56,h*.29),fill=background)
        d.text((30,30), 'TEST FIXTURE / AIXKOM', fill='#b35454', font_size=25)
        im.save(path)

if VERSION == 'v12':
    largest = INPUT / '体积最大.png'
    if not largest.exists():
        Image.frombytes('RGB', (1200, 900), random.Random(917).randbytes(1200 * 900 * 3)).save(largest)

logo = Image.new('RGBA', (300, 120))
ImageDraw.Draw(logo).rounded_rectangle((0, 0, 299, 119), 16, fill='#cb6276')
ImageDraw.Draw(logo).text((20, 20), 'BRAND B', font_size=48, fill='white')
logo.save(QA / '品牌B.png')

class DialogFixture:
    def create_file_dialog(self, kind, **kwargs):
        if 'save_filename' in kwargs:
            return (str(QA / '模板.json'),)
        if '模板' in str(kwargs.get('file_types', '')):
            return (str(QA / '模板.json'),)
        if '水印' in str(kwargs.get('file_types', '')):
            return (str(QA / '品牌B.png'),)
        return tuple(str(p) for p in INPUT.iterdir())

api = AppApi(data_root=QA / 'settings')
api._window = DialogFixture()
if VERSION.startswith('grade-hsl'):
    api.clear_files()
    api.save_session({})
    swatch = INPUT / '颜色测试.png'
    colors = [(198,35,35), (29,58,207), (39,)*3, (95,)*3, (153,)*3, (205,)*3]
    strip = Image.new('RGB',(600,320))
    for i,color in enumerate(colors):
        strip.paste(color,(i*100,0,(i+1)*100,320))
    strip.save(swatch)
    api._add_paths([swatch], INPUT)
else:
    api._add_paths(sorted(INPUT.iterdir()), INPUT)
api._output = str(QA / '导出结果')

class Handler(SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        if self.path != '/api':
            self.send_error(404)
            return
        try:
            value = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            name = value['name']
            if name.startswith('_') or name not in ('bootstrap','add_files','clear_files','choose_watermark','preview','start_export','progress','stop_export','history','save_session','update_preferences','update_rule','save_template','load_template','retry_failed','import_paths','thumbnails','update_item_notes','add_watermark','rename_watermark','save_preset','rename_preset','delete_preset','compression_estimate','grade_preview','grade_stage'):
                raise ValueError('Unsupported test API')
            result = getattr(api, name)(*value.get('args', []))
        except Exception as exc:
            result = {'error': str(exc)}
        body = json.dumps(result, ensure_ascii=False).encode('utf-8')
        self.send_response(200)
        self.send_header('Content-Type','application/json; charset=utf-8')
        self.send_header('Content-Length',str(len(body)))
        self.end_headers()
        self.wfile.write(body)

if __name__ == '__main__':
    ui_root = Path(sys.argv[2]) if len(sys.argv) > 2 else PROJECT / 'source' / 'ui_dist'
    server = ThreadingHTTPServer(('127.0.0.1', 0), partial(Handler, directory=str(ui_root)))
    url = f'http://127.0.0.1:{server.server_port}'
    (QA / 'url.txt').write_text(url)
    print(url, flush=True)
    server.serve_forever()
