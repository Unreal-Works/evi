import sys,re,collections
def h(p):
    out=[];k=None
    for l in open(p,encoding='utf8'):
        m=re.match(r'(error|warning)\[(\w+)\]',l)
        if m: k=m.group(0)
        elif '┌─ ' in l and k: out.append(k+' '+l.split('┌─ ')[1].strip()); k=None
    return out
a,b=h(sys.argv[1]),h(sys.argv[2]); A,B=collections.Counter(a),collections.Counter(b)
print(len(a),len(b),'same places and kinds' if A==B else 'DIFFERENT places'); 
for x in list((A-B).elements())[:5]: print('-',x)
for x in list((B-A).elements())[:5]: print('+',x)
