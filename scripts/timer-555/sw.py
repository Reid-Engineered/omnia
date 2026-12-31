import sys,re
src,dst,cq,gain,extra=sys.argv[1],sys.argv[2],sys.argv[3],float(sys.argv[4]),sys.argv[5:]
s=open('w/'+src+'.lib').read()
s=s.replace('\nCq q gndp 0.2p\n',f'\nCq q gndp {cq}\n')
g=f"Get gndp et thr ctrl {gain}m\nRet et gndp 1k\nSet v1 gndp et gndp OM_555_NEAR\nGes gndp es vlo trig {gain}m\nRes es gndp 1k\nSes v1 gndp es gndp OM_555_NEAR\n"
for n in ('OM_TIMER_555','OM_TIMER_555_CMOS'): 
    a=s.index('.subckt '+n+' '); b=s.index('.ends',a); s=s[:b]+g+s[b:]
s=s.replace('.model OM_555_CMP ','.model OM_555_CMP ',1); i=s.index('.model OM_555_CMP '); s=s[:i]+'.model OM_555_CMP '+s[i+18:]
j=s.index('\n',i); s=s[:j]+'\n.model OM_555_NEAR SW(VT=0 VH=0 RON=1meg ROFF=2meg)'+s[j:]
for e in extra: 
    a,b=e.split('=>'); assert a in s,a; s=s.replace(a,b)
open('w/'+dst+'.lib','w').write(s)
