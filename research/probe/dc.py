import struct,mmap,sys,re,pickle,os
from capstone import *
P='dyld_shared_cache_armv7'
f=open(P,'rb');m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)
mo,mc,io,ic=struct.unpack('<4I',m[16:32])
maps=[struct.unpack('<QQQII',m[mo+i*32:mo+i*32+32])[:3] for i in range(mc)]
def off(a):
    for s,l,o in maps:
        if s<=a<s+l:return a-s+o
def u32(a):
    o=off(a)
    if o is None:return None
    v=struct.unpack('<I',m[o:o+4])[0]
    if 0x392fa000<=a<0x3ad68000 and 0x31078000<=v<0x3c86e000+0x1078000:v-=0x1078000
    return v
def cs(a,n=400):
    o=off(a)
    if o is None:return None
    e=m.find(b'\0',o,o+n)
    return m[o:e if e>=0 else o+n].decode('utf8','replace')
imgs={}
for i in range(ic):
    a,_,_,pf,_=struct.unpack('<QQQII',m[io+i*32:io+i*32+32]);imgs[m[pf:m.find(b'\0',pf)].decode()]=a
class Img:
    def __init__(s,path):
        s.path=path;s.base=imgs[path];o=off(s.base);n=struct.unpack('<I',m[o+16:o+20])[0];p=o+28;s.sec={};s.syms={}
        for _ in range(n):
            c,z=struct.unpack('<II',m[p:p+8])
            if c==1:
                ns=struct.unpack('<I',m[p+48:p+52])[0]
                for k in range(ns):
                    q=p+56+k*68;sn=m[q:q+16].rstrip(b'\0').decode();sg=m[q+16:q+32].rstrip(b'\0').decode();ad,sz=struct.unpack('<II',m[q+32:q+40]);s.sec[(sg,sn)]=(ad,sz)
            if c==2:s.st=struct.unpack('<4I',m[p+8:p+24])
            p+=z
        so,nsy,sto,_=s.st
        for k in range(nsy):
            x,t,sc,d,v=struct.unpack('<IBBHI',m[so+k*12:so+k*12+12])
            if v and not t&0xe0 and (t&0xe)==0xe:
                e=m.find(b'\0',sto+x);s.syms[v&~1]=(lambda n:n if n!='<redacted>' else 'sub_%x'%(v&~1))(m[sto+x:e].decode())
        s.meth={}
        for nm in ('__objc_classlist','__objc_catlist'):
            for (sg,sn),(ad,sz) in s.sec.items():
                if sn!=nm:continue
                for k in range(0,sz,4):
                    c=u32(ad+k)
                    if nm=='__objc_classlist':
                        ro=u32(c+16)&~3;name=cs(u32(ro+16));s.ml(u32(ro+20),name,'-')
                        meta=u32(c);r2=u32(meta+16)&~3;s.ml(u32(r2+20),name,'+')
                    else:
                        cn=cs(u32(c));s.ml(u32(c+8),'('+cn+')','-');s.ml(u32(c+12),'('+cn+')','+')
    def ml(s,l,name,k):
        if not l:return
        n=u32(l+4)
        for i in range(n):
            sel=cs(u32(l+8+i*12));imp=u32(l+16+i*12);s.meth[imp&~1]=(f'{k}[{name} {sel}]',imp&1)
_all=None
def allsyms():
    global _all
    if _all is None:
        c='syms2.pkl'
        if os.path.exists(c):_all=pickle.load(open(c,'rb'))
        else:
            _all={}
            for p in imgs:
                try:
                    i=Img(p);_all.update(i.syms);_all.update({k:v[0] for k,v in i.meth.items()})
                except Exception:pass
            pickle.dump(_all,open(c,'wb'))
    return _all
def desc(a):
    if a is None:return ''
    S=allsyms()
    if a in S:return S[a]
    v=u32(a)
    if v is None:return ''
    if 0x30000000<=a<0x392fa000 and a&1 and (a&~1) in S:return 'FN:'+S[a&~1]
    if v in S and S[v]=='___CFConstantStringClassReference':return '@"%s"'%cs(u32(a+8))
    if v and (v&~1) in S:return '*'+S[v&~1]
    if v and u32(v) in S and S.get(u32(v))=='___CFConstantStringClassReference':return '*@"%s"'%cs(u32(v+8))
    for x in (a,v):
        t=cs(x) if x and off(x) else None
        if t and len(t)>2 and t.isprintable():return ('"%s"' if x==a else 'sel/str:"%s"')%t
    return ''
def stub(a):
    o=off(a)
    if o is None:return ''
    w=struct.unpack('<4I',m[o:o+16])
    if w[0]==0xe59fc004 and w[1]==0xe08fc00c:
        v=u32((a+12+w[3])&0xffffffff);return allsyms().get((v or 0)&~1,'')
    if w[0]==0xe59fc000:
        return allsyms().get(w[2]&~1,'')
    return ''
def dis(img,a,th=1,maxn=6000):
    md=Cs(CS_ARCH_ARM,CS_MODE_THUMB if th else CS_MODE_ARM);md.detail=False
    starts=sorted(set(img.meth)|set(img.syms));import bisect
    k=bisect.bisect_right(starts,a);end=starts[k] if k<len(starts) else a+maxn
    end=min(end,a+maxn);reg={};out=[];o=off(a);pos=a
    while pos<end:
        got=False
        for i in md.disasm(m[off(pos):off(pos)+min(end-pos,4096)],pos):
            got=True;pos=i.address+i.size;c='';op=[x.strip() for x in i.op_str.split(',')]
            mn=i.mnemonic
            if mn=='movw' and op[1][0]=='#':reg[op[0]]=int(op[1][1:],0)
            elif mn=='movt':reg[op[0]]=(reg.get(op[0],0)&0xffff)|(int(op[1][1:],0)<<16)
            elif mn.startswith('add') and len(op)==2 and op[1]=='pc' and op[0] in reg:
                reg[op[0]]=(reg[op[0]]+i.address+4)&0xffffffff;c=desc(reg[op[0]]);
                c=c or hex(reg[op[0]])
            elif mn in('bl','blx','b.w') and op[0].startswith('#'):
                t=int(op[0][1:],0);c=allsyms().get(t&~1) or stub(t&~1) or 'sub_%x'%t
            out.append(f'{i.address:08x} {i.mnemonic} {i.op_str}'+(f'   ; {c}' if c else ''))
        if not got:pos+=2
    return out
def short(lines):return [l for l in lines if ';' in l]
