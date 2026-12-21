"""Original AST functions versus real Rust Store workflow; all data is synthetic."""
import ast, contextlib, copy, importlib.util, json, os, re, socket, sqlite3, subprocess, sys, tempfile, uuid
from datetime import datetime, timezone, timedelta
from pathlib import Path
from types import SimpleNamespace
HERE=Path(__file__).resolve().parent
ROOT=HERE.parents[2]
FLAGS=subprocess.CREATE_NO_WINDOW|subprocess.BELOW_NORMAL_PRIORITY_CLASS
TABLES=['qc_workbench_batches','qc_workbench_batch_items','qc_workbench_plan_names','qc_workbench_item_groups','qc_workbench_item_progress','qc_batch_archive','qc_roster_observations','qc_roster_attempts','qc_roster_api_hold','qc_excluded_products','qc_product_styles']

def extract(file,names,ns):
    tree=ast.parse((ROOT/'source'/file).read_text(encoding='utf-8-sig'))
    nodes=[n for n in tree.body if isinstance(n,(ast.ClassDef,ast.FunctionDef)) and n.name in names]
    assert len(nodes)==len(names)
    exec(compile(ast.Module(body=nodes,type_ignores=[]),file,'exec'),ns)
    return ns

def namespace():
    spec=importlib.util.spec_from_file_location('r17a_errors',ROOT/'source/qianchuan_errors.py')
    errors=importlib.util.module_from_spec(spec);spec.loader.exec_module(errors)
    ns=dict(json=json,re=re,uuid=uuid,time=SimpleNamespace(time=lambda:2e9),datetime=datetime,timezone=timezone,timedelta=timedelta,nullcontext=contextlib.nullcontext,diagnostic=errors.diagnostic,public_reason=errors.public_reason,failure_response=errors.failure_response,report_step=lambda *a,**k:None,SessionError=type('SessionError',(RuntimeError,),{}),_TRANSIENT_SESSION_CODES=set())
    extract('qianchuan_workbench_receipt.py',{'WorkbenchReceipts','_zero_evidence','_new_named_row','_creation_time','_preflight_matches'},ns)
    # Only pure methods from the original page class. No constructor or imports execute.
    tree=ast.parse((ROOT/'source/qianchuan_web_receipts.py').read_text(encoding='utf-8-sig'))
    cls=next(n for n in tree.body if isinstance(n,ast.ClassDef) and n.name=='ReceiptView')
    cls.body=[n for n in cls.body if isinstance(n,ast.FunctionDef) and n.name in ('unchanged_empty','can_pause')]
    exec(compile(ast.Module(body=[cls],type_ignores=[]),'qianchuan_web_receipts.py','exec'),ns)
    extract('qianchuan_web_receipts.py',{'_authors'},ns)
    ns.update(_HANDLE=re.compile(r'[A-Za-z0-9_.-]{1,80}'),_UNRESOLVED='原提交记录的抖音号待核实')
    extract('qianchuan_creation_claims.py',{'_handles','_decoded','_overlap','workbench_conflicts','api_conflicts'},ns)
    return ns

