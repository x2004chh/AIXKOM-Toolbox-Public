import json
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_roster_cache import EVIDENCE_TTL
from qianchuan_roster_legacy import READY_MESSAGE,RECEIPT_FILE,legacy_roster
from qianchuan_service import QianchuanService
from qianchuan_workbench_batch import WorkbenchBatch


class LegacySelectionTests(unittest.TestCase):
    owner='88888001'
    other='88888002'
    p='77777001'
    q='77777002'
    handles=['style_a','style_b']

    def setUp(self):
        folder=tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root=Path(folder.name)
        self.database=QianchuanService(self.root).database
        self.stamp=int(time.time())-100

    def preview(self,products=None,handles=None,*,created=None,legacy=True):
        if handles is None:
            handles=self.handles
        products=products or [self.p]
        queue=WorkbenchBatch(self.database,clock=lambda:created if created is not None else self.stamp)
        batch=queue.preview(dict(advertiser_id=self.owner,product_ids=products,account_ids=handles,
                                  product_accounts={p:handles for p in products},budget=300,roi=7,
                                  verify_new_products=True,require_all_accounts=True))['batch_id']
        if legacy:
            # 1.9.12 and earlier kept only the group in their batch configuration.
            with self.database() as db:
                config=json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',(batch,)).fetchone()[0])
                config.pop('roster_storage')
                db.execute('UPDATE qc_workbench_batches SET config=? WHERE batch=?',(json.dumps(config),batch))
        return batch

    def reviewed(self,batch):
        with self.database() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?',(batch,))
            db.execute('UPDATE qc_workbench_batch_items SET message=? WHERE batch=?',(READY_MESSAGE,batch))

    def receipt(self,batch,products,*,at=None,**overrides):
        with self.database() as db:
            tracks=dict(db.execute('SELECT product,name FROM qc_workbench_batch_items WHERE batch=?',(batch,)))
        return dict(dict(owner=self.owner,handles=self.handles,batch_id=batch,origin='official_selection',
                         evidence_at=self.stamp+10 if at is None else at,
                         products={p:tracks[p] for p in products}),**overrides)

    def put(self,*items):
        (self.root/RECEIPT_FILE).write_text(json.dumps({'version':1,'receipts':list(items)}),encoding='utf8')

    def read(self,products=None,handles=None,*,owner=None,at=None):
        return legacy_roster(self.database,owner or self.owner,[self.p,self.q] if products is None else products,
                             self.handles if handles is None else handles,now=self.stamp+20 if at is None else at)

    def test_preview_checked_boxes_start_flag_or_plan_lookup_alone_are_not_a_saved_group(self):
        batch=self.preview()
        self.put(self.receipt(batch,[self.p]))
        self.assertEqual(self.read(),{})
        with self.database() as db:
            db.execute('UPDATE qc_workbench_batches SET started=1')
        self.assertEqual(self.read(),{})
        with self.database() as db:
            db.execute('UPDATE qc_workbench_batches SET started=0')
            db.execute('UPDATE qc_workbench_batch_items SET message=?',(READY_MESSAGE,))
        self.assertEqual(self.read(),{})
        self.reviewed(batch)
        with self.database() as db:
            config=json.loads(db.execute('SELECT config FROM qc_workbench_batches').fetchone()[0])
            config['product_accounts'][self.p]=self.handles[:1]
            db.execute('UPDATE qc_workbench_batches SET config=?',(json.dumps(config),))
        self.assertEqual(self.read(),{})

    def test_regular_legacy_recovery_only_restores_a_saved_group_while_attested_official_read_is_labeled_separately(self):
        batch=self.preview([self.p,self.q])
        self.reviewed(batch)
        self.put(self.receipt(batch,[self.q]))
        rows=self.read(handles=self.handles[::-1])
        self.assertEqual(set(rows),{self.p,self.q})
        for p,origin,eligibility,when in [(self.p,'saved_selection',None,self.stamp),
                                         (self.q,'official_selection',True,self.stamp+10)]:
            r=rows[p]
            self.assertEqual(r['legacy_origin'],origin)
            self.assertTrue(r['selection_ready'])
            self.assertFalse(r['accounts_complete'] or r['roster_complete'])
            self.assertEqual(r['evidence_handles'],self.handles[::-1])
            self.assertEqual((r['evidence_at'],r['expires_at']),(when,when+EVIDENCE_TTL))
            self.assertTrue(all(a['eligible'] is eligibility and a['mall'] is None for a in r['accounts']))
            self.assertIs(WorkbenchBatch._selected_roster(r,self.owner,p,self.handles)[0],True)
            self.assertIsNone(WorkbenchBatch._selected_roster(r,self.owner,p,self.handles[:1])[0])
        for handles in [self.handles[:1],self.handles+['third'],['STYLE_A','style_b'],[],['style_a','style_a']]:
            self.assertEqual(self.read(handles=handles),{})
        self.assertEqual(self.read(owner=self.other),{})
        self.assertEqual(self.read(products=['88888111']),{})

    def test_recorded_snapshot_time_is_not_renewed_by_a_later_recheck_or_open(self):
        batch=self.preview()
        self.reviewed(batch)
        stamp=self.stamp-1000
        self.put(self.receipt(batch,[self.p],at=stamp,origin='saved_selection'))
        self.assertEqual(self.read()[self.p]['evidence_at'],stamp)
        self.assertEqual(self.read(at=stamp+EVIDENCE_TTL),{})
        self.assertEqual(self.read(at=stamp-1),{})
        self.assertEqual(self.read()[self.p]['expires_at'],stamp+EVIDENCE_TTL)

    def test_mismatched_tracking_and_invalid_sidecar_never_elevate_a_saved_group(self):
        batch=self.preview()
        self.reviewed(batch)
        item=self.receipt(batch,[self.p])
        self.put(None,{**item,'origin':[]},{**item,'owner':self.other},{**item,'batch_id':'unrelated'},
                 {**item,'products':{self.p:'unrelated'}})
        self.assertEqual(self.read()[self.p]['legacy_origin'],'saved_selection')
        (self.root/RECEIPT_FILE).write_text('{!',encoding='utf8')
        self.assertEqual(self.read()[self.p]['legacy_origin'],'saved_selection')

    def test_newer_conflicting_selection_refusal_or_positive_receipt_prevents_old_group_from_reappearing(self):
        a=self.preview()
        self.reviewed(a)
        self.put(self.receipt(a,[self.p],at=self.stamp))
        different=['other_actor']
        b=self.preview(handles=different,created=self.stamp+5)
        self.reviewed(b)
        self.assertEqual(self.read(),{})
        self.assertEqual(self.read(handles=different)[self.p]['legacy_origin'],'saved_selection')
        with self.database() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='product_unavailable' WHERE batch=?",(b,))
        self.assertEqual(self.read(),{})
        self.assertEqual(self.read(handles=different),{})
        with self.database() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='ready' WHERE batch=?",(b,))
            tracking=db.execute('SELECT name FROM qc_workbench_batch_items WHERE batch=?',(b,)).fetchone()[0]
            db.execute('INSERT INTO qc_workbench_plan_names VALUES (?,?,?,NULL)',(tracking,'name',self.stamp+5))
        self.assertEqual(self.read(),{})
        self.assertEqual(self.read(handles=different),{})

    def test_equal_timestamps_for_distinct_groups_do_not_choose_one_arbitrarily(self):
        a=self.preview()
        b=self.preview(handles=['third'])
        for batch in [a,b]:
            self.reviewed(batch)
        self.assertEqual(self.read(),{})
        self.assertEqual(self.read(handles=['third']),{})

    def test_reusing_a_saved_group_in_a_current_batch_cannot_prolong_legacy_evidence(self):
        new=self.preview(legacy=False)
        self.reviewed(new)
        self.assertEqual(self.read(),{})
        self.put(self.receipt(new,[self.p]))
        self.assertEqual(self.read(),{})

    def test_a_receipt_or_unknown_state_is_not_a_reusable_unsent_batch(self):
        batch=self.preview([self.p,self.q])
        self.reviewed(batch)
        self.put(self.receipt(batch,[self.p,self.q]))
        with self.database() as db:
            names=dict(db.execute('SELECT product,name FROM qc_workbench_batch_items WHERE batch=?',(batch,)))
            db.execute("UPDATE qc_workbench_batch_items SET stage='unknown' WHERE product=?",(self.p,))
            db.execute('INSERT INTO qc_workbench_receipts VALUES(?,?,?,?,?,?,?,?)',
                       (self.owner,self.q,names[self.q],json.dumps(self.handles),self.stamp,None,'pending',''))
        self.assertEqual(self.read(),{})
