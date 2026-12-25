"""Writes probe.kicad_sch and child.kicad_sch into the directory given as argument."""
import uuid,sys,os
out=sys.argv[1]; n=[0]
def u(): n[0]+=1; return str(uuid.UUID(int=0x10000000000040008000000000000000+n[0]))
G=1.27
def f(v): return ('%.4f'%v).rstrip('0').rstrip('.')
LIB='''(lib_symbols
 (symbol "T:ASYM" (in_bom yes) (on_board yes) (property "Reference" "X" (at 0 0 0)) (property "Value" "ASYM" (at 0 0 0))
  (symbol "ASYM_0_1" (rectangle (start -2.54 2.54) (end 2.54 -2.54)))
  (symbol "ASYM_1_1"
   (pin passive line (at -5.08 0 0) (length 2.54) (name "A" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27)))))
   (pin input line (at 5.08 2.54 180) (length 2.54) (name "IN/OUT" (effects (font (size 1.27 1.27)))) (number "2" (effects (font (size 1.27 1.27)))))
   (pin passive line (at 0 -7.62 90) (length 2.54) (name "~" (effects (font (size 1.27 1.27)))) (number "3" (effects (font (size 1.27 1.27)))))))
 (symbol "T:DUAL" (in_bom yes) (on_board yes) (property "Reference" "U" (at 0 0 0)) (property "Value" "DUAL" (at 0 0 0))
  (symbol "DUAL_1_1" (pin input line (at -5.08 0 0) (length 2.54) (name "IN" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27))))))
  (symbol "DUAL_2_1" (pin input line (at -5.08 0 0) (length 2.54) (name "IN" (effects (font (size 1.27 1.27)))) (number "5" (effects (font (size 1.27 1.27))))))
  (symbol "DUAL_0_1" (pin power_in line (at 0 5.08 270) (length 2.54) hide (name "VHID" (effects (font (size 1.27 1.27)))) (number "8" (effects (font (size 1.27 1.27)))))))
 (symbol "T:PWR" (power) (in_bom yes) (on_board yes) (property "Reference" "#PWR" (at 0 0 0)) (property "Value" "PWR" (at 0 0 0))
  (symbol "PWR_1_1" (pin power_in line (at 0 0 90) (length 0) (name "PWR" (effects (font (size 1.27 1.27)))) (number "1" (effects (font (size 1.27 1.27))))))))'''
class S:
    def __init__(s,root,paths): s.b=[]; s.root=root; s.paths=paths; s.uuid=u()
    def sym(s,lib,refs,x,y,a=0,m='',unit=1,val=None,extra=''):
        if isinstance(refs,str): refs=[refs]*len(s.paths)
        inst=' '.join(f'(path "{p}" (reference "{r}") (unit {unit}))' for p,r in zip(s.paths,refs))
        s.b.append(f'(symbol (lib_id "T:{lib}") (at {f(x)} {f(y)} {a}) {f"(mirror {m})" if m else ""} (unit {unit}) (in_bom yes) (on_board yes) (dnp no) {extra} (uuid "{u()}") (property "Reference" "{refs[0]}" (at 0 0 0)) (property "Value" "{val or lib}" (at 0 0 0)) (instances (project "probe" {inst})))')
    def wire(s,*p,k='wire'):
        for a,b in zip(p,p[1:]): s.b.append(f'({k} (pts (xy {f(a[0])} {f(a[1])}) (xy {f(b[0])} {f(b[1])})) (stroke (width 0) (type default)) (uuid "{u()}"))')
    def lab(s,t,x,y,k='label'): 
        sh='' if k=='label' else '(shape input)'
        s.b.append(f'({k} "{t}" {sh} (at {f(x)} {f(y)} 0) (effects (font (size 1.27 1.27))) (uuid "{u()}"))')
    def j(s,x,y): s.b.append(f'(junction (at {f(x)} {f(y)}) (diameter 0) (color 0 0 0 0) (uuid "{u()}"))')
    def nc(s,x,y): s.b.append(f'(no_connect (at {f(x)} {f(y)}) (uuid "{u()}"))')
    def ent(s,x,y,dx,dy): s.b.append(f'(bus_entry (at {f(x)} {f(y)}) (size {f(dx)} {f(dy)}) (stroke (width 0) (type default)) (uuid "{u()}"))')
    def sheet(s,id,name,file,x,y,pins):
        ps=' '.join(f'(pin "{t}" input (at {f(px)} {f(py)} 180) (uuid "{u()}") (effects (font (size 1.27 1.27))))' for t,px,py in pins)
        s.b.append(f'(sheet (at {f(x)} {f(y)}) (size 25.4 25.4) (stroke (width 0) (type solid)) (fill (color 0 0 0 0)) (uuid "{id}") (property "Sheetname" "{name}" (at 0 0 0)) (property "Sheetfile" "{file}" (at 0 0 0)) {ps} (instances (project "probe" (path "{s.paths[0]}" (page "2")))))')
    def write(s,name):
        body='\n '.join(s.b)
        open(os.path.join(out,name),'w').write(f'(kicad_sch (version 20230121) (generator probe) (uuid "{s.uuid}") (paper "A2")\n {LIB}\n {body}\n (sheet_instances (path "/" (page "1"))))\n')
rootid=u(); R=S(rootid,['/'+rootid]); R.uuid=rootid
# orientations: labels where the pins should be
def tr(x,y,a,m):
    y=-y
    x,y={0:(x,y),90:(y,-x),180:(-x,-y),270:(-y,x)}[a]
    if m=='y': x=-x
    if m=='x': y=-y
    return x,y
