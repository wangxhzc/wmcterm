#!/usr/bin/env python3
"""Exercise Project execution pages against the real daemon with Fake Provider."""

import argparse
import csv
import importlib.util
import io
import json
import os
from pathlib import Path
import shlex
import socketserver
import subprocess
import tempfile
import threading
import time


def wait_for(check, seconds=25):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        result = check()
        if result:
            return result
        time.sleep(0.08)
    raise AssertionError("expected fixture state was not reached")


def load_script(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def exercise(args, root, desktop=None):
    for name in ("home", "repo", "repo-other", "config", "gui", "runtime", "data"):
        (root / name).mkdir(mode=0o700)
    env = {k: v for k, v in (desktop or os.environ).items() if not k.startswith("WMCTERM")}
    env.update(HOME=str(root / "home"), XDG_CONFIG_HOME=str(root / "config"),
               XDG_DATA_HOME=str(root / "gui"), XDG_RUNTIME_DIR=str(root / "runtime"),
               WMCTERMD_DATA_DIR=str(root / "data"), WMCTERM_UI_LANGUAGE="en",
               WMCTERM_FRAME_METRICS="1", SHELL="/bin/bash", WGPU_BACKEND="vulkan" if desktop else "gl")
    env.pop("WAYLAND_DISPLAY", None)
    processes = []
    app = None
    proxy = None
    transcript_requests = 0
    socket = root / "data/daemon.sock"
    navigation = root / "gui/wmcterm/project-execution-location.json"

    def cli(*words, error=None):
        result = subprocess.run([args.cli, *map(str, words)], env=env, capture_output=True, text=True, timeout=20)
        if error:
            assert result.returncode and error in result.stderr, result
            return
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    def git(path, *words):
        subprocess.run(["git", "-C", path, *words], env=env, check=True, capture_output=True)

    def xdo(*words):
        output = subprocess.run(["xdotool", *map(str, words)], env=gui_env, capture_output=True, text=True, check=True)
        return output.stdout.strip()

    def coords(x, y):
        xdo("mousemove", "--window", window, x, y, "click", 1)
        time.sleep(.25)

    def enter(text):
        xdo("type", "--clearmodifiers", "--", text)
        xdo("key", "Return")

    def screenshot(name):
        path = args.shots / f"{name}.png"
        subprocess.run(["import", "-window", window, path], env=gui_env, check=True)
        return path

    def match_label(words):
        source = root / "find.png"
        subprocess.run(["import", "-window", window, source], env=gui_env, check=True)
        scaled = subprocess.check_output(["convert", source, "-colorspace", "Gray", "-negate",
                                          "-auto-level", "-resize", "200%", "png:-"])
        output = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
                                         input=scaled, stderr=subprocess.DEVNULL).decode()
        groups = {}
        for row in csv.DictReader(io.StringIO(output), delimiter="\t"):
            if row["level"] == "5" and row["text"].strip():
                key = (row["block_num"], row["par_num"], row["line_num"])
                groups.setdefault(key, []).append(row)
        for row in groups.values():
            label = " ".join(word["text"] for word in row)
            if words.casefold() in label.casefold():
                return (int(row[0]["left"]) + int(row[0]["width"]) // 2) // 2, (int(row[0]["top"]) + int(row[0]["height"]) // 2) // 2
        return None

    def click(label):
        try:
            point = wait_for(lambda: match_label(label), 8)
        except AssertionError as error:
            raise AssertionError(f"Missing GUI label: {label}") from error
        coords(*point)

    def anchor():
        if navigation.exists():
            return json.loads(navigation.read_text())
        return {}

    def start_gui(scale="1"):
        nonlocal gui_env, window, log
        gui_env = dict(env, WINIT_X11_SCALE_FACTOR=scale)
        if proxy:
            gui_env["WMCTERMD_DATA_DIR"] = str(Path(proxy.server_address).parent)
        log = root / f"gui-{len(processes)}.log"
        with log.open("w") as record:
            child = subprocess.Popen([args.cli, "gui"], env=gui_env, cwd=root / "repo", stdout=record, stderr=record)
        processes.append(child)

        def find():
            if child.poll() is not None:
                raise RuntimeError(log.read_text()[-3000:])
            result = subprocess.run(["xdotool", "search", "--pid", str(child.pid), "--name", "^wmcterm$"],
                                    env=gui_env, capture_output=True, text=True)
            return result.stdout.strip().splitlines()[-1] if result.returncode == 0 else None

        window = wait_for(find)
        xdo("windowsize", window, 1200 if scale == "1" else 1440, 740 if scale == "1" else 870)
        xdo("windowfocus", "--sync", window)
        time.sleep(.45)
        return child

    def seed(view, project, task, **fields):
        navigation.parent.mkdir(parents=True, exist_ok=True)
        navigation.write_text(json.dumps(dict(version=1, project=project, task=task, view=view, **fields)))

    gui_env = {}
    window = ""
    log = None
    try:
        for path in (root / "repo", root / "repo-other"):
            git(path, "init", "-qb", "main")
            (path / "fixture.txt").write_text("frozen base\n")
            git(path, "add", "fixture.txt")
            git(path, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "base")
        with (root / "daemon.log").open("w") as record:
            daemon = subprocess.Popen([args.fixture, "fake"], env=env, stdout=record, stderr=record)
        processes.append(daemon)
        def ready():
            if daemon.poll() is not None:
                raise RuntimeError((root / "daemon.log").read_text()[-2600:])
            return socket.is_socket()
        wait_for(ready)
        if args.verify_hidden_poll:
            def observe(method):
                nonlocal transcript_requests
                if method == "run.transcript":
                    transcript_requests += 1

            proxy_root = root / "rpc-meter"
            proxy_root.mkdir(mode=0o700)
            handler = load_script("project-ui-smoke").DelayedReply
            proxy = socketserver.ThreadingUnixStreamServer(str(proxy_root / "daemon.sock"), handler)
            proxy.daemon_threads = True
            proxy.upstream = socket
            proxy.observe = observe
            proxy.should_hold = lambda request: False
            threading.Thread(target=proxy.serve_forever, daemon=True).start()
        project = cli("project", "register", root / "repo", "Execution fixture")
        other = cli("project", "register", root / "repo-other", "Other project")
        project_id = project["id"]
        revisions = {}
        for role in ("implementer", "planner", "reviewer"):
            source = root / f"{role}.toml"
            permissions = "workspace" if role == "implementer" else "read_only"
            source.write_text(f'schema = 1\nkey = "{role}"\nname = "{role}"\nprovider = "fake"\nrole = "{role}"\ninstructions = "M3 fixture"\n[permissions]\nsandbox = "{permissions}"\n')
            revisions[role] = cli("agent-definition", "publish-toml", project_id, 0, source)
        workflow = cli("workflow", "publish-template", project_id, 0, "serial_review")
        tree = cli("worktree", "create", project_id, project["revision"])["worktree_id"]
        task = cli("task", "create", project_id, tree, "Inspect release changes", "M3 product fixture")
        payload = root / "inputs.json"
        payload.write_text(json.dumps({"spec": "M3 fixture changes"}))
        execution = cli("workflow", "enqueue", task["id"], task["revision"], workflow["id"], payload)["execution_id"]

        def graph(id=execution):
            return cli("execution", "get", id)

        def node(key, id=execution):
            return next(node for node in graph(id)["nodes"] if node["key"] == key)

        gate_node = wait_for(lambda: (item if (item := node("approve"))["state"] == "waiting_input" else None), 45)
        gate = cli("gate", "get", gate_node["id"])
        review = cli("review", "get", gate["review"]["id"])
        assert review["state"] == "reviewed" and review["snapshot_id"]
        implement = node("implement")
        run = cli("run", "list", implement["id"])["items"][0]
        assert run["execution_id"] == execution and run["task_id"] == task["id"]
        assert cli("run", "transcript", run["id"])["items"]

        seed("history", project_id, task["id"])
        app = start_gui()
        if args.report:
            gpu = load_script("orchestration-gpu-smoke")
            report = physical_report(gpu, root, app, log, args, gui_env, window)
            args.report.write_text(json.dumps(report, indent=2) + "\n")
        else:
            report = None
        coords(173,20)
        wait_for(lambda: "wmcterm_view Execution history" in log.read_text())
        screenshot("01-execution-history")
        coords(281,287)
        wait_for(lambda: anchor().get("execution") == execution and anchor().get("view") == "execution")
        screenshot("02-workflow-dag")
        coords(305, 325)
        wait_for(lambda: anchor().get("node") == implement["id"])
        screenshot("03-workflow-node")
        click("Run 1")
        wait_for(lambda: anchor().get("run") == run["id"])
        screenshot("04-run-transcript")
        if proxy:
            before = transcript_requests
            wait_for(lambda: transcript_requests > before, 6)
        coords(80,20)
        if proxy:
            # Allow a request already sent before the switch to finish.
            time.sleep(.5)
            before = transcript_requests
            time.sleep(3)
            assert transcript_requests == before, "hidden Run view issued a Transcript read"
        coords(171,20)
        if proxy:
            wait_for(lambda: transcript_requests > before, 6)
            print("PASS Transcript RPC polling stops in Workspace and resumes in Project")
        assert anchor()["run"] == run["id"]

        # Restore the actual GUI-written anchor while a backend gate is still pending.
        app.terminate()
        app.wait(timeout=8)
        app = start_gui()
        coords(172,20)
        wait_for(lambda: "wmcterm_view Run and transcript" in log.read_text())
        assert cli("gate","get",gate_node["id"])["state"] == "waiting_input"
        screenshot("05-restored-run")
        coords(985, 258)
        wait_for(lambda: anchor().get("node") == implement["id"])
        coords(985, 258)
        wait_for(lambda: anchor().get("view") == "execution")
        coords(310, 468)
        wait_for(lambda: anchor().get("node")==gate_node["id"])
        screenshot("06-human-gate")
        evidence = cli("artifact", "get", execution, node("test")["id"], "test_report")
        assert evidence["snapshot_id"] == review["snapshot_id"] and len(evidence["sha256"]) == 64
        click("Candidate test evidence")
        wait_for(lambda: "wmcterm_view Workflow artifact" in log.read_text())
        screenshot("15-candidate-test-artifact")
        coords(1130, 163)
        wait_for(lambda: match_label("Candidate review findings"))
        click("Candidate review findings")
        wait_for(lambda: anchor().get("review")==review["id"])
        screenshot("07-review")
        click("Reviewed diff")
        wait_for(lambda: anchor().get("view")=="diff")
        assert anchor()["snapshot"] == review["snapshot_id"]
        # Fake Provider emits output without changing the checkout. Capture real
        # edits in a separate, completed fixture task for native patch tests.
        app.terminate()
        app.wait(timeout=8)
        diff_tree = cli("worktree", "create", project_id, project["revision"])["worktree_id"]
        diff_task = cli("task", "create", project_id, diff_tree, "Inspect file changes", "M3 patch fixture")
        diff_execution = cli("task", "enqueue", diff_task["id"], diff_task["revision"],
                             revisions["implementer"]["id"])["execution_id"]
        wait_for(lambda: cli("task", "get", diff_task["id"])["state"] == "succeeded")
        (root / "data" / "worktrees" / diff_tree / "fixture.txt").write_text("new frozen candidate\n中文 test\n")
        snapshot = cli("diff", "snapshot", diff_execution, "base")["id"]
        wait_for(lambda: cli("diff", "get", snapshot)["status"] == "ready")
        seed("diff", project_id, diff_task["id"], execution=diff_execution, snapshot=snapshot)
        app = start_gui()
        coords(173, 20)
        wait_for(lambda: "wmcterm_view Changed files" in log.read_text())
        screenshot("08-frozen-diff")
        coords(345,225)
        wait_for(lambda: anchor().get("view")=="patch")
        screenshot("09-unified-patch")
        file = anchor()["file"]
        patch = cli("diff","file",snapshot,file)
        changed = next(i for i,r in enumerate(patch["lines"]) if r["new_line"] or r["old_line"])
        coords(480,240+24*changed)
        enter("Verified M3 anchored comment")
        wait_for(lambda: any(row["body"]=="Verified M3 anchored comment" and row["line"]
                   for row in cli("diff","comments",snapshot,file)["items"]))
        click("Add file comment")
        enter("Verified M3 file comment")
        wait_for(lambda: any(row["body"]=="Verified M3 file comment" and row["line"] is None
                   for row in cli("diff","comments",snapshot,file)["items"]))
        click("Side-by-side diff")
        wait_for(lambda: anchor().get("split") is True)
        screenshot("10-side-by-side-patch")
        added = next(i for i, row in enumerate(patch["lines"]) if row["kind"] == "added")
        coords(670, 240 + 24 * added)
        enter("Verified M3 new side comment")
        wait_for(lambda: any(row["body"] == "Verified M3 new side comment" and row["side"] == "new"
                             for row in cli("diff", "comments", snapshot, file)["items"]))
        if report:
            presentation_toggle = wait_for(lambda: match_label("Unified diff"))
            extra = gpu.measure(
                "immutable_patch_layout_switch", (app.pid, log, gui_env, window),
                [(app.pid, log, gui_env, window)],
                lambda _: coords(*presentation_toggle), 6)
            report["scenarios"].append(extra)
            args.report.write_text(json.dumps(report, indent=2) + "\n")

        # Reopening the project at a stable gate restores the exact requested version.
        app.terminate()
        app.wait(timeout=8)
        seed("node", project_id, task["id"], execution=execution, node=gate_node["id"])
        app = start_gui()
        coords(173,20)
        wait_for(lambda:"wmcterm_view Workflow node" in log.read_text())
        click("Request changes")
        wait_for(lambda:cli("task","get",task["id"])["state"]=="failed")
        click("Workflow dependencies")
        wait_for(lambda:anchor().get("view")=="execution")
        # Select the Implementer by its native graph row, then preview the frozen selection.
        coords(911, 347)
        coords(320, 250)
        enter('{"spec":"M3 fixture correction"}')
        wait_for(lambda:"wmcterm_view Selective retry preview" in log.read_text())
        screenshot("11-selective-retry-preview")
        click("Confirm new execution")
        replacement=wait_for(lambda:(new if (new:=cli("task","get",task["id"]))["execution_id"]!=execution else None))
        assert graph(replacement["execution_id"])["parent_execution_id"]==execution
        assert graph(execution)["state"]=="failed"
        assert graph(replacement["execution_id"])["selective_retry"]["selected_nodes"]==["implement"]
        new_gate=wait_for(lambda:(entry if (entry:=node("approve",replacement["execution_id"]))["state"]=="waiting_input" else None),45)
        new_review=cli("gate","get",new_gate["id"])["review"]
        assert new_review["id"]!=review["id"] and new_review["snapshot_id"]!=review["snapshot_id"]
        app.terminate()
        app.wait(timeout=8)
        seed("node",project_id,task["id"],execution=replacement["execution_id"],node=new_gate["id"])
        app=start_gui("1.5")
        coords(252,27)
        wait_for(lambda:"wmcterm_view Workflow node" in log.read_text())
        screenshot("12-gate-150-percent")
        click("Actions")
        click("Approve gate")
        wait_for(lambda:cli("task","get",task["id"])["state"]=="succeeded")
        assert cli("review","get",new_review["id"])["state"]=="approved"
        assert cli("review","get",review["id"])["state"]=="changes_requested"
        app.terminate()
        app.wait(timeout=8)
        capacity_task, page_two = history_pages(cli, project, other, revisions["implementer"]["id"])
        seed("history", project_id, capacity_task, state="cancelled")
        app = start_gui()
        coords(173, 20)
        wait_for(lambda: "wmcterm_view Execution history" in log.read_text())
        click("Next page")
        wait_for(lambda: anchor().get("before") == 32)
        screenshot("13-execution-history-page-two")
        app.terminate()
        app.wait(timeout=8)
        app = start_gui()
        coords(173, 20)
        wait_for(lambda: "wmcterm_view Execution history" in log.read_text())
        assert anchor().get("before") == 32
        coords(281, 287)
        wait_for(lambda: anchor().get("execution") == page_two)
        click("Other project")
        wait_for(lambda: match_label("Open terminal"), 8)
        time.sleep(1.2)  # allow an outstanding DAG refresh to settle
        assert not match_label("Nodes and dependencies")
        screenshot("14-other-project-scope")
        if report:
            args.report.write_text(json.dumps(report,indent=2)+"\n")
        print("PASS: native history, stable DAG/Run routing, frozen Diff comments, Gate restore, candidate review, selective retry, 150% DPI, 55 paginated executions")
    except Exception:
        if args.shots and app and app.poll() is None:
            screenshot("last-state-on-error")
        if log and log.exists():
            print("\n".join(line for line in log.read_text().splitlines() if "wmcterm_view" in line)[-1800:])
        raise
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=8)
        if proxy:
            proxy.shutdown()
            proxy.server_close()


