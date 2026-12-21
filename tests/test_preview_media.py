import sys
import unittest
from pathlib import Path
from wsgiref.util import setup_testing_defaults

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'source'))
from preview_media import PreviewMedia


class PreviewMediaTests(unittest.TestCase):
    def test_window_serves_static_assets_and_bounded_binary_frames(self):
        media = PreviewMedia(ROOT / 'source/ui_dist')

        def get(url):
            env = {'PATH_INFO': url}
            setup_testing_defaults(env)
            response = []
            chunks = media.app(env, lambda status, headers, exc_info=None: response.append((status, dict(headers))))
            try:
                body = b''.join(chunks)
            finally:
                if hasattr(chunks, 'close'):
                    chunks.close()
            return response[0][0], response[0][1], body

        self.assertIn(b'<html', get('/')[2])
        first = media.publish('image/png', b'first preview')
        status, headers, body = get(first)
        self.assertEqual((status[:3], headers['Content-Type'], body), ('200', 'image/png', b'first preview'))
        for _ in range(16):
            last = media.publish('image/jpeg', b'updated preview')
        self.assertEqual(get(first)[0][:3], '404')
        self.assertEqual(get(last)[2], b'updated preview')
