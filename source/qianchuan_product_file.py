"""Read an exported product list without passing its numeric identifiers through floats."""
import csv
import io
import posixpath
import re
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET
from qianchuan_plan_names import product_code

ID_HEADERS = {'商品id','商品编号','抖店商品id','抖音商品id','productid'}
NAME_HEADERS = {'商品名称','商品标题','商品名','productname','title','name'}
CODE_HEADERS = {'货号','款号','商品货号','商品款号','stylenumber','styleno'}
STATUS_HEADERS = {'商品状态','售卖状态','销售状态','上架状态'}
ON_SALE = {'在售','在售中','销售中','售卖中','出售中','已上架','上架','在线','在架'}
OFF_SALE = {'已下架','下架','下线','已删除','删除','仓库中','仓库','草稿','审核中','审核不通过','审核未通过','封禁','待上架','未上架','已封禁'}
PRECISION = '商品 ID 可能已丢失精度，请从抖店按文本重新导出，或粘贴后台完整商品 ID。'


def _header(text):
    return re.sub(r'[\s_（()）:：*]+', '', text).lower().strip('\ufeff')


def _identifier(raw, kind, label):
    value = raw.strip().lstrip("'")
    quoted = re.fullmatch(r'="([0-9]+)"', value)
    if quoted and kind == 'text':
        value = quoted.group(1)
    if kind == 'formula' or re.fullmatch(r'[+\d.]+[eE][+-]?\d+|\d+\.\d+', value):
        raise ValueError(f'{label}：{PRECISION}')
    if not re.fullmatch(r'[1-9][0-9]*', value):
        raise ValueError(f'{label}缺少完整数字商品 ID。')
    if kind == 'numeric' and len(value) > 15:
        # Some export writers serialize a full integer directly. An integer impossible
        # to represent as double still has its literal bits intact in that XML.
        # Round-trippable numbers may have already been rounded on save in Excel.
        number = int(value)
        significant_bits = number.bit_length() - ((number & -number).bit_length() - 1)
        if len(value.rstrip('0')) <= 15 or significant_bits <= 53:
            raise ValueError(f'{label}：{PRECISION}')
    return value


def _read_rows(rows, label, products):
    columns = None
    for line, cells in rows:
        if not cells or not any(value.strip() for value, _ in cells.values()):
            continue
        headers = {_header(value): idx for idx, (value, _) in cells.items()}
        id_column = next((headers[name] for name in headers if name in ID_HEADERS), None)
        if id_column is not None:
            code_columns=[idx for idx,(v,_) in cells.items() if _header(v) in CODE_HEADERS]
            columns = (id_column, next((headers[name] for name in headers if name in NAME_HEADERS), None),
                       next((headers[name] for name in headers if name in STATUS_HEADERS), None),code_columns)
            continue
        if not columns:
            continue
        id_col, name_col, status_col, code_cols = columns
        location = f'{label}第 {line} 行'
        if status_col is not None:
            status = cells.get(status_col, ('',''))[0].strip()
            if status in OFF_SALE:
                continue
            if status not in ON_SALE:
                raise ValueError(f'{location}的商品状态“{status}”无法确认。请导出抖店在售商品后重试。')
        pid = _identifier(*cells.get(id_col, ('','text')), location)
        name = cells.get(name_col, ('',''))[0].strip()
        item=products.setdefault(pid,{'id':pid,'name':pid,'_codes':set()})
        if name:
            item['name']=name
        for col in code_cols:
            value,kind=cells.get(col,('','text'))
            if kind=='text':
                wrapped=re.fullmatch(r'="([^"]+)"',value.strip())
                if value.lstrip().startswith('=') and not wrapped:
                    continue
                value=wrapped[1] if wrapped else value.removeprefix("'")
            elif kind!='numeric' or not re.fullmatch(r'[0-9]{1,15}',value):
                continue
            if code:=product_code(value):
                item['_codes'].add(code)
    return columns is not None


def _csv_rows(path):
    raw = path.read_bytes()
    try:
        text = raw.decode('utf-8-sig')
    except UnicodeDecodeError:
        try:
            text = raw.decode('gb18030')
        except UnicodeDecodeError:
            raise ValueError('文件编码无法识别，请导出 UTF-8 或 GB18030 的商品表。') from None
    reader = csv.reader(io.StringIO(text, newline=''), delimiter='\t' if path.suffix.lower()=='.tsv' else ',')
    for line, values in enumerate(reader, 1):
        yield line, {idx:(v,'text') for idx,v in enumerate(values)}


