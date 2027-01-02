# Antara: hardware version control CLI design

> Design document, copied from the living doc on 2026-12-25. Where [ROADMAP.md](ROADMAP.md) differs from this document, the roadmap wins.

2026-12-19

## Summary

Antara is a standalone, open source version control CLI built for hardware design files. It keeps Git’s mental model (commits, branches, merges, remotes) but replaces Git’s line-oriented storage and diff with a store built for large binaries and format-aware diff and merge. The first formats are STEP, KiCad schematics and boards, and SolidCraft designs.

**Why not Git.** Git assumes small text files whose lines carry meaning. Hardware files break that in three ways:

- **Size.** STEP assemblies and CAD containers run to hundreds of MB. Git stores every version whole, and Git LFS moves them out of the repo but only as opaque pointers (`oid`, `size`) with per-file caps of 2 to 5 GB on GitHub ([GitHub docs](https://docs.github.com/en/repositories/working-with-files/managing-large-files/about-git-large-file-storage)).
- **Meaning.** A one-component move in KiCad can reorder hundreds of lines, and a STEP re-export renumbers every `#N` entity. A line diff says “everything changed”.
- **Merging.** Git’s textual merge corrupts KiCad files or produces conflicts no one can read, and binary files cannot merge at all.

**Goals**

1. Store every revision byte-exact, with deduplication across versions and files.
2. Answer “what changed” in design terms: parts, nets, features, parameters, geometry.
3. Merge KiCad and SolidCraft changes at the object level, and lock files that cannot merge.
4. Work offline, scale to multi-GB repos, and clone without downloading all history.

**Non-goals for v1:** a GUI, a hosted service, PLM workflows (ECOs, approvals), and replacing Git for firmware. Firmware stays in Git; Antara can sit beside it.

## File formats

All three starting formats are open. KiCad and SolidCraft carry stable object IDs, which makes real semantic diff and merge possible; STEP does not, so it gets geometric diff and locking instead.

| Format | Encoding | Stable IDs | What Antara can do |
| --- | --- | --- | --- |
| [KiCad schematic](https://dev-docs.kicad.org/en/file-formats/sexpr-schematic) (`.kicad_sch`) | Text S-expressions, `(version YYYYMMDD)` header | Yes: a UUID on nearly every item (symbols, wires, labels, sheets, pins); instance paths are UUID chains | Item-level diff and three-way merge; netlist diff |
| KiCad board (`.kicad_pcb`) | Text S-expressions, same family | Yes: UUIDs on footprints, tracks, vias, zones | Item-level diff and merge; per-net routing diff |
| [STEP](https://en.wikipedia.org/wiki/ISO_10303-21) (`.step`, `.stp`, ISO 10303-21) | Text: header plus `#N = ENTITY(...)` instances | No: `#N` numbers change on every save ([STEP Standards Explained](https://takuto-na.github.io/step-standards-explained/docs/persistent-ids)) | Assembly-tree diff, geometric diff; lock instead of merge |
| [SolidCraft](https://github.com/tangency-labs/solidcraft) (`.sc`, legacy `.solidcraft`) | ZIP container, or plain JSON | Yes: feature IDs and persistent face names (`F2:top#[...]`) | Feature-timeline diff and merge; geometry diff via its CLI |

**KiCad.** A schematic embeds the library symbols it uses (`lib_symbols`), so each file is self-contained. Hierarchical sheets live in separate files linked by UUID paths. Project-level files (`.kicad_pro` JSON, `sym-lib-table`, `fp-lib-table`) are small text. KiCad also writes noise Antara should ignore by default: `*-backups/`, `fp-info-cache`, `*.lck`, `*.kicad_prl` (view state of one user), and the `.history` folder.

**STEP.** Antara must treat the bytes as authoritative but cannot use them for identity. Product structure (`PRODUCT`, `NEXT_ASSEMBLY_USAGE_OCCURRENCE`) gives a part and assembly tree that is stable enough to diff by name. Below that, comparison has to be geometric: volume, area, bounding box, centroid and a boolean difference of the solids.

**SolidCraft.** It is open source (MIT or Apache-2.0), written in Rust by Tangency Labs, not closed. Note the product name is one word, SolidCraft. Its [container spec](https://github.com/tangency-labs/solidcraft/blob/main/docs/design-container.md) is unusually friendly to version control:

- `container.json` holds `{"format":"solidcraft-container/1"}`.
- `document.json` holds the parametric timeline, versioned as `solidcraft/N` with step-by-step migrations ([format.rs](https://github.com/tangency-labs/solidcraft/blob/main/crates/doc/src/format.rs)).
- Imported STEP, meshes and images are already content-addressed: `blobs/<sha256>.<ext>`.
- `cache/model.json`, `cache/bodies.bin` and `cache/preview.*` are derived evaluation and display caches. They can be rebuilt and should not drive diffs.

SolidCraft also ships `solidcraft-cli` (eval and scripting) and an MCP server, which Antara can call to evaluate a design and compare resulting bodies.

## Existing tools and prior art

No open source tool today is a standalone VCS with semantic diff and merge across ECAD and MCAD. Existing tools are either Git plus a visual diff viewer, a hosted platform on top of Git, a general binary VCS with no design awareness, or versioning locked inside one CAD product. That gap is Antara’s reason to exist.

| Tool | Type | Open source | Storage | Diff | Merge | What Antara takes from it |
| --- | --- | --- | --- | --- | --- | --- |
| [KiRI](https://github.com/leoheck/kiri) | Visual diff for KiCad in Git | Yes | Git | Rendered SVG overlays of sch and pcb between commits | No | Visual diff as a companion to semantic diff |
| [KiCad-Diff / kidiff](https://github.com/Gasman2014/KiCad-Diff) | Visual diff for KiCad | Yes | Git, SVN, Fossil | Rendered layer overlays | No | Same |
| KiCad built-in Git ([KiCad 9 manual](https://docs.kicad.org/9.0/en/kicad/kicad.html), [post-v10 news](https://forum.kicad.info/t/post-v10-new-features-and-development-news/66611?page=3)) | Git panel in KiCad | Yes | Git | Text only | Text merge; a conflict dialog is in development | Users already expect commit and push from inside KiCad |
| [AllSpice Hub](https://www.allspice.io/post/ecad-version-control-what-your-schematic-history-needs-beyond-file-storage) | Hosted review platform for ECAD | No | Git (Gitea based) | Visual diffs, diff lists | Git | Review workflow; proof the market pays for this |
| [CADLAB.io](https://cadlab.io/), BoardRepo ([ranking](https://kicadversioncontrol.com/)) | Hosted ECAD viewers on Git | No | Git | Visual | Git | Browser viewing for reviewers without CAD |
| [Onshape](https://www.onshape.com/en/blog/under-the-hood-how-collaboration-works) | Cloud CAD with built-in history | No | Database of immutable microversions (deltas) | Compare tool | Feature-level, by internal feature ID; source branch wins conflicts | Feature-ID-keyed merge; deltas against stable IDs |
| [Git LFS](https://docs.github.com/en/repositories/working-with-files/managing-large-files/about-git-large-file-storage) | Large files for Git | Yes | Pointer files plus a whole-file object store | None | None (locking only) | Lazy fetch of large content; file locking |
| Perforce, Unity VCS (Plastic), [Diversion](https://www.diversion.dev/knowledge-center-articles/perforce-vs-plastic-scm-vs-diversion-which-is-right-for-your-studio) | Binary-friendly VCS for games | Mostly no | Centralized servers | Generic | Exclusive locks | Locks and partial checkout work for large binaries |
| SolidWorks PDM, Arena, other PLM | Vault and lifecycle | No | Server vault | Per-vendor | Check-out and check-in | Release states; Antara stays a tool, not a PLM |

**Lessons**

- Visual diffs exist and people use them, but they answer “what looks different”, not “which net changed”. Antara should do both, semantic first.
- Every open KiCad tool sits on Git and inherits its text merge. Object-level merge keyed by UUID is the clear open gap.
- Onshape shows feature-ID-keyed merge works for parametric CAD. SolidCraft’s stable feature IDs let Antara do the same on an open file format.
- Content-defined chunking and lazy fetch are proven in other large-data tools; Git LFS’s whole-file model is the thing to beat.

## Storage model

Antara stores raw bytes, always byte-exact, in content-addressed chunks, and keeps semantic models as a separate, rebuildable index. Raw storage never depends on a parser being right; diffs and merges never depend on byte layout.

```mermaid
flowchart LR
  WC[Working copy] --> CH[Chunker] --> OBJ[Chunks, blobs, trees, commits] --> PK[Packs] <--> RM[Remote]
  WC --> DR[Format driver] --> SEM[Semantic snapshot, rebuildable] --> DM[Diff and merge]
```

The storage path stores exact bytes and syncs them; the driver path parses files into models used only for diff and merge.

**Objects.** Every object is addressed by its BLAKE3 hash (fast, parallel, 256-bit).

| Object | Holds | Notes |
| --- | --- | --- |
| Chunk | 16 KB to 1 MB of raw bytes, zstd-compressed | Shared across files and revisions |
| Blob | Ordered list of chunk hashes, total size, detected format | One per file version |
| Tree | Directory: name, mode, blob or tree hash | Same shape as Git |
| Commit | Root tree, parents, author, time, message, optional release metadata | Same shape as Git |
| Semantic snapshot | Parsed model of one blob, keyed by blob hash and parser version | Derived; can be deleted and rebuilt |
| Lock | Path, owner, time | Kept on the remote |

**Chunking.** Large-file handling is where Antara beats Git LFS.

- **Default:** content-defined chunking (FastCDC, average 64 KB). An insertion in the middle of a file moves only the chunks around it, so a small edit to a 300 MB STEP stores kilobytes, not 300 MB.
- **ZIP containers (SolidCraft** **`.sc`****):** Antara chunks each member separately instead of the compressed archive, and records how to rebuild the archive byte-exact. Members already named `blobs/<sha256>` are stored once across every design in the repo. If an archive cannot be rebuilt exactly, Antara falls back to chunking the whole file.
- **KiCad text:** chunk boundaries snap to top-level S-expression items, so moving one footprint changes one or two chunks.
- **STEP:** plain CDC on the raw text. Because exporters renumber `#N`, dedupe across re-exports is limited; the semantic snapshot carries the comparison instead.

**Record encoding.** Commits, trees, manifests and change records are stored as deterministic CBOR with integer keys, compressed with zstd. New fields take new keys, retired keys are never reused, and readers preserve keys they don’t know. JSON and the compact agent format are views rendered from these records. Details are in the [diff and merge doc](diff-and-merge.md).

**Packs and transfer.** Loose objects are grouped into pack files of about 256 MB with an index. Clone fetches commits, trees and blob manifests first; chunk data comes on demand when a file is checked out (partial clone by default). Remotes speak a simple HTTP protocol (“which of these hashes do you have?”) and can be backed by local disk or any S3-compatible bucket.

**Working copy.** Like Jujutsu and Git with `fsmonitor`, Antara tracks file stat data to skip rehashing unchanged files. Default ignores cover KiCad backups, caches, lock files and view state, and SolidCraft autosaves.

## Core commands

The command set mirrors Git where the meaning is the same, so engineers who know Git are productive on day one. Hardware-specific commands cover locking, releases and BOM.

| Command | What it does |
| --- | --- |
| `antara init` | Create a repo with hardware defaults (ignores, format detection) |
| `antara clone <url> [--full]` | Clone history; file content is fetched on demand unless `--full` |
| `antara status` | Changed files, each with a one-line semantic summary (“3 footprints moved, 1 net renamed”) |
| `antara add`, `antara commit` | Stage and record a snapshot |
| `antara log [path]` | History; `--part R12` or `--feature Fillet3` filters to commits that touched one object |
| `antara diff [a] [b]` | Semantic diff by default; `--visual` renders before and after images; `--raw` gives a byte or text diff; `--json` for CI |
| `antara show <commit>` | Commit details with its semantic diff |
| `antara branch`, `antara switch` | Branch and move between branches |
| `antara merge <branch>` | Three-way object-level merge; unresolved items are written to a conflict report |
| `antara resolve <path> [--ours, --theirs, --item <id>=ours]` | Resolve conflicts item by item, not by text markers |
| `antara lock <path>`, `antara unlock` | Exclusive lock for files that cannot merge (STEP by default) |
| `antara push`, `antara pull`, `antara fetch` | Sync with a remote; push refuses to overwrite a file someone else has locked |
| `antara release <name>` | Tag a commit as a release and attach generated outputs (Gerbers, drill, BOM, PDF, STEP) through `kicad-cli` and `solidcraft-cli` |
| `antara bom diff [a] [b]` | Parts added, removed or changed in value or footprint |
| `antara blame <path> --item <ref or id>` | Who last changed one part, net or feature |
| `antara import git <path>` | Convert an existing Git or Git LFS history into Antara |

There are no text conflict markers in design files. A merge never writes a file KiCad or SolidCraft cannot open.

## Semantic diff and merge

Each format gets a driver: a parser into a semantic model, a differ, a merger (or none), and a renderer. Drivers sit behind one Rust trait so community formats (FreeCAD, Altium, Eagle) can be added later.

### KiCad schematic

- **Model:** items keyed by UUID; symbols with reference, value, footprint and properties; wires, labels and sheets; plus a computed netlist (pin to net).
- **Diff:** component changes (“R12 value 10k to 4k7”, “U3 footprint changed”), connectivity changes (“U3 pin 5 moved from net SDA to I2C_SDA”), and cosmetic changes (wire moved, no connectivity change) shown separately and collapsed by default.
- **Merge:** three-way per UUID and per field. Disjoint edits merge silently. The same field changed both ways is a conflict. After merge, Antara re-derives the netlist and runs ERC with `kicad-cli`; a merge that adds ERC errors is flagged. Duplicate reference designators from both branches annotating new parts are detected and offered for re-annotation.

### KiCad board

- **Model:** footprints (by UUID and reference) with position, rotation, side and pads; tracks and vias grouped by net; zones; board outline; stackup and design rules.
- **Diff:** placement changes, routing summarized per net (“net USB_D+: 3 segments rerouted, length 41.2 to 38.9 mm”), zone and rule changes. `--visual` overlays added and removed copper per layer, like KiRI.
- **Merge:** placement and properties merge per footprint. Routing merges per net when the two sides touched different nets. Both sides routing the same net is a conflict resolved by picking a side. Post-merge DRC via `kicad-cli` flags new clearance violations, because two clean edits can still collide.

### STEP

- **Model:** assembly tree from product structure, and per solid a geometric fingerprint (volume, surface area, bounding box, centroid, face and edge counts, principal moments). Built with OpenCascade.
- **Diff:** parts added, removed, renamed or moved in the assembly; parts whose geometry changed, with how much (“bracket.step: volume +2.1 cm³, bounding box +4 mm in Z”). `--visual` renders added and removed material in two colours. A file that only changed `#N` numbering or header timestamps reports “no geometric change”.
- **Merge:** none. STEP is lockable by default and a divergent edit is a whole-file choice. Assembly-level merge, where each side changed different child files, is possible later.

### SolidCraft

- **Model:** `document.json` timeline: features by ID, sketches with entities and constraints, parameters, configurations, appearances, materials. Content blobs by SHA-256. `cache/` and preview entries are ignored for diff.
- **Diff:** parameter changes first (“wall_thickness 2.0 to 2.5 mm”), then features added, removed, reordered or edited, then sketch edits. `--geometry` evaluates both sides with `solidcraft-cli` and reports body-level changes the same way as STEP.
- **Merge:** both sides are first upgraded to the same `solidcraft/N` format using SolidCraft’s own migrations. Then a three-way merge keyed by feature ID and field. Parameter edits and disjoint features merge silently; edits to the same feature, or a reorder against an edit, conflict. After merge Antara evaluates the design and flags any feature that now fails, since persistent face names can point at faces that no longer exist.

### Any other file

Text files get a line diff and Git-style merge. Unknown binaries get chunked storage, size and hash diff, and locking.

## Phased MVP plan

Ship a useful single-user tool first (store plus KiCad diff), then merge, then remotes. Each phase ends with something an engineer can use on a real project. Durations assume one or two full-time contributors and are rough estimates.

1. **Phase 0, core store (about 4 weeks).** Rust workspace; BLAKE3 objects, FastCDC chunking, packs; `init`, `add`, `commit`, `status`, `log`, `switch`, `diff --raw`. Gate: on three real open hardware repos, Antara’s repo size beats Git plus LFS and checkout is byte-exact.
2. **Phase 1, KiCad semantic diff (about 4 weeks).** Schematic and board parsers (evaluate the [kiutils_kicad](https://docs.rs/crate/kiutils_kicad/latest/source/src/lib.rs) crate before writing one), netlist derivation, text and JSON diff output, `--visual` via `kicad-cli` SVG export, `bom diff`. Gate: diff output on 20 real commits is judged correct by a KiCad user.
3. **Phase 2, SolidCraft and STEP (about 5 weeks).** ZIP member chunking with exact rebuild; SolidCraft timeline diff; STEP assembly and fingerprint diff via OpenCascade; `--geometry` via `solidcraft-cli`; locks (local only). Gate: re-exported STEP with no change reports no change.
4. **Phase 3, branch and merge (about 6 weeks).** Three-way merge for KiCad and SolidCraft, `resolve`, post-merge ERC, DRC and evaluation checks. Gate: a corpus of synthetic concurrent edits merges with zero files KiCad or SolidCraft refuse to open.
5. **Phase 4, remotes (about 5 weeks).** `antara serve` (HTTP), S3 backend, `clone`, `push`, `pull`, partial fetch, server-side locks, `import git`. Gate: clone of a 5 GB repo fetches under 5% of content until checkout.
6. **Phase 5, after MVP.** `release` with fabrication outputs, `blame --item`, a KiCad plugin panel, a read-only web viewer, and the driver API published for community formats.

Phases 0 to 2 are the MVP: a local tool that already beats Git for hardware files on storage and on readable diffs.

## AI agent interface

Antara treats AI agents as first-class users: every command has a compact, stable, machine-readable output, and every answer starts as a small summary the agent can drill into. Hardware files are huge token sinks (a `.kicad_pcb` can be several MB of text), so the main saving is that an agent never needs to read raw design files or raw diffs.

**Design rules**

1. **Summary first, drill down on demand.** Every command answers at the smallest useful level and says how to get more. An agent pays for detail only where it looks.
2. **Never dump raw files.** Agents read objects (`antara show --item R12`), not files. A raw line diff is only produced with `--raw`.
3. **Stable handles.** Every object, change and conflict has a short, stable handle (`J1`, `f:7a2c`, `c3`) that can be passed straight back to the next command.
4. **Deterministic and quiet.** Stable ordering, no colours, no progress bars, no prose. Errors are codes plus one line (`E_LOCKED mech/frame.step by asha`) with documented exit codes.
5. **Budgeted output.** `--max-tokens N` caps output; when the cap is hit, Antara ends with a cursor line telling the agent how to fetch the rest.

**Output modes.** `--format human | json | compact`. `ANTARA_FORMAT=compact` or `antara --agent` sets the default for a session. `json` is the full change-record schema for programs; `compact` is a line format tuned for LLM context: short keys, units stated once, unchanged and cosmetic fields left out.

```text
None
```

The same diff as a raw line diff runs to hundreds of lines of S-expressions and JSON; the compact form above is on the order of 150 tokens (an estimate, to be measured in Phase 1).

**Agent-oriented commands**

| Command | Returns |
| --- | --- |
| `antara context` | One-screen snapshot: branch, ahead/behind, changed files with counts, open conflicts, locks held. Aims for under 300 tokens. |
| `antara diff --summary` | Counts per file and class only |
| `antara diff --item J1`, `--net USB_D+`, `--file`, `--class` | One slice of a diff |
| `antara show --item R12 [--at <rev>]` | One object’s current fields, without reading the file |
| `antara find <query>` | Objects by name, kind or field (`kind:footprint value:10k`) |
| `antara log --item J1 --agent` | One line per commit that touched the object |
| `antara merge --agent` | Conflicts as handles, each with the exact `antara resolve` commands that fix it |
| `antara mcp` | Runs Antara as an MCP server with the tools above, so Claude and other agents can call it without shell parsing |

**Merge conflicts for agents.** Each conflict lists both changes, the dependency that links them, and ready-to-run options, so an agent can resolve without opening the design:

```text
None
```

**Agent writes (after MVP).** Because change records are structured, they can also be applied: `antara apply changes.json` lets an agent make a semantic edit (“set R12 value to 4k7”) that Antara writes into the file with the format driver, instead of the agent editing S-expressions or JSON by hand. SolidCraft already exposes an MCP server, so geometry edits can go through it while Antara handles versioning.

**Where it lands in the plan.** `--agent`, `--json`, `--summary` and `antara context` ship with Phase 1 (they are a second renderer over the same change records). `antara show`, `antara find` and conflict handles ship with Phase 3. `antara mcp` ships with Phase 4, and `antara apply` after the MVP.

## Open questions and risks

- **Binary name.** The project and command are both `antara`, from the Kannada word ಅಂತರ, meaning difference. It replaces the working name Rev, which clashed with the standard Unix `rev` command. Trademark, domain and GitHub name checks are still open.
- **Language.** Rust is recommended: SolidCraft and its kernel are Rust, KiCad parsers exist as crates, and BLAKE3, FastCDC and zstd have mature Rust libraries. STEP geometry needs OpenCascade (C++) bindings or a pure-Rust alternative.
- **Licence.** MIT or Apache-2.0 matches SolidCraft. Linking OpenCascade (LGPL-2.1 with exception) should be checked.
- **Git interop.** Import is planned. Should Antara also push a read-only mirror to Git hosting, so projects stay visible on GitHub?
- **Upstream cooperation.** Tangency Labs might accept a stable diff or merge API in `solidcraft-cli`; worth asking early.

- **Risk: KiCad format churn.** The schematic and board formats change each major release (date-stamped versions). Parsers must accept unknown tokens and round-trip them.
- **Risk: merge correctness.** A merge that opens but is electrically wrong is worse than a conflict. Post-merge ERC and DRC are required, not optional.
- **Risk: exact ZIP rebuild.** If SolidCraft or a ZIP library changes compression output, member-level dedupe falls back to whole-file chunking. Storage stays correct, just larger.

## Sources

KiCad [file formats](https://kicad.org/help/file-formats/) and [schematic format](https://dev-docs.kicad.org/en/file-formats/sexpr-schematic); SolidCraft [README](https://github.com/tangency-labs/solidcraft), [container spec](https://github.com/tangency-labs/solidcraft/blob/main/docs/design-container.md), [format history](https://github.com/tangency-labs/solidcraft/blob/main/crates/doc/src/format.rs); [ISO 10303-21](https://en.wikipedia.org/wiki/ISO_10303-21); [STEP persistent IDs](https://takuto-na.github.io/step-standards-explained/docs/persistent-ids); [Git LFS](https://docs.github.com/en/repositories/working-with-files/managing-large-files/about-git-large-file-storage); [Onshape collaboration](https://www.onshape.com/en/blog/under-the-hood-how-collaboration-works); [KiCad version control options](https://kicadversioncontrol.com/); [KiRI](https://github.com/leoheck/kiri); [KiCad-Diff](https://github.com/Gasman2014/KiCad-Diff); [AllSpice](https://www.allspice.io/post/ecad-version-control-what-your-schematic-history-needs-beyond-file-storage). Pages read on 2026-12-19.
