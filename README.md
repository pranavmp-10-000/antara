# Antara

Version control for hardware design files: KiCad, SolidCraft and STEP. Antara keeps Git's model (commits, branches, merges, remotes) and adds storage built for large binaries, plus diffs and merges that work on parts, nets and features instead of lines.

**Status: early development.** Only the project skeleton exists; there is nothing to use yet. The [roadmap](docs/ROADMAP.md) lists each phase and how to try it.

The name is the Kannada word ಅಂತರ (*antara*), meaning difference.

## Build

Install [rustup](https://rustup.rs), then:

```sh
cargo run -p antara-cli -- --version
cargo test --workspace
```

## Documentation

- [Roadmap](docs/ROADMAP.md): phases, test steps and exit gates
- [Design](docs/design.md): formats, storage, commands, agent interface
- [Diff and merge](docs/diff-and-merge.md): object model, change records, conflict detection
- [Contributing](CONTRIBUTING.md)

## License

Licensed under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. Contributions are dual-licensed the same way unless you state otherwise.
