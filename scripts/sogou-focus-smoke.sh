#!/usr/bin/env bash
# Exercise Fcitx 4 + Sogou with a private display, session bus and input profile.
set -euo pipefail
for tool in xvfb-run dbus-run-session xdotool fcitx fcitx-remote zenity gnome-shell gsettings; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
test -f /usr/share/fcitx/inputmethod/sogoupinyin.conf || {
    echo "Missing Sogou Pinyin for Fcitx 4" >&2
    exit 1
}

cargo build --quiet --bin wmcterm
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/.config/fcitx" "$root/.config/sogoupinyin/conf"
printf '[Setting]\nKeyEnCnSwitch=2\nShortCutEnglishInput=0\n' >"$root/.config/sogoupinyin/conf/env.ini"
printf '[Profile]\nIMName=sogoupinyin\nEnabledIMList=fcitx-keyboard-cn:True,sogoupinyin:True\n' >"$root/.config/fcitx/profile"
# Record the exact PTY input without executing it as shell commands.
cat >"$root/reader" <<'READER'
#!/bin/sh
exec cat >received
READER
chmod +x "$root/reader"

HOME="$root" XDG_RUNTIME_DIR="$root" XDG_CONFIG_HOME="$root/.config" \
XDG_DATA_HOME="$root/data" XDG_CACHE_HOME="$root/cache" \
xvfb-run -a dbus-run-session -- bash -eu -s -- "$PWD/target/debug/wmcterm" <<'TEST'
cd "$HOME"
unset WAYLAND_DISPLAY WMCTERM_CONTROL_SOCKET WMCTERM_SOCKET
unset WMCTERM_WORKSPACE_ID WMCTERM_PANE_ID WMCTERM_SURFACE_ID
export XMODIFIERS=@im=fcitx GTK_IM_MODULE=fcitx WGPU_BACKEND=gl
unset SESSION_MANAGER
export XDG_SESSION_TYPE=x11 GNOME_SHELL_SESSION_MODE=user
gsettings set org.gnome.desktop.wm.keybindings switch-applications "['<Super>Tab']"
gsettings set org.gnome.desktop.wm.keybindings switch-windows "['<Alt>Tab']"
gnome-shell --x11 >shell.log 2>&1 &
wm=$!
sleep 4
xdotool key Escape
sleep 1
fcitx -D >fcitx.log 2>&1 &
ime=$!
trap 'kill "$wm" "$ime" ${other:-} ${app:-} 2>/dev/null || true' EXIT
for attempt in {1..50}; do
    if fcitx-remote >/dev/null 2>&1; then break; fi
    sleep .1
done
zenity --entry --title=OtherEditor &
other=$!
SHELL="$HOME/reader" "$1" gui >gui.log 2>&1 &
app=$!
editor=$(timeout 10 xdotool search --sync --onlyvisible --name '^OtherEditor$')
terminal=$(timeout 10 xdotool search --sync --onlyvisible --name '^wmcterm$')
xdotool windowactivate --sync "$editor"
sleep .4
xdotool windowactivate --sync "$terminal"
sleep 1
xdotool key ctrl+space
for round in {1..8}; do
    sleep .5
    xdotool key --delay 90 n i h a o
    sleep .3
    xdotool key space Return
    for attempt in {1..30}; do
        if [[ $(sed -n "${round}p" received) == 你好 ]]; then break; fi
        sleep .1
    done
    if [[ $(sed -n "${round}p" received) != 你好 ]]; then
        echo "Round $round failed, Fcitx state $(fcitx-remote)" >&2
        cat received gui.log >&2
        exit 1
    fi
    if [[ $round != 8 ]]; then
        # Let Mutter grab the keyboard and consume the real Alt release.
        xdotool keydown Alt_L key Tab sleep .3 keyup Alt_L
        sleep .5
        [[ $(xdotool getactivewindow) == "$editor" ]] || { echo "Unexpected window after Alt+Tab in round $round" >&2; exit 1; }
        xdotool key a b c
        xdotool keydown Alt_L key Tab sleep .3 keyup Alt_L
        sleep .5
        [[ $(xdotool getactivewindow) == "$terminal" ]] || { echo "Unexpected window after Alt+Tab in round $round" >&2; exit 1; }
    fi
done
echo "Sogou committed 你好 before and after seven Alt+Tab round trips"
TEST
