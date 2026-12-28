"""Writes the occ*.step fixtures with OpenCascade: make.py <out dir> (needs `pip install cadquery-ocp`)."""
import sys, os
from OCP.BRepPrimAPI import BRepPrimAPI_MakeBox, BRepPrimAPI_MakeCylinder, BRepPrimAPI_MakeSphere, BRepPrimAPI_MakeCone
from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut, BRepAlgoAPI_Fuse
from OCP.BRepFilletAPI import BRepFilletAPI_MakeFillet
from OCP.TopExp import TopExp_Explorer
from OCP.TopAbs import TopAbs_EDGE
from OCP.TopoDS import TopoDS
from OCP.gp import gp_Pnt, gp_Ax2, gp_Dir, gp_Trsf, gp_Vec, gp_Ax1
from OCP.TopLoc import TopLoc_Location
from OCP.TDocStd import TDocStd_Document
from OCP.TCollection import TCollection_ExtendedString
from OCP.XCAFDoc import XCAFDoc_DocumentTool
from OCP.TDataStd import TDataStd_Name
from OCP.STEPCAFControl import STEPCAFControl_Writer, STEPCAFControl_Reader
from OCP.STEPControl import STEPControl_AsIs
from OCP.GProp import GProp_GProps
from OCP.BRepGProp import BRepGProp
out = sys.argv[1]; os.makedirs(out, exist_ok=True)

def cyl(x, y, r, h, z=0): return BRepPrimAPI_MakeCylinder(gp_Ax2(gp_Pnt(x, y, z), gp_Dir(0, 0, 1)), r, h).Shape()
def plate(r=3.0, hx=12.0, fillet=2.0):
    s = BRepPrimAPI_MakeBox(40., 30., 6.).Shape()
    f = BRepFilletAPI_MakeFillet(s); e = TopExp_Explorer(s, TopAbs_EDGE); f.Add(fillet, TopoDS.Edge(e.Current())); s = f.Shape()
    s = BRepAlgoAPI_Cut(s, cyl(hx, 15., r, 6.)).Shape()
    s = BRepAlgoAPI_Cut(s, cyl(40. - hx, 15., r, 6.)).Shape()
    return BRepAlgoAPI_Fuse(s, BRepPrimAPI_MakeSphere(gp_Pnt(20, 15, 6), 2.5).Shape()).Shape()
def bolt(): return BRepAlgoAPI_Fuse(cyl(0, 0, 2.9, 10.), BRepPrimAPI_MakeCone(gp_Ax2(gp_Pnt(0, 0, 10), gp_Dir(0, 0, 1)), 5., 4., 3.).Shape()).Shape()
def loc(x, y, z, a=0.):
    t = gp_Trsf()
    t.SetRotation(gp_Ax1(gp_Pnt(0, 0, 0), gp_Dir(0, 0, 1)), a)
    u = gp_Trsf(); u.SetTranslation(gp_Vec(x, y, z)); return TopLoc_Location(u.Multiplied(t))
def doc(): return TDocStd_Document(TCollection_ExtendedString("XmlOcaf"))
def assembly(p=None, places=((12, 15, -4, 0.), (28, 15, -4, .5)), bolt_name="Bolt", extra=False):
    d = doc(); st = XCAFDoc_DocumentTool.ShapeTool_s(d.Main())
    root = st.NewShape(); name(root, "Fixture")
    pl = st.AddShape(p if p is not None else plate(), False); name(pl, "Plate")
    bo = st.AddShape(bolt(), False); name(bo, bolt_name)
    name(st.AddComponent(root, pl, TopLoc_Location()), "Plate_1")
    for i, q in enumerate(places): name(st.AddComponent(root, bo, loc(*q)), f"{bolt_name}_{i+1}")
    if extra:
        w = st.AddShape(BRepAlgoAPI_Cut(cyl(0, 0, 6., 1.), cyl(0, 0, 3., 1.)).Shape(), False); name(w, "Washer")
        name(st.AddComponent(root, w, loc(12, 15, 6)), "Washer_1")
    st.UpdateAssemblies(); return d
def name(label, n): TDataStd_Name.Set_s(label, TCollection_ExtendedString(n))
def save(d, f):
    w = STEPCAFControl_Writer(); w.SetNameMode(True); w.Transfer(d, STEPControl_AsIs); w.Write(os.path.join(out, f))
def load(f):
    d = doc(); r = STEPCAFControl_Reader(); r.SetNameMode(True); r.ReadFile(os.path.join(out, f)); r.Transfer(d); return d
def vol(s): g = GProp_GProps(); BRepGProp.VolumeProperties_s(s, g); return g.Mass()

if __name__ == "__main__":
    save(assembly(), "occ.step")
    save(assembly(), "occ-again.step")
    save(load("occ.step"), "occ-reimport.step")
    save(assembly(p=plate(r=3.5)), "occ-hole.step")
    save(assembly(places=((12, 15, -4, 0.), (28, 15, 4, .5))), "occ-moved.step")
    save(assembly(bolt_name="Screw"), "occ-renamed.step")
    save(assembly(extra=True), "occ-added.step")
    print("volume of the plate:", vol(plate()), "with larger holes:", vol(plate(r=3.5)))
