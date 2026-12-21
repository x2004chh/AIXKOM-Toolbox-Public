"""Serve desktop assets and short-lived, immutable grading frames on the window's own origin."""
from collections import OrderedDict
from pathlib import Path
from threading import Lock
from uuid import uuid4

from bottle import Bottle, HTTPResponse, static_file


class PreviewMedia:
    def __init__(self, ui_root):
        self.app = Bottle()
        self._frames = OrderedDict()
        self._size = 0
        self._lock = Lock()
        self.app.get('/grade-media/<key>')(self._read)
        self.app.get('/')(lambda: static_file('index.html', root=ui_root, mimetype='text/html'))

        @self.app.get('/<filename:path>')
        def asset(filename):
            mime = 'text/javascript' if Path(filename).suffix in ('.mjs', '.js') else True
            return static_file(filename, root=ui_root, mimetype=mime)

    def publish(self, mime, data):
        key = uuid4().hex
        with self._lock:
            self._frames[key] = (mime, data)
            self._size += len(data)
            while len(self._frames) > 1 and (len(self._frames) > 16 or self._size > 24 * 1024**2):
                _, (_, evicted) = self._frames.popitem(last=False)
                self._size -= len(evicted)
        return '/grade-media/' + key

    def _read(self, key):
        with self._lock:
            frame = self._frames.get(key)
        if frame is None:
            return HTTPResponse(status=404)
        mime, data = frame
        return HTTPResponse(body=data, headers={'Content-Type': mime, 'Content-Length': str(len(data)),
                            'Cache-Control': 'private, no-store', 'Cross-Origin-Resource-Policy': 'same-origin',
                            'X-Content-Type-Options': 'nosniff'})
