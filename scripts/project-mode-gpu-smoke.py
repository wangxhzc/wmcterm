#!/usr/bin/env python3
"""Check native mode switching with sustained PTY output on a physical Vulkan GPU."""

import argparse
import importlib.util
import json
from pathlib import Path
import shlex
import tempfile
import time


def run(binary, report):
    dependency = Path(__file__).with_name("orchestration-gpu-smoke.py")
    spec = importlib.util.spec_from_file_location("wmcterm_gpu_fixture", dependency)
    gpu = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(gpu)
    with tempfile.TemporaryDirectory(prefix="wmcterm-project-gpu-") as name:
        root = Path(name)
        with gpu.virtual_display(root) as desktop, gpu.window(binary, root, desktop, "mode", (20, 20)) as gui:
            send = gpu.terminal_sender(binary, gui, root)
            receipt = root / "terminal-lines"
            response = root / "terminal-input"
            rate = gpu.TERMINAL_LINES_PER_SECOND
            count = 3600
            program = (
                "import time\n"
                "started=time.monotonic()\n"
                f"for n in range({count}):\n"
                f"    time.sleep(max(0, started+n/{rate}-time.monotonic()))\n"
                "    print(f'{n:05d} ' + 'x'*141, flush=True)\n"
            )
            send(f"python3 -u -c {shlex.quote(program)} | tee {shlex.quote(str(receipt))}")
            gpu.until(lambda: receipt.is_file() and receipt.stat().st_size > 0, 8)
            time.sleep(gpu.WARMUP_SECONDS)
            baseline = gpu.measure("workspace_warm", gui, [gui], lambda _: None, gpu.PAIR_SECONDS)
            mode_switches = 0

            def toggle(index):
                nonlocal mode_switches
                if index % 13 == 0:
                    x = 176 if mode_switches % 2 == 0 else 82
                    gpu.key(gui[2], "mousemove", "--window", gui[3], str(x), "20")
                    gpu.key(gui[2], "click", "1")
                    mode_switches += 1

            switch = gpu.measure("workspace_project_switch", gui, [gui], toggle, gpu.PAIR_SECONDS)
            gpu.key(gui[2], "mousemove", "--window", gui[3], "82", "20")
            gpu.key(gui[2], "click", "1")
            gpu.until(lambda: receipt.read_text().count("\n") == count, 15)
            lines = receipt.read_text().splitlines()
            assert [int(line[:5]) for line in lines] == list(range(count))
            started = time.monotonic()
            send(f"printf ok > {shlex.quote(str(response))}")
            gpu.until(response.is_file, 8)
            input_probe_ms = (time.monotonic() - started) * 1000
            physical = "Vulkan" in gui[5] and "Intel" in gui[5]
            comparison = gpu.performance_acceptance(baseline, switch, False)
            data = {
                "adapter": gui[5], "window_px": [900, 620], "terminal_lines_per_second": rate,
                "terminal_lines_preserved": len(lines), "mode_switches": mode_switches,
                "input_probe_ms": input_probe_ms,
                "frame_work_metric": "CPU scene build and render callback",
                "scenarios": [baseline, switch],
                "mode_switch_comparison": comparison,
                "scope": "Mode switch diagnostic. The full same-visible-load mixed gate is reserved for M5.",
                "historical_p2_terminal_check": baseline["p95_ms"] <= gpu.P2_BASELINE_P95_MS,
            }
            report.write_text(json.dumps(data, indent=2) + "\n")
            assert physical
            assert data["historical_p2_terminal_check"]
            assert mode_switches > 2
            print(f"PASS GPU adapter, mode switches, {count} PTY lines and terminal input")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gui", type=Path)
    parser.add_argument("--report", type=Path, required=True)
    arguments = parser.parse_args()
    run(arguments.gui.resolve(), arguments.report.resolve())
