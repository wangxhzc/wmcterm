#!/usr/bin/env python3
"""Exercise the native Workspace/Project modes using an isolated display and daemon."""

import argparse
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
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
        app, window, logs = launch("en")
        gui_env["WMCTERM_WORKSPACE_ID"] = cli("workspace", "list")[0]["id"]

        def surface_ids():
            return [(item["id"], item["terminal"]) for item in cli("surface", "list")]

        surfaces = surface_ids()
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
        click(70, 105 if rpc("project.list")["items"][0]["id"] == project["id"] else 152)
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
        click(827, 396)

        def drafts():
            return rpc("task.list", project_id=project["id"], state="draft")["items"]
        until(lambda: any(item["title"] == "GUI draft" for item in drafts()))
        draft = next(item for item in drafts() if item["title"] == "GUI draft")
        assert rpc("task.get", task_id=draft["id"])["spec"] == "First line\nSecond line"
        click(966, 396)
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
        gui_env["WINIT_X11_SCALE_FACTOR"] = "1.5"
        app, window, _ = launch("en")
        click(255, 27)
        time.sleep(0.6)
        capture("17-project-150-percent-en")
        click(114, 27)
        scaled_input = root / "scaled-terminal-input"
        enter(f"echo ok > {scaled_input}")
        keys("Return")
        until(scaled_input.is_file)
        print("PASS native modes, terminal identity and output, independent palette, project registration, draft, Worktree navigation, locale and offline terminal")
        print(next((line for line in logs.read_text().splitlines() if "wmcterm_adapter" in line), "adapter not reported"))
    finally:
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
    args = parser.parse_args()
    args.gui = args.gui.resolve()
    args.daemon = args.daemon.resolve()
    if args.shots:
        args.shots = args.shots.resolve()
        args.shots.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wmcterm-project-ui-") as directory:
        exercise(Path(directory), args)
