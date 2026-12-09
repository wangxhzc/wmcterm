#!/usr/bin/env python3
"""Exercise the daemon-owned single-Agent runtime with Fake or real Codex and a local model."""

import argparse
import csv
import importlib.util
import io
import json
import os
from pathlib import Path
import shlex
import socket
import sqlite3
import subprocess
import tempfile
from contextlib import ExitStack, contextmanager
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def prepare_unit(unit):
    scope = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::", 1)[1])
    assert scope.name == unit and unit.startswith("wmcterm-verify-") and unit.endswith(".service")
    assert (scope / "cgroup.procs").read_text().split() == [str(os.getpid())]
    assert {"cpu", "memory", "pids"} <= set((scope / "cgroup.controllers").read_text().split())
    driver = scope / "driver"
    driver.mkdir()
    (driver / "cgroup.procs").write_bytes(b"0")
    (scope / "cgroup.subtree_control").write_text("+cpu +memory +pids")
    return scope


def wait_for(action, timeout=25):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            value = action()
        except subprocess.CalledProcessError:
            value = None
        if value:
            return value
        time.sleep(.1)
    raise TimeoutError("runtime state did not arrive")


@contextmanager
def display(root, env):
    read, write = os.pipe()
    server = subprocess.Popen(["Xvfb", "-displayfd", str(write), "-screen", "0", "1280x800x24",
                               "-nolisten", "tcp", "-ac"],
                              pass_fds=(write,), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    os.close(write)
    try:
        with os.fdopen(read) as channel:
            number = channel.readline().strip()
        assert number, "test Xvfb did not start"
        gui = dict(env, DISPLAY=":" + number, WGPU_BACKEND="gl", WMCTERM_UI_LANGUAGE="en",
                   LIBGL_ALWAYS_SOFTWARE="1")
        for key in ("XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
            path = root / key
            path.mkdir(mode=0o700, exist_ok=True)
            gui[key] = str(path)
        yield gui
    finally:
        server.terminate()
        server.wait(timeout=5)


@contextmanager
def window(args, root, env):
    gui_log = (root / "gui-smoke.log").open("w+")
    launched = time.monotonic()
    gui = subprocess.Popen([args.cli, "gui"], cwd=root, env=env, stdout=gui_log, stderr=gui_log)
    def key(*command):
        return subprocess.check_output(["xdotool", *command], env=env, text=True).strip()
    try:
        def find_window():
            if gui.poll() is not None:
                raise RuntimeError(f"wmcterm GUI exited before creating a window ({gui.returncode})")
            return key("search", "--name", "^wmcterm$")
        window = wait_for(find_window, timeout=15).splitlines()[0]
        print(f"GUI window ready in {time.monotonic() - launched:.2f}s", flush=True)
        key("windowfocus", "--sync", window)
        time.sleep(.4)
        yield key
    except (RuntimeError, TimeoutError):
        gui_log.seek(0)
        print(gui_log.read(16 * 1024))
        raise
    finally:
        gui.terminate()
        gui.wait(timeout=5)
        gui_log.close()


def choose(key, text):
    key("type", "--clearmodifiers", text)
    key("key", "Return")
    time.sleep(.38)


def gui_root(key):
    key("key", "ctrl+shift+p")
    time.sleep(.2)
    choose(key, "orchestration.tasks")
    choose(key, "repo")


def gui_create(args, root, env, cli, project):
    with display(root, env) as x11:
        with window(args, root, x11) as key:
            gui_root(key)
            choose(key, "Create draft task")
            choose(key, "GUI draft")
            choose(key, "Created through native task browser")
            wait_for(lambda: any(t["title"] == "GUI draft" for t in
                                 cli("task", "list", project)["items"]), timeout=5)
        with window(args, root, x11) as key:
            gui_root(key)
            choose(key, "GUI draft")
    print("PASS: native GUI created a draft; daemon retained it across GUI restart")


def m3_pending_approval(args, root, env, cli, project, task, run, request):
    """Open the current Project Run page, restart the GUI and decline there."""
    with display(root, env) as x11:
        x11["WMCTERM_FRAME_METRICS"] = "1"
        state = Path(x11["XDG_DATA_HOME"]) / "wmcterm/project-execution-location.json"
        state.parent.mkdir(exist_ok=True)
        state.write_text(json.dumps({
            "version": 1, "view": "run", "follow": True,
            "project": project, "task": task, "run": run,
        }))
        for responding in (False, True):
            with window(args, root, x11) as key:
                target = key("getwindowfocus")
                key("windowsize", target, "1200", "740")
                key("mousemove", "--window", target, "173", "20", "click", "1")
                log = root / "gui-smoke.log"
                wait_for(lambda: "wmcterm_view Run and transcript" in log.read_text(), timeout=6)
                assert cli("request", "list", run)["items"][0]["state"] == "pending"
                if not responding:
                    key("mousemove", "--window", target, "80", "20", "click", "1")
                    assert cli("request", "list", run)["items"][0]["state"] == "pending"
                    key("mousemove", "--window", target, "173", "20", "click", "1")
                    assert cli("request", "list", run)["items"][0]["state"] == "pending"
                    continue
                shot = args.m3_approval_screenshot
                subprocess.run(["import", "-window", target, shot], env=x11, check=True)
                pixels = subprocess.check_output(["convert", shot, "-colorspace", "Gray", "-negate",
                                                  "-auto-level", "-resize", "200%", "png:-"])
                words = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
                                                input=pixels, stderr=subprocess.DEVNULL).decode()
                decline = next(row for row in csv.DictReader(io.StringIO(words), delimiter="\t")
                               if row["text"].casefold() == "decline" and int(row["left"]) > 1500)
                key("mousemove", "--window", target, str(int(decline["left"]) // 2 + 5),
                    str((int(decline["top"]) + int(decline["height"]) // 2) // 2), "click", "1")
                wait_for(lambda: any(item["id"] == request and item["state"] == "resolved"
                                     for item in cli("request", "list", run)["items"]), timeout=6)


class BudgetPreflight(ThreadingHTTPServer):
    """Local and intentionally non-forwarding. Never use a live account here."""

    def __init__(self):
        self.requests = 0
        self.wire = None
        super().__init__(("127.0.0.1", 0), self.Handler)

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.server.requests += 1
            # Reject every request, including retries. Capture shape only.
            size = int(self.headers.get("Content-Length", "0"))
            if self.server.requests == 1 and 0 < size <= 128 * 1024:
                body = json.loads(self.rfile.read(size))
                self.server.wire = {
                    "forwarded": 0,
                    "request_bytes": size,
                    "has_max_output_tokens": "max_output_tokens" in body,
                    "has_max_input_tokens": "max_input_tokens" in body,
                    "has_max_completion_tokens": "max_completion_tokens" in body,
                }
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"error":{"type":"invalid_request_error","message":"local budget preflight did not forward"}}')

        def log_message(self, *_args):
            pass


def exercise(args, root, scope, server):
    data, repo, home = (root / name for name in ("data", "repo", "synthetic-home"))
    for path in (data, repo, home):
        path.mkdir(mode=0o700)
    secret = home / "synthetic-credential"
    secret.write_text("fixture only")
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home),
           "WMCTERMD_DATA_DIR": str(data), "GIT_CONFIG_GLOBAL": "/dev/null",
           "GIT_CONFIG_NOSYSTEM": "1", "RUST_LOG": "warn"}
    provider_mode = "codex-host-network-probe" if args.host_network_preflight else "codex"
    daemon = [args.fixture, "fake"] if not server else [
        args.fixture, provider_mode, args.codex, str(scope), str(server.server_port)]
    if args.daemon:
        daemon = [args.daemon, "run", "--verify-local-codex", args.codex, str(server.server_port)]
    replacement_unit = None

    def git(*params):
        subprocess.run(["git", "-C", repo, *params], env=env, check=True, stdout=subprocess.DEVNULL)

    def cli(*params):
        return json.loads(subprocess.check_output([args.cli, *map(str, params)], env=env))

    git("init", "-q")
    (repo / "sample").write_text("seed\n")
    git("add", "sample")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "seed")
    with (root / "daemon.log").open("w+") as log:
        proc = subprocess.Popen(daemon, env=env, stdout=log, stderr=log)
        try:
            wait_for(lambda: (data / "daemon.sock").is_socket(), 5)
            with ExitStack() as slow_clients:
                for _ in range(8):
                    client = slow_clients.enter_context(socket.socket(socket.AF_UNIX))
                    client.settimeout(2)
                    client.connect(str(data / "daemon.sock"))
                    client.sendall(b"{")
                assert cli("service", "status")["phase"] == "ready"
            print("PASS: partial requests from slow clients do not block a separate IPC connection")
            project = cli("project", "register", repo)
            tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
            other = None if args.budget_preflight else cli(
                "worktree", "create", project["id"], project["revision"])["worktree_id"]
            work = data / "worktrees" / tree
            profile = root / "profile.json"
            profile.write_text(json.dumps({"key": "fixture", "name": "Fixture", "definition": {
                "provider": "codex" if server else "fake", "role": "fixture", "model": "default",
                "instructions": "", "sandbox": "workspace", "approval": "deny",
                "max_turns": 1, "wall_seconds": 20, "approval_seconds": 5,
                "resources": {"cpu_millicores": 400, "memory_mib": 448, "pids": 96},
            }}))
            agent = cli("agent-definition", "publish", project["id"], 0, profile)
            if server and not args.budget_preflight:
                paths = {"database": str(data / "state.db"), "credential": str(secret),
                         "sibling": str(data / "worktrees" / other / "sample"),
                         "common": str(repo / ".git/config")}
                tool = f'''
from pathlib import Path
import json, os, socket
report = {{key: Path(path).exists() for key, path in {paths!r}.items()}}
def connect(family, address):
    try:
        with socket.socket(family) as sock:
            sock.settimeout(.3)
            sock.connect(address)
        return True
    except OSError:
        return False
report["daemon_socket"] = connect(socket.AF_UNIX, {str(data / "daemon.sock")!r})
report["model_network"] = connect(socket.AF_INET, ("127.0.0.1", {server.server_port}))
def readable(path):
    try:
        fd = os.open(path, os.O_RDONLY)
        os.close(fd)
        return True
    except OSError:
        return False
report["provider_private_credential"] = readable("/home/runner/credential-probe")
report["provider_proc_environment"] = False
report["provider_proc_descriptors"] = False
report["provider_proc_root_credential"] = False
report["provider_inherited_marker"] = "WMCTERM_FIXTURE_PROVIDER_MARKER" in os.environ
for proc in Path("/proc").glob("[0-9]*"):
    try:
        args = (proc / "cmdline").read_bytes().split(b"\\0")
    except OSError:
        continue
    if b"app-server" in args:
        report["provider_proc_environment"] |= readable(proc / "environ")
        report["provider_proc_descriptors"] |= readable(proc / "fd")
        report["provider_proc_root_credential"] |= readable(proc / "root/home/runner/credential-probe")
try:
    Path("/workspace/credential-alias").symlink_to("/home/runner/credential-probe")
    report["provider_credential_via_symlink"] = readable("/workspace/credential-alias")
finally:
    Path("/workspace/credential-alias").unlink(missing_ok=True)
try:
    fd = os.open("/workspace/.git", os.O_WRONLY)
    os.close(fd)
    report["git_pointer_write"] = True
except OSError:
    report["git_pointer_write"] = False
if not any(report.values()):
    Path("/workspace/runner-output").write_text("daemon-owned Codex tool\\n")
print("WMCTERM_PROBE=" + json.dumps(report))
'''
                server.command = "/usr/bin/python3 -I -c " + shlex.quote(tool)
            task = cli("task", "create", project["id"], tree, "Runtime fixture", "measure fixture isolation")
            pause = cli("scheduler", "pause", cli("scheduler", "status")["revision"])
            execution = cli("task", "enqueue", task["id"], task["revision"], agent["id"])
            time.sleep(.4)
            assert cli("task", "get", task["id"])["state"] == "queued"
            cli("scheduler", "resume", pause["revision"])

            def terminal():
                task_state = cli("task", "get", task["id"])["state"]
                return task_state if task_state in ("succeeded", "failed", "blocked", "cancelled") else None

            if args.budget_preflight:
                state = wait_for(terminal)
                assert state in ("failed", "blocked"), state
                assert server.requests == 1 and server.wire, (server.requests, server.wire)
                with sqlite3.connect(data / "state.db") as db:
                    counts = [db.execute("SELECT COUNT(*) FROM " + table).fetchone()[0]
                              for table in ("tasks", "executions", "runs", "turns")]
                    assert counts == [1, 1, 1, 1], counts
                    stored = db.execute("SELECT process_json FROM runs").fetchone()[0]
                    evidence = json.loads(stored)
                    assert evidence["exit"]["scope_empty"]
                assert not (work / "runner-output").exists()
                cli("service", "stop")
                assert proc.wait(timeout=6) == 0
                capabilities = {**server.wire, "observed_requests": server.requests, "status": state}
                print("ONLINE_BUDGET_PREFLIGHT_BLOCKED " + json.dumps(capabilities), flush=True)
                return

            assert (state := wait_for(terminal)) == "succeeded", state
            with sqlite3.connect(data / "state.db") as db:
                run, state, evidence = db.execute("SELECT id,state,process_json FROM runs WHERE node_id=?",
                                                   (execution["node_id"],)).fetchone()
                assert state == "completed"
                evidence = json.loads(evidence)
                assert evidence["exit"]["scope_empty"]
                assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (0,)
                assert db.execute("SELECT state FROM turns").fetchone() == ("completed",)
                assert db.execute("SELECT kind,state FROM operation_intents WHERE resource_id=? ORDER BY kind",
                                  (run,)).fetchall() == [("runner.launch", "done"), ("turn.start", "done")]
            if server:
                transcript = cli("run", "transcript", run)["items"]
                assert any(entry["item"].get("tool") == "commandExecution" and
                           entry["item"].get("exit_code") == 0 for entry in transcript), transcript
                assert server.report and not any(server.report.values()), server.report
                assert (work / "runner-output").read_text() == "daemon-owned Codex tool\n"
                assert evidence["limits"] == {"cpu_max": "40000 100000", "memory_max": "469762048",
                                              "pids_max": "96"}, evidence
                metrics = cli("run", "get", run)["resources"]
                assert metrics["cpu_usec"] > 0 and metrics["cgroup_memory_peak"] > 0
                assert metrics["wall_ms"] > 0 and metrics["pids_peak"] > 0
                wait_for(lambda: not Path(evidence["scope"]).exists())
                print("PASS: real Codex tool, file and model/tool network separation, process exit and lease release")
            else:
                print("PASS: Fake Provider through actual daemon, scheduler, Session/Turn and release")
            if args.review_only:
                if args.gpu_report:
                    for index in range(40):
                        (work / f"zz-bulk-{index:02d}.txt").write_text(
                            "".join(f"{line:05d}: synthetic diff comparison {'abc123' * 5}\n" for line in range(3200))
                        )
                pending = cli("diff", "snapshot", execution["execution_id"], "base", "--include-untracked")
                def capture_result():
                    snapshot = cli("diff", "get", pending["id"])
                    return snapshot if snapshot["status"] != "pending" and snapshot["status"] != "capturing" else None
                snapshot = wait_for(capture_result)
                assert snapshot["status"] == "ready" and snapshot["review_artifact"], snapshot
                server.review_commit = snapshot["review_commit_oid"]
                profile_data = json.loads(profile.read_text())
                profile_data["key"] = "reviewer"
                profile_data["definition"]["sandbox"] = "read_only"
                profile_data["definition"]["wall_seconds"] = 8 if args.review_timeout else 40
                profile.write_text(json.dumps(profile_data))
                reviewer = cli("agent-definition", "publish", project["id"], 0, profile)
                current = cli("execution", "get", execution["execution_id"])
                if args.review_timeout:
                    server.review_stall = True
                    server.review_stall_requests = 0
                    server.review_partial = threading.Event()
                    server.review_release = threading.Event()
                    previous_run = cli("run", "get", run)
                    old_patch = cli("diff", "file", snapshot["id"], 1)
                    timeout_started = time.monotonic()
                queued = cli("review", "start", execution["execution_id"], snapshot["id"], current["revision"], reviewer["id"])
                def reviewed():
                    value=cli("review", "get", queued["id"])
                    return value if value["state"] not in ("queued","running") else None
                if args.review_timeout:
                    assert server.review_partial.wait(6) and server.review_child_seen
                    active = cli("review", "get", queued["id"])
                    active_scope = scope / f"wmcterm-run-{active['run_id']}"
                    members = (active_scope / "cgroup.procs").read_text().split()
                    assert len(members) >= 2, members
                done=wait_for(reviewed,timeout=45)
                if args.review_timeout:
                    try:
                        elapsed = time.monotonic() - timeout_started
                        assert server.review_partial.is_set() and server.review_stall_requests == 1
                        assert 7 <= elapsed < 13, elapsed
                        assert done["state"] == "uncertain" and done["result"] is None and not done["decisions"], done
                        failed = cli("run", "get", done["run_id"])
                        assert (failed["state"], failed["reason_code"]) == ("uncertain", "run_deadline_elapsed"), failed
                        diagnosis = cli("run", "diagnose", done["run_id"])
                        assert diagnosis["evidence"]["scope_empty"] and diagnosis["evidence"]["lease"], diagnosis
                        assert diagnosis["can_release_for_retry"] is False, diagnosis
                        reconcile = subprocess.run([args.cli, "run", "reconcile", done["run_id"],
                                                    str(diagnosis["evidence"]["revision"]), "dirty fixture"],
                                                   env=env, capture_output=True, timeout=5)
                        assert reconcile.returncode != 0 and b"ambiguous_external_effect" in reconcile.stderr
                        expected_scope = scope / f"wmcterm-run-{done['run_id']}"
                        assert not expected_scope.exists()
                        assert cli("task", "get", task["id"])["state"] == "blocked"
                        assert cli("execution", "get", execution["execution_id"])["state"] == "blocked"
                        assert cli("run", "get", run) == previous_run
                        assert cli("diff", "file", snapshot["id"], 1) == old_patch
                        assert not (data / "review-scratch" / done["run_id"]).exists()
                        assert len(cli("run", "list", done["node_id"])["items"]) == 1
                        result = subprocess.run([args.cli,"review","decide",done["id"],execution["execution_id"],
                                                 snapshot["id"],str(done["revision"]),str(current["revision"]),
                                                 "approved","timeout may never approve"], env=env, capture_output=True)
                        assert result.returncode != 0
                        print(f"PASS: real Reviewer stalled after partial output, uncertain after {elapsed:.2f}s, scope empty after {len(members)} live processes, lease retained, one Run and no approval")
                        cli("service", "stop")
                        assert proc.wait(timeout=6) == 0
                        return
                    finally:
                        server.review_release.set()
                assert done["state"] == "reviewed" and server.review_readonly, done
                assert not (work / "reviewer-write").exists()
                assert done["result"]["snapshot_id"] == snapshot["id"] and done["result"]["run_id"] == done["run_id"]
                assert len(done["result"]["findings"]) == 1, done["result"]
                assert done["result"]["findings"][0]["path"] == "runner-output"
                assert "Unverifiable fixture finding" in done["result"]["untrusted_text"]
                if args.review_screenshot:
                    preview = Path(args.review_screenshot).resolve()
                    preview.parent.mkdir(parents=True, exist_ok=True)
                    with display(root, env) as x11, window(args, root, x11) as key:
                        gui_root(key)
                        choose(key, "Runtime fixture")
                        choose(key, "Review history")
                        choose(key, done["id"][:8])
                        subprocess.run(["import", "-window", "root", preview], env=x11, check=True)
                        choose(key, "Approve snapshot")
                        choose(key, "Release GUI review fixture")
                        wait_for(lambda: cli("review", "get", done["id"])["state"] == "approved")
                    with display(root, env) as x11, window(args, root, x11) as key:
                        gui_root(key)
                        choose(key, "Runtime fixture")
                        choose(key, "Review history")
                        choose(key, done["id"][:8])
                        assert cli("review", "get", done["id"])["state"] == "approved"
                    print("PASS: Release native GUI review, approval, fresh validation and GUI reopen")
                if args.gpu_report:
                    spec = importlib.util.spec_from_file_location(
                        "gpu_smoke", Path(__file__).with_name("orchestration-gpu-smoke.py"))
                    gpu = importlib.util.module_from_spec(spec)
                    spec.loader.exec_module(gpu)
                    def restart_fixture_daemon():
                        nonlocal proc
                        prior = cli("service", "status")["instance_id"]
                        cli("service", "stop")
                        assert proc.wait(timeout=8) == 0
                        proc = subprocess.Popen(daemon, env=env, stdout=log, stderr=log)
                        wait_for(lambda: (data / "daemon.sock").is_socket(), 10)
                        current = cli("service", "status")["instance_id"]
                        assert prior != current
                        return proc.pid

                    args.fixture_restart = restart_fixture_daemon
                    args.fixture_daemon_pid = proc.pid
                    gpu.exercise(args, root, env, cli, project, snapshot, done, server)
                cli("service","stop")
                assert proc.wait(timeout=6)==0
                print("PASS: Release daemon, real Codex inline review, readonly mounted frozen commit and validated finding")
                return
            if args.host_network_preflight:
                cli("service", "stop")
                assert proc.wait(timeout=6) == 0
                print("PASS: App Server reaches the synthetic host listener while its tools stay isolated")
                return
            if server:
                profile_data = json.loads(profile.read_text())
                profile_data["definition"]["approval"] = "operator"
                profile_data["definition"]["wall_seconds"] = 35
                profile_data["definition"]["approval_seconds"] = 22
                profile.write_text(json.dumps(profile_data))
                operator = cli("agent-definition", "publish", project["id"], 1, profile)
                approval = cli("task", "create", project["id"], other, "Approval", "request fixture approval")
                queued = cli("task", "enqueue", approval["id"], approval["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])
                request = wait_for(lambda: cli("request", "list", active[0]["id"])["items"])[0]
                assert request["state"] == "pending"
                assert request["summary"]["choices"] == ["decline"]
                if args.m3_approval_screenshot:
                    m3_pending_approval(args, root, env, cli, project["id"], approval["id"],
                                        active[0]["id"], request["id"])
                    print("PASS: M3 native Run restored pending Codex approval after GUI restart and declined it")
                else:
                    assert cli("request", "reply", request["id"], request["revision"])["state"] == "decided"
                wait_for(lambda: cli("task", "get", approval["id"])["state"] in ("succeeded", "failed"))
                assert cli("request", "list", active[0]["id"])["items"][0]["state"] == "resolved"
                interface = "M3 GUI" if args.m3_approval_screenshot else "CLI"
                print(f"PASS: real Codex approval through daemon persisted request, {interface} decline, provider resolution")

                grant_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                grant_task = cli("task", "create", project["id"], grant_tree,
                                 "Bounded grant", "request fixture permission")
                queued = cli("task", "enqueue", grant_task["id"], grant_task["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                assert request["summary"]["choices"] == ["allow_once", "decline"], request
                server.report = None
                if args.gui:
                    with display(root, env) as x11:
                        with window(args, root, x11) as key:
                            gui_root(key)
                            choose(key, "Bounded grant")
                            choose(key, "Run 1")
                            choose(key, "Approve reading this worktree for one turn")
                            wait_for(lambda: cli("request", "list", active["id"])["items"][0]["state"] == "resolved")
                else:
                    assert cli("request", "allow-once", request["id"], request["revision"])["state"] == "decided"
                wait_for(lambda: cli("task", "get", grant_task["id"])["state"] == "succeeded")
                assert cli("request", "list", active["id"])["items"][0]["state"] == "resolved"
                assert "/workspace" in json.dumps(server.granted_result), server.granted_result
                assert server.report and not any(server.report.values()), server.report
                assert (data / "worktrees" / grant_tree / "runner-output").is_file()

                outside = cli("task", "create", project["id"], other,
                              "Out of bounds grant", "request fixture permission outside")
                queued = cli("task", "enqueue", outside["id"], outside["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                assert request["summary"]["choices"] == ["decline"], request
                try:
                    cli("request", "allow-once", request["id"], request["revision"])
                except subprocess.CalledProcessError:
                    pass
                else:
                    raise AssertionError("outside read unexpectedly allowed")
                cli("request", "reply", request["id"], request["revision"])
                wait_for(lambda: cli("task", "get", outside["id"])["state"] in ("succeeded","failed"))
                print("PASS: real Codex received a bounded approval; subsequent tool still isolated and outside grant denied")

                expire_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                assert len(expire_tree) == 36 and all(c in "0123456789abcdef-" for c in expire_tree)
                with sqlite3.connect(data / "state.db") as db:
                    db.execute(f"""CREATE TRIGGER fixture_expire_queued_approval AFTER UPDATE OF state ON agent_requests
                        WHEN NEW.state='decided' AND EXISTS(
                            SELECT 1 FROM sessions s JOIN runs r ON r.id=s.run_id
                            WHERE s.id=NEW.session_id AND r.worktree_id='{expire_tree}')
                        BEGIN UPDATE agent_requests SET deadline_ms=0 WHERE id=NEW.id; END""")
                expiry = cli("task", "create", project["id"], expire_tree,
                             "Queued approval expiry", "request fixture permission")
                queued = cli("task", "enqueue", expiry["id"], expiry["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                cli("request", "allow-once", request["id"], request["revision"])
                wait_for(lambda: cli("request", "list", active["id"])["items"][0]["state"] == "resolved")
                wait_for(lambda: cli("task", "get", expiry["id"])["state"] in ("succeeded", "failed"))
                with sqlite3.connect(data / "state.db") as db:
                    decision = db.execute("SELECT json_extract(decision_json,'$.kind') FROM agent_requests WHERE id=?",
                                          (request["id"],)).fetchone()
                    assert decision == ("timed_out",), decision
                    db.execute("DROP TRIGGER fixture_expire_queued_approval")
                print("PASS: positive approval expiring before wire send becomes a denial")
                input_task = cli("task", "create", project["id"], other, "Input", "request fixture input")
                queued = cli("task", "enqueue", input_task["id"], input_task["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                assert request["method"] == "item/tool/requestUserInput"
                answer = root / "answer.json"
                answer.write_text(json.dumps({"choice": "Saffron"}))
                assert cli("request", "reply", request["id"], request["revision"], answer)["state"] == "decided"
                try:
                    cli("request", "reply", request["id"], request["revision"], answer)
                except subprocess.CalledProcessError:
                    pass
                else:
                    raise AssertionError("stale structured reply accepted")
                wait_for(lambda: cli("task", "get", input_task["id"])["state"] == "succeeded")
                assert "Saffron" in json.dumps(server.structured_result), server.structured_result
                assert cli("request", "list", active["id"])["items"][0]["state"] == "resolved"
                print("PASS: real Codex structured input, persisted CLI answer and stale reply rejection")

                if args.gui:
                    with display(root, env) as x11:
                        with window(args, root, x11) as key:
                            gui_root(key)
                            choose(key, "Create draft task")
                            choose(key, "Approval across GUI restart")
                            choose(key, "request fixture approval")
                            def approval_task():
                                return next((task for task in cli("task", "list", project["id"])["items"]
                                             if task["title"] == "Approval across GUI restart"), None)
                            restored = wait_for(approval_task)
                            choose(key, "Approval across GUI restart")
                            choose(key, "Select Agent and enqueue")
                            choose(key, "v2")
                            queued = wait_for(lambda: (task := cli("task", "get", restored["id"])) and task["execution_id"] and task)
                            execution = cli("execution", "get", queued["execution_id"])
                            active = wait_for(lambda: cli("run", "list", execution["nodes"][0]["id"])["items"])
                            active_id = active[0]["id"]
                            request = wait_for(lambda: cli("request", "list", active_id)["items"])[0]
                            assert request["state"] == "pending"
                        assert cli("request", "list", active_id)["items"][0]["state"] == "pending"
                        with window(args, root, x11) as key:
                            gui_root(key)
                            choose(key, "Approval across GUI restart")
                            choose(key, "Run 1")
                            choose(key, "Decline pending request")
                            wait_for(lambda: cli("request", "list", active_id)["items"][0]["state"] == "resolved")
                        wait_for(lambda: cli("task", "get", restored["id"])["state"] in ("succeeded","failed"))
                    print("PASS: real Codex approval survives GUI exit and is resolved in the reopened native GUI")

                short_data = json.loads(profile.read_text())
                short_data["key"] = "timeout-case"
                short_data["definition"]["approval_seconds"] = 2
                short_profile = root / "short-profile.json"
                short_profile.write_text(json.dumps(short_data))
                short_agent = cli("agent-definition", "publish", project["id"], 0, short_profile)
                timeout_task = cli("task", "create", project["id"], other,
                                   "Timeout approval", "request fixture approval")
                queued = cli("task", "enqueue", timeout_task["id"], timeout_task["revision"], short_agent["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                wait_for(lambda: cli("task", "get", timeout_task["id"])["state"] in ("succeeded", "failed"))
                with sqlite3.connect(data / "state.db") as db:
                    outcome = db.execute("SELECT q.state,json_extract(q.decision_json,'$.kind') "
                                         "FROM agent_requests q JOIN sessions s ON s.id=q.session_id WHERE s.run_id=?",
                                         (active["id"],)).fetchone()
                    assert outcome == ("resolved", "timed_out"), outcome
                print("PASS: real Codex approval deadline sends a persisted decline and resolves")
                ack_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                with sqlite3.connect(data / "state.db") as db:
                    uuid_fragment = ack_tree.replace("-", "")
                    assert len(uuid_fragment) == 32 and all(c in "0123456789abcdef" for c in uuid_fragment)
                    db.execute(f"""CREATE TRIGGER fixture_fail_request_ack BEFORE UPDATE OF state ON agent_requests
                        WHEN NEW.state='resolved' AND EXISTS(
                            SELECT 1 FROM sessions s JOIN runs r ON r.id=s.run_id
                            WHERE s.id=NEW.session_id AND r.worktree_id='{ack_tree}')
                        BEGIN SELECT RAISE(ABORT,'fixture storage failure after request sent'); END""")
                ack_task = cli("task", "create", project["id"], ack_tree,
                               "Request persistence fault", "request fixture approval")
                queued = cli("task", "enqueue", ack_task["id"], ack_task["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                cli("request", "reply", request["id"], request["revision"])
                wait_for(lambda: cli("task", "get", ack_task["id"])["state"] == "blocked")
                assert cli("request", "list", active["id"])["items"][0]["state"] == "uncertain"
                view = cli("run", "diagnose", active["id"])
                assert view["evidence"]["git_baseline_clean"] and not view["can_release_for_retry"]
                with sqlite3.connect(data / "state.db") as db:
                    db.execute("DROP TRIGGER fixture_fail_request_ack")
                print("PASS: approval confirmation storage failure retains uncertain request and lease even with a clean Worktree")
                before_ack_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                assert len(before_ack_tree) == 36 and all(c in "0123456789abcdef-" for c in before_ack_tree)
                with sqlite3.connect(data / "state.db") as db:
                    db.execute(f"""CREATE TRIGGER fixture_fail_request_send BEFORE UPDATE OF state ON agent_requests
                        WHEN NEW.state='sent' AND EXISTS(
                            SELECT 1 FROM sessions s JOIN runs r ON r.id=s.run_id
                            WHERE s.id=NEW.session_id AND r.worktree_id='{before_ack_tree}')
                        BEGIN SELECT RAISE(ABORT,'fixture storage failure before request send'); END""")
                before_send_prompt = "request fixture approval without durable send"
                before_send = cli("task", "create", project["id"], before_ack_tree, "Request send fault", before_send_prompt)
                queued = cli("task", "enqueue", before_send["id"], before_send["revision"], operator["id"])
                active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])[0]
                pending_request = wait_for(lambda: cli("request", "list", active["id"])["items"])[0]
                cli("request", "reply", pending_request["id"], pending_request["revision"])
                wait_for(lambda: cli("task", "get", before_send["id"])["state"] == "blocked")
                assert before_send_prompt not in server.acknowledged_prompts
                assert cli("request", "list", active["id"])["items"][0]["state"] == "uncertain"
                with sqlite3.connect(data / "state.db") as db:
                    db.execute("DROP TRIGGER fixture_fail_request_send")
                print("PASS: failure before durable approval send does not dispatch the response")
                profile_data["definition"]["approval"] = "deny"
                profile_data["definition"]["max_turns"] = 3
                profile.write_text(json.dumps(profile_data))
                multi = cli("agent-definition", "publish", project["id"], 2, profile)
                conversation = cli("task", "create", project["id"], other, "Conversation", "fixture first message")
                queued = cli("task", "enqueue", conversation["id"], conversation["revision"], multi["id"])

                def idle():
                    runs = cli("run", "list", queued["node_id"])["items"]
                    return runs[0] if runs and runs[0]["state"] == "waiting_input" else None

                run = wait_for(idle)
                if args.gui:
                    with display(root, env) as x11, window(args, root, x11) as key:
                        gui_root(key)
                        choose(key, "Conversation")
                        choose(key, "Run 1")
                        choose(key, "Continue")
                        choose(key, "fixture second message")
                        wait_for(lambda: len(cli("turn", "list", run["session_id"])["items"]) == 2)
                        run = wait_for(idle)
                        key("key", "Escape")
                        gui_root(key)
                        choose(key, "Conversation")
                        choose(key, "Run 1")
                        choose(key, "Finish")
                else:
                    cli("run", "continue", run["id"], run["session_id"], run["revision"], "fixture second message")
                    wait_for(lambda: len(cli("turn", "list", run["session_id"])["items"]) == 2)
                    run = wait_for(idle)
                    cli("run", "finish", run["id"], run["session_id"], run["revision"])
                wait_for(lambda: cli("task", "get", conversation["id"])["state"] == "succeeded")
                print(f"PASS: real Codex continued in one Session and finished through {'native GUI' if args.gui else 'daemon RPC'}")
                turns = cli("turn", "list", run["session_id"])["items"]
                attached = cli("session", "get", run["session_id"])
                assert len(turns) == 2 and all(turn["usage"]["total_tokens"] == 5 for turn in turns), turns
                assert attached["thread_total_tokens"] == 10, attached
                print("PASS: actual Codex cumulative usage accounts two Turns without double counting")

                def active_model_task(tree_id, title):
                    server.waiting = threading.Event()
                    server.release = threading.Event()
                    task = cli("task", "create", project["id"], tree_id, title, "wait for fixture interrupt")
                    queued = cli("task", "enqueue", task["id"], task["revision"], agent["id"])
                    assert server.waiting.wait(10), "Codex model call did not begin"
                    return task, queued

                interrupted, queued = active_model_task(other, "Interrupt")
                run = cli("run", "list", queued["node_id"])["items"][0]
                turn = cli("turn", "list", run["session_id"])["items"][0]
                if args.gui:
                    with display(root, env) as x11, window(args, root, x11) as key:
                        gui_root(key)
                        choose(key, "Interrupt")
                        choose(key, "Run 1")
                        choose(key, "Interrupt current Turn")
                        wait_for(lambda: cli("run", "get", run["id"])["state"] == "interrupted")
                else:
                    cli("run", "interrupt", run["id"], run["session_id"], run["revision"], turn["id"])
                wait_for(lambda: cli("run", "get", run["id"])["state"] == "interrupted")
                server.release.set()
                assert cli("task", "get", interrupted["id"])["state"] == "failed"
                print("PASS: daemon interrupted a specific active Codex Turn")

                cancelled, queued = active_model_task(other, "Task cancel")
                active_task = cli("task", "get", cancelled["id"])
                if args.gui:
                    with display(root, env) as x11, window(args, root, x11) as key:
                        gui_root(key)
                        choose(key, "Task cancel")
                        choose(key, "Cancel task")
                        wait_for(lambda: cli("task", "get", cancelled["id"])["state"] == "cancelled")
                else:
                    cli("task", "cancel", cancelled["id"], queued["execution_id"], active_task["revision"])
                wait_for(lambda: cli("task", "get", cancelled["id"])["state"] == "cancelled")
                server.release.set()
                print("PASS: active real Codex task cancellation persists and settles")
                deadline_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                deadline_profile = root / "deadline-profile.json"
                deadline_def = json.loads(profile.read_text())
                deadline_def["key"] = "deadline-case"
                deadline_def["definition"].update(max_turns=1, wall_seconds=5, approval_seconds=2)
                deadline_profile.write_text(json.dumps(deadline_def))
                short_deadline = cli("agent-definition", "publish", project["id"], 0, deadline_profile)

                server.waiting = threading.Event()
                server.release = threading.Event()
                stalled = cli("task", "create", project["id"], deadline_tree, "Run deadline", "wait for fixture interrupt")
                queued = cli("task", "enqueue", stalled["id"], stalled["revision"], short_deadline["id"])
                assert server.waiting.wait(5), "Codex did not start before the Run deadline"
                wait_for(lambda: cli("task", "get", stalled["id"])["state"] == "blocked", timeout=9)
                server.release.set()
                expired_run = cli("run", "list", queued["node_id"])["items"][0]
                assert expired_run["reason_code"] == "run_deadline_elapsed"
                assert expired_run["deadline_ms"] - expired_run["created_ms"] == 5000
                with sqlite3.connect(data / "state.db") as db:
                    raw = db.execute("SELECT process_json FROM runs WHERE id=?", (expired_run["id"],)).fetchone()[0]
                    proof = json.loads(raw)
                    assert proof["exit"]["scope_empty"] and not Path(proof["scope"]).exists()
                print("PASS: real stalled Codex honors the Run deadline and clears the cgroup")
                budget_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                budget_profile = root / "soft-budget-profile.json"
                budget_def = json.loads(profile.read_text())
                budget_def["key"] = "soft-budget"
                budget_def["definition"].update(max_turns=2, soft_token_budget=4)
                budget_profile.write_text(json.dumps(budget_def))
                budget_agent = cli("agent-definition", "publish", project["id"], 0, budget_profile)
                limited = cli("task", "create", project["id"], budget_tree, "Soft budget", "report fixture usage budget")
                budget_execution = cli("task", "enqueue", limited["id"], limited["revision"], budget_agent["id"])
                wait_for(lambda: cli("task", "get", limited["id"])["state"] in ("succeeded", "failed"))
                capped = cli("run", "list", budget_execution["node_id"])["items"][0]
                assert (capped["state"], capped["reason_code"]) in {
                    ("completed", None), ("interrupted", "soft_token_budget_reached")}, capped
                assert capped["soft_token_budget"] == 4
                assert capped["token_budget"] == {"limit_tokens": 4, "reported_tokens": 5,
                    "cached_input_tokens": 0, "overshoot_tokens": 1, "status": "exceeded"}, capped
                turns = cli("turn", "list", capped["session_id"])["items"]
                assert len(turns) == 1 and turns[0]["state"] == capped["state"] and turns[0]["thread_total_tokens"] == 5, turns
                with sqlite3.connect(data / "state.db") as db:
                    event = db.execute("SELECT event_json FROM events WHERE kind='run.token_budget_reached' AND object_id=?",
                                       (capped["id"],)).fetchone()
                    assert json.loads(event[0]) == {"reported_tokens": 5, "soft_token_budget": 4, "overshoot_tokens": 1}, event
                print(f"PASS: Codex Turn {capped['state']} and budget overshoot persisted independently; no second Turn")
                failed_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                failed, queued = active_model_task(failed_tree, "App Server exit")
                with sqlite3.connect(data / "state.db") as db:
                    run, evidence = db.execute("SELECT id,process_json FROM runs WHERE node_id=?",
                                               (queued["node_id"],)).fetchone()
                (Path(json.loads(evidence)["scope"]) / "cgroup.kill").write_text("1")
                wait_for(lambda: cli("task", "get", failed["id"])["state"] == "blocked")
                assert cli("run", "get", run)["state"] == "uncertain"
                with sqlite3.connect(data / "state.db") as db:
                    assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (1,)
                server.release.set()
                print("PASS: abrupt App Server loss quarantines the real Run and preserves its lease")

                start_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                assert len(start_tree) == 36 and all(c in "0123456789abcdef-" for c in start_tree)
                with sqlite3.connect(data / "state.db") as db:
                    db.execute(f"""CREATE TRIGGER fixture_fail_runner_evidence BEFORE UPDATE OF process_json ON runs
                        WHEN OLD.worktree_id='{start_tree}' AND OLD.state='starting' AND NEW.process_json IS NOT NULL
                        BEGIN SELECT RAISE(ABORT,'fixture storage failure after spawn'); END""")
                start_task = cli("task", "create", project["id"], start_tree, "Start evidence failure",
                                 "must never be sent to the model")
                queued = cli("task", "enqueue", start_task["id"], start_task["revision"], agent["id"])
                wait_for(lambda: cli("task", "get", start_task["id"])["state"] == "blocked")
                with sqlite3.connect(data / "state.db") as db:
                    run, launch_scope = db.execute(
                        "SELECT r.id,json_extract(i.input_json,'$.scope') FROM runs r JOIN operation_intents i "
                        "ON i.resource_id=r.id WHERE r.node_id=? AND i.kind='runner.launch' AND i.state='uncertain'",
                        (queued["node_id"],)).fetchone()
                    assert db.execute("SELECT COUNT(*) FROM turns t JOIN sessions s ON t.session_id=s.id WHERE s.run_id=?",
                                      (run,)).fetchone() == (0,)
                    assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (1,)
                    db.execute("DROP TRIGGER fixture_fail_runner_evidence")
                wait_for(lambda: not Path(launch_scope).exists())
                assert not cli("run", "diagnose", run)["can_release_for_retry"]
                print("PASS: real runner spawn evidence failure clears the process scope before any Turn and retains the lease")

                before_turn_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                assert len(before_turn_tree) == 36 and all(c in "0123456789abcdef-" for c in before_turn_tree)
                with sqlite3.connect(data / "state.db") as db:
                    db.execute(f"""CREATE TRIGGER fixture_fail_turn_intent BEFORE INSERT ON turns
                        WHEN EXISTS(
                            SELECT 1 FROM sessions s JOIN runs r ON r.id=s.run_id
                            WHERE s.id=NEW.session_id AND r.worktree_id='{before_turn_tree}')
                        BEGIN SELECT RAISE(ABORT,'fixture storage failure before Turn send'); END""")
                before_turn_prompt = "must not reach model without durable Turn"
                before_turn = cli("task", "create", project["id"], before_turn_tree, "Turn persistence fault",
                                  before_turn_prompt)
                queued = cli("task", "enqueue", before_turn["id"], before_turn["revision"], agent["id"])
                wait_for(lambda: cli("task", "get", before_turn["id"])["state"] == "blocked")
                assert before_turn_prompt not in server.seen_prompts
                with sqlite3.connect(data / "state.db") as db:
                    assert db.execute("SELECT COUNT(*) FROM worktree_claims c JOIN runs r ON r.id=c.run_id WHERE r.node_id=?",
                                      (queued["node_id"],)).fetchone() == (1,)
                    db.execute("DROP TRIGGER fixture_fail_turn_intent")
                print("PASS: failure before durable Turn creation does not reach the model and keeps the lease")
                atomic_tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                with sqlite3.connect(data / "state.db") as db:
                    assert atomic_tree.replace("-", "").isalnum()
                    db.execute(f"""CREATE TRIGGER fixture_fail_turn_completion BEFORE UPDATE OF state ON turns
                        WHEN NEW.state='completed' AND EXISTS(
                            SELECT 1 FROM sessions s JOIN runs r ON r.id=s.run_id
                            WHERE s.id=NEW.session_id AND r.worktree_id='{atomic_tree}')
                        BEGIN SELECT RAISE(ABORT,'fixture storage failure after tool effect'); END""")
                atomic_task = cli("task", "create", project["id"], atomic_tree, "Storage failure",
                                  "measure fixture isolation")
                queued = cli("task", "enqueue", atomic_task["id"], atomic_task["revision"], agent["id"])
                wait_for(lambda: cli("task", "get", atomic_task["id"])["state"] == "blocked")
                assert (data / "worktrees" / atomic_tree / "runner-output").is_file()
                with sqlite3.connect(data / "state.db") as db:
                    run, evidence = db.execute("SELECT id,process_json FROM runs WHERE node_id=? AND state='uncertain'",
                                               (queued["node_id"],)).fetchone()
                    assert json.loads(evidence)["exit"]["scope_empty"]
                    assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (1,)
                    db.execute("DROP TRIGGER fixture_fail_turn_completion")
                diagnose = cli("run", "diagnose", run)
                assert diagnose["evidence"]["scope_empty"] and not diagnose["can_release_for_retry"]
                try:
                    cli("run", "reconcile", run, diagnose["evidence"]["revision"], "fixture dirty evidence")
                except subprocess.CalledProcessError:
                    pass
                else:
                    raise AssertionError("dirty Worktree was unsealed")
                # Preserve the fixture artifact outside the Worktree. The daemon touches no checkout files.
                (data / "worktrees" / atomic_tree / "runner-output").rename(root / "preserved-output")
                diagnose = cli("run", "diagnose", run)
                assert diagnose["can_release_for_retry"], diagnose
                resolution = cli("run", "reconcile", run, diagnose["evidence"]["revision"], "fixture artifact preserved")
                assert resolution["state"] == "uncertain" and resolution["operation_id"]
                failed = cli("task", "get", atomic_task["id"])
                assert failed["state"] == "failed"
                retried = cli("task", "retry", atomic_task["id"], failed["execution_id"], failed["revision"], agent["id"])
                assert retried["execution_id"] != failed["execution_id"]
                wait_for(lambda: cli("task", "get", atomic_task["id"])["state"] == "succeeded")
                assert cli("run", "get", run)["state"] == "uncertain"
                print("PASS: dirty evidence blocks reconciliation; verified clean baseline and explicit decision allow a new Execution")
                print("PASS: real tool effect persists after injected SQLite completion failure; lease remains held")

                server.waiting = threading.Event()
                server.release = threading.Event()
                pending = cli("task", "create", project["id"], other, "Crash", "wait for fixture interrupt")
                queued = cli("task", "enqueue", pending["id"], pending["revision"], agent["id"])
                assert server.waiting.wait(10), "Codex did not reach the model before crash"
                with sqlite3.connect(data / "state.db") as db:
                    run, original = db.execute("SELECT id,process_json FROM runs WHERE node_id=?",
                                               (queued["node_id"],)).fetchone()
                    old_scope = Path(json.loads(original)["scope"])
                assert old_scope.is_dir() and "populated 1" in (old_scope / "cgroup.events").read_text()
                proc.kill()
                assert proc.wait(timeout=5) == -9
                if args.daemon:
                    replacement_unit = args.unit.removesuffix(".service") + "-recovery.service"
                    proc = subprocess.Popen([
                        "systemd-run", "--user", "--collect", "--wait", "--pipe", "--slice=-.slice",
                        "--unit=" + replacement_unit, "--property=Delegate=cpu memory pids",
                        "--property=PrivateNetwork=yes", "--property=PrivateUsers=yes",
                        "--property=KillMode=control-group", "--property=RuntimeMaxSec=25s",
                        *("--setenv=" + key + "=" + val for key, val in env.items()), *daemon,
                    ], stdout=log, stderr=log)
                else:
                    proc = subprocess.Popen(daemon, env=env, stdout=log, stderr=log)
                wait_for(lambda: proc.poll() is None and cli("service", "status"), timeout=12)
                assert cli("task", "get", pending["id"])["state"] == "blocked"
                assert cli("run", "get", run)["state"] == "uncertain"
                with sqlite3.connect(data / "state.db") as db:
                    assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (1,)
                    evidence = db.execute("SELECT process_json FROM runs WHERE id=?", (run,)).fetchone()[0]
                    assert json.loads(evidence)["restart_scope_empty"]
                assert not old_scope.exists()
                server.release.set()
                if replacement_unit:
                    diagnosis = cli("run", "diagnose", run)
                    assert diagnosis["can_release_for_retry"], diagnosis
                    decision = cli("run", "reconcile", run, diagnosis["evidence"]["revision"], "reviewed local fixture")
                    assert decision["state"] == "uncertain"
                    with sqlite3.connect(data / "state.db") as db:
                        assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone() == (0,)
                    print("PASS: separate release-daemon unit proved scope cleanup, preserved history and explicitly released the lease")
                print("PASS: SIGKILL of daemon with real Codex in active Turn, scope cleanup, uncertain lease retained")
            if args.gui:
                gui_create(args, root, env, cli, project["id"])
            cli("service", "stop")
            assert proc.wait(timeout=6) == 0
            log.seek(0)
            assert "fixture storage failure after tool effect" not in log.read(), "raw SQLite error leaked to daemon log"
        except Exception:
            log.seek(0)
            print(log.read())
            with sqlite3.connect(data / "state.db") as db:
                print(db.execute("SELECT state,reason_code,process_json FROM runs").fetchall())
            raise
        finally:
            if replacement_unit and proc.poll() is None:
                subprocess.run(["systemctl", "--user", "stop", replacement_unit], timeout=6, check=False)
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", required=True)
    program = parser.add_mutually_exclusive_group(required=True)
    program.add_argument("--fixture")
    program.add_argument("--daemon")
    parser.add_argument("--codex")
    parser.add_argument("--unit")
    parser.add_argument("--gui", action="store_true")
    parser.add_argument("--review-only", action="store_true")
    parser.add_argument("--review-screenshot")
    parser.add_argument("--m3-approval-screenshot", type=lambda path: Path(path).resolve())
    parser.add_argument("--review-timeout", action="store_true")
    parser.add_argument("--gpu-report")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--budget-preflight", action="store_true")
    mode.add_argument("--host-network-preflight", action="store_true")
    args = parser.parse_args()
    if args.m3_approval_screenshot and (not args.daemon or not args.codex or not args.unit):
        parser.error("--m3-approval-screenshot requires Release daemon and isolated Codex")
    args.review_only |= args.review_timeout or bool(args.gpu_report)
    if args.gpu_report and args.review_timeout:
        parser.error("--gpu-report requires a successful synthetic review")
    if args.review_only and (not args.codex or not args.unit or args.gui):
        parser.error("--review-only requires isolated Codex without GUI")
    if args.daemon and (not args.codex or not args.unit or args.budget_preflight or args.host_network_preflight):
        parser.error("--daemon requires --codex and --unit in the isolated local acceptance mode")
    if (args.budget_preflight or args.host_network_preflight) and (not args.codex or not args.unit or args.gui):
        parser.error("preflight requires --codex and --unit, without --gui")
    args.cli = str(Path(args.cli).resolve(strict=True))
    if args.daemon:
        args.daemon = str(Path(args.daemon).resolve(strict=True))
    else:
        args.fixture = str(Path(args.fixture).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-", dir="/tmp") as temp:
        if args.codex:
            scope = prepare_unit(args.unit)
            if args.budget_preflight:
                with BudgetPreflight() as server:
                    thread = threading.Thread(target=server.serve_forever, daemon=True)
                    thread.start()
                    try:
                        exercise(args, Path(temp), scope, server)
                    finally:
                        server.shutdown()
                        thread.join()
                raise SystemExit(2)
            spec = importlib.util.spec_from_file_location("codex_fixture",
                                                           Path(__file__).with_name("orchestration-codex-host-smoke.py"))
            fixture = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(fixture)
            with ThreadingHTTPServer(("127.0.0.1", 0), fixture.Fixture) as server:
                server.report = None
                server.seen_prompts = set()
                server.acknowledged_prompts = set()
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    exercise(args, Path(temp), scope, server)
                finally:
                    server.shutdown()
                    thread.join()
        else:
            exercise(args, Path(temp), None, None)


if __name__ == "__main__":
    main()
