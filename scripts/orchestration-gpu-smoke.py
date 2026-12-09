"""Physical X11 GPU benchmark for the isolated Runtime smoke repository."""

import argparse
from collections import Counter, defaultdict
from contextlib import ExitStack, contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import shlex
import subprocess
import time
import tempfile
import uuid


WARMUP_SECONDS = 5
PAIR_SECONDS = 5
TERMINAL_LINES_PER_SECOND = 180
P2_BASELINE_COMMIT = "7148912"
P2_BASELINE_P95_MS = 7.421  # p2-warm.json in p3-physical-gpu-final-raw.tar.gz


def performance_acceptance(terminal, combined, diagnostic):
    baseline_us = round(terminal["p95_ms"] * 1000)
    combined_us = round(combined["p95_ms"] * 1000)
    relative_pass = combined_us * 5 <= baseline_us * 6
    p2_pass = baseline_us <= round(P2_BASELINE_P95_MS * 1000)
    status = "diagnostic_only"
    if not diagnostic:
        status = "passed" if relative_pass and p2_pass else "failed"
    return {
        "standard": "p3_warmed_continuous_terminal_v2",
        "status": status,
        "terminal_p95_ms": terminal["p95_ms"],
        "combined_p95_ms": combined["p95_ms"],
        "overhead_pct": round((combined_us - baseline_us) * 100 / baseline_us, 3),
        "overhead_limit_pct": 20,
        "round_budget_p95_ms": baseline_us * 6 / 5000,
        "relative_pass": relative_pass,
        "p2_baseline": {"commit": P2_BASELINE_COMMIT, "p95_ms": P2_BASELINE_P95_MS,
                        "terminal_guard_pass": p2_pass},
    }


def write_acceptance_report(path, document):
    acceptance = document["acceptance"]
    passed = acceptance["status"] == "passed"
    document["p95_budget_pass"] = passed
    Path(path).write_text(json.dumps(document, indent=2) + "\n")
    print("Physical GPU evidence written:", path, flush=True)
    print("Physical GPU acceptance:", json.dumps(acceptance), flush=True)
    if not passed:
        raise RuntimeError(f"physical GPU acceptance did not pass: {acceptance['status']}")


def percentile(samples, quantile):
    return sorted(samples)[max(0, math.ceil(len(samples) * quantile) - 1)]


def counters(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    resident = int(re.search(r"^VmRSS:\s+(\d+)", status, re.M)[1])
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    engines = {}
    for descriptor in Path(f"/proc/{pid}/fdinfo").iterdir():
        try:
            data = descriptor.read_text()
        except FileNotFoundError:
            continue
        client = re.search(r"^drm-client-id:\s+(\d+)", data, re.M)
        if client:
            for engine, nanos in re.findall(r"^drm-engine-(\S+):\s+(\d+) ns", data, re.M):
                engines[(client[1], engine)] = int(nanos)
    return resident, cpu, engines


def key(env, *arguments):
    return subprocess.check_output(
        ["xdotool", *map(str, arguments)], env=env, text=True, stderr=subprocess.PIPE,
    ).strip()


def rpc(root, method, params):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(3)
        client.connect(str(root / "data" / "daemon.sock"))
        with client.makefile("rwb") as stream:
            def exchange(name, arguments):
                frame = {"jsonrpc": "2.0", "id": name, "method": name, "params": arguments}
                stream.write(json.dumps(frame).encode() + b"\n")
                stream.flush()
                return json.loads(stream.readline())["result"]

            hello = exchange("service.hello", {"protocol": {"major": 1},
                                               "client": {"namespace": "gpu-fixture"}})
            assert hello["protocol"]["major"] == 1
            return exchange(method, params)


def until(callback, seconds=8):
    limit = time.monotonic() + seconds
    while time.monotonic() < limit:
        try:
            result = callback()
            if result:
                return result
        except subprocess.CalledProcessError:
            pass
        time.sleep(0.08)
    raise TimeoutError("physical GPU fixture timed out")


@contextmanager
def virtual_display(root):
    display = root / "virtual-display"
    display.mkdir(mode=0o700)
    home, runtime = display / "home", display / "runtime"
    for path in (home, runtime):
        path.mkdir(mode=0o700)
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "XDG_RUNTIME_DIR": str(runtime),
           "GSETTINGS_BACKEND": "memory", "LC_ALL": "C.UTF-8", "GNOME_SHELL_SESSION_MODE": "gnome",
           "GVFS_DISABLE_FUSE": "1"}
    logfile = display / "mutter.log"
    try:
        with logfile.open("w") as output, subprocess.Popen([
            "dbus-run-session", "--", "gnome-shell", "--headless", "--wayland", "--sm-disable", "--no-x11",
            "--virtual-monitor", "1680x1050@60", "--wayland-display", "wmcterm-virtual",
        ], env=env, stdout=output, stderr=output) as compositor:
            try:
                def ready():
                    log = logfile.read_text()
                    if compositor.poll() is not None:
                        raise RuntimeError(log[:4000])
                    return ((runtime / "wmcterm-virtual").is_socket()
                            and "Created gbm renderer for '/dev/dri/renderD" in log)
                until(ready, 12)
                number = next(n for n in range(201 + secrets.randbelow(400), 900)
                              if not Path(f"/tmp/.X11-unix/X{n}").exists())
                auth = display / "xauthority"
                auth.touch(mode=0o600)
                x11 = dict(env, DISPLAY=f":{number}", XAUTHORITY=str(auth))
                subprocess.run(["xauth", "-f", auth, "add", x11["DISPLAY"], "MIT-MAGIC-COOKIE-1",
                                secrets.token_hex(16)], env=env, check=True, stdout=subprocess.DEVNULL)
                with subprocess.Popen([
                    "Xwayland", x11["DISPLAY"], "-nolisten", "tcp", "-auth", str(auth), "-noreset",
                ], env=dict(x11, WAYLAND_DISPLAY="wmcterm-virtual"), stdout=output, stderr=output) as server:
                    try:
                        until(lambda: key(x11, "getdisplaygeometry"), 12)
                        yield x11
                    finally:
                        if server.poll() is None:
                            server.terminate()
                            server.wait(timeout=5)
            finally:
                if compositor.poll() is None:
                    compositor.terminate()
                    compositor.wait(timeout=5)
    except Exception:
        print(logfile.read_text()[-2500:])
        raise


