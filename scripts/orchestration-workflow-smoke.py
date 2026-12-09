#!/usr/bin/env python3
"""Workflow catalog and DAG verification on a disposable Git project."""

import argparse
import io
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


def workflow_in_gui(options, env, root, task_title, enqueue_payload=None, review_path=None):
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
            if review_path is not None:
                path += review_path
            elif enqueue_payload is None:
                path += [("Workflow dependencies","Workflow dependencies"),("approve","Workflow node")]
            else:
                path += [("Select Workflow revision","Workflow revisions"),("serial_fixture",None)]
            for entry, title, *position in path:
                key("type", "--clearmodifiers", entry)
                for _ in range(position[0] if position else 0):
                    key("key", "Down")
                key("key", "Return")
                if title is not None:
                    try:
                        wait_for(lambda: f"wmcterm_view {title}" in (root / "frames.log").read_text())
                    except AssertionError as error:
                        if review_path is not None:
                            subprocess.run(["import", "-window", "root", options.screenshots / "failed-navigation.png"], env=gui_env)
                        raise AssertionError(f"expected {title} after {entry!r}: "
                                             + (root / "frames.log").read_text()[-4000:]) from error
                time.sleep(.3)
                if review_path is None and title in ("Workflow dependencies", "Workflow node"):
                    options.screenshots.mkdir(parents=True, exist_ok=True)
                    prefix = f"{task_title}-" if task_title in ("parallel","parallel_review") else ""
                    screenshot = options.screenshots / (prefix + ("dag.png" if title == "Workflow dependencies" else "gate.png"))
                    subprocess.run(["import", "-window", "root", screenshot], env=gui_env, check=True)
                    assert screenshot.stat().st_size > 1000
            if review_path is not None:
                options.screenshots.mkdir(parents=True, exist_ok=True)
                screenshot=options.screenshots / ("retry-preview.png" if title=="Selective retry preview" else "file-artifact.png")
                subprocess.run(["import","-window","root",screenshot],env=gui_env,check=True)
                assert screenshot.stat().st_size>1000
                return
            choice, title = ("Approve gate","Workflow node") if enqueue_payload is None else (
                enqueue_payload,"Task and execution")
            key("type", "--clearmodifiers", choice)
            key("key", "Return")
            wait_for(lambda: (root / "frames.log").read_text().count(f"wmcterm_view {title}") >= 2)
        finally:
            app.terminate()
            app.wait(timeout=5)


def capture_file_artifact(options, env, root, project, task, execution, node):
    """Restore the native node route and follow its binary artifact link."""
    from types import SimpleNamespace
    import csv

    runtime = runpy.run_path(str(Path(__file__).with_name("orchestration-runtime-smoke.py")))
    folder = root / "artifact-shot"
    folder.mkdir()
    with runtime["display"](folder, env) as x11:
        x11["WMCTERM_FRAME_METRICS"] = "1"
        location = Path(x11["XDG_DATA_HOME"]) / "wmcterm/project-execution-location.json"
        location.parent.mkdir()
        location.write_text(json.dumps({"version": 1, "project": project, "task": task,
                                        "view": "node", "execution": execution, "node": node}))
        with runtime["window"](SimpleNamespace(cli=options.cli), folder, x11) as key:
            window = key("search", "--name", "^wmcterm$").splitlines()[0]
            key("windowsize", window, "1200", "740")
            key("mousemove", "--window", window, "173", "20", "click", "1")
            log = folder / "gui-smoke.log"
            wait_for(lambda: "wmcterm_view Workflow node" in log.read_text())
            shot = folder / "node.png"

            def artifact_label():
                subprocess.run(["import", "-window", window, shot], env=x11, check=True)
                scaled = subprocess.check_output(["convert", shot, "-negate", "-auto-level", "-resize", "200%", "png:-"])
                data = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
                                               input=scaled, stderr=subprocess.DEVNULL).decode()
                for row in csv.DictReader(io.StringIO(data), delimiter="\t"):
                    if row["text"].casefold() == "binary":
                        return int(row["left"]) // 2 + 6, int(row["top"]) // 2 + 5
                return None

            x, y = wait_for(artifact_label, 12)
            key("mousemove", "--window", window, str(x), str(y), "click", "1")
            wait_for(lambda: "wmcterm_view Workflow artifact" in log.read_text())
            subprocess.run(["import", "-window", window, options.file_artifact_shot], env=x11, check=True)
            print("PASS: native Project node opened the immutable binary file artifact")


