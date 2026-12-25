# Fixtures

| File | Source | Licence |
| --- | --- | --- |
| `bracket.json`, `base.sc` and its edited versions | made for Antara | same as Antara |
| `hinge-format-1.solidcraft` | `apps/solidcraft-cli/tests/corpus/joints-hinge.solidcraft` in [SolidCraft](https://github.com/tangency-labs/solidcraft) | MIT or Apache-2.0 |
| `hinge-format-101.solidcraft` | the same design, opened and saved by SolidCraft 0.72.0 | MIT or Apache-2.0 |

`base.sc` is `solidcraft-cli run bracket.json --save base.sc` with SolidCraft 0.72.0. The others are `base.sc` saved once more after these commands, each time under the same file name:

| File | Commands |
| --- | --- |
| `resaved.sc` | none |
| `wall.sc` | `parameters.change` of `wall` to 5 mm |
| `reordered.sc` | `timeline.reorder` of `Box2` to before `Sketch2` |
| `renamed.sc` | `parameters.rename` of `wall` to `thickness`, `timeline.rename` of `Extrude1` to `Plate` |
| `moved.sc` | `occurrence.ground` of `Body2:1` to false, `occurrence.move` of it by 20 mm in Y, `component.capture_position` |
| `sketch.sc` | a second circle in `Sketch2` |
| `looks.sc` | `appearance.assign` and `material.assign` on `Body1` |