def cases():
    out=[]
    def add(name,kind='reconcile',**kw):
        v=dict(name=name,kind=kind,receipts=[],tables={},**kw);out.append(v);return v
    base=dict(account='100001',product='100002',name='track',authors=['sample_a'],created=2e9,plan='200001',stage='needs_confirmation',message='')
    observed=dict(id='200001',state='active',control=True,same_roster=True,words=['已选主页视频：0 条','所选抖音号ID：sample_a'])
    confirmed=dict(account_id='100001',plan_id='200001',plan_name='track')
    add('empty-status','status')
    for stage in ['waiting','review','needs_confirmation','pause_requested','paused']:
        c=add('status-'+stage,'status');c['receipts']=[dict(base,stage=stage)]
    for label,obs in [('active',observed),('paused',dict(observed,state='paused')),('unknown',dict(observed,state='unknown')),('missing',None),('wrong-id',dict(observed,id='200002')),('invalid-id',dict(observed,id='bad')),('error',{'error':'synthetic read error'})]:
        c=add('read-'+label,observed=obs);c['receipts']=[base]
    for label,changes in [('normal',{}),('no-control',dict(control=False)),('wrong-roster',dict(same_roster=False)),('nonzero',dict(words=['已选主页视频：2 条'])),('no-count',dict(words=[]))]:
        c=add('confirm-'+label,observed=dict(observed,**changes),after=dict(observed,state='paused'),confirmed=confirmed);c['receipts']=[base]
    for error in ['synthetic pause error','access_token=synthetic-only-token failed']:
        c=add('pause-error-'+str(len(out)),observed=observed,pause_error=error,confirmed=confirmed);c['receipts']=[base]
    for stage in ['pause_requested','paused']:
        c=add('restart-'+stage,observed=observed);c['receipts']=[dict(base,stage=stage)]
    c=add('confirmed-wrong-id',observed=observed,confirmed=dict(confirmed,plan_id='200002'));c['receipts']=[base]
    c=add('only-name-miss',observed=observed,only_name='other');c['receipts']=[base]
    c=add('plan-already-used',observed=observed);c['receipts']=[dict(base,plan=None,stage='waiting'),dict(base,name='other')]
    c=add('three-plan-conflict',observed=observed);c['receipts']=[base];c['tables']={'qc_workbench_plan_names':[dict(tracking='track',display='named',submitted=2e9,official_id='200002')]}
    p=dict(pause_when_empty=True,product_id='100002',plan_name='named',receipt_key='fresh',account_ids=['sample_a'])
    v=dict(staged=True,all_videos_verified=True,product_id='100002',plan_name='named',account_id='100001',author_ids=['sample_a'],video_results=[dict(account_id='sample_a',count=0,added=0)])
    for label,field,value in [('valid',None,None),('not-staged','staged',False),('unverified','all_videos_verified',False),('wrong-product','product_id','100003'),('wrong-name','plan_name','other'),('bad-account','account_id','bad')]:
        proof=copy.deepcopy(v)
        if field:proof[field]=value
        add('record-'+label,'record',payload=p,verified=proof)
    for field,value in [('count',True),('count',None),('count',1),('added',1),('selected_ids',['300001']),('video_ids',['300001']),('account_id','other')]:
        proof=copy.deepcopy(v);proof['video_results'][0][field]=value;add('record-video-'+field+'-'+str(len(out)),'record',payload=p,verified=proof)
    add('record-disabled','record',payload=dict(p,pause_when_empty=False),verified=v)
    add('record-duplicate','record',payload=dict(p,account_ids=['sample_a','sample_a']),verified=v)
    for borrowed in [False,True]:
        c=add('loose-'+str(borrowed),'record_borrowed' if borrowed else 'record',payload=p,verified=v)
        c['receipts']=[dict(base,name='loose',plan=None,stage='waiting')];c['tables']={'qc_workbench_plan_names':[dict(tracking='loose',display='named',submitted=None,official_id=None)]}
    rec=dict(account='100001',product='100002',authors=['sample_a'],created=2e9,plan=None,named=True,preflight_zero=dict(account_id='100001',product_id='100002',account_ids=['sample_a'],source='web_product_filter',complete=True,total=0,checked_at=2e9-60))
    for now in [2e9-0.001,2e9,2e9+300,2e9+300.001]:add('preflight-time-'+str(now),'preflight',rec=rec,now=now)
    for checked in [2e9+0.001,2e9-60.001,2e9,2e9-60]:
        r=copy.deepcopy(rec);r['preflight_zero']['checked_at']=checked;add('preflight-check-'+str(checked),'preflight',rec=r,now=2e9)
    for current in [['200001','200002'],['200001'],['200002'],['200001','200002','200003']]:
        r=copy.deepcopy(rec);r['preflight_zero'].update(total=1,prior_plan_ids=['200001']);add('preflight-prior-'+str(len(out)),'preflight',rec=r,now=2e9,candidate='200002',current=current)
    for label,r,words in [('bound',dict(rec,plan='200001'),[]),('bound-product-mismatch',dict(rec,plan='200001'),['商品ID：100003']),('unnamed',dict(rec,named=False),[]),('named-no-stamp',rec,['商品ID：100002','所选抖音号ID：sample_a'])]:add('new-'+label,'new_named',rec=r,words=words,plan='200001',now=2e9)
    for stage,plan,submitted in [('waiting',None,None),('waiting',None,2e9),('needs_confirmation','200001',2e9),('pause_requested','200001',2e9),('paused','200001',2e9)]:
        c=add('cross-web-'+stage+str(submitted),'cross');c['receipts']=[dict(base,name='loose',stage=stage,plan=plan)]
        c['tables']={'qc_workbench_plan_names':[dict(tracking='loose',display='named',submitted=submitted,official_id=None)]}
        c['api']=[dict(account='100001',product='100002',name='api',plan=None,stage='pending',pause=0)]
    for stage in ['pending','unknown','created','paused']:
        c=add('cross-api-'+stage,'cross');c['api']=[dict(account='100001',product='100002',name='api',plan='200002' if stage in ['created','paused'] else None,stage=stage,pause=0)]
    return out

