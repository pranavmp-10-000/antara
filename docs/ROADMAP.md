# Roadmap

Antara is built in ten phases after the skeleton. Each one ends with something you can run on a real project and a gate that must pass before the next phase starts. Phases 1 to 6 are the MVP: a local tool that stores hardware files well and explains what changed.

| Phase | You get | Needs installed | Status |
| --- | --- | --- | --- |
| 0. Skeleton | Building binary, CI, branch rules | Rust | Done |
| 1. Local history | Commit, branch and restore any file | Rust | Built |
| 2. Large files | Deduplicated storage, packs, benchmark | Rust, Git LFS | Built |
| 3. Schematic diff | "R12 value 10k to 4k7", net changes, BOM diff | KiCad 8+ | Built |
| 4. Board diff and history | Placement and routing diff, images, `log --item`, `blame` | KiCad 8+ | Built |
| 5. SolidCraft diff | Parameter and feature diff | SolidCraft | Built |
| 6. STEP diff and locks | Assembly and geometry diff, local locks | SolidCraft | Built |
| 7. KiCad merge | Object-level merge and `resolve` | KiCad 8+ | Next |
| 8. SolidCraft merge | Linked conflicts across parts and files | SolidCraft | |
| 9. Remotes | `serve`, `clone`, `push`, `pull`, shared locks | Rust | |
| 10. Adoption | Git import, MCP server, releases | varies | |

*Built* means the code and its automated tests are in; *Done* means the gate is also confirmed by hand.

Phases 3 and 5 only depend on phase 2, so SolidCraft can come before KiCad if that is more useful.

## Phase 1: Local history

**Build:** BLAKE3-addressed blobs, trees and commits, encoded as deterministic CBOR; atomic writes; the index; default ignores. Commands: `init`, `add`, `status`, `commit`, `log`, `show`, `branch`, `switch`, `restore`, `fsck`.

**Try it:**

```sh
cp -r <a real KiCad project> /tmp/try && cd /tmp/try
antara init && antara add . && antara commit -m "first"
antara switch -c experiment      # edit a file in KiCad, then:
antara status && antara add . && antara commit -m "edit"
antara switch main               # the edit is gone
antara switch experiment         # the edit is back
antara fsck
```

**Gate:**

- Every file comes back byte-identical, including empty files, binaries and non-ASCII names.
- `switch` refuses to overwrite uncommitted work.
- Killing `antara` during a commit never leaves a repository that `fsck` rejects.
- Golden tests pin the hash of each object type.

## Phase 2: Large files

**Build:** FastCDC chunking (64 KB average), zstd, pack files with an index, `gc`, a stat cache so `status` skips unchanged files, `diff --raw`, and a benchmark script.

**Try it:** commit a large STEP file, change a few bytes in the middle, commit again, and compare the size of `.antara/` before and after. Then run the benchmark on your own project.

**Gate:** on three open hardware repositories, checkout is byte-exact and Antara's store is smaller than Git with LFS. Plain packed Git is reported too (see [Changes from the design](#changes-from-the-design)). Results are in [benchmarks.md](benchmarks.md).

## Phase 3: Schematic diff

**Build:** the driver trait and change records; a `.kicad_sch` driver; netlist derivation across hierarchical sheets; severity classes. Commands: `diff`, `diff --json`, `diff --stat`, `diff --agent`, `bom diff`, `context`. `status` gains one-line summaries.

**Try it:** in KiCad, change a resistor value, move a symbol without changing its wiring, and connect one pin to a different net. `antara diff` should list the value and the net change, and fold the move into the hidden cosmetic count.

**Gate:**

- You review the diffs of 20 real commits and judge them correct.
- The derived netlist matches `kicad-cli sch export netlist` on every fixture.
- Every fixture survives parse and write unchanged, including tokens Antara does not know.

`scripts/netlists.sh <root.kicad_sch>` makes the second check on any other design.

## Phase 4: Board diff and history

**Build:** a `.kicad_pcb` driver with per-net routing summaries, zones and rules; `diff --visual` through `kicad-cli`; the history index behind `log --item`, `log --net` and `blame --item`; `index rebuild`.

**Try it:** move a connector and reroute one net, then run `antara diff`, `antara diff --visual` and `antara log --item J1`.

