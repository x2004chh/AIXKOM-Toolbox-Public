"""Offline Windows soak. Pass synthetic 16 kHz mono s16le PCM, isolated runtime parent, optional iteration count."""
import struct,subprocess as s,time,json,sys,pathlib
r=pathlib.Path(sys.argv[2])/'runtime/liveclip'
pcm=pathlib.Path(sys.argv[1]).read_bytes()
p=s.Popen([r/'gpu/liveclip-cuda-worker.exe','--resident',r/'models/whisper/ggml-model.bin'],creationflags=s.CREATE_NO_WINDOW|s.BELOW_NORMAL_PRIORITY_CLASS,stdin=s.PIPE,stdout=s.PIPE,stderr=s.DEVNULL)
try:
 t=time.monotonic()
 for i in range(int(sys.argv[3]) if len(sys.argv)>3 else 61):
  p.stdin.write(struct.pack('<IB',len(pcm),2)+pcm);p.stdin.flush()
  result=json.loads(p.stdout.read(struct.unpack('<I',p.stdout.read(4))[0]))
  if not i: print(str(result)[:400],flush=True);initial=result
  else: assert initial['segments']==result['segments'] and result['load_total_ms']==0
  if i%10==0: print(i+1,p.pid,round(time.monotonic()-t,2),flush=True)
  time.sleep(2)
 p.stdin.close();assert p.wait(5)==0
finally:
 if p.poll() is None:p.kill()