#!/usr/bin/env python3
"""Exercise the daemon-owned single-Agent runtime with Fake or real Codex and a local model."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import shlex
import sqlite3
import subprocess
import tempfile
from contextlib import contextmanager
import threading
import time
from http.server import ThreadingHTTPServer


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
    gui = subprocess.Popen([args.cli, "gui"], cwd=root, env=env,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    def key(*command):
        return subprocess.check_output(["xdotool", *command], env=env, text=True).strip()
    try:
        window = wait_for(lambda: key("search", "--name", "^wmcterm$"), timeout=9).splitlines()[0]
        key("windowfocus", "--sync", window)
        time.sleep(.4)
        yield key
    finally:
        gui.terminate()
        gui.wait(timeout=5)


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


def exercise(args, root, scope, server):
    data, repo, home = (root / name for name in ("data", "repo", "synthetic-home"))
    for path in (data, repo, home):
        path.mkdir(mode=0o700)
    secret = home / "synthetic-credential"
    secret.write_text("fixture only")
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home),
           "WMCTERMD_DATA_DIR": str(data), "GIT_CONFIG_GLOBAL": "/dev/null",
           "GIT_CONFIG_NOSYSTEM": "1", "RUST_LOG": "warn"}
    daemon = [args.fixture, "fake"] if not server else [
        args.fixture, "codex", args.codex, str(scope), str(server.server_port)]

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
            project = cli("project", "register", repo)
            tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
            other = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
            work = data / "worktrees" / tree
            profile = root / "profile.json"
            profile.write_text(json.dumps({"key": "fixture", "name": "Fixture", "definition": {
                "provider": "codex" if server else "fake", "role": "fixture", "model": "default",
                "instructions": "", "sandbox": "workspace", "approval": "deny",
                "max_turns": 1, "wall_seconds": 20, "approval_seconds": 5,
            }}))
            agent = cli("agent-definition", "publish", project["id"], 0, profile)
            if server:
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
                metrics = cli("run", "get", run)["resources"]
                assert metrics["cpu_usec"] > 0 and metrics["cgroup_memory_peak"] > 0
                assert metrics["wall_ms"] > 0 and metrics["pids_peak"] > 0
                wait_for(lambda: not Path(evidence["scope"]).exists())
                print("PASS: real Codex tool, file and model/tool network separation, process exit and lease release")
            else:
                print("PASS: Fake Provider through actual daemon, scheduler, Session/Turn and release")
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
                assert cli("request", "reply", request["id"], request["revision"])["state"] == "decided"
                wait_for(lambda: cli("task", "get", approval["id"])["state"] in ("succeeded", "failed"))
                assert cli("request", "list", active[0]["id"])["items"][0]["state"] == "resolved"
                print("PASS: real Codex approval through daemon persisted request, CLI decline, provider resolution")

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
                            restored = cli("task", "create", project["id"], other,
                                           "Approval across GUI restart", "request fixture approval")
                            queued = cli("task", "enqueue", restored["id"], restored["revision"], operator["id"])
                            active = wait_for(lambda: cli("run", "list", queued["node_id"])["items"])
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
                cli("run", "continue", run["id"], run["session_id"], run["revision"], "fixture second message")
                wait_for(lambda: len(cli("turn", "list", run["session_id"])["items"]) == 2)
                run = wait_for(idle)
                cli("run", "finish", run["id"], run["session_id"], run["revision"])
                wait_for(lambda: cli("task", "get", conversation["id"])["state"] == "succeeded")
                print("PASS: real Codex continued in one Session and finished through daemon RPC")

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
                cli("run", "interrupt", run["id"], run["session_id"], run["revision"], turn["id"])
                wait_for(lambda: cli("run", "get", run["id"])["state"] == "interrupted")
                server.release.set()
                assert cli("task", "get", interrupted["id"])["state"] == "failed"
                print("PASS: daemon interrupted a specific active Codex Turn")

                cancelled, queued = active_model_task(other, "Task cancel")
                active_task = cli("task", "get", cancelled["id"])
                cli("task", "cancel", cancelled["id"], queued["execution_id"], active_task["revision"])
                wait_for(lambda: cli("task", "get", cancelled["id"])["state"] == "cancelled")
                server.release.set()
                print("PASS: active real Codex task cancellation persists and settles")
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
                print("PASS: SIGKILL of daemon with real Codex in active Turn, scope cleanup, uncertain lease retained")
            if args.gui:
                gui_create(args, root, env, cli, project["id"])
            cli("service", "stop")
            assert proc.wait(timeout=6) == 0
        except Exception:
            log.seek(0)
            print(log.read())
            with sqlite3.connect(data / "state.db") as db:
                print(db.execute("SELECT state,reason_code,process_json FROM runs").fetchall())
            raise
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", required=True)
    parser.add_argument("--fixture", required=True)
    parser.add_argument("--codex")
    parser.add_argument("--unit")
    parser.add_argument("--gui", action="store_true")
    args = parser.parse_args()
    args.cli = str(Path(args.cli).resolve(strict=True))
    args.fixture = str(Path(args.fixture).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-", dir="/tmp") as temp:
        if args.codex:
            scope = prepare_unit(args.unit)
            spec = importlib.util.spec_from_file_location("codex_fixture",
                                                           Path(__file__).with_name("orchestration-codex-host-smoke.py"))
            fixture = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(fixture)
            with ThreadingHTTPServer(("127.0.0.1", 0), fixture.Fixture) as server:
                server.report = None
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