@contextmanager
def window(binary, root, base_env, label, position, location=None, size=(900, 620)):
    folder = root / label
    folder.mkdir()
    env = dict(base_env, WGPU_BACKEND="vulkan",
               WMCTERM_UI_LANGUAGE="en", WMCTERM_FRAME_METRICS="1", SHELL="/bin/bash")
    if os.environ.get("WMCTERM_FRAME_PROFILE") == "1":
        env["WMCTERM_FRAME_PROFILE"] = "1"
    for variable in ("XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
        path = folder / variable
        path.mkdir(mode=0o700)
        env[variable] = str(path)
    if location:
        checkpoint = Path(env["XDG_DATA_HOME"]) / "wmcterm" / "project-execution-location.json"
        checkpoint.parent.mkdir(mode=0o700)
        checkpoint.write_text(json.dumps({"version": 1, **location}))
    output = folder / "frames.log"
    with output.open("w") as log, subprocess.Popen(
        [binary, "gui"], env=env, cwd=root, stdout=log, stderr=log
    ) as proc:
        try:
            def created():
                if proc.poll() is not None:
                    raise RuntimeError(output.read_text()[:4000])
                return key(env, "search", "--onlyvisible", "--pid", proc.pid).splitlines()

            xid = until(created, 15)[-1]
            key(env, "windowmove", xid, *position)
            key(env, "windowsize", xid, *size)
            def focus():
                key(env, "windowraise", xid)
                key(env, "windowfocus", "--sync", xid)
            focus()
            adapter = until(lambda: next((line for line in output.read_text().splitlines()
                                         if line.startswith("wmcterm_adapter ")), None))
            assert "device_type: IntegratedGpu" in adapter or "device_type: DiscreteGpu" in adapter, adapter
            assert "backend: Vulkan" in adapter, adapter
            yield proc.pid, output, env, xid, focus, adapter
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)


def choose(gui, label):
    env = gui[2]
    key(env, "type", "--clearmodifiers", label)
    key(env, "key", "Return")
    time.sleep(0.35)


def task_view(gui, title):
    gui[4]()
    key(gui[2], "mousemove", "--window", gui[3], "450", "20")
    key(gui[2], "click", "1")
    time.sleep(0.3)
    for label, view in (("orchestration.tasks", "Project tasks"),
                        ("repo", "Tasks"), (title, "Task and execution")):
        choose(gui, label)
        verify_view(gui, view)


def file_view(gui, shot, file):
    task_view(gui, "Runtime fixture")
    for label, view in (("Diff snapshots", "Diff snapshots"),
                        (shot[:8], "Changed files"), (file, "File diff")):
        choose(gui, label)
        verify_view(gui, view)


def verify_view(gui, *labels):
    def observed():
        views = [line for line in gui[1].read_text().splitlines() if line.startswith("wmcterm_view ")]
        return views and all(label in views[-1] for label in labels)

    try:
        until(observed, 5)
    except TimeoutError as error:
        views = [line for line in gui[1].read_text().splitlines() if line.startswith("wmcterm_view ")]
        raise AssertionError(f"expected {labels!r}, got {views[-5:]!r}") from error


def command(gui, value):
    gui[4]()
    key(gui[2], "type", "--clearmodifiers", value)
    key(gui[2], "key", "Return")


def terminal_sender(binary, gui, root):
    def cli(*params):
        return subprocess.check_output([binary, *params], env=gui[2], cwd=root, text=True)

    panes = until(lambda: json.loads(cli("pane", "list")))
    assert len(panes) == 1, panes
    pane = panes[0]
    surface = pane["surfaces"][pane["active_surface"]]
    return lambda text: cli("send-line", "--surface", surface, text)


