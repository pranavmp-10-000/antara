# CLAUDE.md

Antara is a version control system for hardware design files (KiCad, SolidCraft, STEP), written in Rust. The binary is `antara`; repository data lives in `.antara/`.

Read `docs/ROADMAP.md` before starting work: it sets the current phase and overrides the design docs where they differ. `docs/design.md` and `docs/diff-and-merge.md` hold the full design. Follow `CONTRIBUTING.md`, especially its stored-data rules.

## Commands

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p antara-cli -- <args>
scripts/test.sh    # the CI checks in an Ubuntu container; needs only Docker
```

## Working rules

- Stay within the current phase. Do not start the next one until the user has tested this one and confirmed its gate.
- Never commit to `main`. Use a topic branch and open a PR; the user merges.
- End each phase PR with the exact commands the user can run to test it.
- Report benchmark results as measured, including when Antara loses.