@contextlib.contextmanager
def database(root,c):
    file=root/'original.sqlite3'
    db=sqlite3.connect(file);db.row_factory=sqlite3.Row
    tree=ast.parse((ROOT/'source/qianchuan_service.py').read_text(encoding='utf-8-sig'))
    with db:
        for n in ast.walk(tree):
            if isinstance(n,ast.Constant) and isinstance(n.value,str) and n.value.lstrip().startswith('CREATE TABLE IF NOT EXISTS'):db.executescript(n.value)
        for r in c['receipts']:
            row=dict(r);row['authors']=json.dumps(row['authors'],ensure_ascii=False)
            columns=list(row);db.execute('INSERT INTO qc_workbench_receipts ('+','.join(columns)+') VALUES ('+','.join('?' for _ in columns)+')',list(row.values()))
        for table,rows in c['tables'].items():
            for row in rows:
                columns=list(row);db.execute('INSERT INTO '+table+' ('+','.join(columns)+') VALUES ('+','.join('?' for _ in columns)+')',[json.dumps(v,ensure_ascii=False) if isinstance(v,(dict,list)) else v for v in row.values()])
        for row in c.get('api',[]):
            columns=list(row);db.execute('INSERT INTO qc_creations ('+','.join(columns)+') VALUES ('+','.join('?' for _ in columns)+')',list(row.values()))
    @contextlib.contextmanager
    def factory():
        conn=sqlite3.connect(file);conn.row_factory=sqlite3.Row
        try:
            with conn:yield conn
        finally:conn.close()
    try:yield db,factory
    finally:db.close()