def measure(name, primary, windows, stimulus, seconds=5):
    before = {gui[0]: counters(gui[0]) for gui in windows}
    peak = sum(record[0] for record in before.values())
    first = time.time_ns() // 1000
    started = time.monotonic()
    actions = 0
    while time.monotonic() - started < seconds:
        stimulus(actions)
        actions += 1
        current = sum(counters(gui[0])[0] for gui in windows)
        peak = max(peak, current)
        time.sleep(0.04)
    elapsed = time.monotonic() - started
    last = time.time_ns() // 1000
    after = {gui[0]: counters(gui[0]) for gui in windows}
    gpu = 0
    gpu_clients = 0
    for pid, (_, _, engines) in after.items():
        for key_id, value in engines.items():
            if key_id in before[pid][2]:
                gpu += max(0, value - before[pid][2][key_id])
                gpu_clients += 1
    cpu = sum(record[1] - before[pid][1] for pid, record in after.items())
    samples = []
    render = []
    phases = {}
    details = {}
    phases_by_id = defaultdict(lambda: defaultdict(int))
    counts_by_id = defaultdict(Counter)
    for row in primary[1].read_text().splitlines():
        if row.startswith("wmcterm_frame "):
            parts = row.split()
            if len(parts) == 4 and first <= int(parts[1]) <= last:
                samples.append(float(parts[2]) / 1000)
                render.append(float(parts[3]) / 1000)
        elif row.startswith("wmcterm_phase "):
            _, phase, stamp, duration, *frame_id = row.split()
            if first <= int(stamp) <= last:
                phases.setdefault(phase, []).append(int(duration) / 1000)
            if frame_id and frame_id[0] != "0":
                phases_by_id[int(frame_id[0])][phase] += int(duration)
        elif row.startswith("wmcterm_frame_detail "):
            _, frame_id, stamp, builds, scene, render_us, outcome = row.split()
            if first <= int(stamp) <= last:
                details[int(frame_id)] = {
                    "scene_builds": int(builds), "scene_us": int(scene),
                    "cpu_render_us": int(render_us), "outcome": outcome,
                }
        elif row.startswith("wmcterm_count "):
            _, counter_name, frame_id, count = row.split()
            counts_by_id[int(frame_id)][counter_name] += int(count)
    assert len(samples) >= (8 if name == "idle_terminal" else 12), (name, len(samples), primary[1].read_text()[-1000:])
    record = {"scenario": name, "seconds": round(elapsed, 3), "frames": len(samples),
              "p50_ms": percentile(samples, 0.5), "p95_ms": percentile(samples, 0.95),
              "p99_ms": percentile(samples, 0.99), "paint_p95_ms": percentile(render, 0.95), "cpu_one_core_pct": round(cpu * 100 / elapsed, 1),
              "gpu_engine_pct": round(gpu / elapsed / 1e7, 2) if gpu_clients else None,
              "peak_rss_mib": round(peak / 1024, 1), "windows": len(windows), "driver_actions": actions}
    if name == "pty_transcript_diff" or name.startswith("workflow_mixed"):
        companion_windows = {}
        for gui in windows:
            if gui[0] == primary[0]:
                continue
            values = []
            for line in gui[1].read_text().splitlines():
                if line.startswith("wmcterm_frame "):
                    _, stamp, work, _ = line.split()
                    if first <= int(stamp) <= last:
                        values.append(int(work) / 1000)
            if not values and name.startswith("workflow_mixed"):
                companion_windows[gui[1].parent.name] = {"frames": 0}
                continue
            assert values, gui[1]
            companion_windows[gui[1].parent.name] = {
                "frames": len(values), "p50_ms": percentile(values, .5),
                "p95_ms": percentile(values, .95), "p99_ms": percentile(values, .99),
                "max_ms": max(values),
            }
        record["companion_windows"] = companion_windows
    record["max_ms"] = max(samples)
    record["cpu_render_p95_ms"] = record["paint_p95_ms"]
    if details:
        record["detailed_frames"] = [{
            "frame_id": frame_id, **detail,
            "phase_us": phases_by_id[frame_id], "counters": counts_by_id[frame_id],
        } for frame_id, detail in details.items()]
        record["render_outcomes"] = Counter(row["outcome"] for row in details.values())
        accumulated = [(row["scene_us"] + row["cpu_render_us"]) / 1000 for row in details.values()]
        record["accumulated_work_p95_ms"] = percentile(accumulated, .95)
    record["frame_work_us"] = [round(value * 1000) for value in samples]
    record["frame_render_us"] = [round(value * 1000) for value in render]
    if phases:
        record["profile"] = {phase: {"count": len(samples_ms),
                                     "total_ms": round(sum(samples_ms), 3),
                                     "p95_ms": percentile(samples_ms, 0.95)}
                             for phase, samples_ms in phases.items()}
        record["profile"]["frame_work"] = {"total_ms": round(sum(samples), 3)}
    print(json.dumps({key: value for key, value in record.items() if key not in
                      ("frame_work_us", "frame_render_us", "detailed_frames")}), flush=True)
    return record


def exercise(args, root, env, cli, project, shot, review, server):
    with virtual_display(root) as desktop:
        run = workflow_desktop if os.environ.get("WMCTERM_WORKFLOW_GPU") == "1" or os.environ.get("WMCTERM_M5_GPU") == "1" else exercise_desktop
        run(args, root, dict(env, DISPLAY=desktop["DISPLAY"], XAUTHORITY=desktop["XAUTHORITY"]),
            cli, project, shot, review, server, desktop)


def write_terminal_load(output, progress=None, lines=21600):
    output.write_text(f"""import time
from pathlib import Path
progress = {str(progress) if progress else None!r}
start = time.monotonic()
for index in range({lines}):
    print(f'{{index:06d}} ' + 'physical terminal synthetic output ' * 4, flush=True)
    if progress and index % {TERMINAL_LINES_PER_SECOND} == 0:
        staged = Path(progress + ".next")
        staged.write_text(str(index))
        staged.replace(progress)
    time.sleep(max(0, start + (index + 1) / {TERMINAL_LINES_PER_SECOND} - time.monotonic()))
""")


def terminal_only(binary, report):
    with tempfile.TemporaryDirectory(prefix="wmcterm-terminal-gpu-") as directory:
        root = Path(directory)
        load = root / "terminal-load.py"
        progress = root / "terminal-load-progress"
        write_terminal_load(load, progress)
        with virtual_display(root) as desktop, window(binary, root, desktop, "terminal", (40, 55)) as gui:
            send = terminal_sender(binary, gui, root)
            send(f"/usr/bin/python3 -u {shlex.quote(str(load))} &")
            until(progress.exists, 8)
            time.sleep(WARMUP_SECONDS)
            sample = measure("continuous_terminal_warm", gui, [gui], lambda _: None, 30)
            document = {"adapter": gui[5], "window_px": [900, 620],
                        "refresh_and_display": subprocess.check_output(
                            ["xrandr", "--current"], env=desktop, text=True),
                        "warmup_seconds": WARMUP_SECONDS, "terminal_lines_per_second": TERMINAL_LINES_PER_SECOND,
                        "terminal_line_bytes": 148, "scenarios": [sample]}
            Path(report).write_text(json.dumps(document, indent=2) + "\n")