def _excel_rows(sheet, strings, formats=()):
    code_columns=set()
    for row in sheet.iterfind('.//{*}sheetData/{*}row'):
        cells = {}
        for cell in row.findall('{*}c'):
            ref = re.match(r'[A-Z]+', cell.get('r',''))
            if not ref:
                raise ValueError('工作表缺少单元格坐标。')
            kind, value = cell.get('t','n'), cell.findtext('{*}v',default='')
            formula = cell.find('{*}f')
            if formula is not None:
                literal = re.fullmatch(r'"((?:[^"]|"")*)"', (formula.text or '').strip())
                if literal:
                    value, kind = literal.group(1).replace('""','"'), 'text'
                else:
                    kind = 'formula'
            elif kind == 's':
                if not re.fullmatch(r'[0-9]+',value) or int(value)>=len(strings):
                    raise ValueError('工作表包含无效的共享文本索引。')
                value, kind = strings[int(value)], 'text'
            elif kind == 'inlineStr':
                value = ''.join(t.text or '' for t in cell.iterfind('.//{*}t'))
                kind = 'text'
            else:
                kind = 'numeric' if kind == 'n' else 'text'
                if kind=='numeric' and ref.group() in code_columns and (formats or cell.get('s')):
                    index=int(cell.get('s','0'))
                    fmt=formats[index] if 0<=index<len(formats) else None
                    if fmt and re.fullmatch(r'0+',fmt) and re.fullmatch(r'[0-9]{1,15}',value):
                        value,kind=value.zfill(len(fmt)),'text'
                    elif fmt not in ('General','@'):
                        # A styled numerical value can display a prefix or padding.
                        # Unsupported displays remain available for manual code entry.
                        kind='unknown_display'
            cells[ref.group()] = (value,kind)
        if any(_header(value) in ID_HEADERS for value,kind in cells.values()):
            code_columns={c for c,(v,_) in cells.items() if _header(v) in CODE_HEADERS}
        yield row.get('r','?'), cells


def _excel_sheets(path):
    with zipfile.ZipFile(path) as book:
        if sum(i.file_size for i in book.infolist()) > 256 * 1024**2:
            raise ValueError('表格解压后过大，请把在售商品单独导出为 CSV。')
        sheets = ET.fromstring(book.read('xl/workbook.xml')).findall('.//{*}sheets/{*}sheet')
        relationships = ET.fromstring(book.read('xl/_rels/workbook.xml.rels'))
        targets = {r.get('Id'):r.get('Target','') for r in relationships if r.get('TargetMode') != 'External'}
        strings = []
        if 'xl/sharedStrings.xml' in book.namelist():
            for item in ET.fromstring(book.read('xl/sharedStrings.xml')).findall('{*}si'):
                strings.append(''.join(node.text or '' for node in item.iterfind('.//{*}t')))
        formats=[]
        if 'xl/styles.xml' in book.namelist():
            styles=ET.fromstring(book.read('xl/styles.xml'))
            fmts={'0':'General','1':'0','49':'@'}
            fmts.update((f.get('numFmtId'),f.get('formatCode')) for f in styles.findall('{*}numFmts/{*}numFmt'))
            formats=[fmts.get(xf.get('numFmtId','0')) for xf in styles.findall('{*}cellXfs/{*}xf')]
        for sheet in sheets:
            if sheet.get('state','visible') != 'visible':
                continue
            rid = next((v for k,v in sheet.attrib.items() if k.endswith('}id')), '')
            target = targets[rid]
            member = target.lstrip('/') if target.startswith('/') else posixpath.normpath(posixpath.join('xl',target))
            content = ET.fromstring(book.read(member))
            yield sheet.get('name','工作表') + ' ', _excel_rows(content, strings, formats)


def iter_sheets(filename):
    """Yield (sheet label, rows of original text, column and storage type)."""
    path = Path(filename)
    try:
        if path.suffix.lower() in ('.csv', '.tsv'):
            yield '', _csv_rows(path)
        elif path.suffix.lower() == '.xlsx':
            yield from _excel_sheets(path)
        else:
            raise ValueError('请选择 CSV、TSV 或 XLSX 格式的表格。')
    except (zipfile.BadZipFile, ET.ParseError, KeyError):
        raise ValueError('无法读取 XLSX 工作簿，请重新导出。') from None


def load_product_file(filename):
    path = Path(filename)
    products = {}
    matched = False
    try:
        for label, rows in iter_sheets(path):
            matched |= _read_rows(rows, label, products)
    except csv.Error:
        raise ValueError('无法读取表格中的行，请重新导出 CSV 或 XLSX。') from None
    if not matched:
        raise ValueError('未找到“商品ID”或“商品编号”表头。请导出抖店商品表，或直接粘贴商品 ID。')
    if not products:
        raise ValueError('商品表没有可用的在售商品行，请核对导出范围。')
    for item in products.values():
        codes=item.pop('_codes')
        if len(codes)==1:
            item['product_code']=codes.pop()
        elif len(codes)>1:
            item['product_code_issue']='同一商品有不同货号，请核对后补填。'
    return {'filename':path.name,'items':list(products.values())}
