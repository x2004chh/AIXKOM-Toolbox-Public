"""Published worker contract tests. Requires Pillow, no network or app runtime install."""
import copy
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from PIL import Image, ImageChops, ImageDraw, ImageStat


ROOT = Path(__file__).resolve().parents[1]
ENGINE = ROOT.parent / "runtime" / "engine" / "Aixkom.Engine.exe"
CATALOG = json.loads((ROOT / "rules" / "platform_rules.json").read_text(encoding="utf-8-sig"))
DOUYIN = next(p for p in CATALOG["platforms"] if p["code"] == "douyin")
KEYS = [f'douyin|{r["image_type"]}|{r["folder_name"]}' for r in DOUYIN["rules"]]


class WorkerIntegration(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="case-", dir=ROOT / "tests")
        self.work = Path(self.directory.name)
        self.source = self.work / "原图.png"
        image = Image.new("RGB", (1200, 1600), (48, 80, 120))
        draw = ImageDraw.Draw(image)
        draw.rectangle((300, 180, 900, 1480), fill=(170, 110, 75))
        draw.rectangle((400, 300, 800, 1000), fill=(30, 35, 40))
        image.save(self.source)
        self.source_hash = hashlib.sha256(self.source.read_bytes()).hexdigest()
        self.request = {
            "operation": "export", "output_dir": str(self.work / "输出"),
            "items": [{"path": str(self.source), "sku": "商品甲"}],
            "rule_keys": [KEYS[0]], "settings": {"output_mode": "platform"},
        }
        self.index = 0

    def tearDown(self):
        self.assertEqual(hashlib.sha256(self.source.read_bytes()).hexdigest(), self.source_hash)
        self.assertFalse(list(self.work.rglob("*.tmp")))
        self.directory.cleanup()

    def run_job(self, request=None, exit_code=0):
        self.index += 1
        path = self.work / f"request-{self.index}.json"
        path.write_text(json.dumps(request or self.request, ensure_ascii=False), encoding="utf-8")
        process = subprocess.run([str(ENGINE), str(path)], capture_output=True, text=True,
                                 encoding="utf-8", timeout=45)
        self.assertEqual(process.returncode, exit_code, process.stdout + process.stderr)
        events = [json.loads(line) for line in process.stdout.splitlines() if line.strip()]
        self.assertEqual(events[-1]["type"], "done", events)
        results = [e for e in events if e["type"] == "result"]
        self.assertEqual(events[-1]["success"] + events[-1]["failed"], len(results))
        if not events[-1].get("cancelled"):
            self.assertEqual(events[-1]["total"], len(results))
        for result in results:
            self.assertIn("source", result)
            self.assertIn("rule_key", result)
            self.assertIn("compression_only", result)
            if "path" in result:
                output = Path(result["path"])
                self.assertTrue(output.exists())
                self.assertAlmostEqual(output.stat().st_size / 1024, result["size_kb"])
                with Image.open(output) as image:
                    self.assertEqual(image.size, (result["width"], result["height"]))
        return results, events[-1]

    def test_all_douyin_rules_native_geometry(self):
        self.request["rule_keys"] = KEYS
        results, done = self.run_job()
        self.assertEqual(done["success"], len(KEYS))
        for result, rule in zip(results, DOUYIN["rules"]):
            self.assertTrue(result["compliant"], result)
            self.assertEqual((result["width"], result["height"]), (rule["width"], rule["height"]))

    def test_compression_one_output_and_dimension_bound(self):
        self.request["rule_keys"] = []
        self.request["settings"] = {"output_mode": "compression", "width": 600, "target_kb": 100}
        results, _ = self.run_job()
        self.assertEqual(len(results), 1)
        self.assertEqual((results[0]["width"], results[0]["height"]), (600, 800))
        self.assertEqual(results[0]["rule_key"], "custom|压缩|压缩")
        self.assertTrue(results[0]["compression_only"])
        self.assertTrue(results[0]["compliant"])

    def test_both_and_exact_retry_filter(self):
        self.request["rule_keys"] = KEYS[:2]
        self.request["settings"] = {"output_mode": "both"}
        initial, _ = self.run_job()
        self.assertEqual(len(initial), 4)
        chosen = initial[-1]
        hashes = {r["path"]: hashlib.sha256(Path(r["path"]).read_bytes()).hexdigest() for r in initial}
        self.request["only_tasks"] = [{k: chosen[k] for k in ("source", "rule_key", "compression_only")}]
        retried, done = self.run_job()
        self.assertEqual(done["total"], 1)
        self.assertEqual(retried[0]["rule_key"], chosen["rule_key"])
        self.assertTrue(retried[0]["compression_only"])
        self.assertNotIn(retried[0]["path"], hashes)
        for path, digest in hashes.items():
            self.assertEqual(hashlib.sha256(Path(path).read_bytes()).hexdigest(), digest)

    def test_missing_file_error_has_exact_task_identity(self):
        self.request["items"][0]["path"] = str(self.work / "不存在.png")
        self.request["rule_keys"] = KEYS[:2]
        self.request["settings"] = {"output_mode": "both"}
        errors, done = self.run_job(exit_code=2)
        self.assertEqual(done["failed"], 4)
        self.assertEqual({(r["rule_key"], r["compression_only"]) for r in errors},
                         {(key, mode) for key in KEYS[:2] for mode in (False, True)})
        self.request["only_tasks"] = [{k: errors[-1][k] for k in ("source", "rule_key", "compression_only")}]
        errors, done = self.run_job(exit_code=2)
        self.assertEqual(done["failed"], 1)

    def test_png_watermark_trim_remove_white_color_and_opacity(self):
        mark = Image.new("RGBA", (600, 400), "white")
        ImageDraw.Draw(mark).rectangle((200, 150, 399, 249), fill="black")
        path = self.work / "水印.png"
        mark.save(path)
        self.request["rule_keys"] = []
        self.request["settings"] = {"output_mode": "compression", "target_kb": 100}
        baseline, _ = self.run_job()
        self.request["watermark"] = {"enabled": True, "image_path": str(path), "trim": True,
            "remove_white": True, "color": "纯白", "width_percent": 25, "opacity": 50,
            "position": "右下", "margin": 4}
        marked, _ = self.run_job()
        with Image.open(baseline[0]["path"]) as a, Image.open(marked[0]["path"]) as b:
            # Trim means the visible rectangle is ~300 pixels wide at output size.
            self.assertGreater(ImageStat.Stat(ImageChops.difference(a, b).crop((850, 1400, 1100, 1500))).mean[0], 50)
            self.assertLess(ImageStat.Stat(ImageChops.difference(a, b).crop((50, 50, 250, 250))).mean[0], 1)
        self.assertTrue(marked[0]["compliant"])

    def test_text_rotated_tiled_final_limit(self):
        self.request["rule_keys"] = []
        self.request["settings"]["output_mode"] = "compression"
        baseline, _ = self.run_job()
        self.request["settings"]["target_kb"] = 100
        self.request["watermark"] = {"enabled": True, "kind": "文字水印", "text": "AIXKOM 商城",
            "width_percent": 20, "angle": -25, "tiled": True, "opacity": 70}
        marked, _ = self.run_job()
        self.assertLessEqual(Path(marked[0]["path"]).stat().st_size, 100 * 1024)
        self.assertTrue(marked[0]["compliant"])
        with Image.open(baseline[0]["path"]) as a, Image.open(marked[0]["path"]) as b:
            self.assertGreater(sum(ImageStat.Stat(ImageChops.difference(a.resize(b.size), b)).mean), 5)

    def test_opaque_watermark_white_hole_becomes_transparent(self):
        mark = Image.new("RGB", (400, 200), "black")
        ImageDraw.Draw(mark).rectangle((100, 50, 300, 150), fill="white")
        mark_path = self.work / "不透明水印.png"
        mark.save(mark_path)
        self.request["rule_keys"] = []
        self.request["settings"] = {"output_mode": "compression"}
        baseline, _ = self.run_job()
        self.request["watermark"] = {"enabled": True, "image_path": str(mark_path),
            "remove_white": True, "width_percent": 50, "opacity": 100, "position": "居中"}
        marked, _ = self.run_job()
        with Image.open(baseline[0]["path"]) as a, Image.open(marked[0]["path"]) as b:
            diff = ImageChops.difference(a, b)
            self.assertLess(sum(ImageStat.Stat(diff.crop((550, 750, 650, 850))).mean), 3)
            self.assertGreater(sum(ImageStat.Stat(diff.crop((320, 680, 400, 720))).mean), 20)

    def test_ratio_anchor_controls_crop(self):
        portrait = self.work / "上下.png"
        image = Image.new("RGB", (400, 800), "red")
        ImageDraw.Draw(image).rectangle((0, 400, 399, 799), fill="blue")
        image.save(portrait)
        self.request["items"][0]["path"] = str(portrait)
        self.request["rule_keys"] = []
        self.request["settings"] = {"output_mode": "compression", "unify_ratio": 1, "anchor": "top_center"}
        top, _ = self.run_job()
        self.request["settings"]["anchor"] = "bottom_center"
        bottom, _ = self.run_job()
        with Image.open(top[0]["path"]) as a, Image.open(bottom[0]["path"]) as b:
            self.assertEqual(a.size, (400, 400))
            self.assertGreater(a.getpixel((200, 200))[0], 240)
            self.assertGreater(b.getpixel((200, 200))[2], 240)

    def test_jpeg_watermark_honors_camera_orientation(self):
        mark = Image.new("RGB", (20, 100), "black")
        exif = Image.Exif()
        exif[274] = 6
        mark_path = self.work / "相机水印.jpg"
        mark.save(mark_path, exif=exif)
        self.request["rule_keys"] = []
        self.request["settings"] = {"output_mode": "compression"}
        baseline, _ = self.run_job()
        self.request["watermark"] = {"enabled": True, "image_path": str(mark_path),
            "width_percent": 30, "opacity": 100, "position": "居中"}
        marked, _ = self.run_job()
        with Image.open(baseline[0]["path"]) as a, Image.open(marked[0]["path"]) as b:
            diff = ImageChops.difference(a, b)
            self.assertGreater(sum(ImageStat.Stat(diff.crop((520, 780, 680, 820))).mean), 20)
            self.assertLess(sum(ImageStat.Stat(diff.crop((550, 1050, 650, 1150))).mean), 3)

    def test_preview_reports_actual_encoding(self):
        self.request["operation"] = "preview"
        self.request["preview_path"] = str(self.work / "preview.png")
        self.request["rule_keys"] = KEYS
        results, done = self.run_job()
        self.assertEqual(done["total"], 1)
        self.assertEqual(results[0]["path"], str(self.work / "preview.jpg"))
        with Image.open(results[0]["path"]) as image:
            self.assertEqual(image.format, "JPEG")

    def use_lossless_geometry_fixture(self):
        catalog = copy.deepcopy(CATALOG)
        rule = next(p for p in catalog["platforms"] if p["code"] == "douyin")["rules"][0]
        rule.update(width=250, height=200, output_format="png", require_white_bg=False,
                    use_subject_detection=False, min_source_width=0, min_source_height=0)
        rules_path = self.work / "几何规格.json"
        rules_path.write_text(json.dumps(catalog), encoding="utf-8")
        self.request["rules_path"] = str(rules_path)
        mark_path = self.work / "红色矩形.png"
        Image.new("RGB", (40, 20), "red").save(mark_path)
        self.request["watermark"] = {"enabled": True, "image_path": str(mark_path),
                                     "width_percent": 20, "opacity": 100}

    def test_tiled_rotated_marks_stop_at_oriented_photo_in_mirror_padding(self):
        self.use_lossless_geometry_fixture()
        source = self.work / "相机横图.jpg"
        exif = Image.Exif()
        exif[274] = 6
        Image.new("RGB", (125, 250), "#385069").save(source, exif=exif)
        self.request["items"][0]["path"] = str(source)
        self.request["settings"].update(fit_mode="contain", padding="mirror", watermark_mode="both")
        self.request["watermark"].update(tiled=True, angle=31, width_percent=15)
        results, _ = self.run_job()
        files = {r["watermark_variant"]: r["path"] for r in results}
        with Image.open(files["with"]) as marked, Image.open(files["without"]) as plain:
            self.assertEqual(marked.format, "PNG")
            self.assertEqual(plain.size, (250, 200))
            self.assertEqual(plain.getpixel((10, 0)), plain.getpixel((10, 80)))
            self.assertLess(plain.getpixel((10, 0))[0], 100)
            delta = ImageChops.difference(plain.convert("RGB"), marked.convert("RGB"))
            # EXIF rotates the source to 250 x 125. Integer centering leaves 37 and 38 rows.
            self.assertEqual(delta.getbbox(), (0, 37, 250, 162))

    def test_crop_and_near_ratio_stretch_keep_full_watermark_frame(self):
        self.use_lossless_geometry_fixture()
        self.request["watermark"].update(height_percent=20, position="自由", x_percent=100, y_percent=0)
        almost_same_ratio = self.work / "临近比例.png"
        Image.new("RGB", (249, 200), "#385069").save(almost_same_ratio)
        self.request["items"] = [
            {"path": str(self.source), "sku": "居中裁切", "fit_mode": "center_crop"},
            {"path": str(self.source), "sku": "安全裁切", "fit_mode": "safe_crop"},
            {"path": str(almost_same_ratio), "sku": "近似比例", "fit_mode": "contain"},
        ]
        results, _ = self.run_job()
        self.assertEqual(len(results), 3)
        for result in results:
            self.assertEqual(self.red_bbox(result["path"]), ((200, 0, 250, 40), (250, 200)))

    def test_impossible_limit_is_flagged(self):
        self.request["rule_keys"] = []
        self.request["settings"]["output_mode"] = "compression"
        self.request["settings"]["target_kb"] = 1
        results, _ = self.run_job()
        self.assertFalse(results[0]["compliant"])
        self.assertTrue(results[0]["warnings"])

    def test_platform_cap_cannot_be_overridden_by_compression_target(self):
        catalog = copy.deepcopy(CATALOG)
        rule = next(p for p in catalog["platforms"] if p["code"] == "douyin")["rules"][0]
        rule["max_file_kb"] = 100
        custom = self.work / "100KB规则.json"
        custom.write_text(json.dumps(catalog, ensure_ascii=False), encoding="utf-8")
        noise = self.work / "细节丰富.png"
        Image.effect_noise((1080, 1080), 10).convert("RGB").save(noise)
        self.request["items"][0]["path"] = str(noise)
        self.request["rules_path"] = str(custom)
        self.request["settings"] = {"output_mode": "both", "target_kb": 3000}
        results, _ = self.run_job()
        platform, compression = results
        self.assertEqual(platform["limit_kb"], 100)
        self.assertLessEqual(Path(platform["path"]).stat().st_size, 100 * 1024)
        self.assertEqual(compression["limit_kb"], 3000)
        self.assertGreater(Path(compression["path"]).stat().st_size, 100 * 1024)
        self.assertEqual(platform["compliant"], (platform["width"], platform["height"]) == (1080, 1080))

    def test_scaled_platform_output_is_not_claimed_target_size_compliant(self):
        catalog = copy.deepcopy(CATALOG)
        rule = next(p for p in catalog["platforms"] if p["code"] == "douyin")["rules"][0]
        rule["max_file_kb"] = 1
        custom = self.work / "极小上限.json"
        custom.write_text(json.dumps(catalog, ensure_ascii=False), encoding="utf-8")
        self.request["rules_path"] = str(custom)
        self.request["settings"]["target_kb"] = 3000
        results, _ = self.run_job()
        self.assertFalse(results[0]["compliant"])
        self.assertLess(results[0]["width"], 1080)
        self.assertEqual(results[0]["expected_width"], 1080)
        self.assertTrue(any("未达到本次目标" in warning for warning in results[0]["warnings"]))

    def test_detail_unified_ratio_uses_fitted_target_dimensions(self):
        self.request["rule_keys"] = [KEYS[-1]]
        self.request["settings"]["unify_ratio"] = 1
        results, _ = self.run_job()
        self.assertEqual((results[0]["expected_width"], results[0]["expected_height"]), (1080, 1080))
        self.assertTrue(results[0]["compliant"])

    def test_path_sanitization_and_existing_files_not_replaced(self):
        self.request["items"][0]["sku"] = "../CON/危险:*?"
        first, _ = self.run_job()
        second, _ = self.run_job()
        self.assertNotEqual(first[0]["path"], second[0]["path"])
        self.assertTrue(Path(second[0]["path"]).is_relative_to(Path(self.request["output_dir"])))

    def test_cancel_file_terminates_without_output(self):
        cancel = self.work / "cancel.flag"
        cancel.touch()
        self.request["cancel_file"] = str(cancel)
        results, done = self.run_job(exit_code=3)
        self.assertTrue(done["cancelled"])
        self.assertEqual(results, [])

    @staticmethod
    def red_bbox(path):
        with Image.open(path) as image:
            image = image.convert('RGB')
            mask = Image.new('L', image.size)
            mask.putdata([255 if r > 180 and g < 80 and b < 80 else 0 for r, g, b in image.getdata()])
            return mask.getbbox(), image.size

    def test_free_watermark_center_scales_with_each_image(self):
        mark_path = self.work / '红色标.png'
        Image.new('RGB', (80, 40), 'red').save(mark_path)
        self.request['rule_keys'] = []
        self.request['settings'] = {'output_mode': 'compression'}
        self.request['watermark'] = {'enabled': True, 'image_path': str(mark_path), 'width_percent': 20,
            'opacity': 100, 'position': '自由', 'x_percent': 23.5, 'y_percent': 73.25}
        for size in ((400, 600), (900, 300)):
            with self.subTest(size=size):
                source = self.work / f'比例{size[0]}.png'
                Image.new('RGB', size, '#808080').save(source)
                self.request['items'][0]['path'] = str(source)
                results, _ = self.run_job()
                box, actual = self.red_bbox(results[0]['path'])
                self.assertEqual(size, actual)
                self.assertIsNotNone(box)
                self.assertAlmostEqual((box[0]+box[2])/2, size[0]*.235, delta=2)
                self.assertAlmostEqual((box[1]+box[3])/2, size[1]*.7325, delta=2)
                self.assertAlmostEqual(box[2]-box[0], size[0]*.2, delta=2)

    def test_free_watermark_rotated_bounds_clamp_to_canvas(self):
        mark_path = self.work / '旋转红标.png'
        Image.new('RGB', (80, 40), 'red').save(mark_path)
        source = self.work / '灰底.png'
        Image.new('RGB', (400, 600), '#808080').save(source)
        self.request['items'][0]['path'] = str(source)
        self.request['rule_keys'] = []
        self.request['settings'] = {'output_mode': 'compression'}
        self.request['watermark'] = {'enabled': True, 'image_path': str(mark_path), 'width_percent': 40,
            'opacity': 100, 'position': '自由', 'x_percent': 0, 'y_percent': 100, 'angle': 45}
        results, _ = self.run_job()
        box, _ = self.red_bbox(results[0]['path'])
        self.assertLessEqual(box[0], 2)
        self.assertGreaterEqual(box[3], 598)
        self.assertAlmostEqual(box[2]-box[0], (160+80)*2**-.5, delta=3)
        self.assertAlmostEqual(box[3]-box[1], (160+80)*2**-.5, delta=3)

    def test_free_center_honors_source_and_watermark_exif_orientation(self):
        source = self.work / '相机原图.jpg'
        exif = Image.Exif()
        exif[274] = 6
        Image.new('RGB', (400, 600), '#808080').save(source, exif=exif)
        mark_path = self.work / '相机红标.jpg'
        Image.new('RGB', (20, 100), 'red').save(mark_path, exif=exif)
        self.request['items'][0]['path'] = str(source)
        self.request['rule_keys'] = []
        self.request['settings'] = {'output_mode': 'compression'}
        self.request['watermark'] = {'enabled': True, 'image_path': str(mark_path), 'width_percent': 30,
            'opacity': 100, 'position': '自由', 'x_percent': 70, 'y_percent': 25}
        results, _ = self.run_job()
        box, size = self.red_bbox(results[0]['path'])
        self.assertEqual(size, (600, 400))
        self.assertAlmostEqual((box[0]+box[2])/2, 420, delta=2)
        self.assertAlmostEqual((box[1]+box[3])/2, 100, delta=2)
        self.assertAlmostEqual(box[2]-box[0], 180, delta=2)
        self.assertAlmostEqual(box[3]-box[1], 36, delta=2)

    def test_free_preview_and_export_are_pixel_identical(self):
        self.request['watermark'] = {'enabled': True, 'kind': '文字水印', 'text': '品牌', 'width_percent': 22,
            'position': '自由', 'x_percent': 38.2, 'y_percent': 63.7, 'angle': -30}
        exported, _ = self.run_job()
        self.request['operation'] = 'preview'
        self.request['preview_path'] = str(self.work / '拖动预览.png')
        preview, _ = self.run_job()
        self.assertEqual(Path(exported[0]['path']).read_bytes(), Path(preview[0]['path']).read_bytes())

    def test_output_groups_separate_watermarks_and_categories(self):
        self.request['settings'] = {'output_mode': 'both'}
        self.request['items'][0]['output_group'] = '品牌甲/春季上衣'
        initial, _ = self.run_job()
        self.assertEqual(len(initial), 2)
        for result in initial:
            self.assertTrue(Path(result['path']).is_relative_to(Path(self.request['output_dir'])/'品牌甲'/'春季上衣'))
        original_hashes = {r['path']: hashlib.sha256(Path(r['path']).read_bytes()).hexdigest() for r in initial}
        self.request['items'][0]['output_group'] = '品牌乙/春季上衣'
        later, _ = self.run_job()
        for result in later:
            self.assertTrue(Path(result['path']).is_relative_to(Path(self.request['output_dir'])/'品牌乙'/'春季上衣'))
        for path, digest in original_hashes.items():
            self.assertEqual(hashlib.sha256(Path(path).read_bytes()).hexdigest(), digest)

    def test_output_group_rejects_escape_invalid_and_device_paths(self):
        for group in ('../外部', r'C:\外部', '品牌/../外部', 'CON/商品', '品牌/NUL.txt',
                      '品牌/COM1', '品牌/LPT².txt', '品牌/末尾.', '品牌//空', '品牌/a:b'):
            with self.subTest(group=group):
                self.request['items'][0]['output_group'] = group
                results, _ = self.run_job(exit_code=2)
                self.assertEqual(len(results), 1)
                self.assertIn('error', results[0])
                self.assertNotIn('path', results[0])
        self.assertFalse(Path(self.request['output_dir']).exists())

    def test_decimal_width_and_independent_height_resize_watermark(self):
        source = self.work / '灰底大图.png'
        Image.new('RGB', (1000, 800), '#808080').save(source)
        mark = self.work / '方形红标.png'
        Image.new('RGB', (100, 100), 'red').save(mark)
        self.request['items'][0]['path'] = str(source)
        self.request['rule_keys'] = []
        self.request['settings'] = {'output_mode': 'compression', 'watermark_mode': 'with'}
        self.request['watermark'] = {'image_path': str(mark), 'width_percent': 0.5, 'height_percent': 30.5,
                                     'opacity': 100, 'position': '自由', 'x_percent': 50, 'y_percent': 50}
        results, _ = self.run_job()
        box, size = self.red_bbox(results[0]['path'])
        self.assertEqual(size, (1000, 800))
        self.assertAlmostEqual(box[2]-box[0], 5, delta=2)
        self.assertAlmostEqual(box[3]-box[1], 244, delta=2)

    def test_dual_watermark_versions_new_layout_and_exact_retry(self):
        mark = self.work / '白标.png'
        Image.new('RGB', (200, 80), 'white').save(mark)
        self.request['items'][0]['sku'] = '款A'
        self.request['rule_keys'] = KEYS[:2]
        self.request['settings'] = {'output_mode': 'platform', 'watermark_mode': 'both', 'output_layout': 'commerce_v12'}
        self.request['watermark'] = {'enabled': False, 'image_path': str(mark), 'watermark_name': '品牌甲',
                                    'width_percent': 30, 'position': '居中', 'opacity': 100}
        results, done = self.run_job()
        self.assertEqual(done['total'], 4)
        self.assertEqual({r['watermark_variant'] for r in results}, {'with','without'})
        for r in results:
            parts = Path(r['path']).relative_to(self.request['output_dir']).parts
            self.assertEqual(parts[:4], ('商品图压缩','品牌甲','有水印' if r['watermark_variant']=='with' else '无水印','款A'))
            self.assertIn(parts[4], ('1比1','3比4'))
            self.assertEqual(len(parts), 6)
        with_image = next(r for r in results if r['rule_key']==KEYS[0] and r['watermark_variant']=='with')
        without = next(r for r in results if r['rule_key']==KEYS[0] and r['watermark_variant']=='without')
        with Image.open(with_image['path']) as a, Image.open(without['path']) as b:
            self.assertGreater(sum(ImageStat.Stat(ImageChops.difference(a,b)).mean), 1)
        self.request['only_tasks'] = [{k:with_image[k] for k in ('source','rule_key','compression_only','watermark_variant')}]
        retried, done = self.run_job()
        self.assertEqual(done['total'], 1)
        self.assertEqual(retried[0]['watermark_variant'], 'with')
        self.assertNotEqual(retried[0]['path'], with_image['path'])

    def test_without_version_never_requires_a_watermark_asset(self):
        self.request['settings'] = {'output_mode':'platform','watermark_mode':'without','output_layout':'commerce_v12'}
        self.request['watermark'] = {'enabled':True,'image_path':str(self.work/'不存在水印.png'),'watermark_name':'黑标'}
        results, _ = self.run_job()
        self.assertEqual(results[0]['watermark_variant'], 'without')
        self.assertIn('无水印', Path(results[0]['path']).parts)

    def test_percentage_targets_each_original_file_size(self):
        paths=[]
        for n,size in enumerate(((500,500),(850,850))):
            path=self.work/f'原图体积{n}.jpg'
            Image.effect_noise(size, 12).convert('RGB').save(path,quality=97)
            paths.append(path)
        self.request['items']=[{'path':str(p),'sku':'比例款'} for p in paths]
        self.request['rule_keys']=[]
        self.request['settings']={'output_mode':'compression','compression_target':'percent','target_percent':60,'watermark_mode':'without'}
        results,_=self.run_job()
        self.assertEqual(len(results),2)
        self.assertNotEqual(results[0]['limit_kb'],results[1]['limit_kb'])
        for r,p in zip(results,paths):
            cap=int(p.stat().st_size*.6)
            self.assertEqual(r['limit_kb'],cap/1024)
            self.assertEqual(r['original_size_kb'],p.stat().st_size/1024)
            self.assertEqual(r['target_percent'],60)
            self.assertLessEqual(Path(r['path']).stat().st_size,cap)

    def test_percentage_platform_limit_uses_smaller_rule_cap(self):
        catalog=copy.deepcopy(CATALOG)
        next(p for p in catalog['platforms'] if p['code']=='douyin')['rules'][0]['max_file_kb']=40
        rules=self.work/'40KB规则.json'
        rules.write_text(json.dumps(catalog,ensure_ascii=False),encoding='utf-8')
        source=self.work/'丰富细节.jpg'
        Image.effect_noise((1080,1080),15).convert('RGB').save(source,quality=98)
        self.request['rules_path']=str(rules)
        self.request['items'][0]['path']=str(source)
        self.request['settings']={'output_mode':'platform','compression_target':'percent','target_percent':80}
        results,_=self.run_job()
        self.assertEqual(results[0]['limit_kb'],40)
        self.assertEqual(results[0]['target_percent'],80)
        self.assertEqual(results[0]['compliant'], Path(results[0]['path']).stat().st_size<=40*1024 and results[0]['width']==1080)

    def test_estimate_all_versions_matches_export_without_writing_files(self):
        self.request['rule_keys']=KEYS[:2]
        self.request['settings']={'output_mode':'platform','watermark_mode':'both','compression_target':'percent','target_percent':90,'output_layout':'commerce_v12'}
        self.request['watermark']={'kind':'文字水印','text':'试算','width_percent':12.5,'height_percent':5.2,'watermark_name':'试算标'}
        self.request['operation']='estimate'
        estimated,done=self.run_job()
        self.assertEqual(done['total'],4)
        self.assertFalse(Path(self.request['output_dir']).exists())
        for r in estimated:
            self.assertNotIn('path',r)
            self.assertTrue(r['estimated'])
        self.request['operation']='export'
        exported,_=self.run_job()
        for expected,actual in zip(estimated,exported):
            for key in ('size_kb','width','height','limit_kb','original_size_kb','target_percent','watermark_variant','compliant'):
                self.assertEqual(expected[key],actual[key],key)

    def test_estimate_selects_largest_encoded_source(self):
        larger=self.work/'最大.jpg'
        Image.effect_noise((600,600),20).convert('RGB').save(larger,quality=95)
        self.assertGreater(larger.stat().st_size,self.source.stat().st_size)
        self.request['items'].append({'path':str(larger),'sku':'试算'})
        self.request['operation']='estimate'
        results,done=self.run_job()
        self.assertEqual(done['total'],1)
        self.assertEqual(results[0]['source'],str(larger))
        self.assertFalse(Path(self.request['output_dir']).exists())

    def test_v12_dual_variant_failures_keep_exact_retry_identity(self):
        self.request['items'][0]['path']=str(self.work/'不存在.png')
        self.request['rule_keys']=KEYS[:2]
        self.request['settings']={'output_mode':'platform','watermark_mode':'both'}
        self.request['watermark']={'kind':'文字水印','text':'错误重试'}
        errors,done=self.run_job(exit_code=2)
        self.assertEqual(done['failed'],4)
        self.assertEqual({(e['rule_key'],e['watermark_variant']) for e in errors},{(k,v) for k in KEYS[:2] for v in ('with','without')})
        self.request['only_tasks']=[{k:errors[-1][k] for k in ('source','rule_key','compression_only','watermark_variant')}]
        errors,done=self.run_job(exit_code=2)
        self.assertEqual(done['failed'],1)
        self.assertEqual(errors[0]['watermark_variant'],'without')


if __name__ == "__main__":
    unittest.main(verbosity=2)
