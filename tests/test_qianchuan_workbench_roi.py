from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_workbench_roi import (WorkbenchROI, NotSubmitted, _LogWindow, _check_log,
                                     _confirms, _scope_unfiltered, _timestamp, LOG_HEADERS, submit_workbench_roi)


class WorkbenchRoiTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / 'qc.db'
        self.now = 1800000000
        with self.db() as conn:
            conn.executescript('CREATE TABLE qc_roi(account TEXT,plan TEXT,changed REAL,seen REAL,'
                               'PRIMARY KEY(account,plan)); CREATE TABLE qc_workbench_roi(plan TEXT PRIMARY KEY,changed REAL);')
        self.snapshot = {'account_id':'300000', 'plan_id':'200000', 'captured_at':self.now, 'current_roi':'3.3',
                         'complete':True, 'all_operations':True, 'start':self.now-3600, 'end':self.now,
                         'editable':True, 'entries':[]}
        self.read = Mock(side_effect=lambda pid: dict(self.snapshot))
        self.submit = Mock()
        self.bridge = WorkbenchROI(self.db, lambda:self.now, self.read, self.submit)

    @contextmanager
    def db(self):
        conn = sqlite3.connect(self.path)
        conn.row_factory = sqlite3.Row
        try:
            with conn:
                yield conn
        finally:
            conn.close()

    def preview(self, value='4.16'):
        return self.bridge.preview({'plan_id':'200000', 'roi':value})

    def event(self, age, text):
        when = datetime.fromtimestamp(self.now-age, timezone(timedelta(hours=8)))
        return f'{when:%Y-%m-%d %H:%M:%S} {text}'

    def test_full_hour_boundary_unknown_changes_unconfirmed_and_failed(self):
        self.snapshot['entries'] = [self.event(3600, '修改目标 ROI 从 2.9 调整为 3.3'),
                                    self.event(10, '修改 ROI 失败'),self.event(30, '修改日预算')]
        self.assertEqual(self.preview()['rows'][0]['action'],'change')
        self.snapshot['entries'].append(self.event(3599, '综合营销ROI 调整为 3.3'))
        row = self.preview()['rows'][0]
        self.assertEqual((row['action'],row['unlock_at']), ('skip',self.now+1))
        self.snapshot['entries'] = [self.event(50, '修改计划出价方式')]
        self.assertEqual(self.preview()['rows'][0]['action'],'review')
        for field, bad in [('complete',False),('start',self.now-3599),('all_operations',False),
                           ('end',self.now-1),('plan_id','999'),('editable',False)]:
            previous = self.snapshot[field]
            self.snapshot[field],self.snapshot['entries'] = bad,[]
            with self.subTest(field=field):
                self.assertEqual(self.preview()['preview_id'],'')
            self.snapshot[field] = previous
        self.submit.assert_not_called()

    def test_uses_existing_manual_and_api_hour_locks(self):
        for table in ('qc_workbench_roi','qc_roi'):
            with self.db() as db:
                if table == 'qc_workbench_roi':
                    db.execute('INSERT INTO qc_workbench_roi VALUES (?,?)',('200000',self.now-200))
                else:
                    db.execute('INSERT INTO qc_roi VALUES (?,?,?,?)',('300000','200000',self.now-200,3.3))
            self.assertEqual(self.preview()['rows'][0]['action'],'skip')
            with self.db() as db:
                db.execute('DELETE FROM '+table)
        self.assertEqual(self.preview('3.30')['rows'][0]['reason'],'目标值相同')
        self.submit.assert_not_called()

    def test_apply_rereads_logs_and_cannot_replay_after_an_external_edit(self):
        ticket = self.preview()['preview_id']
        self.snapshot['entries'] = [self.event(1, '修改 ROI 由 2.9 调整为 3.3')]
        receipt = self.bridge.apply({'preview_id':ticket})
        self.assertEqual(receipt['rows'][0]['status'],'skipped')
        self.snapshot['entries'] = []
        self.assertEqual(self.bridge.apply({'preview_id':ticket}),receipt)
        self.submit.assert_not_called()
        self.assertEqual(self.read.call_count,2)

    def test_same_ticket_is_idempotent_across_restart_and_locks_other_tickets(self):
        first, second = self.preview()['preview_id'],self.preview()['preview_id']
        receipt = self.bridge.apply({'preview_id':first})
        self.assertEqual(receipt['rows'][0]['status'],'updated')
        again = WorkbenchROI(self.db,lambda:self.now,self.read,self.submit)
        self.assertEqual(receipt,again.apply({'preview_id':first}))
        self.assertEqual(again.apply({'preview_id':second})['rows'][0]['status'],'skipped')
        self.submit.assert_called_once_with('300000','200000','3.30','4.16')

    def test_changed_account_old_value_and_uncertain_or_preclick_failure(self):
        for field, value in [('account_id','400000'),('current_roi','2.5')]:
            ticket = self.preview()['preview_id']
            previous = self.snapshot[field]
            self.snapshot[field] = value
            self.assertEqual(self.bridge.apply({'preview_id':ticket})['rows'][0]['status'],'skipped')
            self.snapshot[field] = previous
        self.submit.assert_not_called()
        self.submit.side_effect = NotSubmitted('当前编辑框不唯一。')
        ticket = self.preview()['preview_id']
        self.assertEqual(self.bridge.apply({'preview_id':ticket})['rows'][0]['status'],'skipped')
        self.submit.side_effect = TimeoutError()
        ticket = self.preview()['preview_id']
        self.assertTrue(ticket)
        first = self.bridge.apply({'preview_id':ticket})
        self.assertEqual(first['rows'][0]['status'],'unknown')
        self.assertEqual(self.bridge.apply({'preview_id':ticket}),first)
        self.assertEqual(self.preview()['rows'][0]['action'],'skip')

    def test_real_drawer_dates_headers_six_cells_and_chinese_timezone(self):
        ui = _LogWindow.__new__(_LogWindow)
        ui.doc, ui.plan = 'doc','200000'
        ui._row = lambda: 'planrow'
        ui._query = lambda doc: {'aavid':['300000']}
        fields = {'请选择开始日期':'2026-11-29','请选择结束日期':'2026-11-29','请选择':''}
        pickers = [Mock(CurrentName=k) for k in fields]
        words = ['计划标题','投放中','ID：200000','预算(元)：','每日300.00','综合营销ROI目标：','12.06',
                 '当前周期：','~','操作内容','：','操作人','综合营销ROI目标: 11.99 -> 12.06','共 2 条记录']
        data = ['2026-11-29 23:25:54','修改','综合营销ROI目标: 11.99 -> 12.06','操作人','千川平台','',
                '2026-11-29 23:25:53','新建','综合营销ROI目标: 8.0 计划类型: 商品自选','操作人','千川平台','']
        ui._value = lambda e: fields[e.CurrentName]
        ui._names = lambda root,kind: {'Text':words,'Header':list(LOG_HEADERS),'DataItem':data if root=='data' else []}[kind]
        ui._nodes = lambda root,kind,*a: {'Edit':pickers,'Table':['header','data'],'Button':['edit']}[kind]
        sample = ui._sample('drawer')
        self.assertEqual((sample['plan_id'],sample['current_roi'],len(sample['entries'])),('200000','12.06',2))
        self.assertTrue(sample['all_operations'] and sample['complete'] and sample['editable'])
        now = _timestamp('2026-11-29 23:45:00')
        sample['captured_at'] = now
        self.assertEqual(_check_log(sample,'200000',now), (_timestamp('2026-11-29 23:25:54'),True))
        sample['captured_at'] = now = _timestamp('2026-11-30 01:45:00')
        self.assertFalse(_check_log(sample,'200000',now)[1])
        words[-1] = '共 15 条记录'
        self.assertFalse(ui._sample('drawer')['complete'])
        words.insert(words.index('操作人')+1,'仅本人')
        self.assertFalse(ui._sample('drawer')['all_operations'])

    def test_only_proven_target_old_and_new_confirm_a_receipt(self):
        event = {'time':'2026-11-29 23:25:54','type':'修改','content':'综合营销ROI目标: 11.99 -> 12.06'}
        when = _timestamp(event['time'])
        self.assertTrue(_confirms(event,when,'11.99','12.06'))
        self.assertFalse(_confirms(event,when+2,'11.99','12.06'))
        self.assertFalse(_confirms(event,when,'11.98','12.06'))
        self.assertFalse(_confirms(dict(event,type='新建'),when,'11.99','12.06'))
        self.assertFalse(_scope_unfiltered(['当前周期：','~','操作内容','修改','：','操作人'],{}))

    def test_log_document_must_be_product_plan_and_only_its_selected_drawer(self):
        class Node:
            def __init__(self,name, parent=None, selected=False, role=''):
                self.CurrentName, self.parent, self.selected, self.CurrentAriaRole = name,parent,selected,role
                self.types = {}
            def add(self,kind,name,selected=False,role=''):
                child = Node(name,self,selected,role)
                self.types.setdefault(kind,[]).append(child)
                return child
            def descendants(self,kind):
                return [*self.types.get(kind,[]), *(x for group in self.types.values() for child in group
                                                    for x in child.descendants(kind))]

        doc=Node('plan')
        scene = doc.add('Tab','')
        scene.add('TabItem','直播')
        product = scene.add('TabItem','Tab 2 of 2 商品',True)
        view = doc.add('Tab','')
        view.add('TabItem','商品视图')
        view.add('TabItem','Tab 2 of 2 计划视图',True)
        dlg = doc.add('Custom','',role='dialog')
        group = dlg.add('Tab','')
        group.add('TabItem','商品')
        tab = group.add('TabItem','Tab 7 of 8 日志',True)
        dlg.add('Text','ID：200000')
        dlg.add('Text','综合营销ROI目标：')
        ui = _LogWindow.__new__(_LogWindow)
        ui.doc,ui.plan=doc,'200000'
        url='https://qianchuan.jinritemai.com/overall-prom?aavid=300000&adId=200000'
        ui._value = lambda node:url
        ui._nodes = lambda node,kind,name=None:[el for el in node.descendants(kind)
                                               if name is None or el.CurrentName==name]
        ui._pattern = lambda el,pattern:Mock(CurrentIsSelected=el.selected)
        ui.api = Mock()
        ui.api.ControlViewWalker.GetParentElement.side_effect=lambda e:e.parent
        self.assertIs(ui._log_dialog(),dlg)
        tab.selected=False
        self.assertIsNone(ui._log_dialog())
        tab.selected=True
        product.selected=False
        self.assertIsNone(ui._log_dialog())
        product.selected=True
        for url in ['https://qianchuan.jinritemai.com/uni-prom/detail?aavid=300000&adId=200000',
                    'https://qianchuan.jinritemai.com/overall-prom?aavid=300000&adId=200009']:
            self.assertIsNone(ui._log_dialog())

    def test_date_mismatch_guides_to_filters_and_does_not_reserve(self):
        self.snapshot.update(date_start='2026-11-28',date_end='2026-11-29',end=self.now-90)
        preview=self.preview()
        self.assertFalse(preview['preview_id'])
        row=preview['rows'][0]
        self.assertEqual(row['action'],'review')
        self.assertIn('2026-11-28 至 2026-11-29',row['reason'])
        self.assertIn('计划视图',row['reason'])
        self.submit.assert_not_called()

    def test_native_submit_fake_platform_requires_matching_official_readback(self):
        ui=Mock()
        value=Mock(CurrentValue='3.30')
        value.SetValue.side_effect=lambda new:setattr(value,'CurrentValue',new)
        ui.open_editor.return_value=('dialog',value)
        ui._query.return_value={'aavid':['300000']}
        button=Mock(CurrentIsEnabled=True,CurrentIsOffscreen=False)
        ui._nodes.side_effect=lambda root,kind,name:[button] if kind=='Button' else []
        ui._wait.side_effect=lambda fn,message:fn()
        evidence=dict(self.snapshot,current_roi='3.30')
        entry={'type':'修改','time':self.event(0,'')[:19], 'content':'综合营销ROI目标: 3.30 -> 4.16'}
        after=dict(evidence,current_roi='4.16',entries=[entry])
        with patch('qianchuan_workbench_roi._on_workbench',lambda plan,fn:fn(ui)), \
                patch('qianchuan_workbench_roi.time.time',lambda:self.now):
            ui.snapshot.side_effect=[evidence,after]
            submit_workbench_roi('300000','200000','3.30','4.16')
            ui._invoke.assert_called_once_with(button)
            ui._invoke.reset_mock()
            ui.snapshot.side_effect=[dict(evidence,account_id='999999')]
            with self.assertRaises(NotSubmitted):
                submit_workbench_roi('300000','200000','3.30','4.16')
            ui._invoke.assert_not_called()
            ui.snapshot.side_effect=[evidence,dict(after,entries=[])]
            with self.assertRaisesRegex(RuntimeError,'确认后未能核实'):
                submit_workbench_roi('300000','200000','3.30','4.16')
            ui._invoke.assert_called_once_with(button)


if __name__=='__main__':
    unittest.main()
