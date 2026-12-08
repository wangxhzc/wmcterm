#!/usr/bin/env python3
"""Isolated real Git, SQLite, CLI and wmctermd P1 end-to-end smoke."""

import concurrent.futures
import json
import os
from pathlib import Path
import shlex
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid


def wait_for(predicate):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.03)
    raise AssertionError("timed out waiting for fixture")


def test(daemon, cli, root, gui, require_nul, p2_catalog):
    data = root / "data"
    repo = root / "checkout with 空格"
    repo.mkdir()
    env = {**os.environ, "WMCTERMD_DATA_DIR": str(data)}
    processes = []

    def git(*args, cwd=repo):
        return subprocess.check_output(["git", "-C", cwd, *args], text=True).strip()

    def endpoint():
        try:
            return rpc("service.status") is not None
        except (OSError, ValueError):
            return False

    def start(extra=None):
        proc = subprocess.Popen([daemon, "run"], env=extra or env)
        processes.append(proc)
        wait_for(endpoint)
        assert proc.poll() is None
        return proc

    def rpc(method, **params):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(20)
            sock.connect(str(data / "daemon.sock"))
            with sock.makefile("rwb") as stream:
                def send(name, arguments):
                    frame = {"jsonrpc": "2.0", "id": name, "method": name, "params": arguments}
                    stream.write(json.dumps(frame).encode() + b"\n")
                    stream.flush()
                    return json.loads(stream.readline())
                hello = send("service.hello", {"protocol": {"major": 1}, "client": {"namespace": "fixture"}})
                assert hello["result"]["protocol"]["major"] == 1
                result = send(method, params)
                return result.get("result", result.get("error"))

    def run_cli(*args):
        return json.loads(subprocess.check_output([cli, *args], env=env, text=True))

    try:
        git("init", "-q")
        (repo / "hello.txt").write_text("fixture\n")
        git("add", "hello.txt")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base")
        oid = git("rev-parse", "HEAD")
        if require_nul:
            external = root / 'external 空格 "quote"\nsecond line'
            git("worktree", "add", "--detach", external, oid)
            result = subprocess.check_output(["git", "-C", repo, "worktree", "list", "--porcelain", "-z"])
            assert b"worktree " + os.fsencode(external) + b"\0" in result
        proc = start()
        second = subprocess.run([daemon, "run"], env=env, capture_output=True, timeout=5)
        assert second.returncode != 0 and b"already in use" in second.stderr
        assert run_cli("service", "status")["agent_execution_enabled"] is False
        preview = rpc("project.preview", path=str(repo))
        assert preview["checkout_path"] == str(repo)
        assert preview["base_oid"] == oid
        assert preview["branch"] == git("rev-parse", "--abbrev-ref", "HEAD")
        assert preview["existing_project_id"] is None
        stale = rpc("project.register", path=str(repo), name="Stale preview",
                    expected_base_oid="0" * 40, idempotency_key=str(uuid.uuid4()))
        assert stale.get("code") is not None and not run_cli("project", "list")["items"]
        project = run_cli("project", "register", str(repo), "Fixture project")
        assert run_cli("project", "list")["items"][0]["id"] == project["id"]
        assert rpc("project.preview", path=str(repo))["existing_project_id"] == project["id"]
        if gui:
            for key, value in (("XDG_RUNTIME_DIR", "runtime"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "gui-data")):
                directory = root / value
                directory.mkdir(mode=0o700)
                env[key] = str(directory)
            env.update(WGPU_BACKEND="gl", WMCTERM_UI_LANGUAGE="en", WMCTERM_FRAME_METRICS="1")
            for key in ("WMCTERM_CONTROL_SOCKET", "WMCTERM_SOCKET", "WMCTERM_WORKSPACE_ID", "WMCTERM_PANE_ID", "WMCTERM_SURFACE_ID"):
                env.pop(key, None)
            gui_log = root / "workbench-gui.log"
            with gui_log.open("w") as output:
                app = subprocess.Popen([cli, "gui"], cwd=root, env=env, stderr=output)
            processes.append(app)
            def window():
                return subprocess.run(["xdotool", "search", "--name", "^wmcterm$"], capture_output=True, text=True).stdout.strip()
            wait_for(window)
            subprocess.run(["xdotool", "windowfocus", "--sync", window().splitlines()[0]], check=True)
            time.sleep(0.8)
            subprocess.run(["xdotool", "key", "ctrl+shift+p"], check=True)
            subprocess.run(["xdotool", "type", "project.navigate"], check=True)
            subprocess.run(["xdotool", "key", "Return"], check=True)
            time.sleep(1)
            subprocess.run(["xdotool", "type", "Fixture project"], check=True)
            subprocess.run(["xdotool", "key", "Return"], check=True)
            wait_for(lambda: any(item["name"] == "Fixture project" and Path(item["cwd"]) == repo
                                 for item in run_cli("workspace", "list")))
            def key(*keys):
                subprocess.run(["xdotool", "key", "--clearmodifiers", *keys], check=True)

            def select(label):
                subprocess.run(["xdotool", "type", "--clearmodifiers", label], check=True)
                key("Return")
                time.sleep(0.6)

            key("ctrl+shift+p")
            select("Open Project Tasks")
            select("Fixture project")
            select("Tasks")
            select("Create draft task")
            select("GUI draft")
            select("Original instructions")
            def drafts():
                return rpc("task.list", project_id=project["id"], state="draft")["items"]

            wait_for(drafts)
            draft = drafts()[0]
            select("Filter")
            select("GUI draft")
            select("Edit task title")
            key("ctrl+a")
            select("Edited GUI draft")
            wait_for(lambda: rpc("task.get", task_id=draft["id"])["title"] == "Edited GUI draft")
            key("Escape")
            key("ctrl+shift+p")
            select("Background Codex Setup")
            wait_for(lambda: "wmcterm_view Background Codex" in gui_log.read_text())
            assert run_cli("service", "status")["execution_block_reason"] == "production_dispatch_disabled"
            key("Escape")
            app.terminate()
            app.wait(timeout=5)
            print("PASS: project management GUI, draft create/filter/edit, and Codex setup navigation")
        assert rpc("project.update", project_id=project["id"], expected_revision=0,
                   idempotency_key=str(uuid.uuid4()), state="paused")["code"] == -32013
        paused = run_cli("project", "pause", project["id"], "1")
        assert paused["state"] == "paused"
        bad = rpc("worktree.create", project_id=project["id"], expected_revision=2, idempotency_key=str(uuid.uuid4()))
        assert bad["code"] == -32015
        project = run_cli("project", "resume", project["id"], "2")

        params = dict(project_id=project["id"], expected_revision=project["revision"], idempotency_key=str(uuid.uuid4()))
        with concurrent.futures.ThreadPoolExecutor() as pool:
            results = list(pool.map(lambda _: rpc("worktree.create", **params), range(2)))
        assert results[0] == results[1], results
        created = results[0]
        assert rpc("worktree.create", **{**params, "base_ref": "HEAD"})["code"] == -32014
        tree = run_cli("worktree", "get", created["worktree_id"])
        path = Path(tree["path_label"])
        assert tree["state"] == "ready" and git("rev-parse", "HEAD", cwd=path) == oid
        assert (path / "hello.txt").read_text() == "fixture\n"
        assert run_cli("project", "register", str(path))["id"] == project["id"]
        if p2_catalog:
            profile = root / "agent.json"
            definition = {
                "provider": "codex", "role": "implementation", "model": "default",
                "instructions": "Fixture only", "sandbox": "read_only", "approval": "deny",
                "max_turns": 1, "wall_seconds": 30, "approval_seconds": 10,
            }
            profile.write_text(json.dumps({"key": "fixture", "name": "Fixture", "definition": definition}))
            revision = run_cli("agent-definition", "publish", project["id"], "0", str(profile))
            definition["instructions"] = "Changed fixture"
            profile.write_text(json.dumps({"key": "fixture", "name": "Fixture", "definition": definition}))
            second_revision = run_cli("agent-definition", "publish", project["id"], "1", str(profile))
            assert second_revision["version"] == 2
            assert run_cli("agent-definition", "get", revision["id"])["definition"]["instructions"] == "Fixture only"
            scheduler = run_cli("scheduler", "status")
            paused = run_cli("scheduler", "pause", str(scheduler["revision"]))
            assert paused["paused"] and not paused["dispatch_enabled"]
            task = run_cli("task", "create", project["id"], tree["id"], "Fixture", "No external execution")
            enq = dict(task_id=task["id"], expected_revision=task["revision"],
                       agent_revision_id=revision["id"], idempotency_key=str(uuid.uuid4()))
            execution = rpc("task.enqueue", **enq)
            assert execution == rpc("task.enqueue", **enq) and execution["state"] == "queued"
            listed = rpc("task.list", project_id=project["id"], state="queued")["items"]
            assert len(listed) == 1 and listed[0]["id"] == task["id"]
            assert listed[0]["worktree_id"] == tree["id"] and listed[0]["execution_state"] == "queued"
            assert not rpc("task.list", project_id=project["id"], state="running")["items"]
            frozen = rpc("execution.get", execution_id=execution["execution_id"])
            assert frozen["primary_worktree_id"] == frozen["nodes"][0]["worktree_id"] == tree["id"]
            assert frozen["nodes"][0]["agent_revision_id"] == revision["id"]
            assert frozen["base_oid"] == oid
            blocked = rpc("worktree.remove", worktree_id=tree["id"], expected_revision=tree["revision"],
                          idempotency_key=str(uuid.uuid4()))
            assert blocked["code"] == -32015
            run_cli("service", "stop")
            assert proc.wait(timeout=6) == 0
            proc = start()
            assert run_cli("scheduler", "status")["paused"]
            assert run_cli("task", "get", task["id"])["execution_id"] == execution["execution_id"]
            assert not run_cli("scheduler", "resume", str(paused["revision"]))["dispatch_enabled"]
            cancelled = run_cli("task", "cancel", task["id"], execution["execution_id"], str(execution["revision"]))
            assert cancelled["state"] == "cancelled"
            with sqlite3.connect(data / "state.db") as db:
                assert db.execute("SELECT COUNT(*) FROM runs").fetchone() == (0,)
                db.execute("INSERT INTO runs (id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms) VALUES (?,?,?,?,?,?,'uncertain','{}',0,0)",
                           (str(uuid.uuid4()), execution["node_id"], tree["id"], 1, 1, "old-epoch"))
            retry = rpc("task.retry", task_id=task["id"], expected_revision=cancelled["revision"],
                        parent_execution_id=execution["execution_id"], agent_revision_id=revision["id"],
                        idempotency_key=str(uuid.uuid4()))
            assert retry["code"] == -32019
        (path / "untracked").write_text("preserve")
        blocked = rpc("worktree.remove", worktree_id=tree["id"], expected_revision=tree["revision"],
                      idempotency_key=str(uuid.uuid4()))
        assert rpc("operation.get", operation_id=blocked["operation_id"])["state"] == "failed"
        assert (path / "untracked").read_text() == "preserve"
        (path / "untracked").unlink()
        tree = run_cli("worktree", "get", tree["id"])
        assert run_cli("worktree", "remove", tree["id"], str(tree["revision"]))["state"] == "done"
        assert git("rev-parse", tree["branch_ref"]) == oid
        assert not path.exists()
        assert not git("status", "--porcelain")

        run_cli("service", "stop")
        assert proc.wait(timeout=6) == 0
        assert not (data / "daemon.sock").exists()
        proc = start()
        assert run_cli("project", "get", project["id"])["revision"] == project["revision"]
        assert run_cli("worktree", "get", tree["id"])["state"] == "removed"
        via_cli = run_cli("worktree", "create", project["id"], str(project["revision"]))
        assert via_cli["state"] == "done"
        cli_tree = run_cli("worktree", "get", via_cli["worktree_id"])
        assert run_cli("worktree", "remove", cli_tree["id"], str(cli_tree["revision"]))["state"] == "done"
        snapshot = rpc("state.snapshot")
        events = rpc("events.list", stream_id=snapshot["stream_id"], after_seq=0)["events"]
        assert len(events) > 3 and events[-1]["seq"] == snapshot["high_watermark"]
        run_cli("service", "stop")
        assert proc.wait(timeout=6) == 0

        # Simulate a daemon killed during Git dispatch, both before the Git
        # effect and after checkout success while the process still holds the lock.
        bindir = root / "bin"
        bindir.mkdir()
        wrapper = bindir / "git"
        real_git = shlex.quote(shutil.which("git"))
        for timing in ("during", "after"):
            ready = root / f"git-{timing}-ready"
            release = root / f"git-{timing}-release"
            if timing == "after":
                work = f'{real_git} "$@" || exit "$?"'
                exit_code = 0
            else:
                work = ":"
                exit_code = 73
            wrapper.write_text(f'''#!/bin/sh
case " $* " in
  *" worktree add "*)
    {work}
    touch {shlex.quote(str(ready))}
    while [ ! -f {shlex.quote(str(release))} ]; do sleep 0.05; done
    exit {exit_code} ;;
esac
exec {real_git} "$@"
''')
            wrapper.chmod(0o700)
            proc = start({**env, "PATH": f"{bindir}:{env['PATH']}"})
            with concurrent.futures.ThreadPoolExecutor() as pool:
                create = pool.submit(rpc, "worktree.create", **{**params, "idempotency_key": str(uuid.uuid4())})
                try:
                    wait_for(ready.exists)
                    with sqlite3.connect(data / "state.db") as db:
                        op, target = db.execute(
                            "SELECT id,resource_id FROM operation_intents WHERE state='dispatching'"
                        ).fetchone()
                    proc.kill()
                    proc.wait(timeout=5)
                    still_locked = subprocess.run([daemon, "run"], env=env, capture_output=True, timeout=5)
                    assert still_locked.returncode != 0 and b"already in use" in still_locked.stderr
                finally:
                    release.touch()
                try:
                    create.result(timeout=10)
                except (OSError, ValueError):
                    pass
            time.sleep(0.2)
            proc = start()
            expected = "done" if timing == "after" else "uncertain"
            assert rpc("operation.get", operation_id=op)["state"] == expected
            assert (data / "worktrees" / target).exists() == (timing == "after")
            run_cli("service", "stop")
            assert proc.wait(timeout=6) == 0

        # Insert a never-dispatched intent at a conflicting filesystem target.
        conflict = str(uuid.uuid4())
        conflict_op = str(uuid.uuid4())
        conflict_path = data / "worktrees" / conflict
        conflict_path.mkdir()
        (conflict_path / "keep.txt").write_text("do not remove")
        with sqlite3.connect(data / "state.db") as db:
            path_bytes = os.fsencode(conflict_path)
            db.execute("INSERT INTO worktrees VALUES (?,?,?,?,?,?,'managed','creating',1,0,0)",
                       (conflict, project["id"], path_bytes, path_bytes, f"refs/heads/wmcterm/{conflict}", oid))
            db.execute("INSERT INTO operation_intents VALUES (?,'worktree.create','worktree',?,'test',NULL,'planned','{}',NULL,0,0)",
                       (conflict_op, conflict))
            preflight, planned_op = str(uuid.uuid4()), str(uuid.uuid4())
            planned_path = os.fsencode(data / "worktrees" / preflight)
            db.execute("INSERT INTO worktrees VALUES (?,?,?,?,?,?,'managed','creating',1,0,0)",
                       (preflight, project["id"], planned_path, planned_path, f"refs/heads/wmcterm/{preflight}", oid))
            db.execute("INSERT INTO operation_intents VALUES (?,'worktree.create','worktree',?,'test',NULL,'planned','{}',NULL,0,0)",
                       (planned_op, preflight))
        proc = start()
        assert rpc("operation.get", operation_id=planned_op)["state"] == "done"
        trees = run_cli("worktree", "list", project["id"])["items"]
        recovered = [item for item in trees if item["state"] == "ready" and item["id"] != preflight]
        assert len(recovered) == 1 and git("rev-parse", "HEAD", cwd=recovered[0]["path_label"]) == oid
        assert rpc("operation.get", operation_id=conflict_op)["state"] == "uncertain"
        assert (conflict_path / "keep.txt").read_text() == "do not remove"
        run_cli("service", "stop")
        assert proc.wait(timeout=6) == 0
        displaced = root / "manually displaced checkout"
        Path(recovered[0]["path_label"]).rename(displaced)
        proc = start()
        assert run_cli("worktree", "get", recovered[0]["id"])["state"] == "needs_attention"
        assert (displaced / "hello.txt").read_text() == "fixture\n"
        if p2_catalog:
            # Real daemon crash with a known live fixture process and a durable
            # old-epoch Run. Recovery must quarantine the Run and keep its lease.
            old = run_cli("service", "status")["instance_id"]
            orphan = subprocess.Popen(["/bin/sleep", "30"])
            processes.append(orphan)
            task = run_cli("task", "create", project["id"], preflight, "Restart fixture", "No actual Agent")
            execution = rpc("task.enqueue", task_id=task["id"], expected_revision=task["revision"],
                            agent_revision_id=revision["id"], idempotency_key=str(uuid.uuid4()))
            run_id = str(uuid.uuid4())
            with sqlite3.connect(data / "state.db") as db:
                db.execute("UPDATE tasks SET state='running' WHERE id=?", (task["id"],))
                db.execute("UPDATE executions SET state='running' WHERE id=?", (execution["execution_id"],))
                db.execute("UPDATE nodes SET state='running' WHERE id=?", (execution["node_id"],))
                db.execute("INSERT INTO runs (id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,process_json,created_ms,deadline_ms) VALUES (?,?,?,?,?,?,'running','{}',?,0,0)",
                           (run_id, execution["node_id"], preflight, 1, 1, old, json.dumps({"pid": orphan.pid})))
                db.execute("INSERT INTO worktree_claims (worktree_id,claim_id,run_id,owner_kind,epoch,acquired_ms) VALUES (?,?,?,'run',?,0)",
                           (preflight, str(uuid.uuid4()), run_id, old))
            proc.kill()
            proc.wait(timeout=5)
            proc = start()
            assert orphan.poll() is None
            blocked_task = run_cli("task", "get", task["id"])
            assert blocked_task["state"] == "blocked"
            with sqlite3.connect(data / "state.db") as db:
                assert db.execute("SELECT state,reason_code FROM runs WHERE id=?", (run_id,)).fetchone() == ("uncertain", "daemon_epoch_changed")
                assert db.execute("SELECT run_id FROM worktree_claims WHERE worktree_id=?", (preflight,)).fetchone() == (run_id,)
            retry = rpc("task.retry", task_id=task["id"], expected_revision=blocked_task["revision"],
                        parent_execution_id=execution["execution_id"], agent_revision_id=revision["id"],
                        idempotency_key=str(uuid.uuid4()))
            assert retry["code"] == -32019
            orphan.terminate()
            orphan.wait(timeout=5)
            print("PASS: live fixture survives real daemon crash; restart quarantines old epoch and retains write claim")
        run_cli("service", "stop")
        assert proc.wait(timeout=6) == 0
    finally:
        for proc in processes:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


if __name__ == "__main__":
    args = [arg for arg in sys.argv[1:] if arg not in ("--gui", "--require-nul", "--p2-catalog")]
    daemon = Path(args[0] if args else "target/debug/wmctermd").resolve()
    cli = Path(args[1] if len(args) > 1 else "target/debug/wmcterm").resolve()
    with tempfile.TemporaryDirectory(prefix="wmcterm-p1-") as directory:
        test(daemon, cli, Path(directory), "--gui" in sys.argv, "--require-nul" in sys.argv, "--p2-catalog" in sys.argv)
    print("PASS: isolated P1 CLI, daemon, Git, duplicate requests, dirty/path protection and crash recovery")

    if "--p2-catalog" in sys.argv:
        print("PASS: P2 catalog, durable pause, frozen binding, cancellation and uncertain retry gate")
