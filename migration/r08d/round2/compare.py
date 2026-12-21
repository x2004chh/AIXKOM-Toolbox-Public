"""Complete original archives/release function comparison; temporary SQLite only."""
import ast
from contextlib import contextmanager, closing
from decimal import Decimal
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
from types import SimpleNamespace

REPO=Path(__file__).resolve().parents[3]
SOURCE=REPO.parents[1]/('09-AIXKOM'+'\u7535\u5546\u5de5\u5177\u7bb1')/'source'

def parse(name):return ast.parse((SOURCE/('qianchuan_'+name+'.py')).read_text(encoding='utf-8-sig'))
def extract(tree,name,namespace):
    function=next(n for n in ast.walk(tree) if isinstance(n,ast.FunctionDef) and n.name==name)
    module=ast.Module(body=[function],type_ignores=[])
    exec(compile(ast.fix_missing_locations(module),'<complete original function>','exec'),namespace)
    return namespace[name]

def cell(v):
    kind='null' if v is None else 'integer' if isinstance(v,int) else 'real' if isinstance(v,float) else 'blob' if isinstance(v,bytes) else 'text'
    return {'type':kind,'value':list(v) if isinstance(v,bytes) else v}
def decode(v):
    if isinstance(v,dict) and set(v)=={'type','value'}:return bytes(v['value']) if v['type']=='blob' else v['value']
    return v
def row(db,table,tagged=False):
    value=db.execute('SELECT * FROM '+table).fetchone()
    return {k:cell(value[k]) if tagged else value[k] for k in value.keys()} if value is not None else None
def snapshot(db):return {'item':row(db,'qc_workbench_batch_items'),'name':row(db,'qc_workbench_plan_names'),'receipt':row(db,'qc_workbench_receipts',True),'proof':row(db,'qc_workbench_preflight',True)}

def main():
    cases=json.loads(Path(sys.argv[1]).read_text(encoding='utf-8'))
    service=parse('service')
    ddl=next(n.args[0].value for n in ast.walk(service) if isinstance(n,ast.Call) and isinstance(n.func,ast.Attribute) and n.func.attr=='executescript')
    release=extract(parse('creation_claims'),'release_workbench_creation',{})
    ns={'_id':lambda x:x,'Decimal':Decimal,'unresolved_products':lambda db,owner:set()}
    archives=extract(parse('workbench_batch'),'archives',ns)
    fields=next(ast.literal_eval(n.value) for n in ast.walk(parse('workbench_batch')) if isinstance(n,ast.Assign) and any(isinstance(t,ast.Name) and t.id=='fields' for t in n.targets) and isinstance(n.value,ast.Tuple) and any(isinstance(x,ast.Constant) and x.value=='batch_id' for x in n.value.elts))
    results=[]
    with tempfile.TemporaryDirectory(prefix='original-',dir=Path(sys.argv[1]).parent) as temp:
        for index,case in enumerate(cases):
            with closing(sqlite3.connect(Path(temp)/(str(index)+'.sqlite3'))) as db:
                db.row_factory=sqlite3.Row;db.executescript(ddl)
                if case['kind']=='release':
                    tables={'item':'qc_workbench_batch_items','name':'qc_workbench_plan_names','receipt':'qc_workbench_receipts','proof':'qc_workbench_preflight'}
                    for key,table in tables.items():
                        if case['before'][key] is None:continue
                        source=case['before'][key];cols=list(source);db.execute('INSERT INTO '+table+'('+','.join(cols)+') VALUES('+','.join('?' for _ in cols)+')',[decode(source[c]) for c in cols])
                    db.commit();returned=None
                    try:
                        with db:
                            db.execute('BEGIN IMMEDIATE')
                            returned=release(db,'b','i',case['case']['attempt'],'release')
                            if case['case'].get('rollback'):raise RuntimeError('rollback')
                    except RuntimeError:
                        assert case['case'].get('rollback')
                    assert returned==case['returned'],case
                    assert snapshot(db)==case['after'],(case,snapshot(db))
                else:
                    for name in case['order']:
                        db.execute('INSERT INTO qc_workbench_batches VALUES(?,?,?,?,?)',(name,'100001',json.dumps({'label':name}),1000.0,0))
                    db.execute('INSERT INTO qc_workbench_batches VALUES(?,?,?,?,?)',('other','200001',json.dumps({'label':'other'}),2000.0,0))
                    db.execute('INSERT INTO qc_preferences VALUES(?,?,?)',('workbench_archive:100001','A','{"archived":true}'));db.commit()
                    @contextmanager
                    def database():
                        with db:yield db
                    # Only status/held business projections are inert. The complete archives
                    # body, BEGIN and original ORDER BY execute against the real temporary DB.
                    def status(batch,owner,**kwargs):
                        state=dict.fromkeys(fields);state.update(batch_id=batch,account_id=owner,rows=[],counts={},budget='0',remaining_count=0);return state
                    obj=SimpleNamespace(database=database,status=status)
                    result=archives(obj,case['owner']);metadata=[]
                    for rec in result['archives']:
                        value=dict(db.execute('SELECT * FROM qc_workbench_batches WHERE batch=?',[rec['batch_id']]).fetchone());value['config']=json.loads(value['config']);metadata.append(value)
                    assert metadata==case['rows'],(metadata,case)
                results.append({'id':case.get('case',{}).get('id',case.get('order')),'passed':True})
    Path(sys.argv[2]).write_text(json.dumps({'compared':len(results),'failures':0,'cases':results})+'\n',encoding='utf-8',newline='\n')

if __name__=='__main__':main()
