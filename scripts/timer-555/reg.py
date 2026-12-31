# regularity stress: every period and every high time within 12 % of the median
import subprocess,sys,os,random,re
from concurrent.futures import ThreadPoolExecutor
from collections import Counter
S=os.path.dirname(os.path.abspath(__file__)); LIB=sys.argv[1]; N=int(sys.argv[2]); eng=sys.argv[3]; V='-v' in sys.argv
lib=open(LIB).read(); i=lib.index('.model OM_555_CMP '); lib=re.search(r'^\.model OM_POR .*$',lib,re.M)[0]+'\n'+lib[i:]
random.seed(int(os.environ.get('SEED','1'))); J=lambda x:x*(1+random.uniform(-.02,.02))
def mk(k):
    sub=random.choice(['OM_TIMER_555','OM_TIMER_555_CMOS']); v=random.choice([5,9,12,15]); big=sub=='OM_TIMER_555'; v=J(v)
    if k%2:
        r,c=J(random.choice([1e4,4.7e4,1e5])),J(random.choice([1e-9,1e-8,1e-7,1e-6])); T=1.386*r*c*(1.15 if big else 1)
        b=f"Rf o t {r}\nC1 t 0 {c}\nRd d 0 1e6"; kind='fb'; ld=random.choice(['Co o 0 10p','Ro o 0 1e6','Ro o 0 10k','Ro vcc o 10k'])
    else:
        ra=J(random.choice([1e3,1e4])); rb,c=J(random.choice([1e4,4.7e4,1e5])),J(random.choice([1e-9,1e-8,1e-7,1e-6])); T=.693*(ra+2*rb)*c
        b=f"Ra vcc d {ra}\nRb d t {rb}\nC1 t 0 {c}"; kind='ast'; rl=max(v/.15,33) if big else 1000; ld=random.choice(['Co o 0 10p','Ro o 0 10k',f'Ro vcc o {rl}',f'Ro o 0 {rl}',f'Ro o q9 470\nDl q9 0 LEDM',f'Ro vcc q9 470\nDl q9 o LEDM',f'Co o q9 10u\nRo q9 0 {rl/2}'])
    stop=T*random.choice([8,12,20]); st=stop/random.choice([200,250,500,1000])
    return k,kind,ld.replace('\n',' '),v,sub[9:],f"t\n* show v(o) v(t)\n{lib}\n.model LEDM D(IS=1e-18 N=2 RS=5)\nV1 vcc 0 {v}\n{b}\nX1 0 t o vcc ct t d vcc {sub}\nCc ct 0 10n\n{ld}\n.tran {st} {stop} 0 {st}\n",stop,T
def one(a):
    k,kind,ld,v,sub,d,stop,T=a; f=f'{S}/w/r{os.getpid()}_{k}'
    try:
        if eng=='ng':
            open(f+'.cir','w').write(d+f".control\nset ngbehavior=\nrun\nset wr_singlescale\nwrdata {f}.txt v(o) v(t)\n.endc\n.end\n"); subprocess.run(['/opt/homebrew/bin/ngspice','-b',f+'.cir'],capture_output=True,stdin=subprocess.DEVNULL,timeout=100); r=[list(map(float,l.split())) for l in open(f+'.txt') if l.strip()]
        else:
            open(f+'.cir','w').write(d+'.end\n'); q=subprocess.run([S+'/risc/target/release/rc',f+'.cir'],capture_output=True,text=True,timeout=200)
            if 'ERR' in q.stdout: return a,'ABORT'
            r=[list(map(float,l.split())) for l in q.stdout.splitlines()]
    except Exception as e: return a,'EXC '+repr(e)[:50]
    finally:
        for x in('.cir','.txt'):
            if os.path.exists(f+x): os.remove(f+x)
    if r[-1][0]<stop*.999: return a,'ABORT'
    m=v/2; up=[];dn=[]
    for p,q in zip(r,r[1:]):
        if p[1]<=m<q[1]: up.append((q[0],min(p[2],q[2]),max(p[2],q[2])))
        if q[1]<=m<p[1]: dn.append((q[0],min(p[2],q[2]),max(p[2],q[2])))
    if max(x[1] for x in r)>v+.9: return a,'SPIKE %.1f'%(max(x[1] for x in r)-v)
    if len(up)<4: return a,'FEW'
    P=[b[0]-c[0] for c,b in zip(up[1:],up[2:])]; md=sorted(P)[len(P)//2]
    st=float(re.search(r'\.tran (\S+)',d)[1]); w=[p for p in P if abs(p-md)>max(.12*md,3*st)]
    thr=[1 for _,lo,hi in dn[1:] if hi/v<.62 or lo/v>.70]; trg=[1 for _,lo,hi in up[1:] if lo/v>.38 or hi/v<.30]
    return a,('' if not(w or thr or trg) else 'IRREG per%d thr%d trg%d'%(len(w),len(thr),len(trg)))
c=Counter()
with ThreadPoolExecutor(8) as p:
    for a,r in p.map(one,[mk(k) for k in range(N)]):
        if r: c[(a[1],r.split()[0])]+=1; V and print(a[0],a[1],a[4],round(a[3],1),a[2],r,re.search(r'\.tran.*',a[5])[0][:40])
print(LIB.split('/')[-1],eng,sum(c.values()),'bad of',N,dict(c))
