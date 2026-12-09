#!/usr/bin/env python3
"""Exercise Project definitions on a real fixture daemon and Release GUI."""

import argparse
import csv
import importlib.util
import io
import json
import os
import re
from pathlib import Path
import shlex
import socket
import subprocess
import tempfile
import time
import uuid


def until(predicate, seconds=18):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        found = predicate()
        if found:
            return found
        time.sleep(.07)
    raise AssertionError("Expected isolated M4 fixture state was not reached")


def as_json(value):
    return json.dumps(value, indent=2, ensure_ascii=False)


def agent_document(name):
    return {"key": "m4_agent", "name": name, "definition": {
        "provider": "fake", "role": "implementer", "model": "default",
        "instructions": "Synthetic M4 instructions", "sandbox": "workspace",
        "approval": "deny", "max_turns": 1, "wall_seconds": 40, "approval_seconds": 5,
    }}


def workflow_document(agent=1, name="Fixture serial workflow", key="m4_workflow"):
    return f'''schema = 1
key = "{key}"
name = "{name}"

[inputs.spec]
type = "string"
required = true

[[nodes]]
id = "implement"
kind = "agent"
agent = "m4_agent@{agent}"
workspace = "task_write"
prompt = "Implement: {{{{ inputs.spec }}}}"

[[nodes]]
id = "approve"
kind = "gate"
needs = ["implement"]
workspace = "none"
gate = "operator_approval"
'''


def recipe_document(version=1, key="m4_checks"):
    return {"key": key, "name": "Fixture checks", "version": version,
            "steps": [{"argv": ["/usr/bin/true"], "cwd": ".", "required": True,
                       "timeout_seconds": 15, "resources": {"cpu_millicores": 500,
                                                           "memory_mib": 512, "pids": 128}}],
            "files": {}}


