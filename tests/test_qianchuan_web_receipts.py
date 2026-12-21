import shutil
import time
import unittest

from test_qianchuan_web_plan_filter import search_page
from test_qianchuan_web_plans import CHROME, OWNER, PLAYWRIGHT, PRODUCT
from qianchuan_web_receipts import ReceiptView
from qianchuan_workbench_receipt import _preflight_matches


PLAN='88111111'
ACTOR='samplealpha1'


def reference(**changes):
    sent=time.time()-1
    before=dict(account_id=OWNER,product_id=PRODUCT,account_ids=[ACTOR],
                source='web_product_filter',complete=True,total=0,checked_at=sent-.25)
    return dict(dict(account=OWNER,product=PRODUCT,authors=[ACTOR],name='测试',named=True,
                     plan='',created=sent,preflight_zero=before),**changes)


OBSERVED_LAYOUT=r"""()=>{
  window.deliveryClicks=0;window.otherClicks=0;window.pausedPlans=new Set();
  const adapt=()=>{
    const root=document.querySelector('#results .aurora-qc-table-container'),table=root?.querySelector('table');
    if(!table||table.dataset.split)return;
    table.dataset.split='true';
    const head=document.createElement('table');head.dataset.split='true';
    head.append(table.tHead);table.before(head);
    head.tHead.rows[0].cells[0].textContent='计划';
    head.tHead.rows[0].cells[1].textContent='投放状态';
    for(const tr of table.tBodies[0].rows){
      const id=tr.cells[0].textContent.match(/ID：(\d+)/)?.[1];if(!id)continue;
      const w=document.createElement('div');w.className='switchWrap-fixture';
      w.innerHTML='<button role="switch" aria-checked="true"></button>';
      tr.cells[0].prepend(w);
      const delivery=w.firstElementChild,state=()=>{const paused=window.pausedPlans.has(id);
        delivery.setAttribute('aria-checked',String(!paused));tr.cells[1].innerHTML='<span>'+(paused?'已暂停':'投放中')+'</span><div>保</div>'};
      state();delivery.onclick=()=>{window.deliveryClicks++;window.pausedPlans.add(id);state()};
      const extra=document.createElement('button');extra.setAttribute('role','switch');extra.setAttribute('aria-checked','true');
      extra.onclick=()=>{window.otherClicks++};tr.cells[2].append(extra);
    }
  };
  new MutationObserver(adapt).observe(document.querySelector('main'),{subtree:true,childList:true});adapt();return true
}"""


PAUSE_CONFIRMATION=r"""mode=>{
  const row=document.querySelector('#results tbody tr'),sw=row.querySelector('[role=switch]');
  window.confirmClicks=0;
  const panel=()=>{
    const el=document.createElement('div');el.className='aurora-qc-modal aurora-qc-zoom-appear aurora-qc-zoom-appear-prep';
    el.setAttribute('role','dialog');
    el.style.cssText='position:fixed;top:25px;left:25px;background:white;';
    el.innerHTML='<h3>确定关闭乘方投放吗？</h3><p>关闭后，该抖音号下同商品的其他推商品计划投放需手动恢复（包括：全域投放、标准投放），小店随心推订单终止后不可恢复</p><button>再想想</button><button>确定</button>';
    if(mode==='changed')el.querySelector('p').textContent+='将关闭本账户的所有计划。';
    el.querySelector('button').onclick=()=>{window.otherClicks++};
    el.lastElementChild.onclick=()=>{
      window.confirmClicks++;
      el.lastElementChild.textContent='';
      setTimeout(()=>{
        el.className='aurora-qc-modal aurora-qc-zoom-leave aurora-qc-zoom-leave-start';
        state();
      },275);
    };
    document.body.append(el);return el;
  };
  const state=()=>{sw.setAttribute('aria-checked','false');
    row.cells[1].innerHTML='<span>已暂停</span><div>保</div>'};
  const old=mode==='stale'?panel():null;if(old)old.hidden=true;
  sw.onclick=()=>{
    window.deliveryClicks++;
    if(mode==='optimistic')state();
    setTimeout(()=>{
      if(mode==='replaced')row.replaceWith(row.cloneNode(true));
      if(old){old.hidden=false;return}
      panel();
      if(mode==='extra')panel();
    },110);
  };
  return true;
}"""


