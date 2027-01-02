# Antara: diff tracking and merge conflict detection

> Design document, copied from the living doc on 2026-12-25. Where [ROADMAP.md](ROADMAP.md) differs from this document, the roadmap wins.

2026-12-19

## Overview

Antara tracks changes as edits to named design objects (parts, features, mates, symbols, footprints, nets), not to bytes or lines. It detects merge conflicts from dependencies between those objects, so edits to unrelated parts or sub-assemblies never conflict, and edits to linked objects always do. This document details both mechanisms; storage, commands and the MVP plan are in the [main design doc](design.md).

**Principles**

1. **Identity before content.** Two versions are compared by matching objects by stable ID first; content is compared only between matched objects.
2. **Conflict means dependency, not proximity.** Two changes conflict only if they write the same field, or one writes what the other reads. Being in the same file, part or assembly is not enough.
3. **Never write a broken file.** A merge produces a file the CAD or EDA tool opens, or it stops with a conflict report. There are no text conflict markers.
4. **Validate the result.** Every merge is rebuilt and checked; problems that only exist in the combined design are reported as warnings.
5. **Diff and merge share one model.** The same object model, change records and dependency graph drive `antara diff`, `antara log --item`, `antara blame` and `antara merge`.

**Scope:** KiCad schematic and board, STEP, SolidCraft. Other formats plug in through the same driver interface.

# Part 1: Diff tracking

## Object model

Every format driver turns a file into a tree of objects, each with a stable identity, a kind, a set of typed fields, and outgoing references. Diff and merge work only on this tree.

**Object path.** An object is addressed by a path of IDs from the file root, for example:

- `enclosure.sc#feature:f_7a2c/param:depth`
- `main.kicad_``s``ch#sheet:3f1e.../symbol:9b02...` (displayed as `main › Power › U3`)
- `assy.step#product:BRACKET/solid:0`

The path uses IDs for matching and human names for display. A rename changes the display name only, so it shows as a rename, not a delete and add.

**Field types.** Fields are typed so comparison is meaningful: `length` (mm, with tolerance), `angle`, `point`, `transform` (position and rotation), `enum`, `string`, `ref` (a reference to another object path), `geometry` (a fingerprint, see STEP), `order` (position in an ordered list such as a feature timeline).

**Identity per format**

| Format | Object kinds | Stable ID | Fallback when no ID |
| --- | --- | --- | --- |
| KiCad schematic | sheet, symbol, pin, wire, junction, label, text, property | UUID on every item | None needed |
| KiCad board | footprint, pad, track, via, zone, outline, text, rule, layer | UUID; footprints also by reference designator | Match by reference, then by position |
| SolidCraft | parameter, feature, sketch, sketch entity, constraint, body, component, joint, material, appearance | Feature and component IDs; persistent face and edge names | Parameters by name |
| STEP | product (part), occurrence (instance in an assembly), solid | None: `#N` changes on every export | Product name plus occurrence path; solids by geometric fingerprint |

**Matching when IDs are missing or regenerated.** Some tools regenerate IDs (KiCad annotation copies, a STEP re-export). The matcher then runs in passes: exact ID, then a natural key (reference designator, product name, parameter name), then nearest geometric fingerprint within tolerance. Each match records which pass found it; matches below the exact-ID pass are shown as “probable” in diffs.

## Diff pipeline

A diff between two revisions runs five stages per changed file. Unchanged files (same blob hash) are skipped, and parsed models are cached by blob hash, so diffing a long history parses each file version once.

1. **Parse.** The format driver reads the raw bytes into the object tree. Unknown tokens or fields are kept as opaque `extra` fields so they still diff and round-trip.
2. **Normalize.** Remove noise that carries no design meaning: KiCad float formatting and token order, STEP header timestamps and `#N` numbering, SolidCraft `cache/` and preview entries, and format version differences (both sides are migrated to the newer format first). Lengths are compared with a tolerance (default 1 nm for EDA, 0.1 µm for MCAD).
3. **Match.** Pair objects across the two sides using the passes in Object model. Unpaired objects become adds or deletes.
4. **Compare.** For each matched pair, compare fields by type and emit one change record per differing field. Ordered lists (feature timeline, layer stack) are compared with a longest-common-subsequence pass so a reorder shows as a move, not as many edits.
5. **Classify and summarize.** Tag each record with a severity class, roll records up to their parent object (“U3: 2 changes”), and compute derived changes: netlist changes for schematics, per-net routing summaries for boards, body geometry changes for CAD.

