#!/usr/bin/env bash
# Runs inside the Ubuntu container that scripts/deb.sh starts: writes the package to /out.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl dpkg-dev gcc jq libc6-dev >/dev/null

# Rustup installs the version that rust-toolchain.toml names.
export CARGO_HOME=/build/cargo RUSTUP_HOME=/build/rustup CARGO_TARGET_DIR=/build/target
export PATH="$CARGO_HOME/bin:$PATH"
curl --proto '=https' -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
cd /src
rustup toolchain install
cargo build --release --locked -p antara-cli

pkg=/build/pkg
doc="$pkg/usr/share/doc/antara"
install -Dm755 -s "$CARGO_TARGET_DIR/release/antara" "$pkg/usr/bin/antara"
install -Dm644 README.md "$doc/README.md"
{
  printf 'Antara\nSource: https://github.com/pranavmp-10-000/antara\n'
  printf 'Licensed under either the MIT license or the Apache License 2.0, at your option.\n'
  printf '\n===== LICENSE-MIT =====\n\n' && cat LICENSE-MIT
  printf '\nThe Apache License 2.0 is in /usr/share/common-licenses/Apache-2.0.\n'
  printf '\nThe program contains the libraries below, each under its own license.\n'
  # Everything that the build can use on this platform, with the notices it comes with.
  cargo metadata --format-version 1 --locked --filter-platform x86_64-unknown-linux-gnu |
    jq -r '.packages[] | select(.source) | [.name, .version, .license // "", .manifest_path] | @tsv' |
    sort | while IFS=$'\t' read -r name version license manifest; do
      printf '\n===== %s %s (%s) =====\n' "$name" "$version" "$license"
      find "$(dirname "$manifest")" -maxdepth 2 -type f \
        \( -iname 'license*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) |
        sort | while read -r file; do printf '\n' && cat "$file"; done
    done
} >"$doc/copyright"

# Finds the libraries that the program needs, and their versions.
mkdir -p /build/shlibs/debian
cd /build/shlibs
printf 'Source: antara\n\nPackage: antara\nArchitecture: amd64\n' >debian/control
depends="$(dpkg-shlibdeps -O "$pkg/usr/bin/antara" | sed -n 's/^shlibs:Depends=//p')"
[[ -n "$depends" ]] || { echo "no dependencies found" >&2; exit 1; }

mkdir "$pkg/DEBIAN"
cat >"$pkg/DEBIAN/control" <<CONTROL
Package: antara
Version: $VERSION
Architecture: amd64
Maintainer: Pranav MP <pranavmp-10-000@users.noreply.github.com>
Installed-Size: $(du -k --apparent-size -s "$pkg/usr" | cut -f1)
Depends: $depends
Section: vcs
Priority: optional
Homepage: https://github.com/pranavmp-10-000/antara
Description: version control for hardware design files
 Antara stores KiCad, SolidCraft and STEP files with their history, and
 explains what changed in terms of parts, nets and features.
CONTROL
deb="/out/antara_${VERSION}_amd64.deb"
dpkg-deb --root-owner-group --build "$pkg" "$deb"
chown "$OWNER" "$deb"
dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"