def verify_contract(rpc, mutate, project, other):
    doc = agent_document("RPC fixture")
    validated = rpc("agent_definition.validate", project_id=other, **doc)
    assert validated["sources"]["resources"] == "schema_default"
    assert validated["sources"]["model"] == "agent_revision"
    assert validated["project_overrides"] is False and validated["tool_network"] == "off"
    old_agent = mutate("agent_definition.publish", project_id=other, expected_revision=0, **doc)
    rpc("agent_definition.get", project_id=project, revision_id=old_agent["id"], fails="outside project")

    source = workflow_document()
    for malformed, failure in (
        (source.replace('needs = ["implement"]', 'needs = ["missing"]'), "missing"),
        (source.replace('workspace = "task_write"', 'workspace = "task_write"\nneeds = ["approve"]'), "cycle"),
        (source.replace('id = "approve"', 'id = "implement"'), "duplicate"),
        (source.replace('schema = 1', 'schema = 1\nunsupported = true'), "unknown field"),
    ):
        rpc("workflow.validate", project_id=other, toml=malformed, fails=failure)
    old = mutate("workflow.publish", project_id=other, expected_revision=0, toml=source)
    rpc("workflow.get", project_id=project, revision_id=old["id"], fails="outside project")
    mutate("agent_definition.archive", project_id=other, expected_revision=1,
           definition_id=old_agent["definition_id"], fails="referenced")
    home_project = rpc("project.get",project_id=other)
    def enqueue(version,label):
        tree=mutate("worktree.create",project_id=other,expected_revision=home_project["revision"])["worktree_id"]
        task=mutate("task.create",project_id=other,title=label,spec="fixture",priority=3,requested_worktree_id=tree)
        result=mutate("task.enqueue",task_id=task["id"],expected_revision=task["revision"],
                      workflow_revision_id=version["id"],inputs={"spec":"fixture"})
        return task["id"],result["execution_id"]
    old_task, old_run = enqueue(old,"Old frozen execution")
    until(lambda:rpc("execution.get",execution_id=old_run)["state"] == "awaiting_review")
    new_agent = mutate("agent_definition.publish", project_id=other, expected_revision=1,
                       **agent_document("New RPC fixture"))
    newer = mutate("workflow.publish", project_id=other, expected_revision=1,
                   toml=workflow_document(agent=2, name="New RPC workflow"))
    assert rpc("workflow.get", revision_id=old["id"])["graph"]["nodes"][0]["agent"]["revision_id"] == old_agent["id"]
    assert rpc("workflow.get", revision_id=newer["id"])["graph"]["nodes"][0]["agent"]["revision_id"] == new_agent["id"]
    new_task, new_run = enqueue(newer,"New frozen execution")
    until(lambda:rpc("execution.get",execution_id=new_run)["state"] == "awaiting_review")
    for task_id, execution_id, definition, agent in ((old_task,old_run,old,old_agent),(new_task,new_run,newer,new_agent)):
        info=rpc("execution.get",execution_id=execution_id)
        assert info["workflow_revision_id"]==definition["id"]
        assert next(node for node in info["nodes"] if node["key"]=="implement")["agent_revision_id"]==agent["id"]
        assert rpc("execution.list",task_id=task_id,project_id=other,state="awaiting_review")["items"][0]["id"]==execution_id
        rpc("execution.list",task_id=task_id,project_id=project,fails="project mismatch")
    for task_id, execution_id in ((old_task,old_run),(new_task,new_run)):
        revision=rpc("task.get",task_id=task_id)["revision"]
        mutate("task.cancel",task_id=task_id,execution_id=execution_id,expected_revision=revision)
        until(lambda:rpc("execution.get",execution_id=execution_id)["state"]=="cancelled")
    mutate("workflow.publish", project_id=other, expected_revision=1, toml=source, fails="revision_conflict")

    invalid = recipe_document()
    invalid["steps"][0]["cwd"] = "../unsafe"
    rpc("test_recipe.validate", project_id=other, definition=invalid, fails="invalid recipe")
    recipe = mutate("test_recipe.publish", project_id=other, definition=recipe_document())
    record = rpc("test_recipe.get", project_id=other, reference=recipe["reference"], metadata=True)
    mutate("test_recipe.delete", project_id=other, reference=recipe["reference"], expected_sha256=record["sha256"])
    rpc("test_recipe.get", project_id=other, reference=recipe["reference"], fails="has not authorized")
    now = time.time_ns() // 1_000_000
    schedule = dict(project_id=other, workflow_revision_id=newer["id"],
                    interval_ms=60000, first_due_ms=now+3600000, inputs={"spec":"fixture"})
    rpc("schedule.validate", **dict(schedule, inputs={}), fails="spec")
    planned = mutate("schedule.create", **schedule)
    rpc("schedule.get", project_id=project, schedule_id=planned["id"], fails="outside project")
    mutate("workflow.archive", project_id=other, workflow_id=newer["workflow_id"],
           expected_revision=2, fails="referenced")
    mutate("schedule.delete", project_id=other, schedule_id=planned["id"], expected_revision=planned["revision"])
    mutate("workflow.archive", project_id=other, workflow_id=newer["workflow_id"], expected_revision=2)
    assert rpc("workflow.get", revision_id=old["id"])["archived_ms"]
    mutate("agent_definition.archive", project_id=other, expected_revision=2, definition_id=new_agent["definition_id"])
    assert not rpc("agent_definition.list", project_id=other, management=True)["items"]
    assert not rpc("workflow.list", project_id=other, management=True)["items"]
    print("PASS RPC validation, scope isolation, pinned revision, stale write, remove guards and historical Workflow")