def exercise_desktop(args, root, env, cli, project, shot, review, server, desktop):
    results = []
    extended = os.environ.get("WMCTERM_GPU_EXTENDED") == "1"
    output = root / "terminal-load.py"
    progress = root / "terminal-load-progress"
    write_terminal_load(output, progress, lines=32400)
    status = root / "keyboard-receipt"
    tree = cli("worktree", "create", project["id"], cli("project", "get", project["id"])["revision"])["worktree_id"]
    live = cli("task", "create", project["id"], tree, "GPU transcript", "graphics transcript fixture")
    definition = {"key": "graphics-fixture", "name": "Graphics fixture", "definition":
                  {"provider": "codex", "model": "default", "role": "fixture", "instructions": "",
                   "sandbox": "workspace", "approval": "deny", "max_turns": 1, "wall_seconds": 75,
                   "approval_seconds": 5}}
    profile = root / "graphics-agent.json"
    profile.write_text(json.dumps(definition))
    agent = cli("agent-definition", "publish", project["id"], 0, profile)
    with ExitStack() as stack:
        primary_guard = stack.enter_context(ExitStack())
        main = primary_guard.enter_context(window(args.cli, root, env, "primary", (40, 55)))
        results.append(measure("idle_terminal", main, [main],
                               lambda index: key(main[2], "key", "space" if index % 2 == 0 else "BackSpace")))
        key(main[2], "key", "ctrl+u")
        command(main, f"/usr/bin/python3 -u {shlex.quote(str(output))} &")
        until(progress.exists, 8)
        send_terminal = terminal_sender(args.cli, main, root)

        def measure_pair_window(name, activity):
            receipt = root / f"{name}-receipt"
            latencies = []
            lines_before = int(progress.read_text())

            def stimulus(index):
                if index == 10:
                    started = time.monotonic()
                    send_terminal(f"echo input-ok > {shlex.quote(str(receipt))}")
                    while not receipt.exists() or receipt.read_text() != "input-ok\n":
                        if time.monotonic() - started >= 3:
                            raise RuntimeError(f"{name}: PTY input receipt timed out")
                        time.sleep(.002)
                    latencies.append(round((time.monotonic() - started) * 1000, 1))
                activity(index)

            sample = measure(name, main, [main], stimulus, PAIR_SECONDS)
            emitted = int(progress.read_text()) - lines_before
            if emitted < (PAIR_SECONDS - 1) * TERMINAL_LINES_PER_SECOND or len(latencies) != 1:
                raise RuntimeError(f"{name}: incomplete PTY workload or missing input receipt")
            sample.update(terminal_lines_during_sample=emitted, input_receipt_ms=latencies[0],
                          warmup_seconds=WARMUP_SECONDS, target_seconds=PAIR_SECONDS)
            results.append(sample)
            return sample

        time.sleep(WARMUP_SECONDS)
        terminal = measure_pair_window("continuous_terminal", lambda _: None)
        # Use a second instance for unloaded Diff comparisons.
        diff = stack.enter_context(window(args.cli, root, env, "diff", (470, 105)))
        file_view(diff, shot["id"], "zz-bulk-00.txt")
        verify_view(diff, "File diff", "unified")
        scroll = lambda gui, index: key(gui[2], "key", "Down" if index % 24 < 12 else "Up")
        results.append(measure("large_unified", diff, [diff], lambda i: scroll(diff, i)))
        if extended:
            measure("unified_warmup", diff, [diff], lambda i: scroll(diff, i))
            results.append(measure("large_unified_long", diff, [diff], lambda i: scroll(diff, i), 35))
        choose(diff, "Side-by-side diff")
        verify_view(diff, "File diff", "side-by-side")
        results.append(measure("large_side_by_side", diff, [diff], lambda i: scroll(diff, i)))
        # This window keeps its terminal actor while the Diff panel covers it.
        file_view(main, shot["id"], "zz-bulk-01.txt")
        verify_view(main, "File diff", "unified")
        warm_until = time.monotonic() + WARMUP_SECONDS
        index = 0
        while time.monotonic() < warm_until:
            scroll(main, index)
            index += 1
            time.sleep(.04)
        combined = measure_pair_window("terminal_and_diff", lambda i: scroll(main, i))
        main[4]()
        key(main[2], "key", "Escape")
        time.sleep(0.35)
        key(main[2], "key", "ctrl+u")
        main[4]()
        key(main[2], "type", "--clearmodifiers", f"echo input-ok > {shlex.quote(str(status))}")
        started = time.monotonic()
        key(main[2], "key", "Return")
        until(status.exists, 3)
        input_ms = (time.monotonic() - started) * 1000
        assert status.read_text() == "input-ok\n"
        if not extended:
            primary_guard.close()
        task_gui = stack.enter_context(window(args.cli, root, env, "task-view", (40, 55)))
        task_view(task_gui, "Runtime fixture")
        verify_view(task_gui, "Task and execution")
        # Measure background output and the actual Run panel on live SSE.
        stream = cli("task", "enqueue", live["id"], live["revision"], agent["id"])
        nodes = cli("execution", "get", stream["execution_id"])["nodes"]
        run = until(lambda: cli("run", "list", nodes[0]["id"])["items"])[0]
        transcript = stack.enter_context(window(args.cli, root, env, "transcript", (118, 180)))
        task_view(transcript, live["title"])
        choose(transcript, f"Run {run['generation']}")
        verify_view(transcript, "Run and transcript")
        until(lambda: any("synthetic-render-load" in str(row) for row in
                          cli("run", "transcript", run["id"])["items"]), 12)
        results.append(measure("live_transcript", transcript, [transcript], lambda i: scroll(transcript, i)))
        if extended:
            with window(args.cli, root, env, "mixed-diff", (705, 110)) as mixed_diff:
                file_view(mixed_diff, shot["id"], "zz-bulk-01.txt")
                main[4]()
                receipt_command = f"echo input-ok >> {shlex.quote(str(status))}"
                send_terminal = terminal_sender(args.cli, main, root)
                status.unlink()
                def session_output():
                    with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro", uri=True) as db:
                        return db.execute("SELECT count(*) FROM events WHERE object_id=? AND kind='run.output'",
                                          (run["id"],)).fetchone()[0]

                receipts = []
                before_mixed = session_output()
                pty_start = int(progress.read_text())
                def mixed_stimulus(index):
                    if index in (9, 109, 209):
                        started = time.monotonic()
                        send_terminal(receipt_command)
                        while not status.exists() or len(status.read_text().splitlines()) <= len(receipts):
                            assert time.monotonic() - started < 3, "mixed terminal input timed out"
                            time.sleep(.002)
                        receipts.append(round((time.monotonic() - started) * 1000, 1))
                    elif index in (49, 149, 249):
                        choose(mixed_diff, "Changed files")
                        choose(mixed_diff, "zz-bulk-00.txt" if index == 149 else "zz-bulk-01.txt")
                        verify_view(mixed_diff, "File diff", "unified")
                    else:
                        scroll(mixed_diff, index)

                mixed_diff[4]()
                results.append(measure("pty_transcript_diff", mixed_diff,
                                       [main, transcript, mixed_diff], mixed_stimulus, 30))
                after_mixed = session_output()
                pty_finish = int(progress.read_text())
                assert pty_finish - pty_start >= 29 * 180
                assert after_mixed > before_mixed + 600 and before_mixed > 0
                assert len(receipts) == 3 and status.read_text().splitlines() == ["input-ok"] * 3
                results[-1].update(transcript_events_started=before_mixed,
                                   transcript_events_finished=after_mixed,
                                   terminal_lines_during_sample=pty_finish - pty_start,
                                   input_receipt_ms=receipts)
            primary_guard.close()

        reviewer = stack.enter_context(window(args.cli, root, env, "review", (690, 235)))
        task_view(reviewer, "Runtime fixture")
        choose(reviewer, "Review history")
        choose(reviewer, review["id"][:8])
        verify_view(task_gui, "Task and execution")
        verify_view(reviewer, "Snapshot review")
        diff[4]()
        results.append(measure("four_views_and_output", diff, [task_gui, diff, transcript, reviewer], lambda i: scroll(diff, i)))
        # A persistent pane can be paged and a new file selected with the same window.
        def navigate(index):
            if index % 24 == 0:
                for label in ("Next patch page", "Changed files", "zz-bulk-01.txt" if index % 48 == 0 else "zz-bulk-00.txt"):
                    choose(diff, label)
            else:
                scroll(diff, index)
        results.append(measure("page_scroll_switch", diff, [task_gui, diff, transcript, reviewer], navigate, 6))
        assert re.search(r"wmcterm_view File diff \| (?:unified|side-by-side) \| [1-9]", diff[1].read_text())
        until(lambda: getattr(server, "graphics_deltas", 0) == 1500, 65)
        final_run = until(lambda: (row if (row := cli("run", "get", run["id"]))["state"] == "completed" else None))
        with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro", uri=True) as db:
            persisted = db.execute("SELECT count(*) FROM events WHERE object_id=? AND kind='run.output'",
                                   (run["id"],)).fetchone()[0]
        assert final_run["state"] == "completed" and persisted == server.graphics_deltas == 1500
        initial = cli("run", "transcript", run["id"])["items"]
        latest = rpc(root, "run.transcript", {"run_id": run["id"], "after_seq": 0, "tail": True})["items"]
        assert len(latest) == 25 and initial[-1]["seq"] < latest[0]["seq"]
        assert [row["seq"] for row in latest] == sorted(row["seq"] for row in latest)
        adapter = diff[5]
    acceptance = performance_acceptance(terminal, combined, os.environ.get("WMCTERM_FRAME_PROFILE") == "1")
    document = {"adapter": adapter, "display": "GNOME Mutter 42 headless virtual monitor, Xwayland", "refresh_and_display": subprocess.check_output(["xrandr", "--current"], env=desktop, text=True),
                "window_px": [900, 620], "terminal_lines_per_second": TERMINAL_LINES_PER_SECOND, "terminal_line_bytes": 148,
                "transcript_deltas_per_second": 30, "transcript_deltas": server.graphics_deltas, "persisted_transcript_events": persisted,
                "diff_files": 41, "large_files_lines_each": 3200, "input_receipt_ms": round(input_ms, 1),
                "frame_work_metric": "CPU elapsed time for the latest scene build and the render callback",
                "budget_p95_ms": acceptance["round_budget_p95_ms"],
                "acceptance": acceptance,
                "scenarios": results}
    write_acceptance_report(args.gpu_report, document)

