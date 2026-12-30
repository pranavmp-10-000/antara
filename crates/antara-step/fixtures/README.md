# Fixtures

All of them were made for Antara and have the same licence.

`occ*.step` were written by OpenCascade 8.0.1, the kernel behind the STEP export of FreeCAD, KiCad and CadQuery, with [make.py](make.py). They hold a plate and two bolts:

| File | What changed |
| --- | --- |
| `occ-again.step` | nothing: the same model, built and exported again |
| `occ-reimport.step` | nothing: `occ.step`, opened and exported again |
| `occ-hole.step` | the diameter of both holes from 6 to 7 mm; the volume by -122.522 mm³ |
| `occ-moved.step` | one bolt is 8 mm higher |
| `occ-renamed.step` | `Bolt` is called `Screw` |
| `occ-added.step` | a washer |

`solidcraft*.step` were written by `solidcraft-cli run <file> --out <name>.step` with SolidCraft 0.72.0, from the [SolidCraft fixtures](../../antara-solidcraft/fixtures/README.md):

| File | From |
| --- | --- |
| `solidcraft.step`, `solidcraft-again.step` | `base.sc`, exported twice |
| `solidcraft-moved.step` | `moved.sc` |
| `solidcraft-wall.step` | `wall.sc` |