def main(args, root, desktop=None):
    for directory in ("home", "config", "gui", "runtime", "data", "repo", "other"):
        (root / directory).mkdir(mode=0o700)
    env = {k: v for k, v in (desktop or os.environ).items() if not k.startswith("WMCTERM")}
    env.update(HOME=str(root / "home"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "gui"), XDG_RUNTIME_DIR=str(root / "runtime"),
               WMCTERMD_DATA_DIR=str(root / "data"), WMCTERM_UI_LANGUAGE="en",
               WMCTERM_FRAME_METRICS="1", SHELL="/bin/bash", WGPU_BACKEND="vulkan" if desktop else "gl")
    env.pop("WAYLAND_DISPLAY", None)
    path = root / "data/daemon.sock"
    navigation = root / "gui/wmcterm/project-execution-location.json"
    app, daemon, window = None, None, None
    log = root / "gui.log"
    gui_env = env

    def rpc(method, *, fails=None, **params):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(10)
            client.connect(str(path))
            with client.makefile("rwb") as channel:
                def call(name, arguments):
                    channel.write(json.dumps({"jsonrpc": "2.0", "id": name,
                                              "method": name, "params": arguments}).encode()+b"\n")
                    channel.flush()
                    return json.loads(channel.readline())
                hello = call("service.hello", {"protocol": {"major": 1}, "client": {"namespace": "m4-fixture"}})
                assert "definition_management" in hello["result"]["capabilities"]
                result = call(method, params)
                if fails:
                    assert fails.casefold() in result["error"]["message"].casefold(), result
                    return result["error"]
                assert "result" in result, result
                return result["result"]

    def mutate(method, **params):
        return rpc(method, idempotency_key=str(uuid.uuid4()), **params)

    def start():
        with (root / "daemon.log").open("a") as output:
            process = subprocess.Popen([args.fixture, "fake"], env=env, stdout=output, stderr=output)
        def responding():
            if process.poll() is not None:
                raise RuntimeError((root/"daemon.log").read_text())
            try:
                return rpc("service.status")
            except (OSError, json.JSONDecodeError):
                return None
        until(responding)
        return process

    def xdo(*words):
        return subprocess.check_output(["xdotool", *map(str, words)], env=gui_env, text=True).strip()

    def launch(scale="1"):
        nonlocal app, window, gui_env, log
        gui_env = dict(env, WINIT_X11_SCALE_FACTOR=scale)
        log = root / f"gui-{time.time_ns()}.log"
        with log.open("w") as output:
            app = subprocess.Popen([args.cli, "gui"], env=gui_env, cwd=root/"repo", stdout=output, stderr=output)
        def find():
            if app.poll() is not None:
                raise RuntimeError(log.read_text())
            result = subprocess.run(["xdotool","search","--pid",str(app.pid),"--name","^wmcterm$"],
                                    env=env, text=True, capture_output=True)
            return result.stdout.strip().splitlines()[-1] if result.returncode==0 else None
        window=until(find)
        xdo("windowsize",window,1200 if scale=="1" else 1440,740 if scale=="1" else 870)
        xdo("windowfocus","--sync",window)
        time.sleep(.45)

    def coords(x,y):
        xdo("mousemove","--window",window,x,y,"click","1")
        time.sleep(.27)

    def capture(name):
        png=args.shots/f"{name}.png"
        subprocess.run(["import","-window",window,png],env=gui_env,check=True)
        return png

    def find_label(query, xmin=0):
        raw=capture(".ocr")
        scaled=subprocess.check_output(["convert",raw,"-colorspace","Gray","-negate","-auto-level","-resize","200%","png:-"])
        output=subprocess.check_output(["tesseract","stdin","stdout","--psm","11","tsv"],input=scaled,stderr=subprocess.DEVNULL).decode()
        groups={}
        for row in csv.DictReader(io.StringIO(output),delimiter="\t"):
            if row["level"]=="5" and row["text"].strip():
                groups.setdefault((row["block_num"],row["par_num"],row["line_num"]),[]).append(row)
        for group in groups.values():
            if re.search(r"(?<!\w)"+re.escape(query.casefold())+r"(?!\w)", " ".join(r["text"] for r in group).casefold()) and int(group[0]["left"])/2>=xmin:
                first=group[0]
                return ((int(first["left"])+int(first["width"])//2)//2,
                        (int(first["top"])+int(first["height"])//2)//2)
        return None

    def click(query,xmin=220):
        try:
            coords(*until(lambda:find_label(query,xmin),8))
        except AssertionError as error:
            raise AssertionError(f"Missing M4 GUI control: {query}") from error

    def edit(document):
        click("JSON" if document.lstrip().startswith("{") else "Workflow TOML")
        point=until(lambda: find_label("JSON" if document.lstrip().startswith("{") else "Workflow TOML",220))
        coords(point[0]+10,point[1]+30)
        xdo("key","ctrl+a")
        subprocess.run(["xclip","-selection","clipboard"],input=document.encode(),env=gui_env,check=True,
                       stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        xdo("key","ctrl+v")
        time.sleep(.2)

    def verify_and_save(screen):
        click("Validate")
        until(lambda: find_label("Validated by daemon",220), 8)
        capture(screen)
        click("Save")

    def anchor():
        return json.loads(navigation.read_text()) if navigation.exists() else {}

    try:
        for path_repo in ("repo", "other"):
            path_repo=root/path_repo
            subprocess.run(["git","-C",path_repo,"init","-qb","main"],env=env,check=True)
            (path_repo/"fixture.txt").write_text("M4 fixture\n")
            subprocess.run(["git","-C",path_repo,"add","fixture.txt"],env=env,check=True)
            subprocess.run(["git","-C",path_repo,"-c","user.name=Fixture","-c","user.email=fixture@example.invalid",
                            "commit","-qm","base"],env=env,check=True)
        daemon=start()
        project=mutate("project.register",path=str(root/"repo"),name="M4 Project")["id"]
        other=mutate("project.register",path=str(root/"other"),name="Other Project")["id"]
        verify_contract(rpc,mutate,project,other)
        assert rpc("service.status")["agent_execution_enabled"] is False

        launch()
        metrics = physical_terminal(args,root,gui_env,window,app,log) if args.report else None
        coords(173,20)
        # Select explicitly rather than relying on Project ordering.
        click("M4 Project",0)
        coords(645,118)
        click("Agents")
        click("New")
        edit(as_json(agent_document("Fixture native agent")))
        verify_and_save("01-agent-effective-preview")
        until(lambda: anchor().get("kind")=="agent_definition" and anchor().get("selected"))
        agent_id=anchor()["selected"]
        assert rpc("agent_definition.get",revision_id=agent_id)["name"]=="Fixture native agent"
        click("Edit")
        edit(as_json(agent_document("Fixture agent v2")))
        verify_and_save("02-agent-edit")
        until(lambda: anchor().get("selected") not in (None,agent_id))
        agent2=anchor()["selected"]
        assert rpc("agent_definition.get",revision_id=agent2)["version"]==2

        # Use the scope tabs and native TOML editor to publish a compiled graph.
        coords(290,162)
        click("New")
        edit(workflow_document())
        verify_and_save("03-workflow-compiled-dag")
        until(lambda: anchor().get("kind")=="workflow" and anchor().get("selected"))
        workflow=anchor()["selected"]
        assert rpc("workflow.get",revision_id=workflow)["graph"]["nodes"][0]["agent"]["revision_id"]==agent_id
        click("Edit")
        edit(workflow_document(agent=2,name="Fixture workflow v2"))
        verify_and_save("04-workflow-edit")
        until(lambda: anchor().get("selected") not in (None,workflow))
        workflow2=anchor()["selected"]
        assert rpc("workflow.get",revision_id=workflow2)["graph"]["nodes"][0]["agent"]["revision_id"]==agent2
        assert rpc("workflow.get",revision_id=workflow)["graph"]["nodes"][0]["agent"]["revision_id"]==agent_id

        if metrics:
            gpu = module("orchestration-gpu-smoke")
            gui = (app.pid,log,gui_env,window)
            metrics["scenarios"].append(gpu.measure("m4_definition_catalog_switch",gui,[gui],
                lambda index:coords(500 if index%2==0 else 290,162),6))
            args.report.write_text(as_json(metrics)+"\n")
        click("Test Recipes")
        click("New")
        edit(as_json(recipe_document()))
        verify_and_save("05-test-recipe-preview")
        until(lambda: anchor().get("selected")=="m4_checks@1")
        click("Edit")
        edit(as_json(recipe_document(2)))
        verify_and_save("06-test-recipe-edit")
        until(lambda: anchor().get("selected")=="m4_checks@2")

        click("Schedules")
        click("New")
        plan=dict(workflow_revision_id=workflow2,interval_ms=60000,
                  first_due_ms=time.time_ns()//1000000+3600000,inputs={"spec":"M4 fixture"})
        edit(as_json(plan))
        verify_and_save("07-schedule-preview")
        until(lambda:anchor().get("kind")=="schedule" and anchor().get("selected"))
        schedule=anchor()["selected"]
        click("Enable")
        until(lambda:rpc("schedule.get",schedule_id=schedule)["state"]=="enabled")
        record=rpc("schedule.get",schedule_id=schedule)
        assert record["timezone"]=="UTC" and not record["occurrences"]
        click("Edit")
        edit(as_json(dict(plan,interval_ms=120000)))
        verify_and_save("08-schedule-edit")
        until(lambda:rpc("schedule.get",schedule_id=schedule)["interval_ms"]==120000)
        app.terminate()
        app.wait(timeout=8)
        daemon.terminate()
        daemon.wait(timeout=8)
        if path.exists():
            assert path.is_socket()
        daemon=start()
        launch("1.5")
        coords(252,27)
        until(lambda:find_label("Next due",330) or find_label("120000",330),12)
        assert anchor()["selected"]==schedule and rpc("schedule.get",schedule_id=schedule)["state"]=="enabled"
        capture("09-schedule-restored-at-150-percent")
        click("Disable",330)
        click("Confirm",330)
        until(lambda:rpc("schedule.get",schedule_id=schedule)["state"]=="disabled")
        click("Remove",330)
        click("Confirm",330)
        until(lambda:not rpc("schedule.list",project_id=project)["items"])
        assert rpc("service.status")["agent_execution_enabled"] is False

        if not metrics:
            coords(380,244)
            click("Fixture workflow v2",330)
            until(lambda:anchor().get("kind")=="workflow" and anchor().get("selected")==workflow2)
            click("Remove",330)
            capture("13-workflow-remove-confirmation")
            click("Confirm",330)
            until(lambda:not rpc("workflow.list",project_id=project,management=True)["items"])
            assert rpc("workflow.get",revision_id=workflow)["archived_ms"]

            click("Agents",330)
            click("Fixture agent v2",330)
            until(lambda:anchor().get("selected")==agent2)
            click("Remove",330)
            click("Confirm",330)
            until(lambda:not rpc("agent_definition.list",project_id=project,management=True)["items"])

            click("Test Recipes",330)
            click("Fixture checks",330)
            reference=until(lambda:anchor().get("selected"))
            assert reference in ("m4_checks@1","m4_checks@2")
            click("Remove",330)
            click("Confirm",330)
            until(lambda:all(item["reference"]!=reference for item in rpc("test_recipe.list",project_id=project)["items"]))

        # Both legacy global action and Project sidebar route to one Runtime screen.
        coords(54,822)
        until(lambda:find_label("Runtime Control",330),10)
        capture("10-runtime-control-150-percent")
        app.terminate()
        app.wait(timeout=8)
        launch()
        coords(172,20)
        until(lambda:find_label("Validate connection",220),10)
        assert anchor()["view"]=="runtime"
        if args.codex:
            for label, data in (("Codex executable", str(args.codex)), ("CONNECT port","43123")):
                point=until(lambda:find_label(label,220),8)
                coords(point[0]+15,point[1]+27)
                xdo("key","ctrl+a")
                xdo("type","--",data)
            click("Validate connection")
            until(lambda:find_label("Save connection",220),10)
            capture("11-codex-connection")
            click("Save connection")
            settings=navigation.with_name("project-runtime-connection.json")
            until(settings.is_file)
            assert json.loads(settings.read_text())=={"executable":str(args.codex),"port":"43123"}
            assert settings.stat().st_mode & 0o077==0
            assert rpc("service.status")["agent_execution_enabled"] is False
            app.terminate()
            app.wait(timeout=8)
            launch()
            coords(173,20)
            until(lambda:find_label("43123",220),10)
        else:
            capture("11-codex-connection")
        click("Pause Scheduler")
        until(lambda:rpc("scheduler.status")["paused"] is True)
        click("Resume Scheduler")
        until(lambda:rpc("scheduler.status")["paused"] is False)
        assert rpc("service.status")["agent_execution_enabled"] is False
        capture("12-runtime-control-restored")
        if metrics:
            gpu=module("orchestration-gpu-smoke")
            gui=(app.pid,log,gui_env,window)
            refresh_at=until(lambda:find_label("Refresh",220),8)
            metrics["scenarios"].append(gpu.measure("m4_runtime_diagnostics_refresh",gui,[gui],lambda _:coords(*refresh_at),6))
            args.report.write_text(as_json(metrics)+"\n")
        print("PASS Release native create/edit/validate, Project scope, DAG preview, schedule restart/delete, 150% DPI and Runtime restore")
    except Exception:
        if app and app.poll() is None:
            capture("last-state-on-error")
        raise
    finally:
        for process in (app,daemon):
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=8)
        (args.shots/".ocr.png").unlink(missing_ok=True)


def module(name):
    spec=importlib.util.spec_from_file_location(name,Path(__file__).with_name(name+".py"))
    obj=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(obj)
    return obj


def physical_terminal(args,root,env,window,app,log):
    gpu=module("orchestration-gpu-smoke")
    proof=until(lambda:next((line for line in log.read_text().splitlines() if line.startswith("wmcterm_adapter ")),None))
    assert "Intel" in proof and "backend: Vulkan" in proof, proof
    gui=(app.pid,log,env,window)
    send=gpu.terminal_sender(args.cli,gui,root)
    mark=root/"physical-pty"
    program="import time\nt=time.monotonic()\nfor n in range(5400):\n time.sleep(max(0,t+n/180-time.monotonic()))\n print(f'{n:05d} '+ 'x'*141,flush=True)"
    send(f"python3 -u -c {shlex.quote(program)} | tee {shlex.quote(str(mark))}")
    until(lambda:mark.exists() and mark.stat().st_size>0)
    time.sleep(5)
    warm=gpu.measure("terminal_warm",gui,[gui],lambda _:None,5)
    def switch(index):
        x=173 if index%2==0 else 80
        subprocess.run(["xdotool","mousemove","--window",window,str(x),"20","click","1"],env=env,check=True)
        time.sleep(.25)
    modes=gpu.measure("m4_terminal_and_project_navigation",gui,[gui],switch,6)
    switch(1)
    until(lambda:len(mark.read_text().splitlines())==5400,24)
    assert [int(line[:5]) for line in mark.read_text().splitlines()]==list(range(5400))
    receipt=root/"physical-input"
    sent=time.monotonic()
    send(f"printf ok > {shlex.quote(str(receipt))}")
    until(lambda:receipt.is_file() and receipt.read_text()=="ok")
    assert warm["p95_ms"]<=gpu.P2_BASELINE_P95_MS
    report={"adapter":proof,"terminal_lines":5400,"line_rate":180,"window_px":[1200,740],
            "p2_baseline":{"commit":gpu.P2_BASELINE_COMMIT,"p95_ms":gpu.P2_BASELINE_P95_MS},
            "input_probe_ms":round((time.monotonic()-sent)*1000,2),
            "scope":"M4 diagnostic. Frame work is CPU scene and render callback; M5 owns mixed-load acceptance.",
            "scenarios":[warm,modes]}
    args.report.write_text(as_json(report)+"\n")
    return report


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("cli","fixture","shots","report"):
        parser.add_argument("--"+name,type=lambda value:Path(value).resolve(),required=name!="report")
    parser.add_argument("--codex",type=lambda value:Path(value).absolute())
    args=parser.parse_args()
    args.shots.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-m4-",dir="/tmp") as folder:
        root=Path(folder)
        if args.report:
            gpu=module("orchestration-gpu-smoke")
            with gpu.virtual_display(root) as desktop:
                main(args,root,desktop)
        else:
            main(args,root)
