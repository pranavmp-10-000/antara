# Contributing

## Setup

Install [rustup](https://rustup.rs), clone the repo, then turn on the hooks:

```sh
git config core.hooksPath .githooks
```

The hooks check formatting and the commit message on commit, and run Clippy and the tests on push.

## Run the checks in Docker

With Docker installed you can run the CI checks on Ubuntu 24.04 without installing Rust:

```sh
scripts/test.sh          # lint, test and deny
scripts/test.sh test     # only the tests
```

The first run builds the image. Each checkout keeps its build cache in its own `antara-test-cache-…` Docker volume, and the source is mounted read-only.

## Branches and pull requests

- `main` only changes through pull requests. GitHub blocks direct pushes, force-pushes and deletion.
- Name branches `<type>/<short-description>`: `feature/`, `fix/`, `docs/`, `refactor/`, `test/` or `chore/`.
- The `lint`, `test`, `deny` and `pr-title` checks must pass, the branch must be up to date with `main`, and review threads must be resolved.
- PRs are squash-merged, so the PR title becomes the commit. Write it as a [Conventional Commit](https://www.conventionalcommits.org): `feat(store): add chunked blobs`.
- Approvals are not required while there is one maintainer, because GitHub does not let authors approve their own PRs. Raise `required_approving_review_count` to 1 when a second maintainer joins.

The rules live in `.github/rulesets/`. GitHub does not read these files; after changing one, apply it with `gh api`.

## Code

- Dependencies point one way: `antara-cli` → format drivers → `antara-core`. The core never depends on a format or on the terminal.
- Library code returns errors; it does not panic on bad input. `unsafe` is forbidden.
- Every file Antara parses is untrusted: bound sizes, depth and counts.
- New dependencies need a permissive licence (see `deny.toml`) and a reason in the PR.

## Stored data

These rules protect users' repositories:

- Checkout returns the exact bytes that were committed.
- Committed objects are never rewritten. New fields get new keys, and retired keys are never reused.
- Golden tests pin the hash of each stored object type. If one fails, the format changed: do not simply update the expected value.
- A merge never writes a file its CAD or EDA tool cannot open.

## Fixtures

Put them under a `fixtures/` directory, which keeps exact bytes. Only add files whose licence allows redistribution, and record the source and licence beside them.