**Gate:** a 20 MB board diffs in under 2 s, or under 200 ms once parsed. Rebuilding the index gives the same answers as before. Measured results are in [benchmarks.md](benchmarks.md#diffing-boards).

## Phase 5: SolidCraft diff

**Build:** per-member chunking of `.sc` archives with byte-exact rebuild and a whole-file fallback; a driver for parameters, the feature timeline, sketches and joints; `diff --geometry` through `solidcraft-cli eval`.

**Try it:** change one parameter, reorder two features, save, and run `antara diff`. Then save again without editing: the diff should be empty.

**Gate:** every `.sc` fixture is restored byte-exact, and saving without an edit reports no design change. The share of archives that needed the fallback is measured and published. Results are in [benchmarks.md](benchmarks.md#solidcraft-archives).

## Phase 6: STEP diff and locks

**Build:** the assembly tree from product structure; a geometric fingerprint per solid; "no geometric change" detection; local `lock` and `unlock`.

**Try it:** export the same part to STEP twice and diff the two: Antara should report no geometric change. Then make a hole larger, export again, and check the volume difference that `antara diff --geometry` reports against your CAD tool. Lock the file with `antara lock`, and try to commit a change to it with another `--author`.

**Gate:** unchanged re-exports from at least two CAD tools report no change, and real edits are never reported as unchanged. Results are in [benchmarks.md](benchmarks.md#step-files).

**The MVP ends here.** Use Antara on a real project before starting on merge.

## Phase 7: KiCad merge

**Build:** three-way merge by object and field; direct, delete/modify, linked, order and uniqueness conflicts; `merge`, `merge --abort`, `resolve`; ERC and DRC on the result, reporting only new problems.

**Try it:** on one branch change R12's value, on another move a different part, and merge: it should be clean. Then change R12 to different values on both branches: you should get one conflict that `antara resolve` settles.

**Gate:**

- Every merged file in the test corpus opens in KiCad.
- The KiCad rows of the [worked examples](diff-and-merge.md#worked-examples) give the documented results.
- Merging in either direction finds the same conflicts, and no clean merge loses a change.

## Phase 8: SolidCraft merge

**Build:** merge by feature ID and field; the dependency graph for faces, sketches, parameters and joints, including links between files; rebuild and interference checks on the result.

**Try it:** on one branch change a hole's diameter, on another add a joint to that hole's face. The merge should stop with one linked conflict that names both changes.

**Gate:** all SolidCraft and STEP worked examples pass, and every merged design opens and evaluates in SolidCraft.

## Phase 9: Remotes

**Build:** `serve` over HTTP with authentication; `clone`, `fetch`, `push`, `pull`; content fetched on demand; an S3 backend; locks held on the server.

**Try it:** run `antara serve` on one machine, clone from another, and push from both. The second push should be refused until you pull. Lock a STEP file on one machine and check that the other cannot push a change to it.

**Gate:** cloning a 5 GB repository fetches under 5% of its content before checkout, and an interrupted push never damages the remote.

## Phase 10: Adoption

`import git` with LFS support, `mcp` for AI agents, and `release` with generated fabrication files. Later: `apply` for agent edits, a KiCad plugin, a web viewer and a public driver API. This order should follow what people ask for after the MVP.

## Changes from the design

Checks made on 2026-12-25 changed some details of the [design](design.md):

- **Smaller phases.** The design's six phases are split so that each can be tested on its own. `branch` moves from the merge phase to phase 1, because `switch` needs it. `blame --item` moves up to phase 4, where its index is built.
- **Benchmark against plain Git too.** The design says Git stores every version whole. That is true of loose objects and LFS, but packed Git stores deltas and may do well on KiCad text. The benchmark therefore reports both, even if Git wins.
- **STEP without OpenCascade.** Antara reads STEP files itself and compares the faces and edges of each body in space, to 1 nm (or a billionth of a coordinate, if that is more). Measurements alone are not enough: moving two holes apart by the same distance leaves volume, area, size and centre of mass as they were. `diff --geometry` adds the measurements of `solidcraft-cli`, which accepts STEP files; plain `diff` needs no other program.
- **What a STEP diff ignores:** the header, numbering and order of entities, people, dates and approvals, the stated accuracy, curves in the coordinates of a surface, the length of a vector that only gives a direction, and geometry that no shape uses. Data that Antara does not understand, such as tolerances, is compared as a whole, and a difference is reported by its type.
- **The same shape written in another way counts as a change,** for example a cylinder that became a spline or a face that was split. `--geometry` then tells whether anything measurable changed.
- **Locks are enforced by `commit`.** It refuses a change to a file that someone else locked. Any file can be locked. The owner is the author name, which nobody checks until there is a server.
- **KiCad 8 or newer.** ERC and DRC from the command line need it. Ubuntu 24.04 packages version 7, so use the KiCad PPA.
- **Exact `.sc` rebuild works, member by member.** Antara unpacks a member only if packing it again with one fixed encoder gives the same bytes, and stores it as it is otherwise, so there is no all-or-nothing fallback. The encoder (zlib-rs 0.6.8) is part of the stored format: its version is pinned, and a golden test guards its output. Any ZIP archive is stored this way, because the format of a file does not decide how it is stored.
- **Saved caches cost more than the design.** Checkout must be byte-exact, so the evaluated bodies and the picture that SolidCraft saves in each file are stored too. They are 94% to 99% of the store ([benchmarks](benchmarks.md#solidcraft-archives)).
- **SolidCraft documents are compared by structure, not by a list of known fields.** The format is at version 101 and gains fields every week. Every key becomes a field of some object, and a test changes each value of a design to check that it shows up. Across versions of the format, a setting that only one side has counts as metadata, as for KiCad.
- **Expressions are evaluated by Antara,** but only those it is sure about. For the others the expression is shown, and a parameter that uses a changed one is listed as "may have changed".
- **`diff --geometry` compares measurements, not shapes.** Equal volume, area, size, faces and centre of mass do not prove that nothing moved, so it says "no difference measured". If a feature fails, or the file leaves out bodies of linked designs, it says that it did not compare.
- **Blob records.** A blob stores the BLAKE3 of the whole file beside its chunk list, so that content can be compared even if chunking changes later. It does not store a detected format: the same bytes under two names must be one blob, so the format comes from the path when it is needed.
- **Differences between objects.** The design stores every chunk on its own. That kept 64 KB for the smallest edit, so `gc` now stores similar objects as differences and groups the rest. Addresses and commits are the same as before; only packs change. The layout version of a repository is now 3, and older ones are upgraded by the next command that writes.
- **`gc` keeps unreachable objects** unless it is told to `--prune`, because there is no other way back to a deleted branch yet.
- **KiCad chunks do not snap to items.** The design wants chunk boundaries at top-level S-expression items. Plain content-defined cuts met the phase 2 gate, so the store stays free of format knowledge.
- **Own KiCad parser.** `kiutils_sexpr` 0.1.1 and `kiutils_kicad` 0.3.0 read all 184 schematics and boards of the test corpus. Their lossless output is the saved input, though, so it proves nothing about the tree, they read the escape `\n` as the letter `n`, and they copy every token. Antara's parser keeps positions only and writes files back from the tree.
- **Drivers see whole snapshots.** A net runs through every sheet of a design, so a driver compares two states of all files, not two versions of one.
- **`diff` compares `HEAD` with the working copy**, staged or not. `--staged` compares `HEAD` with the index.
- **Board nets are compared like schematic nets,** from the pads, beside the routing of each net. A renamed net therefore does not show as copper that went and came.
- **Upgrading the file format is not a design change.** Settings that only exist on one side because KiCad added or moved them count as metadata. Boards from KiCad 4, 5, 6 and 7 were compared with the same boards saved by KiCad 10.
- **The history index is a file per commit** in `.antara/history`, written on commit and whenever an entry is missing.
- **SolidCraft backups.** Saving leaves a `.bak` file, so it joins the default ignores.

## Open decisions

| Decision | Needed by | Current lean |
| --- | --- | --- |
| Merge a schematic and its board as one unit or two | Phase 7 | Two files, plus a sync check |
| Whether joint offsets count as linked | Phase 8 | Only when the face disappears or its producer changes |
| Run validation locally or only in CI | Phase 7 | Locally, with a flag to skip |
| Offer a read-only Git mirror | Phase 10 | Decide from user demand |
