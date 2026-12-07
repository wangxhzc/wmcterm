#!/usr/bin/env python3
"""Workflow catalog and DAG verification on a disposable Git project."""

import argparse
import json
import runpy
import sqlite3
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer


AGENT = """schema = 1
key = "implementer"
name = "Implementer"
provider = "codex"
role = "implementer"
instructions = "fixture revision"

[permissions]
sandbox = "workspace"
"""


def wait_for(check, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        outcome = check()
        if outcome:
            return outcome
        time.sleep(.05)
    raise AssertionError("fixture did not reach expected state")


def workflow_in_gui(options, env, root, task_title, enqueue_payload=None):
    gui_env = {**env, "DISPLAY": os.environ["DISPLAY"], "XAUTHORITY": os.environ["XAUTHORITY"],
               "WGPU_BACKEND": "gl", "WMCTERM_UI_LANGUAGE": "en", "WMCTERM_FRAME_METRICS": "1"}
    for name in ("XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
        path = root / name
        path.mkdir(mode=0o700, exist_ok=True)
        gui_env[name] = str(path)

    def key(*arguments):
        return subprocess.check_output(["xdotool", *map(str, arguments)], env=gui_env, text=True).strip()

    with (root / "frames.log").open("w") as log, subprocess.Popen(
            [options.cli, "gui"], env=gui_env, cwd=root, stdout=log, stderr=log) as app:
        try:
            def visible():
                try:
                    return key("search", "--onlyvisible", "--pid", app.pid).splitlines()
                except subprocess.CalledProcessError:
                    return False

            window = wait_for(visible)[-1]
            key("windowfocus", "--sync", window)
            time.sleep(.8)
            key("key", "ctrl+shift+p")
            time.sleep(.3)
            path = [("orchestration.tasks","Project tasks"),("repo","Tasks"),(task_title,"Task and execution")]
            if enqueue_payload is None:
                path += [("Workflow dependencies","Workflow dependencies"),("approve","Workflow node")]
            else:
                path += [("Select Workflow revision","Workflow revisions"),("serial_fixture",None)]
            for entry, title in path:
                key("type", "--clearmodifiers", entry)
                key("key", "Return")
                if title is not None:
                    try:
                        wait_for(lambda: f"wmcterm_view {title}" in (root / "frames.log").read_text())
                    except AssertionError as error:
                        raise AssertionError(f"expected {title} after {entry!r}: "
                                             + (root / "frames.log").read_text()[-4000:]) from error
                time.sleep(.3)
                if title in ("Workflow dependencies", "Workflow node"):
                    options.screenshots.mkdir(parents=True, exist_ok=True)
                    screenshot = options.screenshots / ("dag.png" if title == "Workflow dependencies" else "gate.png")
                    subprocess.run(["import", "-window", "root", screenshot], env=gui_env, check=True)
                    assert screenshot.stat().st_size > 1000
            choice, title = ("Approve gate","Workflow node") if enqueue_payload is None else (
                enqueue_payload,"Task and execution")
            key("type", "--clearmodifiers", choice)
            key("key", "Return")
            wait_for(lambda: (root / "frames.log").read_text().count(f"wmcterm_view {title}") >= 2)
        finally:
            app.terminate()
            app.wait(timeout=5)


def exercise(options, root, model=None):
    home = root / "home"
    repo = root / "repo"
    for directory in (home, repo):
        directory.mkdir()
    (root / "data").mkdir(mode=0o700)
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "WMCTERMD_DATA_DIR": str(root / "data"),
           "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

    def git(*arguments):
        subprocess.run(["git", "-C", repo, *arguments], env=env, check=True, capture_output=True)

    def run(*arguments, error=None):
        completed = subprocess.run([options.cli, *map(str, arguments)], env=env,
                                   text=True, capture_output=True, timeout=12)
        if error:
            assert completed.returncode != 0 and error in completed.stderr, completed
            return
        completed.check_returncode()
        return json.loads(completed.stdout)

    def available():
        try:
            return run("service", "status")
        except subprocess.CalledProcessError:
            return None

    def start():
        command = [options.fixture, "fake"] if options.fixture else [options.daemon, "run"]
        if model is not None:
            command.extend(["--verify-local-codex", options.codex, str(model.server_port)])
        process = subprocess.Popen(command, env=env)
        try:
            assert wait_for(available)["agent_execution_enabled"] is False
            return process
        except BaseException:
            process.kill()
            process.wait(timeout=5)
            raise

    git("init", "-q")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "--allow-empty", "-qm", "base")
    process = start()
    try:
        project = run("project", "register", repo)["id"]
        source = root / "implementer.toml"
        agent_source = AGENT.replace('provider = "codex"', 'provider = "fake"') if options.fixture else AGENT
        source.write_text(agent_source)
        agent = run("agent-definition", "publish-toml", project, 0, source)
        templates = run("workflow", "templates")["items"]
        assert templates[0]["key"] == "agent_gate"
        workflow = root / "workflow.toml"
        workflow.write_text(templates[0]["toml"])
        preview = run("workflow", "validate", project, workflow)
        assert preview["graph"]["nodes"][0]["agent"]["revision_id"] == agent["id"]
        first = run("workflow", "publish-template", project, 0, "agent_gate")
        assert first["digest"] == preview["digest"]
        run("workflow", "publish", project, 0, workflow, error="revision_conflict")
        source.write_text(agent_source.replace("fixture revision", "new revision"))
        updated = run("agent-definition", "publish-toml", project, 1, source)
        workflow.write_text(templates[0]["toml"].replace("implementer@1", "implementer@2"))
        second = run("workflow", "publish", project, 1, workflow)
        workflow.write_text(templates[0]["toml"].replace('needs = ["implement"]', 'needs = ["absent"]'))
        run("workflow", "validate", project, workflow, error="unknown node absent")
        run("workflow", "revoke", project, first["id"], 1)
        run("service", "stop")
        assert process.wait(timeout=10) == 0
        process = start()
        old = run("workflow", "get", first["id"])
        new = run("workflow", "get", second["id"])
        assert old["revoked_ms"] is not None and old["graph"]["nodes"][0]["agent"]["revision_id"] == agent["id"]
        assert new["revoked_ms"] is None and new["graph"]["nodes"][0]["agent"]["revision_id"] == updated["id"]
        assert len(run("workflow", "list", project)["items"]) == 2
        print("PASS: TOML validation, published revisions, diagnostics, immutable Agent pins, revocation and service restart")

        if options.fixture or model is not None:
            graph = templates[0]["toml"].replace('key = "agent_gate"', 'key = "serial_fixture"')
            graph = graph.replace('[[nodes]]', '[inputs.run_second]\ntype = "bool"\ndefault = true\n\n[[nodes]]', 1)
            graph = graph.replace('[[nodes]]\nid = "approve"', """[nodes.outputs.status]
type = "string"
source = "result.status"

[[nodes]]
id = "approve" """.rstrip(), 1)
            workflow.write_text(graph + """
[[nodes]]
id = "finalize"
kind = "agent"
agent = "implementer@2"
workspace = "task_write"
needs = ["approve"]
when = { all = [{ eq = [{ ref = "inputs.run_second" }, { value = true }] }, { eq = [{ ref = "nodes.implement.outputs.status" }, { value = "succeeded" }] }] }
prompt = "{{ inputs.spec }} {{ node_inputs.prior }}"
[nodes.inputs]
prior = { ref = "nodes.implement.outputs.status" }
""")
            serial = run("workflow", "publish", project, 0, workflow)
            tree = run("worktree", "create", project, run("project","get",project)["revision"])["worktree_id"]
            payload = root / "inputs.json"
            payload.write_text(json.dumps({"spec": "measure fixture isolation" if model else "isolated DAG smoke"}))

            def enqueue(title):
                task = run("task", "create", project, tree, title, "legacy spec")
                queued = run("workflow", "enqueue", task["id"], task["revision"], serial["id"], payload)
                return task["id"], queued["execution_id"]

            def state(execution):
                return run("execution", "get", execution)

            def node(execution, key):
                return next(item for item in state(execution)["nodes"] if item["key"] == key)

            paused = run("scheduler", "pause", run("scheduler", "status")["revision"])
            if options.screenshots:
                task = run("task","create",project,tree,"serial","legacy spec")
                workflow_in_gui(options, env, root, "serial", payload.read_text())
                execution = run("task","get",task["id"])["execution_id"]
            else:
                _, execution = enqueue("serial")
            assert len(state(execution)["edges"]) == 2
            assert node(execution, "implement")["state"] == "pending"
            run("scheduler", "resume", paused["revision"])
            gate = wait_for(lambda: (item if (item := node(execution, "approve"))["state"] == "waiting_input" else None))
            first_node = node(execution, "implement")
            first_run = run("run", "list", first_node["id"])["items"]
            assert len(first_run) == 1 and first_run[0]["state"] == "completed"
            assert first_node["agent_revision_id"] == agent["id"]
            assert first_node["result"] == {"outputs": {"status": "succeeded"}, "run_id": first_run[0]["id"]}
            assert run("run", "list", node(execution, "finalize")["id"])["items"] == []
            run("execution", "pause", execution, state(execution)["revision"])
            run("service", "stop")
            assert process.wait(timeout=10) == 0
            process = start()
            assert run("gate", "get", gate["id"])["state"] == "waiting_input"
            assert state(execution)["paused"] is True
            assert run("run", "list", first_node["id"])["items"] == first_run
            run("gate", "resolve", gate["id"], project, gate["revision"], "approve", error="gate binding")
            if options.screenshots:
                workflow_in_gui(options, env, root, "serial")
                assert run("gate", "get", gate["id"])["state"] == "succeeded"
                print("PASS: Release native Workflow selection, enqueue, dependency view and gate decision")
            else:
                run("gate", "resolve", gate["id"], execution, gate["revision"], "approve")
            run("gate", "resolve", gate["id"], execution, gate["revision"], "approve", error="revision_conflict")
            assert not run("run", "list", node(execution, "finalize")["id"])["items"]
            run("execution", "resume", execution, state(execution)["revision"])
            wait_for(lambda: state(execution)["state"] == "succeeded")
            last = node(execution, "finalize")
            assert last["agent_revision_id"] == updated["id"]
            assert len(run("run", "list", last["id"])["items"]) == 1

            if model is not None:
                output = root / "data" / "worktrees" / tree / "workflow-runs.txt"
                assert output.read_text().splitlines() == ["synthetic DAG tool"] * 2
                assert len(model.acknowledged_prompts) == 2
                print("PASS: Release daemon, two real Codex Runs, scoped tools, durable gate across restart and local SSE")
                payload.write_text(json.dumps({"spec":"wait for fixture interrupt"}))
                task, interrupted = enqueue("interrupted")
                wait_for(model.waiting.is_set)
                first = node(interrupted,"implement")["id"]
                old_run = run("run","list",first)["items"][0]["id"]
                process.kill()
                process.wait(timeout=10)
                model.release.set()
                process = start()
                assert state(interrupted)["state"] == "blocked"
                assert run("run","get",old_run)["state"] == "uncertain"
                assert run("run","list",node(interrupted,"finalize")["id"])["items"] == []
                with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro", uri=True) as db:
                    assert db.execute("SELECT run_id FROM worktree_claims WHERE worktree_id=?",(tree,)).fetchone() == (old_run,)
                run("workflow","retry",task,interrupted,run("task","get",task)["revision"],serial["id"],payload,
                    error="ambiguous_external_effect")
                print("PASS: daemon SIGKILL during a real Workflow Turn preserves uncertainty and lease, blocks downstream and retry")
                return
            payload.write_text(json.dumps({"spec": "skip successor", "run_second": False}))
            _, skipped = enqueue("conditional")
            gate = wait_for(lambda: (item if (item := node(skipped, "approve"))["state"] == "waiting_input" else None))
            run("gate", "resolve", gate["id"], skipped, gate["revision"], "approve")
            assert state(skipped)["state"] == "succeeded" and node(skipped, "finalize")["state"] == "skipped"
            assert run("run", "list", node(skipped, "finalize")["id"])["items"] == []

            payload.write_text(json.dumps({"spec": "cancel at gate"}))
            task, cancelled = enqueue("cancelled")
            wait_for(lambda: node(cancelled, "approve")["state"] == "waiting_input")
            run("task", "cancel", task, cancelled, run("task","get",task)["revision"])
            assert state(cancelled)["state"] == "cancelled"
            assert not run("run", "list", node(cancelled, "finalize")["id"])["items"]
            task, rejected = enqueue("reject then retry")
            gate = wait_for(lambda: (item if (item := node(rejected, "approve"))["state"] == "waiting_input" else None))
            run("gate", "resolve", gate["id"], rejected, gate["revision"], "changes_requested")
            assert node(rejected,"approve")["result"]["decision"] == "changes_requested"
            assert state(rejected)["state"] == "failed" and node(rejected,"finalize")["state"] == "cancelled"
            retry = run("workflow","retry",task,rejected,run("task","get",task)["revision"],serial["id"],payload)
            assert retry["execution_id"] != rejected and state(rejected)["state"] == "failed"
            wait_for(lambda: node(retry["execution_id"], "approve")["state"] == "waiting_input")
            active_retry = retry["execution_id"]
            run("task", "cancel", task, active_retry, run("task","get",task)["revision"])
            now_ms = time.time_ns() // 1_000_000
            first_due = now_ms - 235_000
            active = run("schedule", "create", project, serial["id"], 60_000, first_due, payload)
            assert active["state"] == "paused"
            patch = root / "schedule-patch.json"
            patch.write_text(json.dumps({"inputs":{"spec":"updated scheduled input"}}))
            active = run("schedule","update",active["id"],active["revision"],patch)
            assert active["inputs"]["spec"] == "updated scheduled input"
            both_paused = run("scheduler","pause",run("scheduler","status")["revision"])
            project_paused = run("project","pause",project,run("project","get",project)["revision"])
            run("schedule","resume",active["id"],active["revision"])
            assert run("schedule","get",active["id"])["occurrences"] == []
            run("scheduler","resume",both_paused["revision"])
            time.sleep(.4)
            assert run("schedule","get",active["id"])["occurrences"] == []
            run("project","resume",project,project_paused["revision"])
            triggered = wait_for(lambda: (item if (item := run("schedule","get",active["id"]))["occurrences"] else None))
            due = triggered["last_due_ms"]
            assert triggered["next_due_ms"] == due + 60_000
            assert (due-first_due) % 60_000 == 0 and now_ms - due < 60_000
            assert len(triggered["occurrences"]) == 1
            scheduled = triggered["occurrences"][0]
            wait_for(lambda: node(scheduled["execution_id"],"approve")["state"] == "waiting_input")
            run("service","stop")
            assert process.wait(timeout=10) == 0
            process = start()
            unchanged = wait_for(lambda: (item if (item := run("schedule","get",active["id"]))["reason_code"]
                                          == "previous_occurrence_active" else None), seconds=20)
            assert unchanged["occurrences"] == [scheduled]
            rewind = root / "schedule-update.json"
            rewind.write_text(json.dumps({"first_due_ms":first_due+1}))
            run("schedule","update",active["id"],unchanged["revision"],rewind,error="after the last occurrence")
            disabled = run("schedule","disable",active["id"],unchanged["revision"])
            assert disabled["state"] == "disabled"
            assert run("schedule","list",project)["items"][0]["id"] == active["id"]
            count = len(run("task","list",project)["items"])
            blocked = run("schedule","create",project,serial["id"],60_000,now_ms,payload)
            run("schedule","resume",blocked["id"],blocked["revision"])
            no_tree = wait_for(lambda: (item if (item := run("schedule","get",blocked["id"]))["reason_code"]
                                       == "worktree_unavailable" else None))
            assert no_tree["occurrences"] == [] and len(run("task","list",project)["items"]) == count
            run("schedule","disable",blocked["id"],no_tree["revision"])
            print("PASS: schedule default pause, project/global gates, UTC catch-up, restart, overlap and rollback")
            print("PASS: Fake Runner DAG, root inputs, pause, revision binding, gate restart, structured output, skip, cancellation and explicit retry")
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=lambda path: str(Path(path).resolve()), required=True)
    parser.add_argument("--screenshots", type=Path)
    parser.add_argument("--fixture", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--unit")
    parser.add_argument("--codex", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--cli", type=lambda path: str(Path(path).resolve()), required=True)
    options = parser.parse_args()
    if bool(options.codex) != bool(options.unit) or options.codex and options.fixture:
        parser.error("real Codex requires its own delegated --unit and the Release daemon")
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-workflow-", dir="/tmp") as directory:
        root = Path(directory)
        if not options.codex:
            exercise(options, root)
        else:
            runtime = runpy.run_path(str(Path(__file__).with_name("orchestration-runtime-smoke.py")))
            runtime["prepare_unit"](options.unit)
            fixture = runpy.run_path(str(Path(__file__).with_name("orchestration-codex-host-smoke.py")))["Fixture"]
            with ThreadingHTTPServer(("127.0.0.1", 0), fixture) as server:
                server.command = "printf 'synthetic DAG tool\\n' >> /workspace/workflow-runs.txt"
                server.waiting = threading.Event()
                server.release = threading.Event()
                server.seen_prompts = set()
                server.acknowledged_prompts = set()
                worker = threading.Thread(target=server.serve_forever, daemon=True)
                worker.start()
                try:
                    exercise(options, root, server)
                finally:
                    server.shutdown()
                    worker.join()