Stages 1 to 4 are format specific; stage 5 and everything after it (output, history, merge) is shared.

## Change records

Every diff is a list of change records. They are the unit shown to users, stored in the history index, and fed to the merge engine. The JSON below is the readable view (`--json`); on disk, records use the binary encoding described under Record encoding.

```json
None
```

**Kinds**

| Kind | Meaning | Example |
| --- | --- | --- |
| `add` | Object exists only on the new side | New footprint C47 |
| `delete` | Object exists only on the old side | Fillet3 removed |
| `modify` | A field value changed | R12 value 10k to 4k7 |
| `move` | Position changed in an ordered list | Fillet3 moved before Shell1 |
| `rename` | Display name changed, identity kept | Part BRKT renamed Bracket |
| `reparent` | Object moved to another parent | Symbol moved to sheet Power |
| `derived` | Computed result changed, not a stored field | Net SDA gained pin U3.5; body volume +2.1 cm³ |

**Severity classes.** Diffs show functional changes first and collapse the rest by default.

| Class | Meaning | Examples |
| --- | --- | --- |
| `functional` | Changes what gets built or how it works | Dimensions, features, connectivity, footprints, part values, copper |
| `placement` | Changes position without changing function | Component moved on board, sub-assembly moved |
| `cosmetic` | Visible only in the drawing or model view | Wire rerouted with same connectivity, label moved, colour, silkscreen text position |
| `metadata` | No effect on the design | Title block, generator version, timestamps |

The `reads` field lists the objects this change depends on. Diff ignores it; merge uses it (see Part 2).

### Record encoding

Storage and presentation are separate, so the stored format can change without changing what users or agents read.

