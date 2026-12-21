"""Isolated hidden WebView2 test host; never reads the user's saved app session."""
import json
import socket
import sys
import threading
from pathlib import Path

import webview
from PIL import Image

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
from desktop import AppApi
from native_drop import bind_native_drop

QA = PROJECT / 'build' / 'native-qa'
QA.mkdir(parents=True, exist_ok=True)
folder = QA / '拖入的商品文件夹'
(folder / '子目录').mkdir(parents=True, exist_ok=True)
Image.new('RGB', (800,1000), '#8692a4').save(folder / '子目录' / '中文主图.png')
image_path = QA / '直接拖入.jpg'
Image.new('RGB', (1200,900), '#4c5362').save(image_path)

with socket.socket() as listener:
    listener.bind(('127.0.0.1', 0))
    port = listener.getsockname()[1]

webview.settings['REMOTE_DEBUGGING_PORT'] = port
class TestApi(AppApi):
    def finish_test(self):
        closing = threading.Timer(0.3, self._window.destroy)
        closing.daemon = True
        closing.start()
        return {'ok': True}

api = TestApi(data_root=QA / 'settings')
api.clear_files()
api.save_session({})
api._output = str(QA / '输出')
window = webview.create_window('AIXKOM isolated WebView2 QA', str(PROJECT / 'source/ui_dist/index.html'),
                               js_api=api, width=1440, height=900, hidden=True)
api._window = window

def loaded():
    bind_native_drop(window)
    window.evaluate_js("window.__nativeDrops=[];window.addEventListener('aixkom-files-dropped',e=>window.__nativeDrops.push(e.detail.paths));window.__nativeDropReady=true")

window.events.loaded += loaded
(QA / 'connection.json').write_text(json.dumps({'port':port,'folder':str(folder),'file':str(image_path)}),encoding='utf-8')
print(f'http://127.0.0.1:{port}', flush=True)
timeout = threading.Timer(180, window.destroy)
timeout.daemon = True
timeout.start()
webview.start(gui='edgechromium', storage_path=str(QA / 'webview'))
timeout.cancel()
