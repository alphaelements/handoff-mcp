#!/usr/bin/env python3
"""Measure how long this repository takes to build, so that two commits can be compared.

    python3 scripts/measure-build-time.py --out before.json
    python3 scripts/measure-build-time.py --out after.json --rev <commit>
    python3 scripts/measure-build-time.py --compare before.json after.json

The commit is unpacked into a directory of its own with a target directory of its
own, so the working tree is not touched. Three commands are timed (check, build,
test build), each from nothing and after a one-line edit in the storage layer, a
handler and an integration test. Every number is measured --runs times.

"other" is the number of CPU cores that programs outside the measurement used
meanwhile (Linux only; the load of the host of a virtual machine is not seen). A
sample above --max-other is taken again, up to twice, and the quietest one is kept.
"""

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

try:
    import fcntl
except ImportError:  # Windows
    fcntl = None

COMMANDS = {
    "check": ["check", "--workspace", "--all-targets"],
    "build": ["build", "--workspace"],
    "test-build": ["test", "--workspace", "--no-run"],
}
# The first of the paths that exists is edited. A file that moved elsewhere can be
# named with --edit; keep the same function when comparing.
EDITS = {
    "storage": (["src/storage/tasks.rs", "crates/core/src/storage/tasks.rs"], "write_task"),
    "handler": (["src/mcp/handlers/update_task.rs"], "handle"),
    "test": (["tests/integration/mcp_protocol.rs"], None),
}
FUNCTION = re.compile(r"^(?:pub(?:\(\w+\))? )?fn \w+.*\{$")
LINKER = """#!/bin/sh
start=$(date +%s.%N)
cc "$@"
code=$?
echo "$start $(date +%s.%N)" >> "$MEASURE_LINK_LOG"
exit $code
"""


def cpu_seconds():
    """(busy seconds of the whole machine, busy seconds of our children)."""
    own = os.times()
    try:
        fields = [int(x) for x in Path("/proc/stat").read_text().splitlines()[0].split()[1:9]]
    except OSError:
        return None, own.children_user + own.children_system
    busy = sum(fields) - fields[3] - fields[4]
    return busy / os.sysconf("SC_CLK_TCK"), own.children_user + own.children_system


def covered(spans):
    """Length of the union of the spans: links that overlap count once."""
    total, end = 0.0, 0.0
    for start, stop in sorted(spans):
        total += max(0.0, stop - max(start, end))
        end = max(end, stop)
    return total


def units(target):
    """The slowest units of the last run, from cargo's --timings report."""
    page = target / "cargo-timings" / "cargo-timing.html"
    match = page.exists() and re.search(r"UNIT_DATA = (\[.*?\]);\n", page.read_text(), re.S)
    if not match:
        return []
    rows = sorted(json.loads(match.group(1)), key=lambda u: -u["duration"])
    return [[f'{u["name"]}{u["target"]}'.strip(), round(u["duration"], 1)] for u in rows[:6]]


