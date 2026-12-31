import sys
from dc import *
fw=sys.argv[1];pat=sys.argv[2];full='-f' in sys.argv;lst='-l' in sys.argv
p=[x for x in imgs if x.endswith('/'+fw)][0];I=Img(p)
for a,n in sorted({**{k:(v,1) for k,v in I.syms.items()},**I.meth}.items()):
    if re.search(pat,n[0]):
        print('=====',hex(a),n[0])
        if lst or a>=0x392fa000:continue
        d=dis(I,a,n[1]);print('\n'.join(d if full else [l.split(' ',1)[0]+' '+l.split(';',1)[1] for l in short(d)]))
