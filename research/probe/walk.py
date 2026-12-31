import sys
from dc import *
I=Img([x for x in imgs if x.endswith('/'+sys.argv[1])][0]);D=int(sys.argv[2])
lo,sz=I.sec[('__TEXT','__text')];rev={}
S=allsyms()
for k,v in S.items():rev.setdefault(v,k)
noise=re.compile(r'_objc_|_Unwind|personality|Block_|StackBlock|; 0x[0-9a-f]+$|stack_chk|dispatch_once|CFConstantStringClass')
seen=set()
def w(a,d,ind):
    if a in seen or len(seen)>120:return
    seen.add(a);print('  '*ind+'=====%x %s'%(a,S.get(a,'')))
    todo=[]
    for l in short(dis(I,a,1,16000)):
        if noise.search(l) and 'msgSend' not in l or 'objc_msgSend' in l:continue
        c=l.split(';',1)[1].strip()
        if c.startswith('sel/str:'):c=c[8:]
        x=re.match(r'^(?:FN:|\*)?(sub_([0-9a-f]+))$',c)
        if x:
            t=int(x.group(2),16)&~1
            if lo<=t<lo+sz and '_objc' not in c:todo.append(t);
        print('  '*ind+'  '+l[:8]+' '+c[:900])
    if d:
        for t in dict.fromkeys(todo):w(t,d-1,ind+1)
for a in sys.argv[3:]:w(int(a,0),D,0)
