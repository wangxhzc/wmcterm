#!/usr/bin/env python3
"""Exercise the native Workspace/Project modes using an isolated display and daemon."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import runpy
import socket
import socketserver
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid


def until(predicate, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError("fixture did not reach expected state")


class DelayedReply(socketserver.StreamRequestHandler):
    def handle(self):
        try:
            with socket.socket(socket.AF_UNIX) as daemon:
                daemon.connect(str(self.server.upstream))
                with daemon.makefile("rwb") as upstream:
                    for frame in self.rfile:
                        upstream.write(frame)
                        upstream.flush()
                        reply = upstream.readline()
                        request = json.loads(frame)
                        self.server.observe(request["method"])
                        if self.server.should_hold(request) and not self.server.held.is_set():
                            self.server.held.set()
                            if self.server.release.wait(15):
                                self.wfile.write(reply)
                                self.server.delivered.set()
                                continue
                        self.wfile.write(reply)
        except OSError:
            pass


def exercise(root, args):
    for directory in ("home", "config", "data", "runtime", "repo", "external"):
        (root / directory).mkdir(mode=0o700)
    env = {key: value for key, value in os.environ.items() if not key.startswith("WMCTERM")}
    env.update(HOME=str(root / "home"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "data"), XDG_RUNTIME_DIR=str(root / "runtime"),
               WMCTERMD_DATA_DIR=str(root / "daemon"), WMCTERM_UI_LANGUAGE="en",
               WGPU_BACKEND=args.backend, WMCTERM_FRAME_METRICS="1", SHELL="/bin/bash")
    daemon = subprocess.Popen([args.daemon, "run"], env=env)
    root_path = root / "repo"
    app = None
    proxy = None

    def git(repo, *values):
        return subprocess.run(["git", "-C", repo, *values], env=env, check=True, stdout=subprocess.DEVNULL)

    def rpc(method, **params):
        try:
            with socket.socket(socket.AF_UNIX) as client:
                client.settimeout(3)
                client.connect(str(root / "daemon/daemon.sock"))
                with client.makefile("rwb") as stream:
                    def call(name, body):
                        stream.write((json.dumps({"jsonrpc":"2.0", "id":name, "method":name,
                                                  "params":body}) + "\n").encode())
                        stream.flush()
                        reply = json.loads(stream.readline())
                        assert "result" in reply, reply
                        return reply["result"]
                    call("service.hello", {"protocol":{"major":1}, "client":{"namespace":"project-ui-fixture"}})
                    return call(method, params)
        except OSError:
            return None

    def mutate(method, **params):
        return rpc(method, idempotency_key=str(uuid.uuid4()), **params)

    def cli(*arguments):
        return json.loads(subprocess.check_output([args.gui, *arguments], cwd=root_path, env=gui_env, text=True))

    def xdo(*arguments):
        return subprocess.run(["xdotool", *map(str, arguments)], env=gui_env,
                              check=True, capture_output=True, text=True).stdout.strip()

    def click(x, y):
        xdo("mousemove", "--window", window, x, y, "click", 1)
        time.sleep(0.28)

    def keys(*values):
        xdo("key", "--clearmodifiers", *values)

    def enter(text):
        xdo("type", "--clearmodifiers", "--", text)

    def capture(name):
        if args.shots:
            subprocess.run(["import", "-window", window, str(args.shots / f"{name}.png")], env=gui_env, check=True)

    def launch(language):
        gui_env["WMCTERM_UI_LANGUAGE"] = language
        scale = gui_env.get("WINIT_X11_SCALE_FACTOR", "default")
        file = root / f"wmcterm-{language}-{scale}.log"
        with file.open("w") as output:
            child = subprocess.Popen([args.gui, "gui"], env=gui_env, cwd=root_path, stdout=output, stderr=output)
        def find():
            search = subprocess.run(["xdotool", "search", "--pid", str(child.pid), "--name", "^wmcterm$"],
                                    env=gui_env, capture_output=True, text=True)
            return search.stdout.strip().splitlines()[-1] if search.returncode == 0 else None
        xid = until(find)
        xdo("windowsize", xid, 1200, 740)
        xdo("windowfocus", "--sync", xid)
        time.sleep(0.6)
        assert child.poll() is None, file.read_text()[-2000:]
        return child, xid, file

    try:
        assert until(lambda: rpc("service.status"))["agent_execution_enabled"] is False
        for repo in (root_path, root / "external"):
            git(repo, "init", "-qb", "main")
            (repo / "sample.txt").write_text("Fixture\n")
            git(repo, "add", "sample.txt")
            git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base")
        project = mutate("project.register", path=str(root_path), name="Example repository")
        for title in ("Fix configuration parsing", "Check release outputs", "Update project notes"):
            mutate("task.create", project_id=project["id"], title=title,
                   spec="Review the current behavior and record the expected result.", priority=3)
        tree = mutate("worktree.create", project_id=project["id"], expected_revision=project["revision"])
        assert rpc("worktree.get", worktree_id=tree["worktree_id"])["state"] == "ready"

        gui_env = dict(env)
        if args.reply_reordering:
            proxy_dir = root / "proxy"
            proxy_dir.mkdir(mode=0o700)
            proxy = socketserver.ThreadingUnixStreamServer(str(proxy_dir / "daemon.sock"), DelayedReply)
            proxy.daemon_threads = True
            proxy.upstream = root / "daemon/daemon.sock"
            proxy.observe = lambda method: None
            proxy.should_hold = lambda request: False
            proxy.held, proxy.release, proxy.delivered = (threading.Event() for _ in range(3))
            threading.Thread(target=proxy.serve_forever, daemon=True).start()
            gui_env["WMCTERMD_DATA_DIR"] = str(proxy_dir)
        app, window, logs = launch("en")
        gui_env["WMCTERM_WORKSPACE_ID"] = cli("workspace", "list")[0]["id"]

        def surface_ids():
            return [(item["id"], item["terminal"]) for item in cli("surface", "list")]

        def fixture_prompt():
            ready = root / "fixture-prompt-ready"
            ready.unlink(missing_ok=True)
            enter(f"PS1='fixture$ '; clear; touch {ready}")
            keys("Return")
            until(ready.is_file)
            time.sleep(.2)

        surfaces = surface_ids()
        fixture_prompt()
        capture("01-workspace-en")
        receipt = root / "shell-pid"
        progress = root / "terminal-output"
        enter(f'echo $$ > {receipt}; (for i in $(seq 1 100); do echo "$i"; sleep .018; done) | tee {progress}')
        keys("Return")
        until(receipt.is_file)
        pid = int(receipt.read_text())
        click(172, 20)
        time.sleep(0.5)
        capture("02-project-overview-en")
        assert surface_ids() == surfaces
        os.kill(pid, 0)
        keys("ctrl+shift+p")
        time.sleep(0.15)
        capture("03-project-command-palette-en")
        keys("Escape")
        until(lambda: progress.is_file() and progress.read_text().splitlines()[-1:] == ["100"])
        terminal_surface = surfaces[0][0]

        def hidden_terminal_output():
            lines = cli("rpc", "screen.read", json.dumps({"surface": terminal_surface}))["text"].splitlines()
            return all(str(i) in (line.strip() for line in lines) for i in range(97, 101))

        until(hidden_terminal_output)
        enter("should_not_reach_terminal")
        click(79, 20)
        assert surface_ids() == surfaces
        receipt2 = root / "shell-pid-return"
        enter(f"echo $$ > {receipt2}")
        keys("Return")
        until(receipt2.is_file)
        assert int(receipt2.read_text()) == pid
        click(172, 20)
        click(181, 66)
        click(490, 145)
        keys("ctrl+a")
        enter(str(root / "external"))
        click(458, 180)
        time.sleep(0.4)
        click(475, 246)
        enter("External checkout")
        capture("04-registration-en")
        click(286, 355)
        until(lambda: any(item["name"] == "External checkout" for item in rpc("project.list")["items"]))
        assert len(rpc("project.list")["items"]) == 2

        # Repeated registration yields the existing database record.
        assert mutate("project.register", path=str(root / "external"), name="Duplicate")["name"] == "External checkout"
        first = rpc("project.list")["items"][0]["id"] == project["id"]
        own_y, external_y = (105, 152) if first else (152, 105)
        if proxy:
            def visible_external():
                image = root / "visible-project.png"
                subprocess.run(["import", "-window", window, "-crop", "920x100+225+41", image],
                               env=gui_env, check=True)
                text = subprocess.check_output(["tesseract", image, "stdout", "--psm", "11"],
                                               text=True, stderr=subprocess.DEVNULL)
                return "External checkout" in text

            proxy.should_hold = lambda request: (request["method"] == "project.get"
                                                 and request["params"].get("project_id") == project["id"])
            click(70, own_y)
            assert proxy.held.wait(7), "fixture did not intercept original project detail"
            click(70, external_y)
            until(visible_external)
            proxy.release.set()
            assert proxy.delivered.wait(7), "original project detail was not delivered"
            time.sleep(.5)
            assert visible_external(), "late project detail displaced the active project"
            print("PASS real daemon response reordered across two Project selections")
        click(70, own_y)
        click(390, 119)
        time.sleep(0.4)
        capture("05-task-list-en")
        click(1120, 162)
        click(880, 221)
        enter("GUI draft")
        click(856, 274)
        enter("First line")
        keys("Return")
        enter("Second line")
        time.sleep(0.3)
        capture("06-draft-en")
        if proxy:
            calls = []
            proxy.observe = calls.append
            proxy.should_hold = lambda request: (request["method"] == "task.create"
                                                 and request["params"].get("title") == "GUI draft")
            for event in (proxy.held, proxy.release, proxy.delivered):
                event.clear()
            click(827, 396)
            assert proxy.held.wait(7), "fixture did not hold the committed draft response"
            click(827, 396)
            click(79, 20)
            click(172, 20)
            assert calls.count("task.create") == 1, calls
            proxy.release.set()
            assert proxy.delivered.wait(7), "fixture did not return the committed draft response"
            print("PASS duplicate click and mode switching do not resubmit a committed draft")
        else:
            click(827, 396)

        def drafts():
            return rpc("task.list", project_id=project["id"], state="draft")["items"]
        until(lambda: any(item["title"] == "GUI draft" for item in drafts()))
        assert sum(item["title"] == "GUI draft" for item in drafts()) == 1
        draft = next(item for item in drafts() if item["title"] == "GUI draft")
        assert rpc("task.get", task_id=draft["id"])["spec"] == "First line\nSecond line"
        if args.reply_reordering:
            time.sleep(.5)
            click(880, 221)
            keys("ctrl+a")
            enter("Unsaved local title")
            external_update = mutate("task.update", task_id=draft["id"], expected_revision=draft["revision"],
                                     title="Saved in second client", spec="First line\nSecond line", priority=3)
            click(827, 396)
            draft_image = root / "draft-conflict.png"

            def draft_conflict_visible():
                subprocess.run(["import", "-window", window, draft_image], env=gui_env, check=True)
                image = subprocess.check_output(["convert", draft_image, "-negate", "-auto-level",
                                                 "-resize", "200%", "png:-"])
                words = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "11"],
                                                input=image, stderr=subprocess.DEVNULL).decode().casefold()
                return "unsaved local title" in words and "revision_conflict" in words

            try:
                until(draft_conflict_visible)
            except AssertionError:
                capture("failed-draft-conflict")
                raise
            read_back = rpc("task.get", task_id=draft["id"])
            assert read_back["revision"] == external_update["revision"]
            assert read_back["title"] == "Saved in second client"
            capture("22-task-draft-revision-conflict-en")
            print("PASS a competing task revision preserves local draft text and the accepted daemon state")
        click(966, 456 if args.reply_reordering else 396)
        until(lambda: "wmcterm_view Task and execution" in logs.read_text())
        capture("14-task-execution-compatibility-en")
        click(390, 119)
        for index in range(14):
            mutate("task.create", project_id=project["id"], title=f"Paged task {index:02d}",
                   spec="Pagination fixture", priority=2)
        click(696, 723)
        click(370, 724)
        capture("15-task-page-two-en")
        click(271, 723)
        click(280, 161)
        click(500, 119)
        time.sleep(0.4)
        click(495, 226)
        capture("07-worktrees-en")
        click(304, 162)
        until(lambda: len(rpc("worktree.list", project_id=project["id"])["items"]) == 2)
        managed = rpc("worktree.list", project_id=project["id"])["items"][0]
        dirty_path = Path(managed["path_label"]) / "untracked.txt"
        dirty_path.write_text("retain me\n")
        click(1130, 226)
        time.sleep(0.3)
        capture("16-worktree-remove-confirm-en")
        click(739, 405)
        def remove_recorded():
            database = root / "daemon" / "state.db"
            with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as db:
                return db.execute("SELECT 1 FROM operation_intents WHERE kind=? AND resource_id=?",
                                  ("worktree.remove", managed["id"])).fetchone()
        until(remove_recorded)
        assert dirty_path.read_text() == "retain me\n"
        assert rpc("worktree.get", worktree_id=managed["id"])["state"] == "ready"

        click(19, 22)
        capture("08-project-sidebar-collapsed-en")
        xdo("windowsize", window, 600, 420)
        time.sleep(0.4)
        capture("09-project-narrow-en")
        xdo("windowsize", window, 1200, 740)
        time.sleep(0.4)
        click(19, 22)
        click(850, 119)
        capture("10-project-settings-en")

        app.terminate()
        app.wait(timeout=8)
        gui_env.pop("WMCTERM_WORKSPACE_ID", None)
        app, window, _ = launch("zh-CN")
        fixture_prompt()
        capture("11-workspace-zh-CN")
        click(147, 20)
        time.sleep(0.6)
        capture("12-project-overview-zh-CN")
        daemon.terminate()
        daemon.wait(timeout=8)
        click(53, 679)
        time.sleep(0.6)
        capture("13-project-offline-zh-CN")
        click(73, 20)
        receipt3 = root / "offline-shell"
        enter(f"echo ok > {receipt3}")
        keys("Return")
        until(receipt3.is_file)
        app.terminate()
        app.wait(timeout=8)
        daemon = subprocess.Popen([args.daemon, "run"], env=env)
        assert until(lambda: rpc("service.status"))["agent_execution_enabled"] is False
        for scale, name in (
            (1.5, "17-project-150-percent-en"),
            (1.0, "18-project-100-percent-en"),
            (1.25, "19-project-125-percent-en"),
            (2.0, "20-project-200-percent-en"),
        ):
            gui_env["WINIT_X11_SCALE_FACTOR"] = str(scale)
            app, window, _ = launch("en")
            before = cli("workspace", "list")[0]["id"]
            click(round(170 * scale), round(18 * scale))
            time.sleep(0.6)
            capture(name)
            click(round(76 * scale), round(18 * scale))
            scaled_input = root / f"scaled-terminal-input-{scale}"
            enter(f"echo ok > {scaled_input}")
            keys("Return")
            until(scaled_input.is_file)
            assert cli("workspace", "list")[0]["id"] == before
            app.terminate()
            app.wait(timeout=8)
            print(f"PASS fixed {scale:.0%} X11 scale: titlebar hits and terminal input")
        if args.live_x11_dpi:
            physical = args.live_x11_dpi == "physical"
            fixture = Path(__file__).with_name(
                "orchestration-gpu-smoke.py" if physical else "orchestration-runtime-smoke.py"
            )
            runtime = runpy.run_path(str(fixture))
            live = root / "live-scale-display"
            live.mkdir()
            display = runtime["virtual_display"](live) if physical else runtime["display"](live, gui_env)
            with display as x11, ExitStack() as cleanup:
                gui_env.update(DISPLAY=x11["DISPLAY"])
                gui_env.pop("WINIT_X11_SCALE_FACTOR", None)
                gui_env.pop("XAUTHORITY", None)
                if physical:
                    gui_env.update(XAUTHORITY=x11["XAUTHORITY"], WGPU_BACKEND="vulkan")
                if args.window_manager:
                    wm = subprocess.Popen([args.window_manager], env=gui_env)

                    def stop_wm():
                        wm.terminate()
                        wm.wait(timeout=8)

                    cleanup.callback(stop_wm)
                    until(lambda: "window id" in subprocess.check_output(
                        ["xprop", "-root", "_NET_SUPPORTING_WM_CHECK"], env=gui_env, text=True
                    ))

                def resource_dpi(value):
                    subprocess.run(["xrdb", "-nocpp", "-merge"], env=gui_env, check=True,
                                   text=True, input=f"Xft.dpi: {value}\n")

                def width():
                    dimensions = xdo("getwindowgeometry", "--shell", window)
                    return int(next(line[6:] for line in dimensions.splitlines() if line.startswith("WIDTH=")))

                resource_dpi(96)
                app, window, live_log = launch("en")
                if physical:
                    adapter = until(lambda: next((line for line in live_log.read_text().splitlines()
                                                  if line.startswith("wmcterm_adapter ")), None))
                    assert "Intel(R) UHD Graphics 730" in adapter and "backend: Vulkan" in adapter, adapter
                    print(adapter)
                gui_env["WMCTERM_WORKSPACE_ID"] = cli("workspace", "list")[0]["id"]
                xdo("windowsize", window, 800, 500)
                until(lambda: width() == 800)
                initial_surfaces = surface_ids()
                resource_dpi(144)
                until(lambda: width() == 1200)
                click(255, 27)
                capture("21-project-live-150-percent-en")
                assert not next(item for item in cli("rpc", "app.diagnostics")["terminals"]
                                if item["surface_id"] == initial_surfaces[0][0])["input_focused"]
                click(114, 27)
                resource_dpi(96)
                until(lambda: width() == 800)
                assert surface_ids() == initial_surfaces
                echoed = root / "live-scale-shell"
                enter(f"echo ok > {echoed}")
                keys("Return")
                until(echoed.is_file)
                if args.window_manager:
                    def position():
                        geometry = xdo("getwindowgeometry", "--shell", window).splitlines()
                        return tuple(int(line[2:]) for line in geometry if line.startswith(("X=", "Y=")))

                    xdo("windowmove", window, 120, 120)
                    time.sleep(.2)
                    original = position()
                    xdo("mousemove", "--window", window, 241, 20, "mousedown", 1)
                    time.sleep(.16)
                    xdo("mousemove_relative", "--", 65, 45)
                    time.sleep(.15)
                    xdo("mouseup", 1)
                    until(lambda: position() != original)
                    print("PASS native titlebar drag under isolated WM")
                    time.sleep(.55)

                    def double_titlebar():
                        xdo("mousemove", "--window", window, 241, 20)
                        for _ in range(2):
                            xdo("mousedown", 1)
                            time.sleep(.10)
                            xdo("mouseup", 1)
                            time.sleep(.10)

                    def maximized():
                        wm_state = subprocess.check_output(
                            ["xprop", "-id", window, "_NET_WM_STATE"], env=gui_env, text=True
                        )
                        return "_NET_WM_STATE_MAXIMIZED_VERT" in wm_state

                    double_titlebar()
                    until(maximized)
                    time.sleep(.55)
                    double_titlebar()
                    until(lambda: not maximized() and width() == 800)
                    print("PASS native titlebar double-click maximize/restore under isolated WM")
                app.terminate()
                app.wait(timeout=8)
                print("PASS live XRDB scale 100% → 150% → 100% on an isolated X11 display")
        print("PASS native modes, terminal identity and output, independent palette, project registration, draft, Worktree navigation, locale and offline terminal")
        print(next((line for line in logs.read_text().splitlines() if "wmcterm_adapter" in line), "adapter not reported"))
    finally:
        if proxy:
            proxy.release.set()
            proxy.shutdown()
            proxy.server_close()
        for process in (app, daemon):
            if process is None or process.poll() is not None:
                continue
            process.terminate()
            process.wait(timeout=8)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gui", type=Path)
    parser.add_argument("daemon", type=Path)
    parser.add_argument("--shots", type=Path)
    parser.add_argument("--backend", default="gl")
    parser.add_argument("--reply-reordering", action="store_true")
    parser.add_argument("--live-x11-dpi", nargs="?", const="xvfb", choices=("xvfb", "physical"))
    parser.add_argument("--window-manager", type=Path, help="Executable for the isolated live-DPI display")
    args = parser.parse_args()
    args.gui = args.gui.resolve()
    args.daemon = args.daemon.resolve()
    if args.shots:
        args.shots = args.shots.resolve()
        args.shots.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wmcterm-project-ui-") as directory:
        exercise(Path(directory), args)
