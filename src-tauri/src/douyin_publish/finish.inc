const entries=(await listTaskSpaces()).filter(s=>s.name===taskName)
if(entries.length===1 && entries[0].ownership==='agent'){
 const space=await useTaskSpace(taskName)
 const tabs=await space.tabs()
 // finish leaves user-created pages alone. Never close another editor.
 const keep=tabs.filter(t=>t.openedBy!=='unknown' && t.label &&
    (t.label==='p1'?keepDraft:/\/content\/post\//.test(t.url))).map(t=>t.label)
 await space.finish({keep})
}
