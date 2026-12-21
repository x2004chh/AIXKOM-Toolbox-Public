import base64
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT / 'source'))
from lightcraft_service import LightCraftService, normalize_settings


class GradeSettingsTests(unittest.TestCase):
    def test_sparse_canonical_snapshot(self):
        self.assertEqual(normalize_settings({'light.exposure': 0, 'wb.temp': 6500, 'masks': [],
                                             'mixer.blue.hue': 10}), {'mixer.blue.hue': 10})
        for invalid in ({'light.exposure': float('nan')}, {'app.export': 1}, {'spots': [{'x': 3}]},
                        {'wb.temp': '4000'}, {'masks': [{'x': .2, 'y': .2, 'rx': 0}]}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                normalize_settings(invalid)


CLI = Path(os.environ.get('AIXKOM_LIGHTCRAFT_TEST_CLI',
                          str(PROJECT/'runtime'/'lightcraft'/('lightcraft-cli.exe' if os.name == 'nt' else 'lightcraft-cli'))))


@unittest.skipUnless(CLI.is_file(), 'native LightCraft runtime unavailable')
class GradeServiceTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.directory = Path(workspace.name)
        self.service = LightCraftService(CLI, self.directory/'config')
        self.addCleanup(self.service.close)

    def test_proxy_honors_orientation_alpha_and_full_export_size(self):
        source = self.directory / '透明大图.png'
        exif = Image.Exif()
        exif[274] = 6
        Image.new('RGBA', (300, 180), (72, 97, 119, 127)).save(source, exif=exif)
        draft = LightCraftService(CLI, self.directory/'draft', proxy_edge=120)
        self.addCleanup(draft.close)
        mime, data = draft.preview_bytes(source, {'light.exposure': 1}, 120)
        self.assertEqual(mime, 'image/png')
        with Image.open(io.BytesIO(data)) as small:
            self.assertEqual(small.size, (72, 120))
            sample = small.getpixel((36, 60))
            self.assertEqual(sample[3], 127)
        target = self.directory/'成品.png'
        edits = {'light.exposure': 1}
        _, clean = self.service.preview_bytes(source, edits, 300, high_quality=True)
        self.service.export_png(source, edits, target)
        with Image.open(target) as full:
            self.assertEqual(full.size, (180, 300))
            color = full.getpixel((90, 150))
            with Image.open(io.BytesIO(clean)) as settled:
                self.assertEqual(settled.getpixel((90, 150)), color)
            # The interactive resize of 8-bit translucent pixels rounds premultiplied RGB.
            self.assertEqual(sample[3], color[3])
            self.assertLessEqual(max(abs(x-y) for x,y in zip(sample[:3], color[:3])), 3)

    def test_alpha_orientation_local_mask_reset_and_independent_photos(self):
        image = Image.new('RGBA', (160, 90), (72, 97, 119, 192))
        exif = Image.Exif()
        exif[274] = 6
        first = self.directory/'衬衫.png'
        second = self.directory/'其他.jpg'
        image.save(first, exif=exif)
        image.convert('RGB').save(second)
        original = first.read_bytes()
        settings = {'masks': [{'x': .5, 'y': .5, 'exposure': 1}]}
        preview = self.service.preview(first, settings, 160, high_quality=True)
        self.assertTrue(preview.startswith('data:image/png;base64,'))
        with Image.open(io.BytesIO(base64.b64decode(preview.split(',')[1]))) as frame:
            self.assertEqual((90,160), frame.size)
            self.assertEqual(192, frame.getpixel((45,80))[3])
        target = self.directory/'调色.png'
        self.service.export_png(first, settings, target)
        with Image.open(target) as edited:
            self.assertEqual((90,160), edited.size)
            self.assertEqual((72,97,119,192), edited.getpixel((2,3)))
            self.assertGreater(edited.getpixel((45,80))[0], 95)
        # Reuse the worker across two files and ensure values never bleed across changes.
        self.assertTrue(self.service.preview(second, {'light.exposure': 1}, 72).startswith('data:image/jpeg;base64,'))
        self.service.export_png(first, {}, target)
        with Image.open(target) as restored:
            self.assertEqual((72,97,119,192), restored.getpixel((45,80)))
        self.assertEqual(first.read_bytes(), original)
        self.service.close()
        with self.assertRaises(RuntimeError):
            self.service.preview(first, {}, 72)

    def test_selective_color_and_tone_controls_match_native_preview_and_export(self):
        colors = [(198,35,35), (225,125,35), (190,185,39), (62,176,62),
                  (33,174,173), (29,58,207), (134,40,196), (180,38,112)] + [(k,)*3 for k in (39,95,153,205)]
        source = self.directory / 'swatches.png'
        strip = Image.new('RGB',(32*len(colors),64))
        for i,color in enumerate(colors):
            strip.paste(color,(i*32,0,(i+1)*32,64))
        strip.save(source)

        def samples(image):
            return [image.getpixel((32*i+16,32))[:3] for i in range(len(colors))]

        bands = ('red','orange','yellow','green','aqua','blue','purple','magenta')
        for index, band in enumerate(bands):
            for channel in ('hue','sat','lum'):
                for value in (-80,80):
                    key = f'mixer.{band}.{channel}'
                    with self.subTest(key=key,value=value):
                        result = self.service.preview(source,{key:value},strip.width,True)
                        with Image.open(io.BytesIO(base64.b64decode(result.split(',')[1]))) as image:
                            rgb = samples(image)
                        self.assertGreater(max(abs(a-b) for a,b in zip(colors[index],rgb[index])),6)
                        self.assertLessEqual(max(abs(a-b) for x,y in zip(rgb[-4:],colors[-4:])
                                                 for a,b in zip(x,y)), 1)
                        self.assertEqual(rgb[(index+4)%8], colors[(index+4)%8])
                        target = self.service.export_png(source,{key:value},self.directory/'output.png')
                        with Image.open(target) as output:
                            self.assertEqual(samples(output),rgb)
        for index, band in enumerate(('shadows','darks','lights','highlights')):
            for value in (-80,80):
                key = 'curve.'+band
                with self.subTest(key=key,value=value):
                    draft = self.service.preview(source,{key:value},strip.width)
                    with Image.open(io.BytesIO(base64.b64decode(draft.split(',')[1]))) as image:
                        fast = samples(image)
                    target = self.service.export_png(source,{key:value},self.directory/'output.png')
                    with Image.open(target) as output:
                        rgb = samples(output)
                    delta = rgb[index+8][0]-colors[index+8][0]
                    self.assertGreater(delta * (1 if value>0 else -1),10)
                    self.assertLessEqual(abs(rgb[index+8][0]-fast[index+8][0]),4)
                    opposite = 8 + (index+2)%4
                    self.assertEqual(rgb[opposite],colors[opposite])
        target = self.service.export_png(source,{},self.directory/'output.png')
        with Image.open(target) as output:
            self.assertEqual(samples(output),colors)
