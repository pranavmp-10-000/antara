# Benchmarks

## Store size

Measured with `scripts/benchmark.sh` on 2026-12-25 (12 threads, local SSD, zstd level 3 on commit and 19 in `gc`). Each run replays 20 commits, spread evenly over the repository's history, into three stores and packs each one. In the *git + lfs* store, CAD, image, PDF and archive files are in LFS and KiCad's text files are in Git, as is usual.

Store size in MB after packing; the smallest is bold:

| Repository | Directory | Antara | Git + LFS | Git | Git, `gc --aggressive` |
| --- | --- | --- | --- | --- | --- |
| [OLIMEX/ESP32-POE](https://github.com/OLIMEX/ESP32-POE) `a48aefca61` | all | **27.4** | 92.6 | 31.2 | 31.0 |
| [OLIMEX/ESP32-GATEWAY](https://github.com/OLIMEX/ESP32-GATEWAY) `d45c9bc812` | all | **26.5** | 49.5 | 30.5 | 27.8 |
| [TheRobotStudio/SO-ARM100](https://github.com/TheRobotStudio/SO-ARM100) (LeRobot arm) `141aea7bca` | all | **128.9** | 450.5 | 156.6 | 151.6 |
| [OLIMEX/ESP32-EVB](https://github.com/OLIMEX/ESP32-EVB) `a3ec2f4481` | all | **48.0** | 99.6 | 77.6 | 77.2 |
| [greatscottgadgets/hackrf](https://github.com/greatscottgadgets/hackrf) `6166455ade` | `hardware` | **11.4** | 12.5 | 12.4 | 12.2 |

Every one of the 100 revisions came back byte-exact.

**What this shows.** Antara is the smallest on all five, by 5% (GATEWAY) to 38% (EVB) against the better of the two Git columns. Two things make the difference, both in `antara gc`:

- **Differences.** An object that is like another one is stored as its difference from it. Antara looks at the same place in neighbouring versions of the file, and compares sketches of the content, which also finds a board that was copied to a folder for its next revision. This alone took ESP32-EVB from 91.5 to 53.9 MB.
- **Groups.** What has nothing to build on is compressed together with its neighbours, 4 MB at a time, instead of 64 KB. This saves another 2 to 12%.

The newest version of a file stays whole, and older ones are at most 16 steps away from a whole one. For 60 versions of a 2.8 MB board with a few edits each, the store went from 4.8 to 0.53 MB; the newest version took 8 ms to restore and the oldest 24 ms.

**Before `gc`,** new objects are only compressed one by one. The stores then are 3% to 130% larger than after it, so run it now and then.

**Time.** `gc` took 3 to 23 s, against 1 to 28 s for Git, and up to 0.7 GB of memory. Later runs leave finished packs of 32 MB or more alone. Antara took 4 to 19 s to commit the 20 revisions, Git 1 to 13 s and Git with LFS 1 to 10 s; Antara syncs every write to disk.

**Tried without success.** Chains of 50 steps, eight candidates for a base and zstd level 22 each changed the size by less than 0.3%. Differences from two bases at once would save 0.5% to 3%, but reading an object could then take a whole tree of others.

Run it on your own project:

```sh
cargo build --release
scripts/benchmark.sh <git-repo> [<directory-in-repo>]
```

## SolidCraft archives

A `.sc` file is a ZIP archive. Antara stores its members unpacked if it can pack them again to the same bytes. Measured on 2026-12-25 on the 649 archives in the [SolidCraft repository](https://github.com/tangency-labs/solidcraft), saved by many versions from 0.45 to 0.71:

| | Archives |
| --- | --- |
| All members can be unpacked | 644 (99.2%) |
| At least one member has to stay packed | 5 (0.8%) |
| Come back byte-exact | 649 |

Stored together, they take 25.7 MB, against 37.7 MB as whole archives. The encoder gave the same bytes on x86-64 with and without SIMD, ARM64 and big-endian PowerPC (the last three emulated).

Store size in MB after packing, for designs that were edited and saved with `solidcraft-cli` 0.72.0 (made for this test, not real projects):

| Design | Saves | All files | Antara | Antara, whole archives | Git + LFS | Git |
| --- | --- | --- | --- | --- | --- | --- |
| Raspberry Pi case, parameters | 13 | 2.5 | **0.6** | 1.4 | 2.5 | 1.5 |
| Wheel with 31 spokes, radii | 11 | 8.3 | **2.9** | 6.6 | 7.7 | 6.6 |
| Plate with an imported STEP file | 7 | 13.2 | **3.8** | 6.3 | 13.2 | 9.3 |

**What it costs.** Adding and committing a whole history takes 1.0 to 1.3 s instead of 0.4 to 1.0 s. For large files most of that is `add`, which packs each member again to check that it gives the same bytes; for the largest file, 1.9 MB that unpack to 7.4 MB, that is about 80 ms. `gc` takes 0.9 to 2.0 s instead of 0.1 to 0.2 s, because it has more to compress. `commit` takes 0.1 s more over a history, because it reads and compares the designs. And most of what is stored is not the design: without the evaluated bodies and pictures that SolidCraft saves in each file, the three stores would take 0.015, 0.008 and 0.22 MB. Antara cannot leave them out, because a file must come back exactly.

**Saving without an edit.** SolidCraft 0.72.0 opened and saved each design in its repository, twice:

| | Designs | Reported as a design change |
| --- | --- | --- |
| Saved again by the same version | 674 | 0 |
| First save, mostly from older versions | 676 | 40 |

In the second row, 15 designs link to another file by a relative path, which changed because the copy was in another directory. In the others, SolidCraft rewrote a value when it upgraded the file, such as the name of a body from `Body1` to `Body1 (2)`.

## Diffing boards

`antara diff` after moving one footprint and one track, on the largest boards of the KiCad 10 demos. *First* parses both versions; *again* uses the parsed forms that the first run kept.

| Board | Size | First | Again | Peak memory, first |
| --- | --- | --- | --- | --- |
| `jetson-agx-thor-baseboard` | 85 MB | 1.49 s | 0.14 s | 1.1 GB |
| `vme-wren` | 70 MB | 0.95 s | 0.15 s | 0.7 GB |

The gate of phase 4 is 2 s and 0.2 s for a board of 20 MB.

## STEP files

**Exporting again.** Measured on 2026-12-30 on the 119 STEP files in the [SolidCraft repository](https://github.com/tangency-labs/solidcraft) `29ae86b186`, most of them small and many deliberately malformed. Each was opened with a CAD kernel and exported from there; the second file of each row was compared with the first. OpenCascade 8.0.1, the kernel of FreeCAD, KiCad and CadQuery, stands for those programs; they were not tested themselves. It opened and exported 83 of the files with the script used.

| Second file | Files | Reported as a change |
| --- | --- | --- |
| Original with other numbers and in another order | 119 | 0 |
| SolidCraft 0.72.0, exported twice | 119 | 0 |
| OpenCascade, exported twice | 83 | 0 |
| OpenCascade, its own export opened and exported again | 83 | 8 |
| SolidCraft, its own export opened and exported again | 119 | 119 |

In the fourth row, OpenCascade split or merged faces of two files and lost or rewrote annotations in two. In the other four it wrote the same curve in another form, such as a closed spline with more knots, which Antara cannot tell from an edit. In the last row, SolidCraft puts what it opens into a new component named after the file, and Antara reports that component.

**Edits.** A test changes the coordinates of every corner and spline point, and every radius, of two files by 0.001, one at a time: each is reported. `solidcraft-cli` alone finds no difference if two holes move apart by the same distance; the diff does.

**Speed.** `antara diff` on a file of 113 MB with 3500 bodies (made for this test, copies of one plate), after one of them got holes that are 0.002 mm wider. Median of seven runs on 2026-12-30; *again* uses what the first run kept.

| First | Again | Peak memory, first |
| --- | --- | --- |
| 2.2 s | 0.3 s | 0.4 GB |
