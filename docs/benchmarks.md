# Benchmarks

## Store size

Measured with `scripts/benchmark.sh` on 2026-12-25 (12 threads, local SSD, zstd level 3 on commit and 19 in `gc`). Each run replays 20 commits, spread evenly over the repository's history, into three stores and packs each one. In the *git + lfs* store, CAD, image, PDF and archive files are in LFS and KiCad's text files are in Git, as is usual.

Store size in MB after packing; the smallest is bold:

| Repository | Directory | Antara | Git + LFS | Git |
| --- | --- | --- | --- | --- |
| [OLIMEX/ESP32-POE](https://github.com/OLIMEX/ESP32-POE) `a48aefca61` | all | 36.5 | 92.6 | **31.2** |
| [OLIMEX/ESP32-GATEWAY](https://github.com/OLIMEX/ESP32-GATEWAY) `d45c9bc812` | all | **28.9** | 49.5 | 30.4 |
| [TheRobotStudio/SO-ARM100](https://github.com/TheRobotStudio/SO-ARM100) (LeRobot arm) `141aea7bca` | all | **146.1** | 450.5 | 156.6 |
| [OLIMEX/ESP32-EVB](https://github.com/OLIMEX/ESP32-EVB) `a3ec2f4481` | all | 91.5 | 99.6 | **77.5** |
| [greatscottgadgets/hackrf](https://github.com/greatscottgadgets/hackrf) `6166455ade` | `hardware` | 12.9 | 12.5 | **12.4** |

Every one of the 100 revisions came back byte-exact.

**What this shows.** Antara is smaller than Git with LFS on four of the five and 3% larger on HackRF, which is almost only KiCad text. Plain packed Git is smaller than Antara on three of the five: it stores a small edit as a delta, while Antara stores the whole 64 KB chunk around it. Antara does best where large CAD files dominate.

**Time.** Antara was slower than both to commit in most runs (10 to 35 s for the 20 commits, against 1 to 17 s). It syncs every write to disk, so this varies a lot with the disk and with what else is running. Its `gc` took 2 to 14 s.

Run it on your own project:

```sh
cargo build --release
scripts/benchmark.sh <git-repo> [<directory-in-repo>]
```

## Diffing boards

`antara diff` after moving one footprint and one track, on the largest boards of the KiCad 10 demos. *First* parses both versions; *again* uses the parsed forms that the first run kept.

| Board | Size | First | Again | Peak memory, first |
| --- | --- | --- | --- | --- |
| `jetson-agx-thor-baseboard` | 85 MB | 1.41 s | 0.13 s | 1.1 GB |
| `vme-wren` | 70 MB | 0.95 s | 0.15 s | 0.7 GB |

The gate of phase 4 is 2 s and 0.2 s for a board of 20 MB.
