#!/usr/bin/env bash
# Exercise dpkg in disposable Ubuntu Base, then test its installed binaries
# and user unit under the existing ordinary host account.
set -euo pipefail
[ "$#" -eq 3 ] || { echo "Usage: $0 DISPOSABLE_UBUNTU_ROOTFS BASELINE.deb CANDIDATE.deb" >&2; exit 2; }
root="$(realpath -- "$1")"
[ "$(id -u)" -ne 0 ] && [[ "$root" == /tmp/wmcterm-rc-*/rootfs ]] &&
    [ -f "$root/var/lib/dpkg/status" ] && [ -O "$root" ]
base="$(realpath -- "$2")"
candidate="$(realpath -- "$3")"
bin="$root/usr/bin"
work="$(mktemp -d /tmp/wmcterm-rc-deb-user.XXXXXXXX)"
unit="wmcterm-verify-deb-$(date +%s)-$$.service"
unit_file="$work/$unit"
linked=0
cleanup() {
    if [ "$linked" -eq 1 ]; then
        systemctl --user stop "$unit" >/dev/null 2>&1 || true
        systemctl --user disable --runtime "$unit" >/dev/null 2>&1 || true
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -p -- "$root/rc-test" "$root/dev"
cp -- "$base" "$root/rc-test/baseline.deb"
cp -- "$candidate" "$root/rc-test/candidate.deb"
# Use dpkg's real data member reader after valid Debian control metadata.
(
    cd "$work"
    ar x "$candidate"
    for data in data.tar.*; do
        truncate -s "$(( $(stat -c '%s' "$data") / 2 ))" "$data"
        ar r "$root/rc-test/truncated.deb" debian-binary control.tar.* "$data"
    done
)

inside() {
    unshare --map-root-user --mount --pid --fork --net sh -ec '
        mount --make-rprivate /
        touch "$1/dev/null"
        mount --bind /dev/null "$1/dev/null"
        target=$1
        shift
        exec chroot "$target" /bin/sh -ec "$@"
    ' sh "$root" "$@"
}

export WMCTERMD_DATA_DIR="$work/data"
baseline_version="$(dpkg-deb -f "$base" Version)"
candidate_version="$(dpkg-deb -f "$candidate" Version)"
[[ "$baseline_version" =~ ^[0-9][0-9.]*([~][a-z0-9.]+)?$ ]]
[[ "$candidate_version" =~ ^[0-9][0-9.]*([~]rc[.][0-9]+)?$ ]]
dpkg --compare-versions "$baseline_version" lt "$candidate_version"
baseline_cli="${baseline_version/\~/-}"
candidate_cli="${candidate_version/\~/-}"

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
mkdir -p -- "$work/home" "$work/repo"
git -C "$work/repo" init -q
git -C "$work/repo" -c user.name=Fixture -c user.email=fixture@example.invalid commit --allow-empty -qm fixture

start_service() {
    systemctl --user start "$unit"
    for _ in $(seq 1 80); do
        if "$bin/wmcterm" service status >"$work/status.json" 2>/dev/null; then
            /usr/bin/python3 -c 'import json,sys; assert not json.load(open(sys.argv[1]))["agent_execution_enabled"]' "$work/status.json"
            local pid
            pid="$(systemctl --user show -p MainPID --value "$unit")"
            [ "$pid" -gt 0 ] && [ "$(stat -c '%u' "/proc/$pid")" = "$(id -u)" ]
            return
        fi
        sleep .1
    done
    return 1
}

stop_service() {
    systemctl --user stop "$unit"
    [ ! -e "$WMCTERMD_DATA_DIR/daemon.sock" ]
}

inside 'dpkg -i /rc-test/baseline.deb; test "$(dpkg-query -W -f="\${Version}" wmcterm)" = "$1"; /usr/bin/wmcterm --version' sh "$baseline_version"
sed "s|/usr/bin/wmcterm|$bin/wmcterm|g" "$root/usr/lib/systemd/user/wmctermd.service" >"$unit_file"
printf '\n[Service]\nEnvironment=WMCTERMD_DATA_DIR=%s\n' "$WMCTERMD_DATA_DIR" >> "$unit_file"
systemctl --user link --runtime "$unit_file"
linked=1
start_service
"$bin/wmcterm" project register "$work/repo" "Debian release fixture" >"$work/project.json"
project="$(/usr/bin/python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$work/project.json")"
stop_service

