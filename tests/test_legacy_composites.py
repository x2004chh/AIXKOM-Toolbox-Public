import json
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from desktop import AppApi


class LegacyCompositeTests(unittest.TestCase):
    def test_old_workspace_copy_keeps_its_product_group_and_compression_baseline(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            settings = root / 'settings'
            source = root / '货号A' / '细节' / '原图.jpg'
            source.parent.mkdir(parents=True)
            pixels = Image.effect_noise((360,480), 14).convert('RGB')
            pixels.save(source, quality=85)
            baseline = source.stat().st_size
            copy = settings / '修图副本' / 'old-id' / '原图.png'
            copy.parent.mkdir(parents=True)
            pixels.save(copy)
            self.assertGreater(copy.stat().st_size, baseline * 2)
            old_item = {'id':'old-id','name':copy.name,'path':str(copy),'editor_copy':True,
                        'width':360,'height':480,'sku':'货号A','category':'蓝色','relative_dir':'细节',
                        'import_root':str(source.parent.parent),'import_folder':'货号A','import_folder_group':'货号A',
                        'original_size_bytes':baseline,'size_kb':copy.stat().st_size / 1024}
            session = {'tool':'photo-editor','schema_version':2,'grade':{'presets':[{'id':'keep'}]}}
            (settings / 'session.json').write_text(json.dumps({'session':session,'items':[old_item]}),encoding='utf8')
            api = AppApi(settings)
            restored = api.bootstrap()
            self.assertEqual(restored['items'], [old_item])
            self.assertEqual(restored['session']['tool'], 'home')
            self.assertEqual(restored['session']['grade'], session['grade'])
            config = {'item_ids':['old-id'],'output_mode':'compression','watermark_mode':'without',
                      'compression_target':'percent','target_percent':50}
            estimate = api.compression_estimate(config)
            self.assertAlmostEqual(estimate['target_kb'], baseline / 2048)
            self.assertTrue(api.start_export('compressor', config, str(root/'output'))['ok'])
            api._worker.join(30)
            saved = api.progress()['results'][0]
            self.assertAlmostEqual(saved['original_size_kb'], baseline / 1024)
            self.assertIn('货号A', Path(saved['path']).parts)
