import sys,os,tempfile,json,time
from pathlib import Path
sys.path.insert(0,str(Path.cwd()/'migration/r05'))
import compare_bridge as harness
base=Path(sys.argv[1])
harness.EXE=base/'aixkom-toolbox-rustdev.exe'
harness.TITLE="AIXKOM电商工具箱（自用版）"
scratch=Path(tempfile.mkdtemp(prefix='aixkom-inline-'))
data=scratch/'isolated'
data.mkdir()
import sqlite3,contextlib
store=data/'douyin-publish'
store.mkdir()
legacy=store/'plan.json'
legacy.write_text('{}')
def videos():
 with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
  return [json.loads(body) for body, in db.execute("select body from videos order by position")]
with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
 assert page.invoke("ping")=="pong"
 assert page.click("任务中心")
 harness.wait_until(lambda:page.eval("document.body.innerText.includes('本机推理队列')"))
 page.eval("document.querySelector('[aria-label=关闭任务中心]').click()")
 print('task center OK',flush=True)
 harness.wait_until(lambda:page.click("抖音发布"))
 root="document.querySelector('[data-publish-root]')?.shadowRoot"
 def js(code):
  return page.eval("(()=>{const r="+root+";if(!r)return false;"+code+"})()")
 harness.wait_until(lambda:js("return !!r.querySelector('.target')"),timeout=12)
 def click(key):
  assert js("const e=r.querySelector('[data-act=\""+key+"\"]');if(!e||e.disabled)return false;e.click();return true")
 def wait(cond):
  harness.wait_until(lambda:js('return '+cond),timeout=12)
 print("mount",js("return [document.querySelector('.topbar').getBoundingClientRect().bottom,r.host.getBoundingClientRect().top,r.querySelector('main').clientWidth,r.querySelector('main').scrollWidth,r.querySelectorAll('nav button').length,r.querySelectorAll('.appbar').length,r.querySelectorAll('.target').length,getComputedStyle(r.querySelector('.shell')).display,r.querySelector('footer').getBoundingClientRect().bottom,innerHeight]"),flush=True)
 click('target:1');wait("r.querySelectorAll('.target.checked').length===2")
 clip=scratch/'K801_展示.mp4'
 import subprocess
 subprocess.run([str(base/'runtime/liveclip/bin/ffmpeg.exe'),'-nostdin','-loglevel','error','-f','lavfi','-i','color=c=black:s=160x280:r=5:d=1','-threads','1',str(clip)],check=True,creationflags=subprocess.CREATE_NO_WINDOW)
 page.bridge("r05_test_drop",[str(clip)])
 wait("r.querySelectorAll('.row:not(.head)').length===2")
 wait("r.querySelector('.fillAI')&&!r.querySelector('.fillAI').disabled")
 def tap(selector):
  wait("!!r.querySelector('"+selector+"')")
  assert js("const e=r.querySelector('"+selector+"');if(e.disabled)return false;e.click();return true")
 def group(name):
  tap('[data-group='+name+']')
  wait("r.querySelector('[data-group="+name+"]').getAttribute('aria-pressed')==='true'")
 def count(n):
  wait("r.querySelectorAll('.row:not(.head)').length==="+str(n))
 def move():
  tap('.panel input[type=checkbox]')
  tap('[data-history-action]')
  tap('[data-history-confirm]')
  wait("!r.querySelector('[data-history-confirm]')")
 tap('[data-newbatch]')
 count(0)
 assert js("const e=r.querySelector('select[name=batch]');e.value='0';e.dispatchEvent(new Event('change',{bubbles:true}));return true")
 count(2)
 click("check:1")
 wait("!r.querySelector('[data-act=confirmremove]').disabled")
 click('confirmremove')
 wait("!!r.querySelector('[data-act=remove]')")
 click('remove')
 count(1)
 assert videos()[0]['removed_at'] and clip.is_file()
 group('bin')
 move()
 group('current')
 count(2)
 assert not videos()[0]['removed_at'] and not videos()[0]['time']
 print('PASS empty batch and reversible draft removal, file intact',flush=True)
with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
 row=videos()[0]
 row.update(confirmed=True,delivery='已自动核对定时',work_id='7000000000000000010',time=videos()[1]['time'])
 db.execute('update videos set body=? where id=?',(json.dumps(row),str(row['id'])))
 db.commit()
def launch():
 assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
 harness.wait_until(lambda:page.click("抖音发布"))
 wait("!!r.querySelector('[data-group=history]')")
with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 launch()
 count(1)
 group('history')
 assert js("return r.textContent.includes('7000000000000000010')")
 move()
 wait("r.querySelector('[data-group=bin]').textContent.includes('1')")
 assert videos()[0]==row
 group('current')
 click('nav:1')
 wait("!!r.querySelector('.calGrid')")
 tap('[data-day=\"'+row['time'][:10]+'\"]')
 wait("!!r.querySelector('.planLine')")
 assert js("return !r.querySelector('[data-act=\\\"publishone:1\\\"]')")
 print('PASS calendar and duplicate guard retained while removed',flush=True)
with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 launch()
 wait("r.querySelector('[data-group=bin]').textContent.includes('1')")
 group('bin')
 move()
 group('history')
 wait("r.textContent.includes('7000000000000000010')")
 assert videos()[0]==row
 print('PASS receipt survives restart and restore unchanged',flush=True)

(data/'history.json').write_text(json.dumps([dict(id="test-img",created_at="2026-12-23",tool="compressor",success=6)]))
with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
 def wait(expr):harness.wait_until(lambda:page.eval(expr),timeout=7)
 def touch(label):harness.wait_until(lambda:page.click(label),timeout=7)
 touch("设置")
 wait("document.body.innerText.includes('数据管理')")
 touch("检查视频预览缓存")
 wait("document.body.innerText.includes('0.0 MB')")
 assert page.invoke('record_center',{'request':{'action':'read'}})['publish']
 page.eval("document.querySelector('.drawer input[type=checkbox]').click()")
 harness.wait_until(lambda:not page.invoke('record_center',{'request':{'action':'read'}})['auto'])
 page.eval("document.querySelector('.drawer input[type=checkbox]').click()")
 touch("关闭面板")
 touch("任务记录")
 wait("!!document.querySelector('.history-list .recent-row')")
 touch('移除')
 wait("!document.querySelector('.history-list .recent-row')")
 page.eval("(()=>{let e=document.querySelector('.history-list select');e.value='bin';e.dispatchEvent(new Event('change',{bubbles:true}))})()")
 touch('恢复')
 wait("!document.querySelector('.history-list .recent-row')")
 assert json.loads((data/'history.json').read_text())[0]['success']==6
 touch("关闭面板")
 print('PASS preferences, cache inspection, image list remove/restore, file unchanged',flush=True)
 touch("录制与切片")
 wait("!!document.querySelector('.lc-workspace')")
 touch("录制记录")
 wait("document.querySelector('[aria-label=记录范围]')?.value==='recordings'")
 touch("录像与项目")
 wait("document.body.innerText.includes('转录与剪辑历史')")
 page.eval("Array.from(document.querySelectorAll('summary')).find(e=>e.innerText.includes('转录与剪辑历史')).click()")
 wait("document.body.innerText.includes('本页暂无匹配记录')")
 print('PASS monitor history shortcut and empty read-only clip journal',flush=True)
