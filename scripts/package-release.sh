#!/usr/bin/env bash
set -euo pipefail
umask 022

project_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$project_root"

version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || { echo "Workspace version is missing" >&2; exit 1; }
deb_version="$version"
if [[ "$version" == *-* ]]; then deb_version="${version%%-*}~${version#*-}"; fi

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
    bwrap_version=0.13.1
    bwrap_source_digest=0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d
    bwrap_archive="${WMCTERM_BWRAP_SOURCE_ARCHIVE:?Set WMCTERM_BWRAP_SOURCE_ARCHIVE to the pinned upstream source archive}"
    printf '%s  %s\n' "$bwrap_source_digest" "$bwrap_archive" | sha256sum --check --strict
    tar -xJf "$bwrap_archive" -C "$staging"
    bwrap_source="$staging/bubblewrap-$bwrap_version"
    meson setup --buildtype=release -Dman=disabled -Dbash_completion=disabled \
        -Dzsh_completion=disabled -Dselinux=enabled -Dpython=/usr/bin/python3 \
        "$staging/bwrap-build" "$bwrap_source"
    meson compile -C "$staging/bwrap-build" bwrap
    strip --strip-unneeded "$staging/bwrap-build/bwrap"
    WMCTERM_BWRAP_SHA256="$(sha256sum "$staging/bwrap-build/bwrap" | cut -d ' ' -f 1)" \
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
    install -m 0755 "$staging/bwrap-build/bwrap" "$payload/bin/wmcterm-bwrap"
    install -m 0755 packaging/linux/manage.sh "$payload/manage.sh"
    install -m 0644 packaging/linux/wmcterm.desktop "$payload/share/applications/wmcterm.desktop"
    install -m 0644 assets/icons/256x256.png "$payload/share/icons/hicolor/256x256/apps/wmcterm.png"
    install -m 0644 packaging/linux/wmctermd.service "$payload/share/systemd/wmctermd.service"
    install -m 0644 packaging/linux/copyright packaging/linux/RELEASE-NOTES.md CHANGELOG.md README.md Cargo.lock LICENSE-MIT LICENSE-APACHE "$payload/share/doc/wmcterm/"
    audit_document="docs/linux-v$version-release-audit.md"
    if [ -f "$audit_document" ]; then
        install -Dm 0644 "$audit_document" "$payload/share/doc/wmcterm/$audit_document"
    fi
    install -m 0644 vendor/libghostty-vt-sys/LICENSE "$payload/share/doc/wmcterm/libghostty-vt-sys.LICENSE"
    install -m 0644 vendor/portable-pty/LICENSE.md "$payload/share/doc/wmcterm/portable-pty.LICENSE"
    install -m 0644 assets/fonts/MapleMonoNormal-NF-unhinted/LICENSE.txt "$payload/share/doc/wmcterm/Maple-Mono.LICENSE"
    cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu |
        python3 scripts/release-license-inventory.py "$payload/share/doc/wmcterm"
    ghostty_pin="$(sed -n 's/^const GHOSTTY_COMMIT: &str = "\([^"]*\)";/\1/p' vendor/libghostty-vt-sys/build.rs)"
    install -m 0644 packaging/linux/ghostty.LICENSE "$payload/share/doc/wmcterm/Ghostty.LICENSE"
    printf '%s\n' "$ghostty_pin" > "$payload/share/doc/wmcterm/Ghostty-revision"
    install -m 0644 vendor/libghostty-vt-sys/patches/ghostty-GHSA-w9q4-5jvv-mcv4.patch "$payload/share/doc/wmcterm/"
    install -Dm 0644 "$bwrap_source/COPYING" "$payload/share/doc/wmcterm/bubblewrap/COPYING"
    install -m 0644 "$bwrap_source/COPYING.LIB" "$bwrap_source/LICENSE" "$payload/share/doc/wmcterm/bubblewrap/"
    install -m 0644 "$bwrap_archive" "$payload/share/doc/wmcterm/bubblewrap/bubblewrap-$bwrap_version.tar.xz"
    bwrap_dependencies="$(readelf -d "$payload/bin/wmcterm-bwrap")"
    if [[ "$bwrap_dependencies" != *libcap.so* ]]; then
        libcap_notice="${WMCTERM_LIBCAP_COPYRIGHT:-/usr/share/doc/libcap-dev/copyright}"
        install -m 0644 "$libcap_notice" "$payload/share/doc/wmcterm/bubblewrap/libcap.copyright"
    fi
    {
        printf 'Bubblewrap %s LGPL-2.1-or-later\n' "$bwrap_version"
        printf 'https://github.com/containers/bubblewrap/releases/tag/v%s\n' "$bwrap_version"
        printf '%s  bubblewrap-%s.tar.xz\n' "$bwrap_source_digest" "$bwrap_version"
        printf 'Build libcap %s\n' "$(pkg-config --modversion libcap)"
        (cd "$payload/bin" && sha256sum wmcterm-bwrap)
    } > "$payload/share/doc/wmcterm/bubblewrap/PROVENANCE"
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
    chmod 0644 "$deb_root/usr/lib/systemd/user/wmctermd.service"
    rm -- "$deb_root/usr/share/systemd/wmctermd.service"
    cat >"$deb_root/DEBIAN/control" <<CONTROL
Package: wmcterm
Version: $deb_version
Section: utils
Priority: optional
Architecture: amd64
Installed-Size: $(du -sk "$deb_root/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, libcap2, libselinux1, python3
Recommends: git, libnotify-bin, xdg-utils
Maintainer: wmcterm contributors
Description: GPU terminal workspace and local orchestration service
CONTROL
    (cd "$deb_root" && find usr -type f -print0 | LC_ALL=C sort -z | xargs -0 md5sum > DEBIAN/md5sums)
    dpkg-deb --root-owner-group --build "$deb_root" "$dist_dir/wmcterm_${id}_amd64.deb"
    (cd "$dist_dir" && sha256sum "wmcterm_${id}_amd64.deb" > "wmcterm_${id}_amd64.deb.sha256")
    {
        printf 'Workspace %s\nDebian %s\nCommit %s\n\n' "$version" "$deb_version" "$commit"
        printf '%s\n' 'User archive files'
        tar -tzf "$archive"
        printf '\n%s\n' 'Debian files and modes'
        dpkg-deb -c "$dist_dir/wmcterm_${id}_amd64.deb"
    } > "$dist_dir/wmcterm-$id-linux-x86_64.files.txt"
fi

[ "$mode" != --linux ] || exit 0
echo "Building Windows x86_64 release binary"
cargo build --release --target x86_64-pc-windows-gnu \
    --bin wmcterm --bin wmcterm-gui
x86_64-w64-mingw32-strip target/x86_64-pc-windows-gnu/release/wmcterm.exe
x86_64-w64-mingw32-strip target/x86_64-pc-windows-gnu/release/wmcterm-gui.exe

makensis \
    -DVERSION="$version" \
    -DPRODUCT_VERSION="${version%%-*}.0" \
    -DSOURCE_EXE="$project_root/target/x86_64-pc-windows-gnu/release/wmcterm.exe" \
    -DSOURCE_GUI_EXE="$project_root/target/x86_64-pc-windows-gnu/release/wmcterm-gui.exe" \
    -DPRODUCT_ICON="$project_root/assets/icons/icon.ico" \
    -DOUTPUT_FILE="$dist_dir/wmcterm-${version}-windows-x86_64-setup.exe" \
    packaging/windows/wmcterm.nsi

ls -lh "$dist_dir/wmcterm-${version}-windows-x86_64-setup.exe"
