import re,subprocess,sys
import os; S=os.path.dirname(os.path.abspath(__file__))+'/'
for L in sys.argv[1:]:
 lib=open(S+'w/'+L).read(); i=lib.index('.model OM_555_CMP '); lib=re.search(r'^\.model OM_POR .*$',lib,re.M)[0]+'\n'+lib[i:]
 for sub in('OM_TIMER_555','OM_TIMER_555_CMOS'):
  o=[]
  for v in(5,9,12,15):
   for b in("Rf o t 10k\nC1 t 0 10n\nX1 0 t o vcc ct t d vcc SUB\nRd d 0 1e6","Ra vcc d 1k\nRb d t 10k\nC1 t 0 10n\nRo o 0 10k\nX1 0 t o vcc ct t d vcc SUB","Rf o t 100k\nC1 t 0 10n\nX1 0 t o vcc ct t d vcc SUB\nRd d 0 1e6"):
    m=-9;mn=9
    for k in range(6):
     stop=(12e-3 if '100k' in b else 1.2e-3)*(1+k*.013); st=stop/250
     open(S+'w/q.cir','w').write(f"t\n{lib}\nV1 vcc 0 {v}\nCc ct 0 10n\n{b.replace('SUB',sub)}\n.tran {st} {stop}\n.control\nset ngbehavior=\nrun\nset wr_singlescale\nwrdata {S}w/q.txt v(o)\n.endc\n.end\n"); subprocess.run(['/opt/homebrew/bin/ngspice','-b',S+'w/q.cir'],capture_output=True,stdin=subprocess.DEVNULL); y=[float(l.split()[1]) for l in open(S+'w/q.txt')]
     m=max(m,max(y)-v);mn=min(mn,min(y))
    o.append('%.2f/%.2f'%(m,mn))
  print(L,sub[9:],*o)
