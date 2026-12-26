// Group only for display. The list submitted to the dispatcher stays in time order.
export function calendarGroups(items, submitted) {
  const groups = new Map();
  for (const row of items) {
    if (!groups.has(row.a)) groups.set(row.a, {
      index:row.a, rows:[], linked:0, sent:0, pending:0, active:0, check:0, deferred:0, local:0
    });
    const group = groups.get(row.a);
    group.rows.push(row);
    if (row.linked) group.linked++;
    if (row.inFlight || row.checkingReceipt || row.retryReceipt) group.active++;
    else if (row.waitingReceipt || row.uncertain) group.check++;
    else if (submitted(row)) group.sent++;
    else if (row.armed && row.deferAt && !row.queued) group.deferred++;
    else if (row.armed && !row.queued) group.local++;
    else if (row.armed) group.active++;
    else group.pending++;
  }
  for (const group of groups.values()) {
    group.rows.sort((a,b)=>a.time.localeCompare(b.time)||a.id-b.id);
  }
  return [...groups.values()].sort((a,b)=>a.index-b.index);
}