class ProofTests(unittest.TestCase):
    def test_only_fresh_complete_zero_from_the_same_account_product_and_all_handles_can_identify_name(self):
        rec=reference()
        proof=rec['preflight_zero']
        self.assertTrue(_preflight_matches(rec,rec['created']+5))
        for changed in [dict(account_id='77777777'),dict(product_id='39999999'),dict(account_ids=[]),
                        dict(total=1),dict(total=False),dict(complete=False),dict(source='imported'),
                        dict(checked_at=rec['created']-61),dict(checked_at=rec['created']+1)]:
            with self.subTest(changed=changed):
                self.assertFalse(_preflight_matches(dict(rec,preflight_zero=dict(proof,**changed)),rec['created']+1))
        self.assertFalse(_preflight_matches(rec,rec['created']+301))

    def test_new_group_requires_the_exact_prior_ids_and_one_new_plan(self):
        rec=reference()
        now=rec['created']+1
        old,new,extra='5000001','5000002','5000003'
        rec['preflight_zero'].update(total=1,prior_plan_ids=[old])
        self.assertTrue(_preflight_matches(rec,now,new,[old,new]))
        for candidate,ids in [(old,[old]),(new,[new]),(new,[old,new,extra])]:
            self.assertFalse(_preflight_matches(rec,now,candidate,ids))
        from qianchuan_workbench_receipt import _new_named_row
        self.assertFalse(_new_named_row(rec,old,[]))


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),'需要本地 Chromium。')
class ReceiptTests(unittest.TestCase):
    def test_only_confirms_a_new_exact_official_pause_once_and_verifies_status(self):
        with search_page('matches') as page:
            page.evaluate(OBSERVED_LAYOUT,None)
            view=ReceiptView(page,OWNER)
            bound=reference(plan=PLAN)
            self.assertEqual(view.locate(bound)['state'],'active')
            page.evaluate(PAUSE_CONFIRMATION,'optimistic')
            view.pause(bound,PLAN,True)
            self.assertEqual(view.find(bound)['state'],'paused')
            self.assertEqual(page.evaluate('()=>[deliveryClicks,confirmClicks,otherClicks,filterQueries]',None),
                             [1,1,0,[PRODUCT]])
            page.evaluate("()=>{document.querySelector('.switchWrap-fixture button').setAttribute('aria-checked','true');return true}",None)
            self.assertIsNone(view._rows(bound,'recheck_pause',**view.last_pause[1]))
            page.evaluate("()=>{document.querySelector('.switchWrap-fixture button').setAttribute('aria-checked','false');return true}",None)
            page.evaluate("""()=>{const other=document.createElement('div');other.setAttribute('role','dialog');
                other.style.cssText='position:fixed;top:10px';other.textContent='其他确认';document.body.append(other);return true}""",None)
            with self.assertRaisesRegex((RuntimeError,ValueError),'其他弹窗'):
                view.find(bound)

    def test_does_not_confirm_stale_changed_or_ambiguous_panels_or_a_replaced_plan_row(self):
        for mode in ('stale','changed','extra','replaced'):
            with self.subTest(mode=mode),search_page('matches') as page:
                page.evaluate(OBSERVED_LAYOUT,None)
                view=ReceiptView(page,OWNER)
                bound=reference(plan=PLAN)
                self.assertEqual(view.locate(bound)['state'],'active')
                page.evaluate(PAUSE_CONFIRMATION,mode)
                with self.assertRaisesRegex((RuntimeError,ValueError),'弹窗|计划行'):
                    view.pause(bound,PLAN,True)
                self.assertEqual(page.evaluate('()=>[deliveryClicks,confirmClicks,otherClicks]',None),[1,0,0])

    def test_exact_receipt_reuses_one_product_search_and_only_its_delivery_switch(self):
        with search_page('matches-69') as page:
            page.evaluate(OBSERVED_LAYOUT,None)
            view=ReceiptView(page,OWNER)
            rec=reference()
            observed=view.locate(rec)
            self.assertEqual((observed['id'],observed['state'],observed['submission_verified']),(PLAN,'active',True))
            self.assertIsNone(view.locate(dict(rec,preflight_zero=None)))
            self.assertIsNone(view.locate(dict(rec,authors=['demo002'])))
            self.assertIsNone(view.locate(dict(rec,plan='88888889')))
            bound=dict(rec,plan=PLAN)
            self.assertEqual(view.locate(bound)['state'],'active')
            with self.assertRaisesRegex(ValueError,'计划 ID'):
                view.pause(dict(rec,plan='88888889'),PLAN,True)
            plan=view.snapshot['plans'][0]
            self.assertIsNone(view._match_row(rec,dict(observed,words=['创建时间：2000-01-01 00:00:00']),{PLAN:plan}))
            self.assertIsNone(view._match_row(rec,dict(observed,words=['所选抖音号 ID：demo002']),{PLAN:plan}))
            self.assertFalse(view.can_pause(rec,dict(observed,words=['已选主页视频：1 条'])))
            self.assertEqual(page.evaluate('()=>[deliveryClicks,otherClicks]',None),[0,0])
            view.pause(bound,PLAN,True)
            self.assertEqual(view.find(bound)['state'],'paused')
            self.assertEqual(page.evaluate('()=>[deliveryClicks,otherClicks,filterQueries,visitedDrawers]',None),
                             [1,0,[PRODUCT],[PLAN]])

    def test_same_name_in_two_product_plans_without_an_id_is_ambiguous(self):
        with search_page('split-accounts') as page:
            page.evaluate(OBSERVED_LAYOUT,None)
            view=ReceiptView(page,OWNER)
            rec=reference()
            self.assertIsNone(view.locate(rec))
            self.assertEqual(view.locate(dict(rec,plan=PLAN))['id'],PLAN)
            self.assertEqual(page.evaluate('()=>[deliveryClicks,otherClicks]',None),[0,0])