def workflow_desktop(args, root, env, cli, project, shot, review, server, desktop):
    """Physical load for the parallel DAG and two contemporaneous Codex streams."""
    m5 = os.environ.get("WMCTERM_M5_GPU") == "1"
    soak_seconds = int(os.environ.get("WMCTERM_M5_SOAK_SECONDS", "0")) if m5 else 0
    terminal_load = root / "workflow-pty.py"
    progress = root / "workflow-pty-progress"
    line_count = (soak_seconds + 115) * TERMINAL_LINES_PER_SECOND if m5 else 27000
    write_terminal_load(terminal_load, progress, lines=line_count)
    profile = root / "workflow-benchmark-agent.json"
    profile.write_text(json.dumps({"key":"graphics-workflow","name":"Graphics Workflow",
        "definition":{"provider":"codex","role":"implementer","model":"default","instructions":"",
            "sandbox":"workspace","approval":"deny","max_turns":1,"wall_seconds":95,"approval_seconds":5}}))
    cli("agent-definition","publish",project["id"],0,profile)
    definition = root / "workflow-benchmark.toml"
    definition.write_text("""
schema = 1
key = "graphics_workflow"
name = "Graphics Workflow"
max_parallel = 2
[[nodes]]
id = "left"
kind = "agent"
workspace = "branch_write"
agent = "graphics-workflow@1"
prompt = "graphics transcript fixture left"
[[nodes]]
id = "right"
kind = "agent"
workspace = "branch_write"
agent = "graphics-workflow@1"
prompt = "graphics transcript fixture right"
[[nodes]]
id = "gate"
kind = "gate"
workspace = "none"
gate = "operator_approval"
needs = ["left", "right"]
""")
    wf = cli("workflow","publish",project["id"],0,definition)
    inputs = root / "workflow-benchmark.json"
    inputs.write_text("{}")
    tree = cli("worktree","create",project["id"],cli("project","get",project["id"])["revision"])["worktree_id"]
    task = cli("task","create",project["id"],tree,"GPU parallel DAG","temporary test")
    with ExitStack() as stack:
        def click(gui, x, y):
            key(gui[2], "mousemove", "--window", gui[3], x, y)
            key(gui[2], "click", 1)

        def open_m5(label, route, expected=None):
            gui = stack.enter_context(window(args.cli, root, env, label, (908, 20),
                location={"project": project["id"], **route}, size=(760, 620)))
            click(gui, 173, 20)
            if expected:
                verify_view(gui, expected)
            return gui

        terminal_gui = stack.enter_context(window(args.cli, root, env, "p4-terminal",(0,40)))
        send = terminal_sender(args.cli,terminal_gui,root)
        complete_output = root / "m5-pty-lines"
        stdout = f" | tee {shlex.quote(str(complete_output))}" if m5 else ""
        send(f"/usr/bin/python3 -u {shlex.quote(str(terminal_load))}{stdout} &")
        until(progress.exists,8)
        time.sleep(WARMUP_SECONDS)
        result = []

        def sample(name, windows, action):
            started_lines = int(progress.read_text())
            receipt = root / f"{name}-receipt"
            inputs_ms = []
            inputs_timing = []
            def stimulus(index):
                if index in (8, 26, 44):
                    started = time.monotonic()
                    send(f"echo received >> {shlex.quote(str(receipt))}")
                    rpc_done = time.monotonic()
                    polls = 0

                    def has_receipt():
                        nonlocal polls
                        polls += 1
                        return receipt.exists() and receipt.read_text().splitlines() == ["received"] * (len(inputs_ms)+1)

                    until(has_receipt, 3)
                    observed = time.monotonic()
                    inputs_ms.append(round((observed-started)*1000,1))
                    inputs_timing.append({
                        "cli_spawn_and_rpc_ms": round((rpc_done-started)*1000, 2),
                        "rpc_return_to_file_observed_ms": round((observed-rpc_done)*1000, 2),
                        "receipt_polls": polls,
                        "poll_sleep_ms": 80,
                    })
                action(index)
            row = measure(name,terminal_gui,windows,stimulus,PAIR_SECONDS)
            row["terminal_lines_during_sample"] = int(progress.read_text())-started_lines
            row["input_receipt_ms"] = inputs_ms
            row["input_receipt_timing"] = inputs_timing
            assert row["terminal_lines_during_sample"] >= 4 * TERMINAL_LINES_PER_SECOND and len(inputs_ms)==3
            result.append(row)
            return row

        terminal = [sample(f"workflow_terminal_{index}",[terminal_gui],lambda _:None) for index in (1,2)]
        if m5:
            page = cli("diff", "page", shot["id"])
            item = next(item for item in page["items"] if item["path"] == "zz-bulk-01.txt")
            candidate = cli("execution", "get", review["execution_id"])
            diff = open_m5("m5-diff", {"view": "patch", "task": candidate["task_id"],
                "execution": review["execution_id"], "snapshot": shot["id"],
                "file": item["file_id"]}, "File diff")
            reviewer = open_m5("m5-review", {"view": "review", "task": candidate["task_id"],
                "execution": review["execution_id"], "review": review["id"]}, "Snapshot review")
            runtime = open_m5("m5-runtime", {"view": "runtime"})
            definitions = open_m5("m5-definitions", {"view": "definitions", "kind": "workflow"})
        else:
            diff = stack.enter_context(window(args.cli,root,env,"p4-diff",(680,30)))
            file_view(diff,shot["id"],"zz-bulk-01.txt")
            reviewer = stack.enter_context(window(args.cli,root,env,"p4-review",(750,335)))
            task_view(reviewer,"Runtime fixture")
            choose(reviewer,"Review history")
            choose(reviewer,review["id"][:8])
            verify_view(reviewer,"Snapshot review")
        cold = {}
        for name,gui in (("terminal",terminal_gui),("diff",diff),("review",reviewer)):
            values=[int(line.split()[2])/1000 for line in gui[1].read_text().splitlines()
                if line.startswith("wmcterm_frame ")][:50]
            assert values
            cold[name]={"frames":len(values),"p99_ms":percentile(values,.99),"max_ms":max(values)}
        hold = cli("scheduler","pause",cli("scheduler","status")["revision"])
        execution = cli("workflow","enqueue",task["id"],task["revision"],wf["id"],inputs)["execution_id"]
        def graph():
            return cli("execution","get",execution)
        if m5:
            dag = open_m5("m5-dag", {"view": "execution", "task": task["id"],
                          "execution": execution}, "Workflow dependencies")
        else:
            dag = stack.enter_context(window(args.cli,root,env,"p4-dag",(370,370)))
            task_view(dag,task["title"])
            choose(dag,"Workflow dependencies")
            verify_view(dag,"Workflow dependencies")
        cli("scheduler","resume",hold["revision"])
        until(lambda: "wmcterm_workflow_projection_changed" in dag[1].read_text(),12)
        pubs = []
        chunks = []
        for side, position in (("left",(70,395)),("right",(380,160))):
            node = next(item for item in graph()["nodes"] if item["key"] == side)
            run = until(lambda: cli("run","list",node["id"])["items"],12)[0]
            pubs.append(run["id"])
            if m5:
                view = open_m5("m5-run-"+side, {"view": "run", "task": task["id"],
                               "run": run["id"], "follow": True}, "Run and transcript")
            else:
                view = stack.enter_context(window(args.cli,root,env,"p4-run-"+side,position))
                task_view(view,task["title"])
                choose(view,"Workflow dependencies")
                key(view[2],"type","--clearmodifiers",side)
                key(view[2],"key","Down","Return")
                verify_view(view,"Workflow node")
                choose(view,f"Run {run['generation']}")
                verify_view(view,"Run and transcript")
            chunks.append(view)

        def counts():
            with sqlite3.connect(f"file:{root / 'data' / 'state.db'}?mode=ro",uri=True) as db:
                return [db.execute("SELECT count(*) FROM events WHERE kind='run.output' AND object_id=?", (run,)).fetchone()[0]
                        for run in pubs]
        until(lambda: all(value > 0 for value in counts()),12)
        diff[4]()
        samples = []
        windows = [terminal_gui,diff,reviewer,dag,*chunks]
        if m5:
            windows.extend((runtime, definitions))
        mode_switches = 0
        review_receipt = []
        transitions = 0
        for number in (1,2):
            before = counts()
            def action(index):
                nonlocal transitions, mode_switches
                if index % 8 == 2:
                    gate = next(item for item in graph()["nodes"] if item["key"] == "gate")
                    verb = "resume" if gate["paused"] else "pause"
                    cli("node",verb,execution,gate["id"],gate["revision"])
                    transitions += 1
                if number == 1 and index == 18:
                    observed = cli("execution","get",review["execution_id"])
                    review_receipt.append(rpc(root,"review.decide", {
                        "execution_id":review["execution_id"],"review_id":review["id"],
                        "snapshot_id":review["snapshot_id"],"decision":"approved",
                        "expected_revision":review["revision"],"expected_execution_revision":observed["revision"],
                        "idempotency_key":str(uuid.uuid4()),
                    }))
                if m5:
                    if index % 8 == 0:
                        diff[4]()
                        key(diff[2],"mousemove","--window",diff[3],500,400)
                        key(diff[2],"click",5 if index % 16 < 8 else 4)
                    if index % 12 == 4:
                        runtime[4]()
                        click(runtime, 264, 163)
                    if index % 12 == 8:
                        definitions[4]()
                        click(definitions, 350 if index % 24 == 8 else 260, 162)
                    if index % 24 in (10, 14):
                        dag[4]()
                        click(dag, 80 if index % 24 == 10 else 173, 20)
                        mode_switches += 1
                else:
                    key(diff[2],"key","Down" if index % 16 < 8 else "Up")
            row = sample(f"workflow_mixed_{number}",windows,action)
            after = counts()
            row["transcript_events_before"] = before
            row["transcript_events_after"] = after
            assert all(end-start >= 90 for start,end in zip(before,after))
            samples.append(row)
        assert len(review_receipt)==1 and transitions>=8
        until(lambda: cli("review","get",review["id"])["state"]=="approved",12)
        until(lambda: all(cli("run","get",run)["state"]=="completed" for run in pubs),60)
        assert counts()==[1500,1500], counts()
        changes = dag[1].read_text().count("wmcterm_workflow_projection_changed")
        assert changes >= 2
        comparison = [performance_acceptance(a,b,False) for a,b in zip(terminal,samples)]
        acceptance = dict(comparison[0], rounds=comparison, status="passed" if all(
            item["status"]=="passed" for item in comparison) else "failed")
        document = {"adapter":terminal_gui[5],"display":"Mutter headless Xwayland, Vulkan",
            "window_px":[900,620],"terminal_lines_per_second":TERMINAL_LINES_PER_SECOND,"terminal_line_bytes":148,
            "transcript_deltas_per_second_per_run":30,"transcript_persisted_by_run":counts(),
            "dag_projection_changes":changes,"node_control_transitions":transitions,"review_decision":"approved","frame_work_metric":"CPU scene build and render callback",
            "scenarios":result,"cold_first_50_frames":cold,"acceptance":acceptance}
        if m5:
            document.update({
                "binary_sha256": hashlib.sha256(Path(args.cli).read_bytes()).hexdigest(),
                "source_commit": os.environ.get("WMCTERM_M5_COMMIT"),
                "primary_visible": True, "primary_window_px": [900,620],
                "secondary_window_px": [760,620], "dpi_scale": 1,
                "font_and_theme": "isolated application defaults",
                "warmup_seconds": WARMUP_SECONDS, "target_sample_seconds": PAIR_SECONDS,
                "secondary_mode_switches": mode_switches,
            })
            # Save the paired samples even when the subsequent soak or a threshold fails.
            try:
                write_acceptance_report(args.gpu_report,document)
            finally:
                if soak_seconds:
                    m5_soak(args, root, cli, windows, terminal_gui, dag, diff, reviewer,
                            runtime, definitions, task, execution, graph, progress, complete_output,
                            line_count, soak_seconds, click, send, project, wf, inputs, counts, pubs)
        else:
            write_acceptance_report(args.gpu_report,document)