class Bench:
    def __init__(self, args):
        self.args = args
        self.work = Path(args.work).resolve()
        self.source, self.target = self.work / "src", self.work / "target"
        self.log = self.work / "links.log"
        self.count = 0
        marker = self.work / ".measure-build-time"
        if self.work.exists() and any(self.work.iterdir()) and not marker.exists():
            sys.exit(f"{self.work} is not empty and was not made by this script")
        self.work.mkdir(parents=True, exist_ok=True)
        self.lock = marker.open("w")
        if fcntl:
            try:
                fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError:
                sys.exit(f"another measurement is using {self.work}")
        # Resolved once: the branch may move while the measurement runs.
        self.commit = output("git", "rev-parse", "--verify", f"{args.rev}^{{commit}}")
        shutil.rmtree(self.source, ignore_errors=True)
        self.source.mkdir()
        archive = subprocess.Popen(
            ["git", "archive", self.commit],
            cwd=output("git", "rev-parse", "--show-toplevel"),
            stdout=subprocess.PIPE,
        )
        subprocess.run(["tar", "-x", "-C", self.source], stdin=archive.stdout, check=True)
        if archive.wait() != 0:
            sys.exit(f"cannot unpack {args.rev}")
        # Before the first build, so that a wrong path does not cost one.
        self.places = {name: self.find(*place) for name, place in args.edits.items()}
        linker = self.work / "linker.sh"
        linker.write_text(LINKER)
        linker.chmod(0o755)
        host = re.search(r"host: (\S+)", output("rustc", "-vV")).group(1)
        self.env = dict(
            os.environ,
            CARGO_TARGET_DIR=str(self.target),
            MEASURE_LINK_LOG=str(self.log),
            CARGO_TERM_COLOR="never",
        )
        self.env[f"CARGO_TARGET_{host.upper().replace('-', '_')}_LINKER"] = str(linker)
        subprocess.run(
            ["cargo", "fetch", "--locked"], cwd=self.source, env=self.env,
            stdin=subprocess.DEVNULL, check=True,
        )

    def cargo(self, command):
        self.log.write_text("")
        machine, children = cpu_seconds()
        start = time.time()
        done = subprocess.run(
            ["cargo", *COMMANDS[command], "--locked", "--timings", "-j", str(self.args.jobs)],
            cwd=self.source, env=self.env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        wall = time.time() - start
        if done.returncode != 0:
            sys.exit(f"cargo {command} failed:\n{done.stdout[-3000:]}")
        machine_after, children_after = cpu_seconds()
        other = None
        if machine is not None:
            other = max(0.0, (machine_after - machine) - (children_after - children)) / wall
            other = round(other, 2)
        links = [tuple(map(float, line.split())) for line in self.log.read_text().splitlines()]
        return {
            "seconds": round(wall, 2),
            "link_seconds": round(covered(links), 2),
            "links": len(links),
            "other": other,
            "units": units(self.target),
        }

    def find(self, paths, function):
        """The file and the line number of the function to edit."""
        for path in paths:
            file = self.source / path
            if not file.exists():
                continue
            for at, line in enumerate(file.read_text().splitlines()):
                if FUNCTION.match(line) and (not function or f"fn {function}(" in line):
                    return path, at
        sys.exit(f"{' or '.join(paths)}: no function {function or ''} to edit; use --edit")

    def edit(self, name):
        """Put one more statement at the start of the function, or change it."""
        path, at = self.places[name]
        file = self.source / path
        lines = file.read_text().splitlines(keepends=True)
        self.count += 1
        statement = f"    std::hint::black_box({self.count}u32);\n"
        if "black_box(" in lines[at + 1]:
            lines[at + 1] = statement
        else:
            lines.insert(at + 1, statement)
        file.write_text("".join(lines))

    def sample(self, command, prepare):
        best = None
        for _ in range(3):
            prepare()
            result = self.cargo(command)
            if best is None or (result["other"] or 0) < (best["other"] or 0):
                best = result
            if (best["other"] or 0) <= self.args.max_other:
                break
        return best

    def run(self):
        results = {}
        for number in range(self.args.runs):
            for command in self.args.commands:
                steps = {"clean": lambda: shutil.rmtree(self.target, ignore_errors=True)}
                for name in self.places:
                    steps[name] = lambda name=name: self.edit(name)
                for step, prepare in steps.items():
                    result = self.sample(command, prepare)
                    results.setdefault(f"{command}/{step}", []).append(result)
                    print(
                        f"{number + 1}/{self.args.runs} {command}/{step}: {result['seconds']} s"
                        f" (link {result['link_seconds']} s, other {result['other']})",
                        flush=True,
                    )
                    self.save(results)
        shutil.rmtree(self.target, ignore_errors=True)
        return results

    def save(self, results):
        report = {
            "commit": self.commit,
            "rustc": output("rustc", "-V"),
            "system": f"{platform.system()} {platform.machine()}, {os.cpu_count()} CPUs",
            "jobs": self.args.jobs,
            "settings": settings(),
            "max_other": self.args.max_other,
            "edits": {name: path for name, (path, _) in self.places.items()},
            "results": results,
        }
        Path(self.args.out).write_text(json.dumps(report, indent=1) + "\n")


def settings():
    """What changes the build from outside the repository. The user's cargo
    configuration is kept as a hash only, since it may hold secrets."""
    found = {
        name: os.environ[name]
        for name in ("RUSTFLAGS", "RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_INCREMENTAL")
        if name in os.environ
    }
    home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    config = home / "config.toml"
    if config.exists():
        found["cargo config"] = hashlib.sha256(config.read_bytes()).hexdigest()[:12]
    return found


def output(*command):
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()


def load(path):
    """The report, and per case: median, range, median link time, highest load."""
    report = json.loads(Path(path).read_text())
    table = {}
    for case, rows in report["results"].items():
        walls = [row["seconds"] for row in rows]
        table[case] = {
            "median": statistics.median(walls),
            "range": f"{min(walls):.1f}-{max(walls):.1f} ({len(walls)})",
            "link": statistics.median(row["link_seconds"] for row in rows),
            "other": max(row["other"] or 0 for row in rows),
        }
    return report, table


def show(path):
    report, table = load(path)
    print(f"{report['commit'][:9]}, {report['rustc']}, {report['system']}, {report['jobs']} jobs\n")
    print("| case | median s | min-max s (runs) | link s | link % | other cores (max) |")
    print("|---|---|---|---|---|---|")
    for case, row in table.items():
        print(
            f"| {case} | {row['median']:.1f} | {row['range']} | {row['link']:.1f}"
            f" | {100 * row['link'] / row['median']:.0f} | {row['other']:.1f} |"
        )


def compare(before, after):
    old_report, old = load(before)
    new_report, new = load(after)
    for field in ("rustc", "system", "jobs", "settings"):
        if old_report.get(field) != new_report.get(field):
            print(f"warning: {field} differs: {old_report.get(field)} / {new_report.get(field)}")
    for case in sorted(old.keys() ^ new.keys()):
        print(f"warning: {case} was measured on one side only")
    print("| case | before s | min-max (runs) | after s | min-max (runs) | change |")
    print("|---|---|---|---|---|---|")
    noisy = set()
    for case in old:
        if case not in new:
            continue
        a, b = old[case], new[case]
        for report, row in ((old_report, a), (new_report, b)):
            if row["other"] > report.get("max_other", 3.0):
                noisy.add(case)
        # Below a second cargo only finds that there is nothing to do.
        real = max(a["median"], b["median"]) >= 1
        change = f"{100 * (b['median'] - a['median']) / a['median']:+.0f}%" if real else "-"
        print(
            f"| {case}{' *' if case in noisy else ''} | {a['median']:.1f} | {a['range']}"
            f" | {b['median']:.1f} | {b['range']} | {change} |"
        )
    if noisy:
        print("\n* other programs kept the machine busy during at least one of the runs")


def edit_argument(text):
    name, _, place = text.partition("=")
    path, _, function = place.partition("::")
    if not name or not path:
        raise argparse.ArgumentTypeError("use NAME=FILE or NAME=FILE::FUNCTION")
    return name, ([path], function or None)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--out", help="write the samples to this JSON file")
    parser.add_argument("--rev", default="HEAD", help="commit to measure (default: HEAD)")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 1))
    parser.add_argument("--commands", nargs="+", choices=COMMANDS, default=list(COMMANDS))
    parser.add_argument("--edit", type=edit_argument, action="append", default=[],
                        metavar="NAME=FILE[::FUNCTION]", help="where a one-line edit is made")
    parser.add_argument("--max-other", type=float, default=3.0,
                        help="CPU cores other programs may use before a sample is repeated")
    parser.add_argument("--work", default=str(Path.home() / ".cache" / "handoff-measure-build"))
    parser.add_argument("--show", metavar="FILE", help="print the table of an earlier run")
    parser.add_argument("--compare", nargs=2, metavar=("BEFORE", "AFTER"))
    args = parser.parse_args()
    if args.show:
        return show(args.show)
    if args.compare:
        return compare(*args.compare)
    if not args.out:
        parser.error("--out is required")
    args.edits = {**EDITS, **dict(args.edit)}
    args.out = os.path.abspath(args.out)
    Bench(args).run()
    show(args.out)


if __name__ == "__main__":
    main()