if inside 'dpkg -i /rc-test/truncated.deb'; then
    echo "Corrupted package unexpectedly installed" >&2
    exit 1
fi
inside 'dpkg -i /rc-test/baseline.deb; test -z "$(dpkg --audit)"'
start_service
"$bin/wmcterm" project get "$project"
stop_service

inside '
    # Ubuntu Base normally excludes documentation to keep its image small.
    dpkg --path-include="/usr/share/doc/wmcterm/*" -i /rc-test/candidate.deb
    test "$(dpkg-query -W -f="\${Version}" wmcterm)" = "$1"
    test -z "$(dpkg --audit)"
    test -z "$(dpkg --verify wmcterm)"
    test "$(stat -c "%u:%g %a" /usr/bin/wmcterm)" = "0:0 755"
    test "$(stat -c "%u:%g %a" /usr/bin/wmctermd)" = "0:0 755"
    test "$(stat -c "%u:%g %a" /usr/lib/systemd/user/wmctermd.service)" = "0:0 644"
    test "$(stat -c "%u:%g %a" /usr/share/applications/wmcterm.desktop)" = "0:0 644"
    test "$(/usr/bin/wmcterm --version)" = "wmcterm $2"
    test "$(/usr/bin/wmctermd --version)" = "wmctermd $2"
    test "$(stat -c "%u:%g %a" /usr/bin/wmcterm-bwrap)" = "0:0 755"
    test "$(/usr/bin/wmcterm-bwrap --version)" = "bubblewrap 0.13.1"
    ! command -v cargo && ! command -v rustc
' sh "$candidate_version" "$candidate_cli"
start_service
"$bin/wmcterm" project get "$project"
"$bin/wmcterm" service diagnostics

# Start the installed app from an otherwise clean profile on a private screen.
for folder in config xdg cache state runtime; do mkdir -m 0700 "$work/$folder"; done
xvfb-run -a -s '-screen 0 1280x800x24' bash -ec '
    export HOME="$2/home" XDG_CONFIG_HOME="$2/config" XDG_DATA_HOME="$2/xdg" XDG_CACHE_HOME="$2/cache" XDG_STATE_HOME="$2/state" XDG_RUNTIME_DIR="$2/runtime"
    export WGPU_BACKEND=gl LIBGL_ALWAYS_SOFTWARE=1
    "$1" gui >"$2/gui.log" 2>&1 &
    gui=$!
    trap "kill $gui 2>/dev/null || true; wait $gui 2>/dev/null || true" EXIT
    for _ in $(seq 1 100); do
        if xdotool search --onlyvisible --pid "$gui" >/dev/null 2>&1; then
            echo "PASS: installed Debian Release GUI opens a native window"
            exit 0
        fi
        if ! kill -0 "$gui" 2>/dev/null; then cat "$2/gui.log" >&2; exit 1; fi
        sleep .1
    done
    cat "$2/gui.log" >&2
    exit 1
' sh "$bin/wmcterm" "$work"
stop_service

inside 'dpkg -i /rc-test/baseline.deb; test "$(/usr/bin/wmctermd --version)" = "wmctermd $1"; test -z "$(dpkg --audit)"' sh "$baseline_cli"
start_service
"$bin/wmcterm" project get "$project"
stop_service

inside 'dpkg -r wmcterm; test ! -e /usr/bin/wmcterm; test ! -e /usr/bin/wmctermd; test ! -e /usr/bin/wmcterm-bwrap; test ! -e /usr/lib/systemd/user/wmctermd.service; test -z "$(dpkg --audit)"'
[ -s "$WMCTERMD_DATA_DIR/state.db" ]
echo "PASS: real dpkg installation, failed archive recovery, upgrade, rollback, modes, uninstall and retained user SQLite state"
