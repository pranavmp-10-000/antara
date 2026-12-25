# Antara

Version control for hardware design files: KiCad, SolidCraft and STEP. Antara keeps Git's model (commits, branches, merges, remotes) and adds storage built for large binaries, plus diffs and merges that work on parts, nets and features instead of lines.

**Status: early development.** Local history works: commit, branch, switch and restore any file. Diffs and merges that understand designs come next; the [roadmap](docs/ROADMAP.md) lists each phase and how to try it. The storage format may still change.

The name is the Kannada word ಅಂತರ (*antara*), meaning difference.

## Build

Install [rustup](https://rustup.rs), then:

```sh
cargo run -p antara-cli -- --version
cargo test --workspace
```

## Use

```sh
antara init
antara add .
antara commit -m "first" --author "Asha <asha@example.com>"   # or set ANTARA_AUTHOR
antara switch -c experiment
antara status
```

Large files are split into chunks, so a small edit to a big STEP file costs kilobytes. `antara gc` packs the store ([benchmarks](docs/benchmarks.md)); `antara diff --raw` compares lines and bytes.

KiCad backups, caches and lock files are ignored by default. Add your own patterns to `.antaraignore`, in `.gitignore` syntax.

## Documentation

- [Roadmap](docs/ROADMAP.md): phases, test steps and exit gates
- [Design](docs/design.md): formats, storage, commands, agent interface
- [Diff and merge](docs/diff-and-merge.md): object model, change records, conflict detection
- [Benchmarks](docs/benchmarks.md): store size against Git and Git LFS
- [Contributing](CONTRIBUTING.md)

## License

Licensed under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same way unless you state otherwise.
