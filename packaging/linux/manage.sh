#!/usr/bin/env bash
# Per-user installation. Running this script never starts or enables the daemon.
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
[ "$(id -u)" -ne 0 ] || fail "Use a regular desktop account"
[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] || fail "Expected Linux x86_64"
prefix="$HOME/.local"
store="$prefix/share/wmcterm-distribution"
config="${XDG_CONFIG_HOME:-$HOME/.config}"
unit="$config/systemd/user/wmctermd.service"
release="$(cd -- "$(dirname -- "$0")" && pwd -P)"
[ "${1:-}" = --help ] && { echo "manage.sh install | upgrade BACKUP_DIRECTORY | install-service | uninstall"; exit 0; }
[ "$#" -gt 0 ] || fail "Use --help"
action="$1"
shift
[ ! -L "$store" ] && [ ! -L "$store/install.lock" ] || fail "Unsafe installation path"
mkdir -p -- "$store" "$prefix/bin"
exec 9>"$store/install.lock"
flock -n 9 || fail "Another install operation is active"

owned_link() { [ -L "$1" ] && [ "$(readlink -- "$1")" = "$2" ]; }
available_link() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        owned_link "$1" "$2" || fail "Existing unmanaged path: $1"
    fi
}
ensure_stopped() {
    if CONNECTED="$(systemctl --user show -p ActiveState --value wmctermd.service 2>/dev/null)"; then
        case "$CONNECTED" in active|activating|deactivating|reloading) fail "Stop wmctermd.service before changing its installation";; esac
    fi
    if [ -x "$prefix/bin/wmcterm" ] && "$prefix/bin/wmcterm" service status >/dev/null 2>&1; then
        fail "Stop the foreground wmctermd before changing its installation"
    fi
}

desktop="$prefix/share/applications/wmcterm.desktop"
icon="$prefix/share/icons/hicolor/256x256/apps/wmcterm.png"
for name in wmcterm wmctermd; do
    available_link "$prefix/bin/$name" "$store/current/bin/$name"
done
available_link "$desktop" "$store/current/share/applications/wmcterm.desktop"
available_link "$icon" "$store/current/share/icons/hicolor/256x256/apps/wmcterm.png"

case "$action" in
install|upgrade)
    if [ "$action" = install ]; then
        [ "$#" -eq 0 ] && [ ! -L "$store/current" ] || fail "An existing installation requires upgrade BACKUP_DIRECTORY"
    else
        [ "$#" -eq 1 ] && [ -L "$store/current" ] || fail "Use upgrade BACKUP_DIRECTORY on a managed installation"
        ensure_stopped
    fi
    [ ! -e "$store/current" ] || [ -L "$store/current" ] || fail "Unmanaged release pointer"
    (cd "$release" && sha256sum --check --strict SHA256SUMS)
    IFS= read -r build < "$release/BUILD_ID"
    [[ "$build" =~ ^[a-zA-Z0-9._-]+$ && "$build" != . && "$build" != .. ]] || fail "Invalid package build ID"
    terminal_version="$("$release/bin/wmcterm" --version)"
    daemon_version="$("$release/bin/wmctermd" --version)"
    [ "${terminal_version#wmcterm }" = "${daemon_version#wmctermd }" ] || fail "Package binary versions differ"
    if [ "$action" = upgrade ]; then
        "$store/current/bin/wmctermd" backup "$1"
    fi
    [ ! -L "$store/releases" ] || fail "Unsafe release storage"
    mkdir -p -- "$store/releases" "$(dirname "$desktop")" "$(dirname "$icon")"
    final="$store/releases/$build"
    stage="$(mktemp -d "$store/.stage.XXXXXXXX")"
    trap 'rm -rf -- "$stage"' EXIT
    if [ -d "$final" ]; then
        cmp -s "$release/SHA256SUMS" "$final/SHA256SUMS" || fail "Installed build ID has different contents"
        (cd "$final" && sha256sum --check --strict SHA256SUMS)
    else
        cp -a -- "$release/bin" "$release/share" "$release/BUILD_ID" "$release/SHA256SUMS" "$stage/"
        cp -- "$release/manage.sh" "$stage/manage.sh"
        chmod 0755 "$stage/manage.sh"
        (cd "$stage" && sha256sum --check --strict SHA256SUMS)
        mv -T -- "$stage" "$final"
    fi
    created=()
    link=$(mktemp -d "$store/.switch.XXXXXXXX")
    trap 'rc=$?; if [ "$rc" -ne 0 ]; then for path in "${created[@]}"; do rm -f -- "$path"; done; fi; rm -rf -- "$stage" "$link"' EXIT
    add_link() {
        if [ ! -L "$1" ]; then
            ln -s -- "$2" "$1"
            created+=("$1")
        fi
    }
    for name in wmcterm wmctermd; do
        add_link "$prefix/bin/$name" "$store/current/bin/$name"
    done
    add_link "$desktop" "$store/current/share/applications/wmcterm.desktop"
    add_link "$icon" "$store/current/share/icons/hicolor/256x256/apps/wmcterm.png"
    # Sibling rename is atomic even when the extracted archive is on another disk.
    ln -s -- "releases/$build" "$link/current"
    mv -Tf -- "$link/current" "$store/current"
    created=()
    printf '%s\n' "$terminal_version installed in $prefix/bin"
    ;;
install-service)
    [ "$#" -eq 0 ] && [ -x "$store/current/bin/wmctermd" ] || fail "Install the package first"
    available_link "$unit" "$store/current/share/systemd/wmctermd.service"
    mkdir -p -- "$(dirname "$unit")"
    linked=0
    if [ ! -L "$unit" ]; then
        ln -s -- "$store/current/share/systemd/wmctermd.service" "$unit"
        linked=1
    fi
    if ! systemctl --user daemon-reload; then
        if [ "$linked" -eq 1 ]; then rm -- "$unit"; fi
        fail "Systemd user manager reload failed"
    fi
    ;;
uninstall)
    [ "$#" -eq 0 ] || fail "Use uninstall"
    ensure_stopped
    if owned_link "$unit" "$store/current/share/systemd/wmctermd.service"; then
        if systemctl --user is-enabled --quiet wmctermd.service; then
            systemctl --user disable wmctermd.service
        fi
        rm -- "$unit"
        systemctl --user daemon-reload
    fi
    for name in wmcterm wmctermd; do
        if owned_link "$prefix/bin/$name" "$store/current/bin/$name"; then rm -- "$prefix/bin/$name"; fi
    done
    if owned_link "$desktop" "$store/current/share/applications/wmcterm.desktop"; then rm -- "$desktop"; fi
    if owned_link "$icon" "$store/current/share/icons/hicolor/256x256/apps/wmcterm.png"; then rm -- "$icon"; fi
    if [ -L "$store/current" ]; then rm -- "$store/current"; fi
    echo "Launchers removed. User data, authentication, service overrides and installed rollback builds retained."
    ;;
*) fail "Unknown action; use --help";;
esac
