"""Progress follows real picker/receipt operations and adds no merchant reads."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_workbench_video import read_all
from qianchuan_workbench_receipt import WorkbenchReceipts, draft_name
from qianchuan_service import QianchuanService
from test_qianchuan_workbench_form import Picker
from test_qianchuan_workbench_receipt import PlanView


def setUpModule():
    import qianchuan_account_lookup as lookup
    import qianchuan_account_registry as registry
    from unittest.mock import patch
    fixtures = (
        dict(id='samplealpha1', name='示例账号甲', official_name='示例账号甲', verified_name=True),
        dict(id='demo002', name='示例账号乙', official_name='示例账号乙', verified_name=True),
    )
    for module in (lookup, registry):
        account_patch = patch.object(module, 'ACCOUNTS', fixtures)
        account_patch.start()
        unittest.addModuleCleanup(account_patch.stop)


class ObservedPicker(Picker):
    aid='demo002'
    account_name='示例账号乙'
    def __init__(self):
        super().__init__([[('2000000000000004801',True,True),('2000000000000005003',False,True)],
                          [('2000000000000004902',True,True)]])
        self.calls=[]
        self.fail=False
    def sample(self):
        self.calls.append(('read',self.index))
        return super().sample()
    def move(self,label,before):
        self.calls.append(('move',label,self.index))
        return super().move(label,before)
    def choose(self,vid,expected):
        self.calls.append(('choose',vid))
        if self.fail:raise ValueError('本作品勾选结果未核实')
        return super().choose(vid,expected)


class ActualStepTests(unittest.TestCase):
    def test_video_progress_uses_existing_reads_and_verified_selection_counts(self):
        plain=ObservedPicker()
        expected=read_all(plain)
        read_all(plain,expected,choose=True)
        observed=ObservedPicker()
        events=[]
        observed.report=lambda phase,detail:events.append((phase,detail,tuple(sorted(observed.selected))))
        self.assertEqual(read_all(observed),expected)
        read_all(observed,expected,choose=True)
        self.assertEqual(plain.calls,observed.calls)
        self.assertEqual(plain.selected,observed.selected)
        scans=[detail for phase,detail,_ in events if phase=='reading_videos' and 'total' in detail]
        self.assertEqual([(d['loaded'],d['total'],d['page']) for d in scans],[(2,3,1),(3,3,2)])
        selections=[(detail,actual) for phase,detail,actual in events if phase=='selecting_video' and 'selected' in detail]
        self.assertEqual([d['selected'] for d,_ in selections],[0,1,1,2])
        for detail,actual in selections:
            self.assertEqual(detail['selected'],len(actual))
            self.assertEqual((detail['account_id'],detail['account_name']),('demo002','示例账号乙'))
            self.assertEqual(detail['total'],2)

    def test_failed_video_selection_is_not_reported_as_selected(self):
        picker=ObservedPicker()
        expected=read_all(picker)
        events=[]
        picker.report=lambda phase,detail:events.append((phase,detail))
        picker.fail=True
        with self.assertRaisesRegex(ValueError,'勾选结果'):
            read_all(picker,expected,choose=True)
        self.assertEqual(picker.selected,set())
        self.assertEqual([d['selected'] for _,d in events if 'selected' in d],[0])

    def test_pause_progress_observes_existing_receipt_actions_and_cannot_authorize_them(self):
        with tempfile.TemporaryDirectory() as directory:
            receipts=WorkbenchReceipts(QianchuanService(Path(directory)).database)
            name=draft_name('11112222')
            request=dict(product_id='11112222',pause_when_empty=True,account_ids=['u1','u2'],plan_name=name)
            proof=dict(account_id='1010101',product_id='11112222',author_ids=['u2','u1'],staged=True,
                       all_videos_verified=True,plan_name=name,
                       video_results=[dict(account_id='u1',count=0),dict(account_id='u2',count=0)])
            self.assertTrue(receipts.record(request,proof))
            view=PlanView(name,known_empty=True)
            events=[]
            def report(phase,detail):
                events.append((phase,view.calls,view.state))
                raise RuntimeError('display not available')
            receipts.reconcile(view,report=report)
            self.assertEqual(view.calls,0)
            self.assertFalse(any(phase=='pausing_plan' for phase,_,_ in events))
            events.clear()
            result=receipts.reconcile(view,read_only=False,report=report)
            self.assertEqual(events,[('checking_pause',0,'active'),('pausing_plan',0,'active'),('checking_pause',1,'paused')])
            self.assertEqual(result['rows'][0]['status'],'paused')
            receipts.reconcile(view,report=report)
            self.assertEqual(view.calls,1)


if __name__=='__main__':
    unittest.main()