**Stored form:** [deterministic CBOR](https://www.rfc-editor.org/rfc/rfc8949.html) with small integer keys, compressed with zstd. Antara fixes one set of encoding rules so the same record always produces the same bytes and hash. The key registry is a schema file in the repository. Size gains over compressed JSON are to be measured on real diffs in Phase 1.

**Shown form:** the compact `--agent` lines for AI agents, grouped text for people, and `--json` for scripts. All are rendered from the records; agents never read the stored bytes.

**Schema evolution**

1. Every record set carries a schema version.
2. New fields are optional and take a new key number.
3. A removed field’s key number is retired and never reused.
4. Readers keep keys they don’t recognize and write them back, so an older Antara does not erase newer data.
5. A change that alters a field’s meaning gets a new key, not a new meaning for an old one.
6. Committed objects are never rewritten, because that would change their hashes. Readers upgrade old versions in memory.

**What can be rebuilt.** Change records in the history index are derived from the original files, so `antara index rebuild` can regenerate them in a new schema. Merge resolutions recorded in commits cannot be rebuilt, so their schema changes need the most care.

**Alternatives considered**

| Option | Why not for hashed records |
| --- | --- |
| JSON | Repeats key names in every record; needs extra rules to give identical bytes |
| Protocol Buffers | Good schema evolution, but [serialization is not canonical](https://protobuf.dev/programming-guides/serialization-not-canonical/) |
| FlatBuffers | Built for fast reads, not small size |
| SQLite | Suits a local, rebuildable history search index, not content-addressed objects |

## Diff rules per format

### KiCad schematic

- **Symbols:** match by UUID. Compare library ID, reference, value, footprint, unit, `in_bom`, `on_board`, DNP and every property. Reference and value are `functional`; position, rotation and mirror are `cosmetic`.
- **Connectivity (derived):** build the netlist on both sides (pin to net, with hierarchical and global labels resolved), match nets by name, then by pin membership if renamed. Report pins that changed net, nets added, removed, renamed, merged or split. These are `functional` even when the graphical change was tiny. They are listed under the root schematic, because a net belongs to the whole design. A lower sheet whose edit took part in them says so (“nets: 4 changed in probe.kicad_sch”), and `diff --file` and `log --net` or `--item` with that sheet show those nets too. So they do for a sheet that was added or removed, for the nets that its parts joined or left. With several edited sheets, Antara finds out which did what by deriving the nets again with the edit of one sheet taken back, or made alone.
- **Wires, junctions, labels:** match by UUID. If the netlist did not change, all wire edits roll up into one `cosmetic` line per sheet (“Power: 14 wires redrawn, no connectivity change”).
- **Embedded library symbols:** a changed `lib_symbols` entry is reported once (“symbol Device:R updated”), with pin changes listed because they can change connectivity.
- **Sheets:** sheet adds, deletes, and pin changes; a sheet file used in several places is diffed once and its instance paths listed.

### KiCad board

- **Footprints:** match by UUID, then reference. Compare footprint library ID, value, side, position, rotation, locked state, pad geometry and per-pad net. Position and rotation are `placement`; footprint ID, pads and nets are `functional`.
- **Routing:** tracks and vias are compared per net, never segment by segment in the output. For each changed net, report segment count, total length, via count and layers used, before and after. `--detail` lists individual segments.
- **Zones:** net, layer, priority, clearance, fill settings, outline (as a polygon area and bounding box change).
- **Board:** outline (area and bounding box), stackup (layers, thickness, materials), design rules and net classes. All `functional`.
- **Silkscreen and fab text:** `cosmetic`.

### STEP

- **Assembly tree:** products and occurrences matched by name and occurrence path. Report parts added, removed, renamed, and occurrences whose transform changed (`placement`).
- **Geometry:** for each solid compute a fingerprint: volume, surface area, bounding box, centroid, principal moments, face, edge and vertex counts, and a hash of the face-type histogram (planes, cylinders, B-splines). Equal fingerprints within tolerance mean no geometric change. Otherwise report deltas (“volume +2.1 cm³, bounding box +4.0 mm Z”) and, with `--visual`, render the boolean difference.
- **Noise:** header, timestamps, `#N` numbering, entity order and exporter name never produce a change.

### SolidCraft

- **Parameters:** by name; expression and evaluated value both shown (“depth = wall*4: 12.0 to 14.5 mm”).
- **Timeline:** features by ID. Add, delete, move (order), suppress, and field edits (extent, direction, radius, participants, references). A changed reference (a feature now built on a different face) is `functional` and shown with the old and new face names.
- **Sketches:** entities and constraints by ID; dimension values; added or removed constraints; a fully-constrained to under-constrained change is flagged.
- **Assembly:** components, occurrences (transform is `placement`), joints with their two references, links to other design files.
- **Materials, appearances, configurations:** materials are `functional` (they change mass); appearances `cosmetic`.
- **Geometry (derived, optional):** `--geometry` evaluates both revisions with `solidcraft-cli` and adds body fingerprints, as for STEP.

## Diff output and history tracking

**Terminal output** groups by file, then object, functional changes first:

```text
None
```

**Flags:** `--all` shows cosmetic and metadata changes; `--json` emits change records for CI and tools; `--visual` writes before, after and overlay images (KiCad via `kicad-cli` SVG export, CAD via an offscreen render); `--raw` falls back to byte or line diff; `--stat` prints counts only.

**History index.** On commit, Antara stores each commit’s change records (compressed, keyed by commit and file). This makes object-level history queries fast without re-parsing old revisions:

- `antara log --item J1` lists every commit that changed J1, with the change.
- `antara log --net USB_D+` lists commits that changed that net’s connectivity or routing.
- `antara log --feature "USB slot"` follows a CAD feature through renames, because history is keyed by ID.
- `antara blame board/main.kicad_sch --item R12` shows who last changed each field of R12 (value by Asha, footprint by Ravi).

The index is derived data: `antara index rebuild` regenerates it, for example after a parser upgrade.

**Agent output.** Every diff, log and merge command also renders change records in a compact format for AI agents (`--agent`): one line per change, stable handles such as `J1` or `c1` that can be passed to the next command, summary first with a `more:` line for drill-down, and a `--max-tokens` budget. Conflicts list the exact `antara resolve` commands for each option. The full spec, including `antara context` and the `antara mcp` server, is in the AI agent interface section of the [main design doc](design.md).

# Part 2: Merge conflict detection

## Dependency graph

The dependency graph says which objects each object reads. It is what lets Antara tell “unrelated” from “linked”. Nodes are object paths; a directed edge A → B means “A’s result depends on B”. The graph can cross files (a SolidCraft component linked to another design, a STEP assembly referencing part files).

**Edge types**

| Edge | From → to | Formats |
| --- | --- | --- |
| `references-geometry` | Feature or sketch → the face, edge or plane it is built on | SolidCraft (persistent face and edge names) |
| `uses-sketch` | Feature → sketch profile | SolidCraft |
| `uses-parameter` | Any field with an expression → the parameter it names | SolidCraft |
| `timeline-input` | Feature → bodies it modifies (its participants), and so → the features that made those bodies | SolidCraft |
| `mates` | Joint or mate → the two components and the face or edge on each | SolidCraft, STEP (if present) |
| `contains` | Assembly → occurrence → part | All CAD |
| `links-file` | Component → external design file and feature | SolidCraft, STEP multi-file |
| `connects` | Track, via, zone → its net; pad → its net | KiCad board |
| `pin-of` | Pin → symbol; symbol → library symbol | KiCad schematic |
| `annotates` | Footprint → the schematic symbol with the same reference | KiCad project |
| `rule-scope` | Net class or rule → nets it applies to | KiCad board |

**Building it.** Drivers emit edges while parsing (stage 1 of the diff pipeline), so building the graph costs no extra parse. Edges are computed on the merge base and on both sides, and the union is used: a reference that only exists on one side still counts.

**Depth.** Conflict checks use direct reads plus one hop to the producer: a reference to face `F2:top` also reads feature F2, which makes that face. Longer chains through `timeline-input` (a fillet five features after an extrude it never touches) do not create conflicts; they are covered by post-merge validation. `contains` is never followed upward: a change inside part A does not make the whole assembly read A, which is exactly why edits to two different sub-assemblies stay independent.

## Merge algorithm

A merge is a three-way comparison of base, ours and theirs at object level, followed by a dependency check and a rebuild. It conflicts only where changes overlap in what they write or where one writes what the other reads.

```mermaid
flowchart TD
  A[Find merge base] --> B{Both sides changed the file?}
  B -- no --> T[Take the changed side]
  B -- yes --> C{Has a merge driver?}
  C -- no --> F[File conflict]
  C -- yes --> D[Diff base to ours and base to theirs]
  D --> E{Shared write or linked read?}
  E -- yes --> G[Object conflict]
  E -- no --> H[Apply both and write a valid file]
  H --> V[Rebuild and validate]
```

Edits to unrelated objects fall straight through to a clean merge; only shared writes or linked reads stop it, and the rebuild catches anything the graph missed.

**Write and read sets.** For each side, from its change records against the base:

- **W(side)** = the set of (object path, field) pairs it changed, plus the object path for adds, deletes, moves and reparents.
- **R(side)** = for every object that side added or modified, the objects it reads in the dependency graph (direct, plus one hop to the producer).

**Steps**

1. **Find the base.** Lowest common ancestor commit, as in Git. With several candidates, merge them recursively first.
2. **Per file.** If only one side changed a file, take that side. If both changed it and the format has no driver or is lockable (STEP), report a file-level conflict. Otherwise continue at object level.
3. **Normalize.** Migrate base, ours and theirs to the same format version and parse all three (cached by blob hash).
4. **Diff.** Compute change records base→ours and base→theirs.
5. **Detect conflicts.**
   - **Direct:** a pair in W(ours) ∩ W(theirs) with different new values. Identical changes on both sides are not conflicts.
   - **Delete/modify:** one side deletes an object the other modified.
   - **Linked:** W(ours) ∩ R(theirs) or W(theirs) ∩ R(ours) is not empty, where the written item is a deletion, a change of identity, or a change to a field that defines geometry or connectivity of what the other side reads.
   - **Order:** both sides moved the same item in an ordered list, or one moved it and the other inserted next to it.
   - **Uniqueness:** the merged result would break a uniqueness rule, such as two parts with reference R21, or two parameters with the same name.
6. **Apply.** Start from the base model, apply all non-conflicting records from both sides, and for each conflict apply the configured default (stop, ours, theirs).
7. **Write.** Serialize with the format driver so the output is a valid file. Untouched objects keep their original bytes and order where the format allows, to keep later diffs small.
8. **Validate.** Rebuild and check the result (see Post-merge validation).

**Strictness.** `merge.linked = strict | normal | off` sets how far reads reach. `normal` is direct plus one hop (described above). `strict` follows the whole timeline chain, for teams that want every downstream edit reviewed. `off` reports only direct conflicts and relies on validation.

**Value flow.** Under `normal`, reads through `uses-parameter` do not raise linked conflicts when the parameter’s value changes: parameters exist so values can flow into many features, and flagging every user of `wall` would make parameters useless. Deleting or renaming a parameter still conflicts with anything that reads it. Under `strict`, value changes conflict too.

**Cross-file.** Because the graph spans files, a change to `bracket.sc` and a change to a joint in `assembly.sc` that references a bracket face are checked against each other even though they are in different files.

## Conflict types and resolution

Every conflict names both changes, the object they meet at, and the options. Antara never asks the user to edit a design file by hand.

| Type | Trigger | Default | Resolution options |
| --- | --- | --- | --- |
| Direct | Both sides set the same field to different values | Stop | ours, theirs, or a typed value (`--set depth=13mm`) |
| Delete/modify | One side deleted what the other changed | Stop | keep (with the change) or delete |
| Linked | One side changed or removed what the other side’s change depends on | Stop | keep both (accept the rebuild), ours, theirs, or re-pick the reference in the CAD tool and mark resolved |
| Order | Both reordered the same timeline or list region | Stop | ours order, theirs order |
| Uniqueness | Merged result has duplicate references or names | Auto-fix offered | renumber (R21 → R23 on one side), rename |
| File | Both changed a file with no merge driver (STEP, unknown binary) | Stop | ours or theirs file |

**Conflict state.** An interrupted merge writes `.antara/MERGE` with the conflict list (the change record encoding plus both sides; `antara resolve --list --json` shows it). The working copy gets a valid file built with the default for each conflict (ours, unless configured), so the design still opens in KiCad or SolidCraft for inspection.

**CLI flow**

```text
None
```

`antara resolve --list` shows remaining conflicts; `antara merge --abort` restores the pre-merge state. Resolution choices are recorded in the merge commit, so `antara show` explains why the result looks the way it does.

## Post-merge validation

A merge can be clean by the rules above and still produce a design that is wrong as a whole. Antara rebuilds the merged result and reports anything that is new compared with both parents as a merge warning.

| Check | How | Warning example |
| --- | --- | --- |
| CAD rebuild | Evaluate the timeline with `solidcraft-cli` | Fillet3 now fails: edge `F4:side:l2` not found |
| Reference resolution | Every persistent face or edge name resolves to exactly one entity | Sketch5 anchor resolves to two faces |
| Interference | Pairwise solid intersection for occurrences whose bounding boxes overlap | Motor housing intersects Bracket by 0.8 cm³ |
| Mass properties | Mass and centre of mass versus both parents | Informational only |
| ERC | `kicad-cli sch erc` on the merged schematic | Pin U3.7 is now unconnected |
| DRC | `kicad-cli pcb drc` on the merged board | Clearance 0.09 mm between USB_D+ and VBUS |
| Schematic-board sync | Compare schematic netlist with board pad nets | R22 in schematic, missing on board |

**New only.** A problem counts only if neither parent had it, so existing ERC or DRC debt never blocks a merge.

**Blocking.** Warnings do not block by default. `merge.block_on = [rebuild, drc]` makes chosen checks block, which suits CI on a protected branch.

**Escalation.** A warning that points at an object one side changed is promoted to a linked conflict, with both changes attached. That catches dependencies the graph missed, such as long timeline chains under `normal` strictness.

## Worked examples

| # | Ours | Theirs | Overlap | Result |
| --- | --- | --- | --- | --- |
| 1 | Edit motor sub-assembly: change shaft length | Edit lid sub-assembly: add vent slots | None: no mates between them | Clean merge |
| 2 | Bracket: Hole1 diameter 5 → 6 mm | Add joint Motor↔Bracket on Hole1’s face | Theirs reads Hole1’s face; ours writes Hole1 (its producer) | Linked conflict |
| 3 | Bracket: Fillet2 radius 1 → 2 mm | Bracket: Chamfer4 on an unrelated edge | Same part, different features, no reads between them | Clean merge |
| 4 | Delete Extrude3 | Add Sketch7 on face `F3:top` of Extrude3 | Theirs reads a face of a deleted feature | Delete/modify (linked) conflict |
| 5 | Parameter `wall` 2.0 → 2.5 mm | Parameter `wall` 2.0 → 3.0 mm | Same field | Direct conflict |
| 6 | Parameter `wall` 2.0 → 2.5 mm | Shell1 (uses `wall`) gets a new removed face | Theirs reads `wall`; ours writes a value, not identity, of a parameter | Clean merge under `normal` (values flow through parameters by design); linked under `strict` |
| 7 | Schematic: R12 value 10k → 4k7 | Board: R12 moved 3 mm | Different fields | Clean merge |
| 8 | Board: reroute net USB_D+ | Board: reroute net SDA | Different nets | Clean merge, then DRC on both |
| 9 | Board: reroute USB_D+ | Board: reroute USB_D+ | Same net | Direct conflict: pick one routing |
| 10 | Schematic: add R21 | Schematic: add a different R21 | Uniqueness | Auto-renumber offered |
| 11 | Both clean, but the two moves make parts overlap |  | Found by interference check | Merge warning |
| 12 | `frame.step`: re-export, no geometry change | `frame.step`: real edit | Ours has no change after normalization | Clean merge: take theirs |

Example 12 shows why normalization matters for formats without merge support: a re-export with no real change does not count as an edit, so it does not block someone else’s real one.

## Performance, testing and open questions

**Performance targets**

- Diff of a 20 MB KiCad board between two revisions: under 2 s, under 200 ms when both parses are cached.
- Merge check (steps 1 to 6) on a 200-feature SolidCraft design: under 1 s. Rebuild time is SolidCraft’s own and reported separately.
- STEP fingerprints for a 300 MB assembly: computed once per blob and cached, so repeat diffs are instant.

**Testing**

- **Round-trip:** parse then write every file in a corpus of public KiCad and SolidCraft projects; the result must be byte-identical or differ only in documented normalization.
- **Merge corpus:** scripted pairs of concurrent edits (the worked examples plus generated ones) with expected outcomes; every merged file must open in `kicad-cli` and `solidcraft-cli`.
- **Property tests:** merging a branch with itself changes nothing; merge(ours, theirs) and merge(theirs, ours) give the same conflicts; no clean merge loses a change from either side.
- **Real history replay:** take repos with Git history, replay their actual merges through Antara, and compare conflicts against what humans did.

**Open questions**

- Should mate or joint offsets that were computed against a changed face count as linked under `normal`, or only when the face disappears?
- For STEP assemblies in one file, is part-level merge worth building, or should Antara recommend one file per part?
- Should validation run locally on every merge, or only in CI for large designs where a rebuild takes minutes?
- How should Antara handle KiCad’s schematic-to-board update step: merge both files independently, or treat them as one unit?
