import sys; sys.path.insert(0,sys.argv[0].rsplit('/',1)[0])
from rrun import rrun
import subprocess
for sub in ('OM_TIMER_555_CMOS',):
  d=f"t\n* show v(o)\n.include {sys.argv[1]}\nV1 vcc 0 5\nRa vcc d 470\nRb d t 200\nC1 t 0 200p\nCc ct 0 10n\nRo o 0 10k\nX1 0 t o vcc ct t d vcc {sub}\n.tran 40n 10u 0 40n\n"
  r=[float(l.split()[1]) for l in rrun(d+'.end\n').splitlines()]; a=sum(x<2.5<=y for x,y in zip(r,r[1:]))
  open('w/_h.cir','w').write(d+'.control\nrun\nset wr_singlescale\nwrdata w/_h.txt v(o)\n.endc\n.end\n'); subprocess.run(['ngspice','-b','w/_h.cir'],capture_output=True,stdin=subprocess.DEVNULL)
  r=[float(l.split()[1]) for l in open('w/_h.txt') if l.strip()]; print(sub,'hf rises',a,sum(x<2.5<=y for x,y in zip(r,r[1:])))