def exercise(options, root, model=None):
    home = root / "home"
    repo = root / "repo"
    for directory in (home, repo):
        directory.mkdir()
    (root / "data").mkdir(mode=0o700)
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "WMCTERMD_DATA_DIR": str(root / "data"),
           "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

    if options.fixture:
        helper = root / "git-fixture"
        helper.mkdir()
        wrapper = helper / "git"
        wrapper.write_text("""#!/usr/bin/python3
import os
from pathlib import Path
import subprocess
import sys
import time

root = Path(__file__).parent
git = ["/usr/bin/git", *sys.argv[1:]]
if sys.argv[-3:] == ["update-ref", "--no-deref", "--stdin"] and (root / "armed").exists():
    transaction = sys.stdin.buffer.read()
    result = subprocess.run(git, input=transaction)
    if result.returncode == 0 and b"create refs/wmcterm/integrations/" in transaction:
        (root / "published").write_bytes(transaction)
        deadline = time.monotonic() + 8
        while not (root / "released").exists() and time.monotonic() < deadline:
            time.sleep(.025)
    sys.exit(result.returncode)
os.execv(git[0], git)
""")
        wrapper.chmod(0o700)
        env["PATH"] = str(helper) + ":" + env["PATH"]

    def git(*arguments):
        subprocess.run(["git", "-C", repo, *arguments], env=env, check=True, capture_output=True)

    def run(*arguments, error=None):
        completed = subprocess.run([options.cli, *map(str, arguments)], env=env,
                                   text=True, capture_output=True, timeout=12)
        if error:
            assert completed.returncode != 0 and error in completed.stderr, completed
            return
        try:
            completed.check_returncode()
        except subprocess.CalledProcessError as error:
            if arguments[:2] != ("service", "status"):
                raise AssertionError(completed.stderr.strip()) from error
            raise
        return json.loads(completed.stdout)

    def inject_event_failure(kind, object_id):
        assert kind in ("workflow.gate_decided", "task.enqueued", "schedule.triggered")
        assert all(ch in "0123456789abcdef-" for ch in object_id)
        with sqlite3.connect(root / "data" / "state.db") as db:
            db.execute(f"""CREATE TRIGGER injected_event_failure BEFORE INSERT ON events
                WHEN NEW.kind = '{kind}' AND NEW.object_id = '{object_id}'
                BEGIN SELECT RAISE(ABORT, 'injected operation commit failure'); END""")

    def clear_event_failure():
        with sqlite3.connect(root / "data" / "state.db") as db:
            db.execute("DROP TRIGGER injected_event_failure")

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
            artifact = run("artifact","get",execution,first_node["id"],"status")
            assert artifact["value"] == "succeeded" and artifact["producer_run_id"] == first_run[0]["id"]
            assert run("artifact","list",execution)["items"][0]["sha256"] == artifact["sha256"]
            run("artifact","get",project,first_node["id"],"status",error="artifact not found")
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

            workflow.write_text("""
schema = 1
key = "parallel_fixture"
name = "Two independent writers"
max_parallel = 2

[resources]
cpu_millicores = 1000
memory_mib = 1024
pids = 256

[[nodes]]
id = "left"
kind = "agent"
agent = "implementer@2"
workspace = "branch_write"
prompt = "parallel writer left: measure fixture isolation"

[nodes.outputs.commit]
type = "git_commit"
source = "managed.commit"

[[nodes]]
id = "right"
kind = "agent"
agent = "implementer@2"
workspace = "branch_write"
prompt = "parallel writer right: measure fixture isolation"

[nodes.outputs.commit]
type = "git_commit"
source = "managed.commit"

[[nodes]]
id = "integrate"
kind = "integrate"
workspace = "branch_write"
needs = ["left", "right"]
[nodes.inputs]
left = { ref = "nodes.left.outputs.commit" }
right = { ref = "nodes.right.outputs.commit" }

[[nodes]]
id = "approve"
kind = "gate"
needs = ["integrate"]
workspace = "none"
gate = "operator_approval"
""")
            parallel = run("workflow", "publish", project, 0, workflow)
            payload.write_text("{}")
            task = run("task", "create", project, tree, "parallel", "isolated writers")
            execution = run("workflow", "enqueue", task["id"], task["revision"], parallel["id"], payload)["execution_id"]
            if model is not None:
                assert model.parallel_arrived.wait(15), "two Codex Runs did not reach the SSE fixture concurrently"
                with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro", uri=True) as db:
                    active = db.execute("""SELECT COUNT(*),COUNT(DISTINCT c.worktree_id)
                        FROM worktree_claims c JOIN runs r ON r.id=c.run_id JOIN nodes n ON n.id=r.node_id
                        WHERE n.execution_id=? AND r.state='running'""",(execution,)).fetchone()
                    assert active == (2, 2), active
                assert state(execution)["reserved_resources"] == {"cpu_millicores": 1000, "memory_mib": 1024, "pids": 256}
                model.parallel_release.set()
            gate = wait_for(lambda: (item if (item := node(execution, "approve"))["state"] == "waiting_input" else None), seconds=20)
            writers = [node(execution, key) for key in ("left", "right")]
            assert len({item["worktree_id"] for item in writers} | {tree}) == 3
            commit_oids = []
            for writer in writers:
                assert writer["state"] == "succeeded"
                assert len(run("run", "list", writer["id"])["items"]) == 1
                location = root / "data" / "worktrees" / writer["worktree_id"]
                assert location.is_dir()
                commit = run("artifact", "get", execution, writer["id"], "commit")["value"]
                def resolve(*args):
                    return subprocess.check_output(["git", "-C", repo, *args], env=env, text=True).strip()
                assert commit["kind"] == "git_commit"
                commit_oids.append(commit["oid"])
                assert resolve("rev-parse", commit["ref"]) == commit["oid"]
                assert resolve("rev-parse", commit["oid"] + "^") == commit["base_oid"]
                assert resolve("rev-parse", commit["source_ref"]) == commit["base_oid"]
                assert resolve("rev-parse", "HEAD") == commit["base_oid"]
                assert state(execution)["reserved_resources"] == {"cpu_millicores": 0, "memory_mib": 0, "pids": 0}

                if model:
                    assert (location / f'{writer["key"]}.txt').read_text().strip() == writer["key"]
            merged = node(execution, "integrate")
            assert merged["state"] == "succeeded"
            candidate = merged["result"]["candidate"]
            assert resolve("rev-parse", candidate["ref"]) == candidate["oid"]
            snapshot = run("diff","get",candidate["snapshot_id"])
            assert snapshot["status"]=="ready" and snapshot["head_oid"]==candidate["oid"]
            assert snapshot["execution_id"]==execution and snapshot["review_artifact"]
            parents = resolve("rev-list", "--parents", "-n1", candidate["oid"]).split()[1:]
            assert parents == list(dict.fromkeys(commit_oids))
            if model:
                assert resolve("show", candidate["oid"] + ":left.txt") == "left"
                assert resolve("show", candidate["oid"] + ":right.txt") == "right"
            print("PASS: trusted Integration produced a fixed-OID candidate without changing source refs")
            git("update-ref", candidate["ref"], candidate["base_oid"], candidate["oid"])
            run("gate","resolve",gate["id"],execution,gate["revision"],"approve",
                error="Integration candidate ref changed")
            git("update-ref", candidate["ref"], candidate["oid"], candidate["base_oid"])
            if options.screenshots:
                workflow_in_gui(options, env, root, "parallel")
            else:
                run("gate", "resolve", gate["id"], execution, gate["revision"], "approve")
            assert state(execution)["state"] == "succeeded"
            assert node(execution,"approve")["result"]["candidates"] == [{"oid":candidate["oid"],"ref":candidate["ref"]}]
            print("PASS: branch writers receive separate provisioned Worktrees on the formal scheduler")
            paused = run("scheduler", "pause", run("scheduler", "status")["revision"])
            task = run("task", "create", project, tree, "cancel before Git", "keep Git unchanged")
            cancelled = run("workflow", "enqueue", task["id"], task["revision"], parallel["id"], payload)["execution_id"]
            reservations = [node(cancelled, key)["worktree_id"] for key in ("left", "right")]
            left = node(cancelled, "left")
            run("node", "pause", cancelled, left["id"], left["revision"])

            run("service", "stop")
            assert process.wait(timeout=10) == 0
            process = start()
            assert node(cancelled, "left")["paused"] is True
            left = node(cancelled, "left")
            run("node", "resume", cancelled, left["id"], left["revision"])
            for reserved in reservations:
                assert run("worktree", "get", reserved)["state"] == "creating"
                assert not (root / "data" / "worktrees" / reserved).exists()
            run("task", "cancel", task["id"], cancelled, run("task", "get", task["id"])["revision"])
            for reserved in reservations:
                assert run("worktree", "get", reserved)["state"] == "removed"
                assert not (root / "data" / "worktrees" / reserved).exists()
            with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro", uri=True) as db:
                assert db.execute("""SELECT COUNT(*) FROM operation_intents WHERE state='failed'
                    AND json_extract(input_json,'$.execution_id')=?
                    AND json_extract(outcome_json,'$.reason')='node_ended_before_dispatch'""",
                    (cancelled,)).fetchone() == (2,)
            run("scheduler", "resume", paused["revision"])
            print("PASS: restart preserves paused branch reservations; cancelling settles them without dispatching Git")

            def exercise_review_templates():
                nonlocal process
                for key in ("planner","reviewer"):
                    source.write_text(agent_source.replace('key = "implementer"',f'key = "{key}"')
                        .replace('role = "implementer"',f'role = "{key}"')
                        .replace('sandbox = "workspace"','sandbox = "read_only"'))
                    run("agent-definition","publish-toml",project,0,source)
                for template in ("serial_review","parallel_review"):
                    revision = run("workflow","publish-template",project,0,template)
                    scratch_tree = run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                    task = run("task","create",project,scratch_tree,template,"five-role fixture")
                    payload.write_text(json.dumps({"spec":"measure fixture isolation"}))
                    reviewed_execution = run("workflow","enqueue",task["id"],task["revision"],revision["id"],payload)["execution_id"]
                    approval = wait_for(lambda: (entry if (entry := node(reviewed_execution,"approve"))["state"]=="waiting_input" else None),
                                        seconds=35)
                    candidate=node(reviewed_execution,"integrate")["result"]["candidate"]
                    ready_gate=run("gate","get",approval["id"])
                    review=run("review","get",ready_gate["review"]["id"])
                    report=node(reviewed_execution,"test")["result"]["test"]
                    plan=node(reviewed_execution,"plan")
                    assert json.loads(run("artifact","get",reviewed_execution,plan["id"],"plan")["value"])["steps"]
                    assert report["exit_code"]==0 and report["candidate_oid"]==candidate["oid"]
                    assert report["snapshot_id"]==review["snapshot_id"]==candidate["snapshot_id"]
                    for name,key in (("candidate_snapshot","integrate"),("test_report","test"),("review_findings","review")):
                        producer=node(reviewed_execution,key)
                        entry=run("artifact","get",reviewed_execution,producer["id"],name)
                        assert entry["snapshot_id"]==candidate["snapshot_id"] and len(entry["sha256"])==64
                        assert run("artifact","list",reviewed_execution)["items"]
                    if model is not None:
                        assert model.review_readonly and len(review["result"]["findings"])==1
                    if options.fixture and template=="serial_review":
                        test_node=node(reviewed_execution,"test")["id"]
                        with sqlite3.connect(root/"data"/"state.db") as db:
                            original=db.execute("SELECT payload FROM workflow_candidate_artifacts WHERE node_id=? AND name='test_report'",(test_node,)).fetchone()[0]
                            db.execute("UPDATE workflow_candidate_artifacts SET payload=? WHERE node_id=? AND name='test_report'",(b'{"exit_code":0}',test_node))
                        run("artifact","get",reviewed_execution,test_node,"test_report",error="artifact integrity mismatch")
                        run("gate","resolve",approval["id"],reviewed_execution,approval["revision"],"approve",ready_gate["review"]["revision"],error="artifact integrity mismatch")
                        with sqlite3.connect(root/"data"/"state.db") as db:
                            db.execute("UPDATE workflow_candidate_artifacts SET payload=? WHERE node_id=? AND name='test_report'",(original,test_node))
                        print("PASS: tampered test data cannot be read or used to approve a candidate")
                    # Old or missing Review revisions cannot approve the Workflow gate.
                    run("gate","resolve",approval["id"],reviewed_execution,approval["revision"],"approve",0,error="revision_conflict")
                    if options.fixture and template=="serial_review":
                        inject_event_failure("workflow.gate_decided",approval["id"])
                        run("gate","resolve",approval["id"],reviewed_execution,approval["revision"],
                            "approve",ready_gate["review"]["revision"],error="storage_unavailable")
                        process.kill()
                        assert process.wait(timeout=10)==-9
                        clear_event_failure()
                        process=start()
                        assert run("gate","get",approval["id"])==ready_gate
                        assert run("review","get",review["id"])["state"]=="reviewed"
                        print("PASS: gate write abort rolls back Review and Gate together across daemon restart")
                    transition="changes_requested" if template=="serial_review" or model is not None else "approve"
                    if options.screenshots and model is None and template=="parallel_review":
                        workflow_in_gui(options,env,root,template)
                    else:
                        run("gate","resolve",approval["id"],reviewed_execution,approval["revision"],transition,ready_gate["review"]["revision"])
                    if transition=="changes_requested":
                        current_revision=run("task","get",task["id"])["revision"]
                        selected="implement" if template=="serial_review" else "left"
                        preview=run("workflow","retry-preview",task["id"],reviewed_execution,current_revision,
                                    revision["id"],payload,selected)
                        assert preview["selected_nodes"]==[selected] and "plan" in preview["reused_nodes"],preview
                        assert {selected,"integrate","test","review","approve"} == set(preview["rerun_nodes"]),preview
                        assert run("task","get",task["id"])["execution_id"]==reviewed_execution
                        if options.screenshots and selected=="left":
                            workflow_in_gui(options, env, root, template, review_path=[
                                ("Select nodes to rerun", None),("left", None),
                                (payload.read_text(), "Selective retry preview"),
                            ])
                        if options.fixture and selected=="implement":
                            inject_event_failure("task.enqueued",task["id"])
                            run("workflow","retry-select",task["id"],reviewed_execution,current_revision,
                                revision["id"],payload,selected,error="storage_unavailable")
                            process.kill()
                            assert process.wait(timeout=10)==-9
                            clear_event_failure()
                            process=start()
                            assert run("task","get",task["id"])["execution_id"]==reviewed_execution
                            assert run("workflow","retry-preview",task["id"],reviewed_execution,current_revision,
                                revision["id"],payload,selected)==preview
                            print("PASS: failed selective retry creation leaves no new binding or orphan operation across restart")
                        retried=run("workflow","retry-select",task["id"],reviewed_execution,run("task","get",task["id"])["revision"],
                            revision["id"],payload,selected)["execution_id"]
                        assert retried!=reviewed_execution
                        reused=node(retried,"plan")
                        assert reused["inherited_node_id"]==plan["id"] and reused["state"]=="skipped"
                        assert not run("run","list",reused["id"])["items"]
                        if selected=="left":
                            right=node(retried,"right")
                            assert right["inherited_node_id"]==node(reviewed_execution,"right")["id"],preview
                            assert not run("run","list",right["id"])["items"]
                        gate=wait_for(lambda:(entry if (entry:=run("gate","get",node(retried,"approve")["id"]))["state"]=="waiting_input" else None),seconds=35)
                        assert gate["review"]["snapshot_id"]!=candidate["snapshot_id"]
                        assert run("review","get",review["id"])["state"]=="changes_requested"
                        run("gate","resolve",gate["id"],retried,gate["revision"],"approve",gate["review"]["revision"])
                        assert state(retried)["state"]=="succeeded"
                        print("PASS: explicit selective retry reuses the attested plan and reruns candidate validation")
                    else:
                        assert state(reviewed_execution)["state"]=="succeeded"
                    provider = "real Codex" if model else "Fake Provider"
                    print(f"PASS: {template} validates the plan, executes a Git check and runs {provider} review on the same candidate")
                if model is not None:
                    recipe_path = root / "recipe.json"
                    recipe_workflow = root / "recipe-workflow.toml"
                    hidden = root / "outside-sandbox"
                    hidden.write_text("synthetic sentinel")

                    def step(argv, *, required=True, timeout=4):
                        return {"argv": argv, "cwd": ".", "required": required, "timeout_seconds": timeout,
                                "resources": {"cpu_millicores": 300, "memory_mib": 256, "pids": 24}}

                    for key, steps, files in [
                        ("build-report", [
                            step(["/usr/bin/python3", "-c",
                                  "from pathlib import Path; import socket, os; "
                                  f"assert not Path({str(hidden)!r}).exists(); "
                                  f"assert not Path({str(root / 'data' / 'state.db')!r}).exists(); "
                                  f"assert not Path({str(repo)!r}).exists(); "
                                  "assert not Path('/src/.git').exists(); "
                                  "assert Path('/src/runner-output').is_file(); "
                                  "assert not os.access('/src', os.W_OK); "
                                  "assert not os.access('/src/runner-output', os.W_OK); "
                                  f"assert socket.socket().connect_ex(('127.0.0.1', {model.server_port})) != 0; "
                                  "Path('/outputs/result').write_bytes(bytes([0, 128, 255]))"]),
                            step(["/usr/bin/false"], required=False),
                            step(["/usr/bin/sleep", "30"], required=False, timeout=1),
                        ], {"result":"application/octet-stream"}),
                        ("verify-report", [
                            step(["/usr/bin/python3","-c",
                                  "from pathlib import Path; assert Path('/artifacts/report').read_bytes() == bytes([0,128,255])"]),
                        ], {}),
                        ("required-failure",[step(["/usr/bin/false"])], {}),
                    ]:
                        recipe_path.write_text(json.dumps(dict(key=key,name=key,version=1,steps=steps,files=files)))
                        assert run("test-recipe","publish",project,recipe_path)["reference"] == key + "@1"
                        assert run("test-recipe","get",project,key + "@1")["steps"] == steps
                    for failed in (False, True):
                        graph = next(t["toml"] for t in templates if t["key"]=="serial_review")
                        graph = graph.replace('key = "serial_review"',
                            'key = "recipe_failure"' if failed else 'key = "recipe_transfer"')
                        graph = graph.replace('check = "git-diff-check"',
                            'check = "required-failure@1"' if failed else 'check = "build-report@1"')
                        if not failed:
                            graph = graph.replace('[[nodes]]\nid = "review"', '''[nodes.outputs.binary]
type = "artifact"
source = "file.result"

[[nodes]]
id = "verify"
kind = "check"
workspace = "snapshot_read"
check = "verify-report@1"
needs = ["integrate", "test"]
[nodes.inputs]
snapshot = { ref = "nodes.integrate.outputs.snapshot" }
report = { ref = "nodes.test.outputs.binary" }

[[nodes]]
id = "review"''').replace('needs = ["test", "review"]', 'needs = ["test", "verify", "review"]')
                        recipe_workflow.write_text(graph)
                        version=run("workflow","publish",project,0,recipe_workflow)
                        recipe_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                        task=run("task","create",project,recipe_tree,graph.split('"')[1],"recipe fixture")
                        payload.write_text(json.dumps({"spec":"measure fixture isolation"}))
                        execution=run("workflow","enqueue",task["id"],task["revision"],version["id"],payload)["execution_id"]
                        wait_for(lambda: node(execution,"test")["state"] in ("succeeded","failed","blocked"),seconds=30)
                        test_node=node(execution,"test")
                        report=test_node["result"]["test"].get("project_test")
                        assert report, test_node
                        if failed:
                            assert test_node["state"]=="failed" and report["steps"][0]["exit_code"]==1
                            assert node(execution,"approve")["state"]!="waiting_input"
                        else:
                            assert test_node["state"]=="succeeded",test_node
                            assert [item["passed"] for item in report["steps"]]==[True,False,False]
                            assert report["steps"][1]["exit_code"]==1 and report["steps"][2]["timed_out"]
                            item = run("artifact","get",execution,test_node["id"],"binary")
                            assert item["content"]==[0,128,255] and item["media_type"]=="application/octet-stream"
                            assert any(entry["name"]=="binary" and entry["media_type"]=="application/octet-stream"
                                       for entry in run("artifact","list",execution)["items"])
                            if options.file_artifact_shot:
                                capture_file_artifact(options, env, root, project, task["id"], execution, test_node["id"])
                            if options.screenshots:
                                workflow_in_gui(options, env, root, "recipe_transfer", review_path=[
                                    ("Workflow dependencies", "Workflow dependencies"), ("test", "Workflow node", 1),
                                    ("binary", "Workflow artifact"),
                                ])
                            run("artifact","get",reviewed_execution,test_node["id"],"binary",error="artifact not found")
                            with sqlite3.connect(root/"data"/"state.db") as db:
                                try:
                                    db.execute("UPDATE workflow_file_artifacts SET payload=? WHERE id=?",(b"xxx",item["artifact_id"]))
                                except sqlite3.IntegrityError:
                                    pass
                                else:
                                    raise AssertionError("published file payload was mutable")
                            wait_for(lambda: node(execution,"verify")["state"]=="succeeded",seconds=20)
                            gate = wait_for(lambda: entry if (entry:=node(execution,"approve"))["state"]=="waiting_input" else None, seconds=20)
                            current=run("gate","get",gate["id"])
                            run("gate","resolve",gate["id"],execution,gate["revision"],"approve",current["review"]["revision"])
                            if options.backup_roundtrip:
                                run("service","drain")
                                assert process.wait(timeout=10)==0
                                bundle=root / "workflow-backup"
                                subprocess.run([options.daemon,"backup",bundle],env=env,check=True)
                                database=root / "data" / "state.db"
                                retained = root / "retained-original"
                                retained.mkdir(mode=0o700)
                                for name in ("state.db","state.db-wal","state.db-shm","state.db-journal"):
                                    if (database.parent / name).exists():
                                        (database.parent / name).rename(retained / name)
                                subprocess.run([options.daemon,"restore",bundle,"--confirm"],env=env,check=True)
                                assert (database.parent / "restore-hold").is_file()
                                subprocess.run([options.daemon,"acknowledge-restore","--confirm"],env=env,check=True)
                                process=start()
                                assert run("scheduler","status")["paused"]
                                assert state(execution)["state"]=="succeeded"
                                assert run("artifact","get",execution,test_node["id"],"binary")==item
                                assert run("review","get",current["review"]["id"])["state"]=="approved"
                                run("scheduler","resume",run("scheduler","status")["revision"])
                                print("PASS: release backup and restore preserve binary Artifact, Test Recipe report and approved candidate history")
                    print("PASS: isolated project recipes, required and optional results, timeout, binary file transfer and candidate-bound approval")

                    recipe_path.write_text(json.dumps({
                        "key":"hold-report","name":"hold-report","version":1,"files":{"result":"text/plain"},
                        "steps":[step(["/usr/bin/sh","-c","printf written > /outputs/result; exec /usr/bin/sleep 30"], timeout=20)],
                    }))
                    run("test-recipe","publish",project,recipe_path)
                    recipe_workflow.write_text(next(t["toml"] for t in templates if t["key"]=="serial_review")
                        .replace('key = "serial_review"', 'key = "interrupt_recipe"')
                        .replace('check = "git-diff-check"', 'check = "hold-report@1"')
                        .replace('[[nodes]]\nid = "review"', '[nodes.outputs.binary]\ntype = "artifact"\nsource = "file.result"\n\n[[nodes]]\nid = "review"'))
                    version=run("workflow","publish",project,0,recipe_workflow)
                    recipe_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                    task=run("task","create",project,recipe_tree,"interrupted recipe","recipe fixture")
                    execution=run("workflow","enqueue",task["id"],task["revision"],version["id"],payload)["execution_id"]
                    test=wait_for(lambda: entry if (entry:=node(execution,"test"))["state"]=="running" else None,seconds=30)
                    op=test["result"]["operation_id"]
                    generated=root / "data" / "test-scratch" / op / "outputs" / "result"
                    wait_for(lambda: generated.is_file() and generated.read_text()=="written",seconds=6)
                    process.kill()
                    assert process.wait(timeout=10)==-9
                    process=start()
                    assert node(execution,"test")["state"]=="blocked"
                    assert run("operation","get",op)["state"]=="uncertain"
                    run("artifact","get",execution,test["id"],"binary",error="artifact not found")
                    assert node(execution,"approve")["state"]!="waiting_input"
                    run("workflow","retry-select",task["id"],execution,run("task","get",task["id"])["revision"],
                        version["id"],payload,"test", error="ambiguous_external_effect")
                    print("PASS: SIGKILL after mounted output write leaves no published file artifact and blocks retry")

                    recipe_path.write_text(json.dumps({
                        "key":"hold-report","name":"hold-report","version":2,"files":{"result":"text/plain"},
                        "steps":[step(["/usr/bin/sh","-c","printf written > /outputs/result; exec /usr/bin/sleep 2"])],
                    }))
                    run("test-recipe","publish",project,recipe_path)
                    recipe_workflow.write_text(recipe_workflow.read_text().replace('key = "interrupt_recipe"',
                        'key = "sqlite_recipe"').replace('check = "hold-report@1"', 'check = "hold-report@2"'))
                    version=run("workflow","publish",project,0,recipe_workflow)
                    recipe_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                    task=run("task","create",project,recipe_tree,"SQLite recipe fault","recipe fixture")
                    pause=run("scheduler","pause",run("scheduler","status")["revision"])
                    execution=run("workflow","enqueue",task["id"],task["revision"],version["id"],payload)["execution_id"]
                    assert all(ch in "0123456789abcdef-" for ch in execution)
                    with sqlite3.connect(root/"data"/"state.db") as db:
                        db.execute(f"""CREATE TRIGGER injected_file_settlement_failure
                            BEFORE INSERT ON workflow_file_artifacts WHEN NEW.execution_id='{execution}'
                            BEGIN SELECT RAISE(ABORT, 'injected file settlement write failure'); END""")
                    run("scheduler","resume",pause["revision"])
                    test=wait_for(lambda: entry if (entry:=node(execution,"test"))["state"]=="running" else None,seconds=30)
                    op=test["result"]["operation_id"]
                    generated=root / "data" / "test-scratch" / op / "outputs" / "result"
                    wait_for(lambda: generated.is_file() and generated.read_text()=="written",seconds=6)
                    wait_for(lambda: not generated.exists(),seconds=10)
                    assert run("operation","get",op)["state"]=="dispatching"
                    assert run("artifact","list",execution)["items"]
                    assert not any(item["node_id"]==test["id"] for item in run("artifact","list",execution)["items"])
                    process.kill()
                    assert process.wait(timeout=10)==-9
                    with sqlite3.connect(root/"data"/"state.db") as db:
                        db.execute("DROP TRIGGER injected_file_settlement_failure")
                    process=start()
                    assert node(execution,"test")["state"]=="blocked"
                    assert run("operation","get",op)["state"]=="uncertain"
                    assert node(execution,"approve")["state"]!="waiting_input"
                    print("PASS: file settlement SQL abort rolls back the report, node completion, artifact and downstream dispatch")


            if model is not None:
                output = root / "data" / "worktrees" / tree / "workflow-runs.txt"
                assert output.read_text().splitlines() == ["synthetic DAG tool"] * 2
                assert len(model.acknowledged_prompts) == 4
                print("PASS: Release daemon, four real Codex Runs including two simultaneous writers, scoped tools, durable gate across restart and local SSE")
                workflow.write_text(workflow.read_text().replace("parallel_fixture", "conflict_fixture")
                    .replace("parallel writer ", "conflict writer "))
                conflict_workflow = run("workflow","publish",project,0,workflow)
                disposable_tree = run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                task = run("task","create",project,disposable_tree,"conflict","conflicting edits")
                conflicting = run("workflow","enqueue",task["id"],task["revision"],conflict_workflow["id"],payload)["execution_id"]
                wait_for(lambda: state(conflicting)["state"] == "blocked", seconds=20)
                blocked = node(conflicting,"integrate")
                assert blocked["result"]["reason_code"] == "integration_conflict"
                evidence = blocked["result"]["candidate"]
                assert evidence["paths"] == ["conflict.txt"]
                assert (Path(evidence["checkout"]) / "conflict.txt").is_file()
                assert node(conflicting,"approve")["state"] == "pending"
                for key in ("left","right"):
                    item = node(conflicting,key)
                    record = run("artifact","get",conflicting,item["id"],"commit")["value"]
                    assert resolve("rev-parse",record["ref"]) == record["oid"]
                print("PASS: conflicting Git changes block the gate and preserve both source commits and Integration checkout")
                granted = run("integration","edit",conflicting,blocked["id"],blocked["revision"])
                edit_id = granted["edit"]["edit_id"]
                run("integration","edit",conflicting,blocked["id"],blocked["revision"],error="revision_conflict")
                run("integration","submit",conflicting,blocked["id"],granted["revision"],edit_id,error="conflict marker remains")
                process.kill()
                process.wait(timeout=10)
                process = start()
                held = node(conflicting,"integrate")
                assert held["conflict_edit_id"] == edit_id
                edit_file = Path(granted["edit"]["checkout"]) / "conflict.txt"
                original = edit_file.read_text()
                edit_file.unlink()
                secret = root / "outside-conflict"
                secret.write_text("synthetic private file")
                edit_file.symlink_to(secret)
                run("integration","submit",conflicting,held["id"],held["revision"],edit_id,error="Too many levels")
                edit_file.unlink()
                edit_file.write_text(original)
                cancelled = run("integration","cancel",conflicting,held["id"],held["revision"],edit_id)
                granted = run("integration","edit",conflicting,held["id"],cancelled["revision"])
                edit_file.write_text("operator resolution\n")
                submitted = run("integration","submit",conflicting,held["id"],granted["revision"],granted["edit"]["edit_id"])
                resolved = wait_for(lambda: (item if (item := node(conflicting,"approve"))["state"]=="waiting_input" else None),seconds=20)
                candidate = node(conflicting,"integrate")["result"]["candidate"]
                assert resolve("show",candidate["oid"]+":conflict.txt")=="operator resolution"
                assert run("diff","get",candidate["snapshot_id"])["head_oid"]==candidate["oid"]
                assert len(resolve("rev-list","--parents","-n1",candidate["oid"]).split())==3
                run("gate","resolve",resolved["id"],conflicting,resolved["revision"],"approve")
                assert state(conflicting)["state"]=="succeeded"
                assert edit_file.read_text() == "operator resolution\n" and secret.read_text() == "synthetic private file"
                print("PASS: operator conflict lease survives SIGKILL, rejects stale revision and symlink, and publishes fresh resolved candidate")
                def review_oid():
                    with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                        result=db.execute("""SELECT a.commit_oid FROM reviews r JOIN diff_review_artifacts a
                            ON a.snapshot_id=r.snapshot_id WHERE r.state='running' LIMIT 1""").fetchone()
                        return result[0] if result else None
                model.workflow_review_oid=review_oid
                model.review_fixture_file="runner-output"
                exercise_review_templates()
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
                workflow.write_text(workflow.read_text().replace("conflict_fixture","partial_crash_fixture")
                    .replace("conflict writer left:","partial writer left:")
                    .replace("conflict writer right: measure fixture isolation","wait for fixture interrupt"))
                partial=run("workflow","publish",project,0,workflow)
                crash_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                model.waiting.clear()
                model.release.clear()
                payload.write_text("{}")
                task=run("task","create",project,crash_tree,"partial parallel crash","cross-process fixture")
                partial_execution=run("workflow","enqueue",task["id"],task["revision"],partial["id"],payload)["execution_id"]
                assert model.waiting.wait(12)
                wait_for(lambda:node(partial_execution,"left")["state"]=="succeeded")
                completed=node(partial_execution,"left")
                preserved=run("artifact","get",partial_execution,completed["id"],"commit")
                right=node(partial_execution,"right")
                right_run=run("run","list",right["id"])["items"][0]["id"]
                process.kill()
                process.wait(timeout=10)
                model.release.set()
                process=start()
                assert state(partial_execution)["state"]=="blocked" and node(partial_execution,"left")["state"]=="succeeded"
                assert run("artifact","get",partial_execution,completed["id"],"commit")==preserved
                assert run("run","get",right_run)["state"]=="uncertain" and node(partial_execution,"integrate")["state"]=="pending"
                with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                    assert db.execute("SELECT worktree_id FROM worktree_claims WHERE run_id=?", (right_run,)).fetchone()==(right["worktree_id"],)
                print("PASS: real parallel partial SIGKILL preserves successful commit artifact, uncertain sibling lease and pending Integration")
                workflow.write_text(workflow.read_text().replace("partial_crash_fixture","dual_crash_fixture")
                    .replace("partial writer left: measure fixture isolation","wait for fixture interrupt"))
                dual=run("workflow","publish",project,0,workflow)
                crash_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
                model.release.clear()
                task=run("task","create",project,crash_tree,"dual active crash","cross-process fixture")
                dual_execution=run("workflow","enqueue",task["id"],task["revision"],dual["id"],payload)["execution_id"]
                def dual_active():
                    with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                        rows=db.execute("""SELECT r.id,c.worktree_id FROM runs r JOIN nodes n ON n.id=r.node_id
                            JOIN worktree_claims c ON c.run_id=r.id WHERE n.execution_id=? AND r.state='running'""",
                            (dual_execution,)).fetchall()
                        return rows if len(rows)==2 else None
                active=wait_for(dual_active,seconds=12)
                assert len({tree for _,tree in active})==2
                process.kill()
                process.wait(timeout=10)
                model.release.set()
                process=start()
                assert state(dual_execution)["state"]=="blocked"
                for run_id,worktree in active:
                    assert run("run","get",run_id)["state"]=="uncertain"
                    with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                        assert db.execute("SELECT run_id FROM worktree_claims WHERE worktree_id=?",(worktree,)).fetchone()==(run_id,)
                print("PASS: daemon SIGKILL with two active Codex scopes retains both write leases")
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
            crash_tree = run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
            task = run("task","create",project,crash_tree,"merge lost acknowledgement","restart fixture")
            payload.write_text("{}")
            (helper / "armed").touch()
            crashed_execution = run("workflow","enqueue",task["id"],task["revision"],parallel["id"],payload)["execution_id"]
            wait_for(lambda: (helper / "published").exists())
            integrate = node(crashed_execution,"integrate")
            assert integrate["state"] == "running"
            first_candidate = next(line.split()[1] for line in (helper / "published").read_text().splitlines()
                                   if line.startswith("create refs/wmcterm/integrations/"))
            assert resolve("rev-parse", first_candidate)
            process.kill()
            process.wait(timeout=5)
            locked = subprocess.run([options.fixture,"fake"],env=env,capture_output=True,timeout=3)
            assert locked.returncode != 0 and b"already in use" in locked.stderr
            (helper / "released").touch()
            (helper / "armed").unlink()
            time.sleep(.2)
            process = start()
            assert node(crashed_execution,"integrate")["result"]["reason_code"] == "integration_restart_unverified"
            assert state(crashed_execution)["state"] == "blocked"
            assert node(crashed_execution,"approve")["state"] == "pending"
            assert resolve("rev-parse", first_candidate)
            for key in ("left", "right"):
                assert len(run("run","list",node(crashed_execution,key)["id"])["items"]) == 1
            print("PASS: SIGKILL after actual Git ref publication retains the old lock and quarantines Integration without re-running completed writers")
            edited_tree = run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
            task = run("task","create",project,edited_tree,"source edited","reject external edit")
            pause = run("scheduler","pause",run("scheduler","status")["revision"])
            edited = run("workflow","enqueue",task["id"],task["revision"],parallel["id"],payload)["execution_id"]
            integration = node(edited,"integrate")
            run("node","pause",edited,integration["id"],integration["revision"])
            run("scheduler","resume",pause["revision"])
            wait_for(lambda: all(node(edited,key)["state"] == "succeeded" for key in ("left","right")))
            left = node(edited,"left")
            (root / "data" / "worktrees" / left["worktree_id"] / "external.txt").write_text("fixture edit")
            integration = node(edited,"integrate")
            run("node","resume",edited,integration["id"],integration["revision"])
            wait_for(lambda: state(edited)["state"] == "blocked")
            assert node(edited,"integrate")["result"]["reason_code"] == "integration_unverified"
            assert node(edited,"approve")["state"] == "pending"
            print("PASS: external Worktree edits after commit capture block Integration")
            exercise_review_templates()
            run("worktree","create",project,run("project","get",project)["revision"])
            full=next(item for item in run("workflow","list",project)["items"] if item["key"]=="parallel_review")
            review_tree=run("worktree","create",project,run("project","get",project)["revision"])["worktree_id"]
            task=run("task","create",project,review_tree,"Reviewer settlement abort","fixture review")
            pause=run("scheduler","pause",run("scheduler","status")["revision"])
            review_execution=run("workflow","enqueue",task["id"],task["revision"],full["id"],payload)["execution_id"]
            assert all(ch in "0123456789abcdef-" for ch in review_execution)
            with sqlite3.connect(root/"data"/"state.db") as db:
                db.execute(f"""CREATE TRIGGER injected_review_settlement_failure
                    BEFORE INSERT ON workflow_candidate_artifacts
                    WHEN NEW.execution_id='{review_execution}' AND NEW.name='review_findings'
                    BEGIN SELECT RAISE(ABORT, 'injected Reviewer settlement write failure'); END""")
            run("scheduler","resume",pause["revision"])

            def review_finished_provider():
                with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                    return db.execute("""SELECT v.id,v.run_id FROM reviews v JOIN nodes n ON n.id=v.node_id
                        WHERE n.execution_id=? AND v.output_json IS NOT NULL""",(review_execution,)).fetchone()

            review_id,review_run=wait_for(review_finished_provider,seconds=30)
            time.sleep(.3)
            assert run("review","get",review_id)["state"]=="running"
            assert node(review_execution,"approve")["state"]=="pending"
            review_node=node(review_execution,"review")
            run("artifact","get",review_execution,review_node["id"],"review_findings",error="artifact not found")
            process.kill()
            assert process.wait(timeout=10)==-9
            with sqlite3.connect(root/"data"/"state.db") as db:
                db.execute("DROP TRIGGER injected_review_settlement_failure")
            process=start()
            assert run("run","get",review_run)["state"]=="uncertain"
            assert run("review","get",review_id)["state"]=="uncertain"
            assert node(review_execution,"approve")["state"]=="pending"
            with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                assert db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?",(review_run,)).fetchone()==(1,)
            assert all(node(review_execution,key)["state"]=="succeeded" for key in ("left","right","integrate","test"))
            print("PASS: Reviewer settlement abort keeps Review and Gate unapproved, retains the lease and preserves successful ancestors across SIGKILL")
            plan=run("schedule","create",project,full["id"],60_000,time.time_ns()//1_000_000,payload)
            inject_event_failure("schedule.triggered",plan["id"])
            run("schedule","resume",plan["id"],plan["revision"])
            time.sleep(1.2)
            assert run("schedule","get",plan["id"])["occurrences"]==[]
            process.kill()
            assert process.wait(timeout=10)==-9
            clear_event_failure()
            process=start()

            occurrence=wait_for(lambda: run("schedule","get",plan["id"])["occurrences"])
            scheduled_execution=occurrence[0]["execution_id"]
            wait_for(lambda:node(scheduled_execution,"approve")["state"]=="waiting_input",seconds=30)
            run("service","stop")
            assert process.wait(timeout=10)==0
            process=start()
            assert run("schedule","get",plan["id"])["occurrences"]==occurrence
            assert node(scheduled_execution,"approve")["state"]=="waiting_input"
            print("PASS: schedule commit failure rolls back occurrence; restart triggers once and preserves the candidate gate")
            print("PASS: Fake Runner DAG, root inputs, pause, revision binding, gate restart, structured output, skip, cancellation and explicit retry")
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=lambda path: str(Path(path).resolve()), required=True)
    parser.add_argument("--screenshots", type=Path)
    parser.add_argument("--file-artifact-shot", type=lambda path: Path(path).resolve())
    parser.add_argument("--fixture", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--unit")
    parser.add_argument("--codex", type=lambda path: str(Path(path).resolve()))
    parser.add_argument("--cli", type=lambda path: str(Path(path).resolve()), required=True)
    parser.add_argument("--backup-roundtrip", action="store_true")
    options = parser.parse_args()
    if options.backup_roundtrip and not options.codex:
        parser.error("--backup-roundtrip requires the release daemon and local Codex")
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
            class ParallelFixture(fixture):
                def do_POST(self):
                    original = self.rfile
                    body = original.read(int(self.headers["Content-Length"]))
                    request = json.loads(body)
                    inputs = request.get("input", [])
                    if not any(item.get("type") == "function_call_output" for item in inputs):
                        users = [part.get("text", "") for item in inputs if item.get("role") == "user"
                                 for part in item.get("content", []) if isinstance(part, dict)]
                        if users and users[-1].startswith("new revision\n\nparallel writer"):
                            with self.server.parallel_lock:
                                self.server.parallel_prompts.add(users[-1])
                                if len(self.server.parallel_prompts) == 2:
                                    self.server.parallel_arrived.set()
                            if not self.server.parallel_release.wait(20):
                                self.send_error(504)
                                return
                    try:
                        self.rfile = io.BytesIO(body)
                        super().do_POST()
                    finally:
                        self.rfile = original

            with ThreadingHTTPServer(("127.0.0.1", 0), ParallelFixture) as server:
                server.parallel_prompts = set()
                server.parallel_lock = threading.Lock()
                server.parallel_arrived = threading.Event()
                server.parallel_release = threading.Event()
                server.command = "printf 'synthetic DAG tool\\n' >> /workspace/workflow-runs.txt"
                def command_for_prompt(prompt):
                    if "portion of measure fixture isolation" in prompt:
                        return "printf 'workflow candidate\\n' > /workspace/runner-output"
                    for side in ("left", "right"):
                        if f"parallel writer {side}:" in prompt:
                            return f"printf '%s\\n' {side} > /workspace/{side}.txt"
                        if f"conflict writer {side}:" in prompt:
                            return f"printf '%s\\n' {side} > /workspace/conflict.txt"
                    return server.command
                server.command_for_prompt = command_for_prompt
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