def m5_soak(args, root, cli, windows, terminal, dag, diff, review, runtime, definitions,
            task, execution, graph, progress, output, line_count, seconds, click, send,
            project, workflow, inputs, counts, runs):
    """Sample a bounded, isolated Release desktop without changing the pair thresholds."""
    report = Path(args.gpu_report).with_name("m5-soak.json")
    started = time.monotonic()
    samples = []
    daemon = args.fixture_daemon_pid
    restarts = 0
    exercises = Counter()
    spawned = []
    initial_lines = int(progress.read_text())

    def metrics(pid):
        rss, cpu, gpu = counters(pid)
        status = Path(f"/proc/{pid}/status").read_text()
        return {"rss_kib": rss, "cpu_seconds": cpu,
                "threads": int(re.search(r"^Threads:\s+(\d+)", status, re.M)[1]),
                "file_descriptors": len(list(Path(f"/proc/{pid}/fd").iterdir())),
                "drm_engine_nanoseconds": sum(gpu.values())}

    def save(state, **extra):
        data = {"status": state, "commit": os.environ.get("WMCTERM_M5_COMMIT"),
                "seconds_requested": seconds, "seconds_observed": round(time.monotonic()-started, 2),
                "pty_rate": TERMINAL_LINES_PER_SECOND, "samples": samples,
                "daemon_restarts": restarts, "exercises": exercises, "additional_executions": spawned,
                **extra}
        staged = report.with_suffix(".tmp")
        staged.write_text(json.dumps(data, indent=2)+"\n")
        staged.replace(report)

    def operations(cycle):
        nonlocal daemon, restarts
        dag[4]()
        click(dag, 80, 20)
        click(dag, 173, 20)
        exercises["workspace_project_mode_switches"] += 2
        diff[4]()
        key(diff[2], "mousemove", "--window", diff[3], 500, 410)
        key(diff[2], "click", 5 if cycle % 2 else 4)
        exercises["diff_scroll"] += 1
        review[4]()
        exercises["review_activation"] += 1
        runtime[4]()
        click(runtime, 264, 163)
        exercises["runtime_refresh_clicked"] += 1
        definitions[4]()
        click(definitions, 350 if cycle % 2 else 260, 162)
        exercises["definition_switch_clicked"] += 1
        w, h = (725, 590) if cycle % 2 else (760, 620)
        key(dag[2], "windowsize", dag[3], w, h)
        exercises["window_resize"] += 1
        if cycle == 4:
            daemon = args.fixture_restart()
            restarts += 1
            assert cli("execution", "get", execution)["task_id"] == task["id"]
        if cycle in (2, 14, 26, 38, 50, 62, 74, 86, 98, 110):
            tree = cli("worktree", "create", project["id"], cli("project", "get", project["id"])["revision"])["worktree_id"]
            entry = cli("task", "create", project["id"], tree, f"M5 soak {cycle}", "synthetic fixture")
            spawned.append(cli("workflow", "enqueue", entry["id"], entry["revision"], workflow["id"], inputs)["execution_id"])
        terminal[4]()

    try:
        cycle = 0
        while time.monotonic()-started < seconds:
            operations(cycle)
            samples.append({"elapsed_seconds": round(time.monotonic()-started, 2),
                "gui": {gui[1].parent.name: metrics(gui[0]) for gui in windows},
                "daemon": metrics(daemon), "daemon_pid": daemon,
                "pty_progress": int(progress.read_text()),
                "review_projection_changes": len([line for line in review[1].read_text().splitlines()
                                                   if "wmcterm_view" in line]),
                "initial_transcript_events": counts(),
            })
            save("running")
            cycle += 1
            time.sleep(max(0, min(started+seconds, started+cycle*30)-time.monotonic()))
        end_lines = int(progress.read_text())
        until(lambda: output.stat().st_size >= line_count * 148, 123)
        with output.open() as lines:
            total = 0
            for total, line in enumerate(lines, 1):
                assert int(line[:6]) == total-1, (total, line[:40])
        assert total == line_count
        assert end_lines-initial_lines >= max(0, seconds-3)*TERMINAL_LINES_PER_SECOND
        save("completed", terminal_lines_verified=total,
             initial_runs=[cli("run", "get", run)["state"] for run in runs])
    except Exception as error:
        save("failed", reason=str(error))
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Measure a historical or current terminal on a virtual physical GPU display")
    parser.add_argument("--terminal-cli", required=True)
    parser.add_argument("--report", required=True)
    options = parser.parse_args()
    terminal_only(str(Path(options.terminal_cli).resolve(strict=True)), options.report)
