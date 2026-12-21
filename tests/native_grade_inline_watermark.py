"""Fixtures and independent Pillow verification for the native grade watermark test."""
from pathlib import Path
import sys

from PIL import Image, ImageChops, ImageFilter


def seed_watermarks(qa, profile):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
    from desktop import AppApi
    api = AppApi(data_root=profile)
    marks = []
    for name, color in [('红标', (240, 28, 28)), ('蓝标', (27, 70, 240))]:
        source = qa / (name + '.png')
        Image.new('RGBA', (140, 70), (*color, 255)).save(source)
        mark_id = api._import_watermarks([str(source)], name)['selected_id']
        marks.append({'id': mark_id, 'name': name, 'color': color})
    return marks


def check_rgb(actual, expected, tolerance):
    assert max(abs(x-y) for x,y in zip(actual, expected)) <= tolerance, (actual,expected)


def verify_pixels(qa, config, report):
    """Only accept a report after decoding the actual screen captures and six output PNGs."""
    sources = {Path(o['path']).parents[1].name: o for o in config['originals']}
    brands = {m['name']: m for m in config['watermarks']}
    checks = []
    for mode in ('single', 'multi'):
        for result in report[mode]:
            path = Path(result['path'])
            brand = brands[result['watermark_name']]
            sku = path.parents[1].name
            source = sources[sku]
            assert path.parent == qa/'AIXKOM输出'/'批量添加水印'/brand['name']/sku/'细节'
            view = report['views'][brand['name']]
            with Image.open(source['path']) as original, Image.open(path) as image:
                assert image.format == 'PNG' and image.size == original.size, path
                frame = image.convert('RGB')
                background = frame.getpixel((0,0))
                before = original.convert('RGB').getpixel((0,0))
                assert all(new >= old+12 for new,old in zip(background,before)), (before,background)
                # LightCraft dithers its neutral output. Color dominance identifies logo pixels
                # independently of those one-level variations in the graded background.
                red, _, blue = frame.split()
                colored = ImageChops.subtract(red,blue) if brand['name']=='红标' else ImageChops.subtract(blue,red)
                box = colored.point(lambda v: 255 if v > 35 else 0).getbbox()
                bounds = [round(v * frame.size[i%2]) for i,v in enumerate(view['bounds'])]
                assert box and max(abs(a-b) for a,b in zip(box,bounds)) <= 3, (path,box,bounds)
                alpha = view['opacity']/100
                expected = [round(v*alpha + bg*(1-alpha)) for v,bg in zip(brand['color'],background)]
                center = ((box[0]+box[2])//2, (box[1]+box[3])//2)
                actual = frame.getpixel(center)
                check_rgb(actual, expected, 2)
                if sku == next(iter(sources)):
                    # The capture includes real UI compositing of the graded photo and editable mark.
                    with Image.open(qa/view['screenshot']) as screen:
                        screen = screen.convert('RGB')
                        mark_at = tuple(round(center[i] / frame.size[i] * screen.size[i]) for i in (0,1))
                        check_rgb(screen.getpixel(mark_at), actual, 6)
                        check_rgb(screen.getpixel((screen.width//2,screen.height//2)), background, 5)
                checks.append(dict(mode=mode,sku=sku,watermark=brand['name'],bounds=box,
                                   expected_bounds=bounds,background=background,original=before,mark=actual))
    assert len(checks) == 6
    report['decoded_pngs'] = checks
    tile = report['tile']
    with Image.open(qa / tile['screenshot']) as shot, Image.open(tile['path']) as png:
        shot = shot.convert('RGB')
        assert png.format=='PNG' and png.size==(config['originals'][0]['width'],config['originals'][0]['height'])
        output = png.convert('RGB').resize(shot.size,Image.Resampling.LANCZOS)
        def mask(image):
            r, _, b = image.split()
            return ImageChops.subtract(b,r).point(lambda value: 255 if value>60 else 0)
        preview_marks, output_marks = mask(shot), mask(output)
        intersection = ImageChops.darker(preview_marks,output_marks).histogram()[255]
        union = ImageChops.lighter(preview_marks,output_marks).histogram()[255]
        iou = intersection / max(union,1)
        assert iou > .88, ('Rotated tile preview does not match the exported PNG',iou)
        safe_mark = output_marks.filter(ImageFilter.MinFilter(9))
        safe_blank = ImageChops.invert(output_marks).filter(ImageFilter.MinFilter(9))
        samples = []
        for y in range(shot.height//6,shot.height*5//6,max(1,shot.height//12)):
            for x in range(shot.width//6,shot.width*5//6,max(1,shot.width//12)):
                kind = 'mark' if safe_mark.getpixel((x,y)) else 'blank' if safe_blank.getpixel((x,y)) else None
                if kind:
                    check_rgb(shot.getpixel((x,y)),output.getpixel((x,y)),5)
                    samples.append({'kind':kind,'point':(x,y),'preview':shot.getpixel((x,y)),'output':output.getpixel((x,y))})
        assert sum(s['kind']=='mark' for s in samples)>=4 and sum(s['kind']=='blank' for s in samples)>=4
        tile['mask_iou'] = round(iou,4)
        tile['samples'] = samples
