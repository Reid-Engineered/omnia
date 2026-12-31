import subprocess,sys,os,random,re
from concurrent.futures import ThreadPoolExecutor
from collections import Counter
S=os.path.dirname(os.path.abspath(__file__)); sys.path.insert(0,S)
LIB=sys.argv[1]; N=int(sys.argv[2]); eng=sys.argv[3] if len(sys.argv)>3 else 'ng'; V='-v' in sys.argv
lib=open(LIB).read()
i=lib.index('.model OM_555_CMP '); por=re.search(r'^\.model OM_POR .*$',lib,re.M)[0]
lib=por+'\n'+lib[i:]
random.seed(int(os.environ.get('SEED','11')))
def jit(x): return x*(1+random.uniform(-.02,.02))
def deck(k):
    sub=random.choice(['OM_TIMER_555','OM_TIMER_555_CMOS']); up=0; kind=int(os.environ['KIND']) if os.environ.get('KIND') else 7 if os.environ.get('LOWT') else k%10
    vcc=jit(random.choice([5,5,12]))
    if os.environ.get('LOWV'): sub='OM_TIMER_555_CMOS'; vcc=random.choice([1.5,1.5,1.8,2.5])
    if kind<6:
        ra,rb,c=[(1e3,10e3,1e-9),(1e3,470,100e-9),(10e3,100e3,100e-9),(100e3,100e3,1e-6),(1e3,1e6,10e-6),(1e6,1e6,1e-6)][kind]
        ra,rb,c=jit(ra),jit(rb),jit(c); stop=12*.693*(ra+2*rb)*c
        b=f"Ra vcc d {ra}\nRb d t {rb}\nC1 t ref {c}\nX1 ref t o vcc ct t d vcc {sub}"; chk=('astable',ra,rb,c)
    elif kind==6:
        ra,rb,c=[jit(10**random.uniform(3,6)),jit(10**random.uniform(3,6)),10**random.uniform(-9,-5)]; stop=12*.693*(ra+2*rb)*c
        b=f"Ra vcc d {ra}\nRb d t {rb}\nC1 t ref {c}\nX1 ref t o vcc ct t d vcc {sub}"; chk=('astable',ra,rb,c)
    else:
        lo={7:random.choice([.34,.34,.337] if os.environ.get('LOWT') else [.345,.36,.38]),8:1.0,9:.45}[kind]*vcc; r=10e3 if kind<9 else 10**random.uniform(3.5,6); c=100e-9 if kind<9 else 10**random.uniform(-8,-5)
        r,c=jit(r),jit(c); T=1.0986*r*c; stop=T*3.636; t0=T*.91; w=T*.045
        b=f"Ra vcc t {r}\nC1 t ref {c}\nVt tr ref PULSE({lo} 0 {t0} 1u 1u {w} {10*stop})\nX1 ref tr o vcc ct t t vcc {sub}"; chk=('mono',t0,T)
    st=stop/250
    b5=vcc<8; big=sub=='OM_TIMER_555'; rl=(100 if b5 else 82) if big else 1000
    FB=os.environ.get('FB')
    LD=(f'Co o q9 {random.choice([1,10,100])}u\nRo q9 ref {rl/2}') if os.environ.get('SPK') else random.choice([f'Ro o vcc {rl}',f'Ro o ref {rl}',f'Ro o q9 {330 if b5 else 1000}\nDl q9 ref LEDM',f'Ro vcc q9 {330 if b5 else 1000}\nDl q9 o LEDM',f'Co o q9 10u\nRo q9 ref {rl/2}','Ro o ref 1e9','Ro o ref 10k',f'Ro o ref {rl}\nRo2 vcc o {rl}'])+'\n.model LEDM D(IS=1e-18 N=2 RS=5)'
    d=f"t\n* show v(o) v(ref)\n{lib}\nVref ref 0 {up}\nV1 vcc ref {vcc}\n{b}\nCc ct ref 10n\n{LD}\n.options reltol=1e-3 abstol=1e-12 vntol=1e-6 itl1=100\n.tran {st} {stop} 0 {st}\n"
    return k,d,chk,stop,vcc,up,sub
