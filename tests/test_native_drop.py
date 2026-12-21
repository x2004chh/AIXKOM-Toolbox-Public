import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from native_drop import dropped_paths


class DropPathTests(unittest.TestCase):
    def test_native_paths_keep_directory_percent_characters_and_unicode(self):
        files = [{'name': 'unsafe.jpg'}, {'pywebviewFullPath': 'relative.jpg'},
                 {'pywebviewFullPath': r'E:\商品\批次%20A'},
                 {'pywebviewFullPath': r'E:\商品\夏季.png'},
                 {'pywebviewFullPath': r'e:\商品\夏季.png'}]
        self.assertEqual(dropped_paths({'dataTransfer': {'files': files}}),
                         [r'E:\商品\批次%20A', r'E:\商品\夏季.png'])

    def test_text_or_internal_drag_has_no_local_path(self):
        self.assertEqual(dropped_paths({'dataTransfer': {'files': []}}), [])
        self.assertEqual(dropped_paths({}), [])


if __name__ == '__main__':
    unittest.main()
