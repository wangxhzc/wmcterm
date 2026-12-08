#!/usr/bin/env bash
set -euo pipefail

project_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$project_root"

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
if [ -z "$version" ]; then
    version="0.1.0"
fi

mode="${1:---all}"
case "$mode" in --all|--linux|--windows) ;; *) echo "Usage: $0 [--linux|--windows|--all]" >&2; exit 2;; esac
dist_dir="${WMCTERM_DIST_DIR:-$project_root/target/dist}"
mkdir -p "$dist_dir"
dist_dir="$(cd "$dist_dir" && pwd -P)"

if [ "$mode" != --windows ]; then
    staging="$(mktemp -d)"
    trap 'rm -rf -- "$staging"' EXIT
    echo "Building Linux x86_64 release binaries"
    [ "$(uname -s)/$(uname -m)" = Linux/x86_64 ] || { echo "Linux packaging requires an x86_64 Linux build host" >&2; exit 1; }
    cargo build --locked --release \
        -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd
    commit="$(git rev-parse --short=12 HEAD)"
    if [ -n "$(git status --porcelain)" ]; then commit="$commit-dirty"; fi
    id="$version-$commit"
    payload="$staging/wmcterm-$id"
    install -d "$payload/bin" "$payload/share/applications" "$payload/share/icons/hicolor/256x256/apps" \
        "$payload/share/systemd" "$payload/share/doc/wmcterm" "$payload/share/wmcterm"
    for name in wmcterm wmctermd; do
        install -m 0755 "${CARGO_TARGET_DIR:-target}/release/$name" "$payload/bin/$name"
        strip --strip-unneeded "$payload/bin/$name"
    done
    install -m 0755 packaging/linux/manage.sh "$payload/manage.sh"
    install -m 0644 packaging/linux/wmcterm.desktop "$payload/share/applications/wmcterm.desktop"
    install -m 0644 assets/icons/256x256.png "$payload/share/icons/hicolor/256x256/apps/wmcterm.png"
    install -m 0644 packaging/linux/wmctermd.service "$payload/share/systemd/wmctermd.service"
    install -m 0644 packaging/linux/copyright packaging/linux/RELEASE-NOTES.md README.md Cargo.lock "$payload/share/doc/wmcterm/"
    install -m 0644 vendor/libghostty-vt-sys/LICENSE "$payload/share/doc/wmcterm/libghostty-vt-sys.LICENSE"
    install -m 0644 vendor/portable-pty/LICENSE.md "$payload/share/doc/wmcterm/portable-pty.LICENSE"
    install -m 0644 integrations/skills/wmcterm/SKILL.md "$payload/share/wmcterm/SKILL.md"
    install -m 0755 scripts/update-agent-integration.sh "$payload/share/wmcterm/update-agent-integration"
    printf '%s\n' "$id" > "$payload/BUILD_ID"
    (cd "$payload" && find bin share -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum > SHA256SUMS &&
        sha256sum BUILD_ID manage.sh >> SHA256SUMS)
    archive="$dist_dir/wmcterm-$id-linux-x86_64.tar.gz"
    tar --sort=name --owner=0 --group=0 --numeric-owner -C "$staging" -czf "$archive" "$(basename "$payload")"
    (cd "$dist_dir" && sha256sum "$(basename "$archive")" > "$(basename "$archive").sha256")
    echo "$archive"

    # Build the existing Debian layout from the same verified binaries.
    deb_root="$staging/deb"
    install -d "$deb_root/DEBIAN" "$deb_root/usr/lib/systemd/user"
    cp -a "$payload/bin" "$payload/share" "$deb_root/usr/"
    install -d "$deb_root/usr/lib/wmcterm"
    install -m 0755 scripts/update-agent-integration.sh "$deb_root/usr/lib/wmcterm/update-agent-integration"
    sed 's|%h/.local/bin/|/usr/bin/|g' "$payload/share/systemd/wmctermd.service" > "$deb_root/usr/lib/systemd/user/wmctermd.service"
    rm -- "$deb_root/usr/share/systemd/wmctermd.service"
    cat >"$deb_root/DEBIAN/control" <<CONTROL
Package: wmcterm
Version: $version
Section: utils
Priority: optional
Architecture: amd64
Installed-Size: $(du -sk "$deb_root/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, python3
Recommends: git, bubblewrap, libnotify-bin, xdg-utils
Maintainer: wmcterm contributors
Description: GPU terminal workspace and local orchestration service
CONTROL
    dpkg-deb --root-owner-group --build "$deb_root" "$dist_dir/wmcterm_${id}_amd64.deb"
    (cd "$dist_dir" && sha256sum "wmcterm_${id}_amd64.deb" > "wmcterm_${id}_amd64.deb.sha256")
fi

[ "$mode" != --linux ] || exit 0
echo "Building Windows x86_64 release binary"
cargo build --release --target x86_64-pc-windows-gnu \
    --bin wmcterm --bin wmcterm-gui
x86_64-w64-mingw32-strip target/x86_64-pc-windows-gnu/release/wmcterm.exe
x86_64-w64-mingw32-strip target/x86_64-pc-windows-gnu/release/wmcterm-gui.exe

makensis \
    -DVERSION="$version" \
    -DSOURCE_EXE="$project_root/target/x86_64-pc-windows-gnu/release/wmcterm.exe" \
    -DSOURCE_GUI_EXE="$project_root/target/x86_64-pc-windows-gnu/release/wmcterm-gui.exe" \
    -DPRODUCT_ICON="$project_root/assets/icons/icon.ico" \
    -DOUTPUT_FILE="$dist_dir/wmcterm-${version}-windows-x86_64-setup.exe" \
    packaging/windows/wmcterm.nsi

ls -lh "$dist_dir/wmcterm-${version}-windows-x86_64-setup.exe"