def history_pages(cli, project, other, agent):
    tree = cli("worktree","create",project["id"],project["revision"])["worktree_id"]
    task = cli("task","create",project["id"],tree,"History capacity","M3 pagination")
    scheduler = cli("scheduler","status")
    cli("scheduler","pause",scheduler["revision"])
    parent = None
    for _ in range(55):
        current = cli("task","get",task["id"])
        if parent:
            parent = cli("task","retry",task["id"],parent,current["revision"],agent)["execution_id"]
        else:
            parent = cli("task","enqueue",task["id"],current["revision"],agent)["execution_id"]
        revision = cli("task","get",task["id"])["revision"]
        cli("task","cancel",task["id"],parent,revision)
    other_task=cli("task","create",other["id"],"other scope","M3 isolation")
    assert cli("execution","list",other_task["id"])["items"]==[]
    assert cli("execution","list",task["id"],"--state","queued")["items"]==[]
    cli("execution","list",task["id"],"--state","bogus",error="unknown execution state")
    cursor = None
    received = []
    while True:
        more = ["--before",cursor] if cursor else []
        page = cli("execution","list",task["id"],"--state","cancelled","--limit",11,*more)
        assert page["task_id"]==task["id"] and page["project_id"]==project["id"]
        received.extend(execution["execution_no"] for execution in page["items"])
        cursor=page["next_before"]
        if not cursor:
            break
    assert received==list(range(55,0,-1)), received
    next_page = cli("execution", "list", task["id"], "--state", "cancelled", "--before", 32)
    return task["id"], next_page["items"][0]["id"]