k=0
for a in (0,90,180,270):
    for m in ('','x','y'):
        k+=1; cx=25.4+(k-1)%6*30.48; cy=25.4+(k-1)//6*30.48
        R.sym('ASYM',f'X{k}',cx,cy,a,m)
        for pin,(px,py) in {1:(-5.08,0),2:(5.08,2.54),3:(0,-7.62)}.items():
            dx,dy=tr(px,py,a,m); R.lab(f'O{k}P{pin}',cx+dx,cy+dy)
# a: pin in the middle of a wire, no junction (pin 1 of X20 at 20.32,101.6)
y=101.6
R.sym('ASYM','X20',25.4,y); R.wire((20.32,y-5.08),(20.32,y+5.08)); R.lab('MIDPIN',20.32,y-5.08)
# b: wire end in the middle of a wire, no junction
R.sym('ASYM','X21',63.5,y); R.wire((58.42,y),(50.8,y)); R.wire((50.8,y-5.08),(50.8,y+5.08)); R.lab('MIDWIRE',50.8,y-5.08)
# c: label in the middle of a wire
R.sym('ASYM','X22',101.6,y); R.wire((96.52,y),(83.82,y)); R.lab('MIDLABEL',88.9,y)
# d: crossing without, then with junction
for i,(jx) in enumerate((False,True)):
    x=127+i*50.8; R.sym('ASYM',f'X{23+2*i}',x+10.16,y); R.wire((x+5.08,y),(x-5.08,y)); R.wire((x,y-5.08),(x,y+5.08)); R.lab(f'CROSS{i}',x,y-5.08)
    if jx: R.j(x,y)
# e: two pins touching, and auto names
y=139.7
R.sym('ASYM','X30',25.4,y); R.sym('ASYM','X31',35.56,y-2.54)
# f: no-connect flag; lone pins; pins joined by a wire with no label
R.nc(25.4,y+7.62)
R.sym('ASYM','X32',63.5,y); R.sym('ASYM','X33',88.9,y); R.wire((63.5,y+7.62),(88.9,y+7.62)); 
# g: multi-unit part, hidden power pins, a power symbol that shares their name
R.sym('DUAL','U1',114.3,y,unit=1); R.sym('DUAL','U1',139.7,y,unit=2); R.wire((109.22,y),(109.22,y+10.16),(134.62,y+10.16),(134.62,y))
R.sym('ASYM','X34',165.1,y); R.sym('PWR','#PWR01',160.02,y,val='VHID'); R.sym('PWR','#PWR02',165.1,y+7.62,val='3V3')
# h: local, global and hierarchical names that are equal; escaped names; short of two globals
y=177.8
R.sym('ASYM','X40',25.4,y); R.lab('SAME',20.32,y); R.lab('SAME',30.48,y-2.54,'global_label'); R.lab('3V3',25.4,y+7.62)
R.sym('ASYM','X41',63.5,y); R.lab('A/B',58.42,y); R.lab('A{slash}B',68.58,y-2.54); R.lab('ZZ',63.5,y+7.62,'global_label'); R.lab('AA',63.5,y+7.62,'global_label')
R.sym('ASYM','X42',101.6,y); R.lab('AA',96.52,y,'global_label'); R.lab('loc2',106.68,y-2.54);R.lab('loc1',106.68,y-2.54); R.lab('ZZ',101.6,y+7.62)
# i: overlapping collinear wires
R.sym('ASYM','X43',139.7,y); R.wire((134.62,y),(121.92,y)); R.wire((129.54,y),(116.84,y)); R.lab('OVERLAP',116.84,y)
# hierarchy: one file used twice, buses with another name and range
ids=[u(),u()]; C=S(rootid,[f'/{rootid}/{i}' for i in ids])
C.sym('ASYM',['X50','X60'],50.8,50.8); C.lab('SIG',45.72,50.8,'hierarchical_label'); C.lab('SIG',55.88,48.26); C.lab('inner',50.8,58.42)
C.sym('ASYM',['X51','X61'],101.6,50.8); C.lab('D0',96.52,50.8); C.lab('D3',106.68,48.26); C.lab('SAME',101.6,58.42)
C.lab('D[0..3]',50.8,101.6,'hierarchical_label'); C.wire((50.8,101.6),(76.2,101.6),k='bus')
C.sym('ASYM',['X52','X62'],150,50.8) ; C.lab('CTL{EN ~{RST}}',50.8,127,'hierarchical_label'); C.wire((50.8,127),(76.2,127),k='bus'); C.lab('CTL.EN',144.92,50.8); C.lab('CTL.~{RST}',155.08,48.26)
C.write('child.kicad_sch')
for i,id in enumerate(ids):
    x=330.2; y=50.8+i*50.8
    R.sheet(id,f'ch/{i}','child.kicad_sch',x,y,[('SIG',x,y+2.54),('D[0..3]',x,y+7.62),('CTL{EN ~{RST}}',x,y+12.7)])
    R.wire((x,y+7.62),(x-25.4,y+7.62),k='bus'); R.lab(f'BUS[{4+4*i}..{7+4*i}]',x-25.4,y+7.62)
    R.wire((x,y+12.7),(x-10.16,y+12.7),k='bus')
R.wire((320.04,63.5),(320.04,114.3),k='bus')
R.wire((330.2,53.34),(312.42,53.34)); R.lab('TOPSIG',312.42,53.34)
R.ent(304.8,58.42,-2.54,-2.54); R.sym('ASYM','X70',288.02+.0,55.88+2.54); 
R.sym('ASYM','X71',254,55.88); R.wire((259.08,53.34),(270.51,53.34)); R.lab('BUS4',264.16,53.34); R.lab('BUS11',248.92,55.88); R.lab('BUS7',254,63.5)
R.write('probe.kicad_sch'); open(os.path.join(out,'probe.kicad_pro'),'w').write('{}\n')
