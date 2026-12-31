# dump one reg.py case: dump.py LIB K sig...
import sys,re,subprocess,io,contextlib,os
lib,K=sys.argv[1],int(sys.argv[2]); sig=sys.argv[3:]
src=open('reg.py').read().split('c=Counter()')[0]; sys.argv=['reg.py',lib,'1','ng']; exec(src)
random.seed(int(os.environ.get('SEED','1')))
for k in range(K+1): a=mk(k)
print(a[:5]); print(a[5].split('LEDM D')[1])
open(S+'/w/d.cir','w').write(a[5]+f".control\nset ngbehavior=\nrun\nset wr_singlescale\nset numdgt=9\nwrdata {S}/w/d.txt v(o) v(t) "+' '.join(f'v(x1.{s})' for s in sig)+"\nrusage accept rejected\n.endc\n.end\n")
print(subprocess.run(['/opt/homebrew/bin/ngspice','-b','w/d.cir'],capture_output=True,text=True,stdin=subprocess.DEVNULL).stdout[-200:])
p=0
with open('w/d.lst','w') as f:
    for l in open(S+'/w/d.txt'):
        r=list(map(float,l.split())); f.write(f"{r[0]*1e6:.4f} h={(r[0]-p)*1e9:.4g} o={r[1]:.3f} t={r[2]:.4f} "+' '.join(f'{s}={v:.4f}' for s,v in zip(sig,r[3:]))+'\n'); p=r[0]