def physical_report(gpu,root,app,log,args,env,window):
    proof = wait_for(lambda:next((line for line in log.read_text().splitlines() if line.startswith("wmcterm_adapter ")),None))
    assert "Intel" in proof and "backend: Vulkan" in proof
    mark = root/"physical-pty"
    command = "import time\nt=time.monotonic()\nfor n in range(5400):\n time.sleep(max(0,t+n/180-time.monotonic()))\n print(f'{n:05d} '+ 'x'*141,flush=True)"
    gui = (app.pid,log,env,window)
    send = gpu.terminal_sender(args.cli, gui, root)
    send(f"python3 -u -c {shlex.quote(command)} | tee {shlex.quote(str(mark))}")
    wait_for(lambda:mark.is_file() and mark.stat().st_size)
    time.sleep(5)
    warm = gpu.measure("terminal_warm",gui,[gui],lambda _:None,5)
    def switch(index):
        x = 173 if index % 2 == 0 else 80
        subprocess.run(["xdotool", "mousemove", "--window", window, str(x), "20", "click", "1"],
                       env=env, check=True)
        time.sleep(.25)
    modes = gpu.measure("m3_mode_switch_during_pty_output", gui, [gui], switch, 6)
    switch(1)
    wait_for(lambda: len(mark.read_text().splitlines()) == 5400, 24)
    assert [int(line.split()[0]) for line in mark.read_text().splitlines()] == list(range(5400))
    receipt = root / "physical-input"
    sent = time.monotonic()
    send(f"printf 'M3 input OK' > {shlex.quote(str(receipt))}")
    wait_for(lambda: receipt.exists() and receipt.read_text() == "M3 input OK")
    assert warm["p95_ms"]<=gpu.P2_BASELINE_P95_MS
    return {"adapter": proof, "scenarios": [warm, modes], "pty_lines": 5400, "pty_lines_per_second": 180,
            "input_receipt_ms": round((time.monotonic() - sent) * 1000, 2),
            "input_receipt_definition": "Before send-line IPC to receipt file observed (80ms polling).",
            "p2_baseline": {"commit": gpu.P2_BASELINE_COMMIT, "p95_ms": gpu.P2_BASELINE_P95_MS},
            "scope":"M3 physical terminal and Project page diagnostics. Full paired mixed-load acceptance is M5."}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli",type=lambda p:Path(p).resolve(),required=True)
    parser.add_argument("--fixture",type=lambda p:Path(p).resolve(),required=True)
    parser.add_argument("--shots",type=lambda p:Path(p).resolve(),required=True)
    parser.add_argument("--report",type=lambda p:Path(p).resolve())
    parser.add_argument("--verify-hidden-poll", action="store_true")
    args=parser.parse_args()
    args.shots.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-m3-") as folder:
        root=Path(folder)
        if args.report:
            gpu=load_script("orchestration-gpu-smoke")
            with gpu.virtual_display(root) as desktop:
                exercise(args,root,desktop)
        else:
            exercise(args,root)


if __name__=="__main__":
    main()