def one(a):
    k,d,chk,stop,vcc,up,sub=a; f=f'{S}/w/{os.getpid()}_{k}'
    try:
        if eng=='ng':
            d=re.sub(r'(?m)^Vref ref 0 0\n','',d); d=re.sub(r'\bref\b','0',d)
            open(f+'.cir','w').write(d+f".control\nset ngbehavior=\nrun\nset wr_singlescale\nwrdata {f}.txt v(o)\n.endc\n.end\n")
            q=subprocess.run(['/opt/homebrew/bin/ngspice','-b',f+'.cir'],capture_output=True,stdin=subprocess.DEVNULL,timeout=60,text=True)
            r=[list(map(float,l.split()[:2]))+[0.0] for l in open(f+'.txt') if l.strip()]
        else:
            d=re.sub(r'(?m)^Vref ref 0 0\n','',d); d=re.sub(r'\bref\b','0',d).replace('v(0)','v(o)')
            open(f+'.cir','w').write(d+'.end\n')
            q=subprocess.run([S+'/risc/target/release/rc',f+'.cir'],capture_output=True,text=True,timeout=100)
            if 'ERR' in q.stdout: return a,'ABORT '+q.stdout[-80:].strip()
            r=[list(map(float,l.split()[:2]))+[0.0] for l in q.stdout.splitlines()]
    except subprocess.TimeoutExpired: return a,'TIMEOUT'
    except Exception as e: return a,repr(e)[:80]
    finally:
        if eng=='risc' and 'ERR' in q.stdout: open(f'{S}/w/fail_{os.environ.get("SEED","11")}_{k}.cir','w').write(d+'.end\n')
        for x in ('.cir','.txt'):
            if os.path.exists(f+x): os.remove(f+x)
    if r[-1][0]<stop*.999: open(f'{S}/w/ab_{k}.txt','w').write(d+'\n=====\n'+q.stdout+q.stderr)
    if r[-1][0]<stop*.999: return a,'ABORT at %.3f %s'%(r[-1][0]/stop,d.split('Cc ct')[1].split('.model')[0].replace(chr(10),' ')[8:])
    if len(r)>20000: return a,'MANY %d'%len(r)
    pk=max(x[1] for x in r)-vcc; mn=min(x[1] for x in r)
    sp=max(pk,-mn)
    if sp>float(os.environ.get('SP','0.1'))*(1): OV.append((round(sp,2),d.split('Cc ct')[1].split('.model')[0].replace(chr(10),' ')[8:]))
    e=[(r[i][0],r[i][1]-r[i][2]>vcc/2) for i in range(1,len(r)) if (r[i-1][1]-r[i-1][2]>vcc/2)!=(r[i][1]-r[i][2]>vcc/2)]
    if chk[0]=='astable':
        n=sum(u for _,u in e); return a,('' if 11<=n<=13 else 'RISES %d %s'%(n,a[1].split('Cc ct')[1].split('.model')[0].replace(chr(10),' ')[8:]))
    ok=len(e)==2 and abs(e[0][0]-chk[1])<.03*chk[2] and abs(e[1][0]-e[0][0]-chk[2])<.06*chk[2]
    return a,('' if ok else 'MONO '+' '.join('%.3f'%(t/chk[2]) for t,_ in e[:6]))
c=Counter(); OV=[]
with ThreadPoolExecutor(7) as p:
    for a,r in p.map(one,[deck(k) for k in range(N)]):
        if r: c[(a[0]%10,r.split()[0])]+=1; V and print(a[0]%10,a[6][9:],a[5],round(a[4],2),['%.3g'%x for x in a[2][1:]],r)
print(LIB.split('/')[-1],eng,sum(c.values()),'bad of',N,dict(c))
print('   overshoot >0.1 V:',len(OV),'max',max(OV) if OV else '')
