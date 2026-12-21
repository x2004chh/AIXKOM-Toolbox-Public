import pathlib, struct
root = pathlib.Path(__file__).resolve().parents[2] / 'crates/qianchuan-sheet/src'
table = bytearray()
for a in range(256):
    for b in range(256):
        try:
            s = bytes((a,b)).decode('gb18030')
            cp = ord(s) if len(s)==1 else 0xffffffff
        except UnicodeError:
            cp = 0xffffffff
        table.extend(struct.pack('<I',cp))
(root/'gb-two.bin').write_bytes(table)
ranges=[]
for p in range(126*10*126*10):
    n=p
    d=n%10+48;n//=10;c=n%126+129;n//=126;b=n%10+48;a=n//10+129
    try: cp=ord(bytes((a,b,c,d)).decode('gb18030'))
    except UnicodeError: continue
    if ranges and ranges[-1][1]+1==p and ranges[-1][2]+p-ranges[-1][0]==cp:
        ranges[-1][1]=p
    else: ranges.append([p,p,cp])
(root/'gb-four.txt').write_text(''.join(','.join(map(str,r))+'\n' for r in ranges),encoding='utf-8')
print(len(table),len(ranges))