def original(c):
    ns=namespace();calls=[]
    with tempfile.TemporaryDirectory(prefix='aixkom-r17a-original-') as folder,database(Path(folder),c) as (db,factory):
        service=ns['WorkbenchReceipts'](factory,clock=lambda:2e9)
        class Page:
            account='100001'
            observed=copy.deepcopy(c.get('observed'))
            def locate(self,rec):
                calls.append(['locate',copy.deepcopy(rec)])
                if isinstance(self.observed,dict) and 'error' in self.observed:raise ValueError(self.observed['error'])
                return self.observed
            find=locate
            def can_pause(self,rec,observed):return ns['ReceiptView'].can_pause(self,rec,observed)
            def pause(self,rec,plan,confirmed):
                with factory() as check:assert check.execute('SELECT stage FROM qc_workbench_receipts WHERE name=?',('track',)).fetchone()[0]=='pause_requested'
                calls.append(['pause',copy.deepcopy(rec),plan,confirmed])
                if c.get('pause_error'):raise ValueError(c['pause_error'])
                self.observed=c.get('after')
        try:
            kind=c['kind']
            if kind=='record':value=service.record(c['payload'],c['verified'])
            elif kind=='record_borrowed':
                with factory() as conn:value=service.record(c['payload'],c['verified'],connection=conn)
            elif kind=='status':value=service.status()
            elif kind=='preflight':value=ns['_preflight_matches'](c['rec'],c['now'],c.get('candidate'),c.get('current'))
            elif kind=='new_named':value=ns['_new_named_row'](c['rec'],c['plan'],c['words'])
            elif kind=='cross':value=dict(api=ns['api_conflicts'](db,'100001','100002',['sample_a']),web=ns['workbench_conflicts'](db,'100001','100002',['sample_a']))
            else:value=service.reconcile(Page(),c.get('confirmed'),only_name=c.get('only_name'))
            result=dict(ok=True,data=value)
        except (ValueError,RuntimeError,OSError) as e:result=dict(ok=False,error=str(e))
        receipts=[dict(r) for r in db.execute('SELECT * FROM qc_workbench_receipts ORDER BY name')]
        tables={}
        for table in TABLES:
            if not db.execute('SELECT 1 FROM sqlite_master WHERE name=?',(table,)).fetchone():
                tables[table]=[];continue # R8's additional v2 tables have no original rows in R17a.
            rows=[dict(r) for r in db.execute('SELECT * FROM '+table)]
            for row in rows:
                for k,v in row.items():
                    if k in ['config','value','targets','handles'] and isinstance(v,str):row[k]=json.loads(v)
            tables[table]=sorted(rows,key=lambda r:json.dumps(r,sort_keys=True,ensure_ascii=False))
        return dict(result=result,snapshot=dict(receipts=receipts,tables=tables),calls=calls)

def main():
    values=cases();expected=[original(c) for c in values]
    (HERE/'cases.json').write_text(json.dumps(values,ensure_ascii=False,indent=2)+'\n',encoding='utf-8',newline='\n')
    env=dict(os.environ,R17A_CASES=str(HERE/'cases.json'))
    command=['powershell.exe','-NoProfile','-ExecutionPolicy','Bypass','-Command','. ./tools/dev/env.ps1; cargo test --offline -p aixkom-toolbox-rustdev --features test-doubles r17a_original_function_probe -- --ignored --nocapture; exit $LASTEXITCODE']
    p=subprocess.run(command,cwd=ROOT,env=env,capture_output=True,text=True,encoding='utf-8',errors='replace',creationflags=FLAGS,timeout=600)
    (HERE/'diff.log').write_text(p.stdout+p.stderr,encoding='utf-8',newline='\n');assert p.returncode==0,'Rust probe failed; see diff.log'
    actual=json.loads((HERE/'cases.rust.json').read_text(encoding='utf-8'))
    for a in actual:
        for table,rows in a['snapshot']['tables'].items():a['snapshot']['tables'][table]=sorted(rows,key=lambda r:json.dumps(r,sort_keys=True,ensure_ascii=False))
    rows=[]
    for c,e,a in zip(values,expected,actual):rows.append(dict(name=c['name'],ok=e==a,expected=e,actual=a))
    report=dict(ok=all(r['ok'] for r in rows),total=len(rows),passed=sum(r['ok'] for r in rows),cases=rows,notifications=[])
    (HERE/'results.json').write_text(json.dumps(report,ensure_ascii=False,indent=2)+'\n',encoding='utf-8',newline='\n')
    print(report['passed'],'/',report['total']);print([r['name'] for r in rows if not r['ok']]);assert report['ok']
if __name__=='__main__':
    def audit(event,args):
        if event in ('socket.connect','socket.getaddrinfo','socket.gethostbyname'):raise RuntimeError('network forbidden in R17a function differential')
    sys.addaudithook(audit);main()
