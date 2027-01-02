# Antara

Version control for hardware design files: KiCad, SolidCraft and STEP. Antara keeps Git's model (commits, branches, merges, remotes) and adds storage built for large binaries, plus diffs and merges that work on parts, nets and features instead of lines.

**Status: early development.** Local history works for any file, and Antara explains changes to KiCad schematics and boards, SolidCraft designs and STEP files. Merging comes next; the [roadmap](docs/ROADMAP.md) lists each phase and how to try it. The storage format may still change.

The name is the Kannada word ಅಂತರ (*antara*), meaning difference.

## Build

Install [rustup](https://rustup.rs), then:

```sh
cargo run -p antara-cli -- --version
cargo test --workspace
```

For Ubuntu 22.04 or newer on amd64, every push to `main` also builds a package: open the latest run of [Debian package](https://github.com/pranavmp-10-000/antara/actions/workflows/deb.yml), download `antara-deb-amd64`, unpack it and run `sudo apt install ./antara_*_amd64.deb`. `scripts/deb.sh` builds the same package with Docker.

## Use

```sh
antara init
antara add .
antara commit -m "first" --author "Asha <asha@example.com>"   # or set ANTARA_AUTHOR
antara switch -c experiment
antara status
```

Edit a schematic or board in KiCad, then:

```sh
antara diff                  # R12 value 10k → 4k7, net SDA +U3.5
antara diff --item R12       # one part and its nets
antara diff --visual         # before, after and overlay images; needs kicad-cli 8+
antara bom diff main~3 main  # parts and quantities
antara status                # one line for each changed file
antara log --item J1         # every commit that changed J1
antara log --net USB_D+      # the same for a net and its routing
antara blame main.kicad_pcb --item J1   # who last changed each field
```

If `kicad-cli` is not on `PATH`, set `ANTARA_KICAD_CLI` to it. Moved symbols and redrawn wires are only counted; `--all` lists them. `--json` gives every record to programs, and `--agent` one short line per change to AI agents.

Large files are split into chunks, so a small edit to a big STEP file costs kilobytes. `antara gc` packs the store and keeps old versions as differences ([benchmarks](docs/benchmarks.md)); `antara diff --raw` compares lines and bytes.

SolidCraft designs work the same way: `antara diff` lists parameters with what follows from them, features, sketches, components and joints. `antara diff --geometry` also measures the bodies of both versions with `solidcraft-cli`; set `ANTARA_SOLIDCRAFT_CLI` if it is not on `PATH`.

For STEP files, `antara diff` lists parts that came, went or moved, and bodies whose shape changed. It compares the geometry itself, so a file that was only exported again shows "no geometric change". `--geometry` adds volumes and areas, here too with `solidcraft-cli`.

STEP files cannot be merged, so lock one while you work on it:

```sh
antara lock frame.step       # nobody else can commit a change to it
antara lock                  # list the locks
antara unlock frame.step     # --force for a lock of someone else
```

Locks are local to a repository until remotes exist: they help people, scripts and agents that share one working copy. The owner is `ANTARA_AUTHOR`.

KiCad backups, caches, lock files and per-user view state (`*.kicad_prl`) are ignored by default. Add your own patterns to `.antaraignore`, in `.gitignore` syntax; `!pattern` includes files that are ignored by default.

A file that is already tracked stays tracked. To stop tracking a `.kicad_prl` file, delete it and commit that; KiCad writes a new one, which is then ignored. Before you switch to an older commit that still tracks the file, delete it again: `switch` does not overwrite it, although `status` does not list it.

## Documentation

- [Roadmap](docs/ROADMAP.md): phases, test steps and exit gates
- [Design](docs/design.md): formats, storage, commands, agent interface
- [Diff and merge](docs/diff-and-merge.md): object model, change records, conflict detection
- [Benchmarks](docs/benchmarks.md): store size against Git and Git LFS
- [Contributing](CONTRIBUTING.md)

## License

Licensed under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same way unless you state otherwise.
