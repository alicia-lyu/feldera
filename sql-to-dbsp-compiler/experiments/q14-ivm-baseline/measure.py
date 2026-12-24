#!/usr/bin/env python3
"""Measures the refreshes of the MI_P views from images under a cgroup memory limit, as Q3's
``measure.py`` does.

Two steps, each its own command:

* ``build``: generates the native circuits, builds both release drivers (native and
  ``merged-index``) for the view set ``--views`` (default: every view), and runs their load
  programs at once (``--write-image``), with no cgroup limit and no memory target. Loading is
  not measured. It writes ``<storage>/images/{native,reconstructed}`` and
  ``<storage>/images/images.json``. One view's cost is the full set against the set without it,
  each with its own ``--storage``.
* ``run``: runs each mode's refresh program ``--runs`` times, alternating which mode goes first.
  Each run copies its mode's image (outside the cgroup), drops the inputs and the copy from the
  page cache, and starts the driver in a new cgroup v2 child with ``memory.max`` set and no swap.
  The window starts with an empty buffer cache. The copy is deleted after the run.

The runner must sit in a cgroup that shares a user-writable ancestor with the run cgroups (see
``CLAUDE.md``, "Measuring from images"). Linux only, except ``run --smoke``: no cgroup, no
page-cache eviction and no ``/usr/bin/time``, so that the small-scale check can run a pilot on a
Mac. A smoke run never qualifies, and its timings mean nothing.
"""
import argparse
import hashlib
import itertools
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
MODES = {"native": [], "reconstructed": ["merged-index"]}
ALL_VIEWS = ["V2", "V9", "V14", "V16", "V17", "V19", "V20"]
# The sets of views that generate.sh and the driver's features take, every view first.
VIEW_SETS = [",".join(views) for size in range(len(ALL_VIEWS), 0, -1)
             for views in itertools.combinations(ALL_VIEWS, size)]
# The base tables that the load program reads, each from its own file.
TABLES = ["region", "nation", "supplier", "part", "partsupp", "orders", "lineitem"]
TOOLCHAIN = "+1.96.1"
GIB = 1 << 30
MIB = 1 << 20
# The memtables' part of the budget under --memory-model budgets (Q3 decision of 2026-12-04).
DEFAULT_MEMTABLE_MIB = 64
# DBSP's own limit of open merges under budgets (DEFAULT_COMPACTION_JOBS in crates/dbsp).
DEFAULT_COMPACTION_JOBS = 2
# The read-ahead of both modes' partner reads, in blocks per run and column, as Q3's default
# (decided 2026-12-23); 0 is off.
DEFAULT_PREFETCH_WINDOW = 1
# The load programs' caches, as Q3's (2026-11-17): a share of the host's available memory, split
# between the two loads that run at once, since a small cache makes a large load read back what it
# wrote. The rest is the loads' working memory. A host without /proc/meminfo takes the fallback.
LOAD_MEMORY_SHARE = 0.75
LOAD_CACHE_FALLBACK_BYTES = 512 * MIB


def driver_features(mode: str, views: str) -> list:
    """The Cargo flags of ``mode``'s driver with the view set ``views``."""
    features = MODES[mode] + [f"view-{view.lower()}" for view in views.split(",")]
    return ["--no-default-features", "--features", ",".join(features)]


def build_drivers(out: Path, views: str) -> dict:
    """Builds both release drivers and copies them into ``out``, so a run never sees a rebuild."""
    out.mkdir(parents=True, exist_ok=True)
    subprocess.run([HERE / "generate.sh", "--views", views], check=True)
    built = {}
    for mode in MODES:
        subprocess.run(["cargo", TOOLCHAIN, "build", "--release", *driver_features(mode, views)],
                       cwd=HERE, check=True)
        driver = out / f"q14-{mode}"
        shutil.copy2(HERE / "target/release/q14-ivm-baseline", driver)
        built[mode] = str(driver.resolve())
    return built


def storage_flags(args) -> list:
    return ["--cache-bytes", str(args.cache_bytes), "--front-code-byte-keys",
            "--elide-value-headers"]


def memory_flags(args) -> list:
    """The refresh driver's memory model: nothing for ``stock``, DBSP's own default."""
    if args.memory_model == "rss":
        return []
    return ["--memory-model", args.memory_model, "--memtable-mib", str(args.memtable_mib),
            "--compaction-jobs", str(args.compaction_jobs)]


def resolve_memory(args) -> None:
    """Checks the memory options and fills in their defaults. The cache and the memtables share
    one budget, the memory target (Q3 decision of 2026-11-18), so ``budgets`` takes the memtables'
    part out of the cache."""
    if args.prefetch_window < 0:
        sys.exit("--prefetch-window must not be negative; 0 turns the read-ahead off")
    if args.memory_model == "budgets":
        args.memtable_mib = DEFAULT_MEMTABLE_MIB if args.memtable_mib is None else args.memtable_mib
        if args.memtable_mib < 1 or args.memtable_mib * MIB * 2 >= args.memory_target_bytes:
            sys.exit("--memtable-mib must be positive and below half of --memory-target-bytes")
        if args.compaction_jobs is None:
            args.compaction_jobs = DEFAULT_COMPACTION_JOBS
        if args.compaction_jobs < 1:
            sys.exit("--compaction-jobs must be positive")
    elif args.memtable_mib is not None or args.compaction_jobs is not None:
        sys.exit("--memtable-mib and --compaction-jobs need --memory-model budgets")
    if args.cache_bytes is None:
        args.cache_bytes = args.memory_target_bytes - (args.memtable_mib or 0) * MIB


def report_problems(report: dict, args, mode: str, views: list) -> list:
    """Where a driver's report states another mode, view set or setting than the runner asked
    for, so that a default of the driver cannot pass unseen."""
    asked = {"views": views, "cache_bytes": args.cache_bytes,
             "memory_target_bytes": args.memory_target_bytes, "memory_model": args.memory_model,
             "memtable_mib": args.memtable_mib, "compaction_jobs": args.compaction_jobs,
             "prefetch_window": args.prefetch_window,
             "front_code_byte_keys": True, "elide_value_headers": True,
             "index_prefix_filter": True if mode == "reconstructed" else None,
             "verified": False}
    problems = [] if report.get("mode") == mode else [
        f"mode is {report.get('mode')!r}, expected {mode!r}"]
    configuration = report.get("configuration", {})
    for key, expected in asked.items():
        if key not in configuration:
            problems.append(f"configuration.{key} is missing, expected {expected!r}")
        elif configuration[key] != expected:
            problems.append(f"configuration.{key} is {configuration[key]!r}, expected {expected!r}")
    return problems


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        while block := handle.read(MIB):
            digest.update(block)
    return digest.hexdigest()


def available_memory(meminfo: Path = Path("/proc/meminfo")):
    """The host's ``MemAvailable`` in bytes, or None where the file does not give it."""
    try:
        for line in meminfo.read_text().splitlines():
            name, value = line.split(":", 1)
            if name == "MemAvailable":
                return int(value.split()[0]) * 1024
    except OSError:
        pass
    return None


def load_cache_bytes(available, concurrent: int) -> int:
    """Each load's buffer cache, in whole MiB: its part of ``LOAD_MEMORY_SHARE`` of
    ``available``, or the fallback."""
    if available is None:
        return LOAD_CACHE_FALLBACK_BYTES
    return max(int(available * LOAD_MEMORY_SHARE / concurrent) // MIB * MIB, 2 * MIB)


def drivers(args) -> None:
    print(json.dumps(build_drivers(args.out, args.views), indent=2))


def build(args) -> None:
    images = args.storage / "images"
    if images.exists():
        sys.exit(f"{images} already exists")
    if args.cache_bytes is None:
        args.cache_bytes = load_cache_bytes(available_memory(), len(MODES))
    binaries = build_drivers(images / "bin", args.views)
    tables = {table: str(args.inputs / f"{table}.tbl") for table in TABLES}
    base_files = [word for table, path in tables.items() for word in (f"--{table}", path)]
    loads = {}
    for mode, driver in binaries.items():
        command = [driver, *base_files, "--write-image", str(images / mode),
                   "--batch", str(args.batch), "--no-verify", *storage_flags(args)]
        log = open(images / f"{mode}.log", "w")
        loads[mode] = (subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT), log)
    failed = []
    for mode, (process, log) in loads.items():
        if process.wait() != 0:
            failed.append(mode)
        log.close()
    if failed:
        sys.exit(f"loading failed for {failed}; see {images}/<mode>.log")
    manifest = {"drivers": binaries,
                "driver_sha256": {mode: sha256(Path(path)) for mode, path in binaries.items()},
                "views": args.views.split(","),
                "inputs": tables, "batch": args.batch,
                "cache_bytes": args.cache_bytes,
                "images": {mode: {"size_bytes": tree_bytes(images / mode),
                                  "load": json.loads((images / mode / "image.json").read_text())["load"]}
                           for mode in MODES}}
    (images / "images.json").write_text(json.dumps(manifest, indent=2))
    print(json.dumps(manifest["images"], indent=2))


def tree_bytes(root: Path) -> int:
    return sum(path.stat().st_size for path in root.rglob("*") if path.is_file())


def evict_from_page_cache(paths) -> dict:
    """Drops the page-cache pages of every file under ``paths`` (``posix_fadvise(DONTNEED)``)."""
    files, failures = 0, []
    for root in paths:
        for path in [root] if root.is_file() else [p for p in root.rglob("*") if p.is_file()]:
            try:
                with open(path, "rb") as handle:
                    os.fsync(handle.fileno())
                    os.posix_fadvise(handle.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
                files += 1
            except OSError as error:
                failures.append(f"{path}: {error}")
    return {"evicted": not failures, "files": files, "failures": failures}


class Cgroup:
    """A cgroup v2 child with ``memory.max`` set and swap off."""

    def __init__(self, root: Path, name: str, memory_max: int):
        self.path = root / name
        self.path.mkdir()
        for file, value in [("memory.max", memory_max), ("memory.swap.max", 0)]:
            (self.path / file).write_text(str(value))
            if (self.path / file).read_text().strip() != str(value):
                raise RuntimeError(f"{self.path / file} did not take {value}")

    def read(self, file: str) -> dict:
        return dict(line.split() for line in (self.path / file).read_text().splitlines())

    def enter(self) -> None:
        (self.path / "cgroup.procs").write_text(str(os.getpid()))

    def remove(self) -> None:
        self.path.rmdir()


class Sampler(threading.Thread):
    """Samples a cgroup's ``memory.current`` (kernel 5.15 has no ``memory.peak``)."""

    def __init__(self, cgroup: Cgroup):
        super().__init__(daemon=True)
        self.file = cgroup.path / "memory.current"
        self.peak = 0
        self.done = threading.Event()

    def run(self) -> None:
        while not self.done.wait(0.05):
            try:
                self.peak = max(self.peak, int(self.file.read_text()))
            except OSError:
                return


def run_one(args, images: dict, mode: str, name: str, out: Path) -> dict:
    run_dir = out / name
    run_dir.mkdir()
    copy = args.storage / "runs" / out.name / name
    copy.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["cp", "-a", str(args.storage / "images" / mode), str(copy)], check=True)
    driver = [images["drivers"][mode], "--from-image", str(copy),
              "--refresh-list", str(args.refresh_list), "--report", str(run_dir / "report.json"),
              "--memory-target-bytes", str(args.memory_target_bytes), "--no-verify",
              "--prefetch-window", str(args.prefetch_window),
              *memory_flags(args), *storage_flags(args)]
    record = {"name": name, "mode": mode, "image_bytes": images["images"][mode]["size_bytes"],
              "driver_sha256": images["driver_sha256"][mode]}
    if args.smoke:
        with open(run_dir / "stdout.txt", "w") as log:
            status = subprocess.run(driver, stdout=log, stderr=subprocess.STDOUT).returncode
        record.update(status=status, smoke=True, cgroup=None,
                      inputs_evicted={"evicted": False, "reason": "a smoke run evicts nothing"},
                      qualifying=False)
        evidence = "smoke: no cgroup, no eviction"
    else:
        inputs = [Path(path) for path in images["inputs"].values()] + [args.refresh_list.parent]
        evicted = evict_from_page_cache(inputs + [copy])
        cgroup = Cgroup(args.cgroup_root, f"{out.name}-{name}", args.memory_max)
        command = ["/usr/bin/time", "-f", "peak_rss_kb=%M wall_s=%e", "-o",
                   str(run_dir / "time.txt"), *driver]
        sampler = Sampler(cgroup)
        sampler.start()
        with open(run_dir / "stdout.txt", "w") as log:
            status = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT,
                                    preexec_fn=cgroup.enter).returncode
        sampler.done.set()
        sampler.join()
        record.update(
            status=status,
            cgroup={"path": str(cgroup.path), "memory_max": args.memory_max, "swap_max": 0,
                    "sampled_peak_memory_current": sampler.peak,
                    "events": cgroup.read("memory.events"),
                    "stat": {key: int(value) for key, value in cgroup.read("memory.stat").items()
                             if key in ("anon", "file", "pgscan", "pgsteal", "pgmajfault",
                                        "workingset_refault_file")}},
            inputs_evicted=evicted)
        record["qualifying"] = (status == 0 and evicted["evicted"]
                                and record["image_bytes"] > args.memory_max)
        cgroup.remove()
        evidence = (f"cgroup_peak={sampler.peak / MIB:.0f}MiB "
                    f"oom={record['cgroup']['events'].get('oom_kill')} "
                    f"{(run_dir / 'time.txt').read_text().strip()}")
    if status == 0:
        shutil.rmtree(copy)
        record["report_problems"] = report_problems(
            json.loads((run_dir / "report.json").read_text()), args, mode, images["views"])
        record["qualifying"] = record["qualifying"] and not record["report_problems"]
    (run_dir / "run.json").write_text(json.dumps(record, indent=2))
    print(f"{name}: status={status} qualifying={record['qualifying']} {evidence}", flush=True)
    if status != 0:
        sys.exit(f"{name} failed; its copy is kept at {copy}")
    if record["report_problems"]:
        sys.exit(f"{name} did not run as asked: {'; '.join(record['report_problems'])}")
    return record


def run(args) -> None:
    if not args.smoke and platform.system() != "Linux":
        sys.exit("a measured run needs Linux's cgroups; pass --smoke for a pilot that measures nothing")
    resolve_memory(args)
    images = json.loads((args.storage / "images" / "images.json").read_text())
    if args.drivers:
        images["drivers"] = {mode: str((args.drivers / f"q14-{mode}").resolve()) for mode in MODES}
    # Taken here, not from the images' manifest: --drivers may name others, and a run must say
    # which binary it measured.
    images["driver_sha256"] = {mode: sha256(Path(path)) for mode, path in images["drivers"].items()}
    out = args.out / time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    out.mkdir(parents=True)
    configuration = {key: str(value) if isinstance(value, Path) else value
                     for key, value in vars(args).items() if key != "func"}
    runs = []
    for rep in range(1, args.runs + 1):
        modes = list(MODES) if rep % 2 else list(reversed(MODES))
        for mode in modes:
            runs.append(run_one(args, images, mode, f"run-{rep}-{mode}", out))
            (out / "manifest.json").write_text(json.dumps(
                {"configuration": configuration, "images": images, "runs": runs}, indent=2))
    summarize(out)


def summarize(out: Path) -> None:
    """Prints, per mode, each refresh's median over runs, and each run's window evidence."""
    by_mode = {}
    for run_dir in sorted(out.glob("run-*")):
        record = json.loads((run_dir / "run.json").read_text())
        report = json.loads((run_dir / "report.json").read_text())
        by_mode.setdefault(record["mode"], []).append((record, report))
    for mode, runs in by_mode.items():
        print(f"== {mode}: {len(runs)} runs")
        for record, report in runs:
            cgroup = (f"cgroup_peak={record['cgroup']['sampled_peak_memory_current'] / MIB:.0f}MiB "
                      f"pgmajfault={record['cgroup']['stat'].get('pgmajfault')} "
                      if record["cgroup"] else "smoke ")
            print(f"  {record['name']}: qualifying={record['qualifying']} "
                  f"restore={report['image']['restore_ms']:.0f}ms "
                  f"window_peak_rss={(report['window_peak_rss_bytes'] or 0) / MIB:.0f}MiB "
                  f"{cgroup}pressure_end={report['refreshes'][-1]['memory_pressure']['after']}")
        for index, refresh in enumerate(runs[0][1]["refreshes"]):
            def median(field):
                return statistics.median(r["refreshes"][index][field] for _, r in runs)

            def reads(r):
                return sum(owner["operations"] for thread in r["refreshes"][index]["device_reads"].values()
                           for owner in thread.values())
            print(f"    refresh {index + 1} {refresh['phase']} rows={refresh['rows']}: "
                  + " ".join(f"{field[:-3]}={median(field):.1f}" for field in
                             ["total_ms", "base_ms", "index_ms", "ivm_ms", "delta_ms", "views_ms",
                              "base_eviction_ms"])
                  + f" reads={statistics.median(reads(r) for _, r in runs):.0f}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    for name, func in [("build", build), ("run", run)]:
        command = commands.add_parser(name)
        command.set_defaults(func=func)
        command.add_argument("--storage", type=Path, required=True,
                             help="a local ext4 or xfs directory for the images and run copies")
    build_command, run_command = commands.choices["build"], commands.choices["run"]
    build_command.add_argument("--cache-bytes", type=int,
                               help="each load program's buffer cache (default: its part of "
                                    f"{LOAD_MEMORY_SHARE:.0%}% of the host's available memory)")
    run_command.add_argument("--cache-bytes", type=int,
                             help="the buffer cache; by default the memory target less the "
                                  "memtables, one budget, as in Q3 (decided 2026-11-18)")
    run_command.add_argument("--memory-model", choices=["rss", "budgets"], default="rss",
                             help="rss is the arm stock (default); budgets lets the cache's and "
                                  "the memtables' budgets decide what goes to storage")
    run_command.add_argument("--memtable-mib", type=int,
                             help=f"the memtables' budget under budgets (default {DEFAULT_MEMTABLE_MIB})")
    run_command.add_argument("--compaction-jobs", type=int,
                             help="the most merges open at once under budgets "
                                  f"(default {DEFAULT_COMPACTION_JOBS}, DBSP's own)")
    run_command.add_argument("--prefetch-window", type=int, default=DEFAULT_PREFETCH_WINDOW,
                             help="the most blocks a cursor over partner state asks the device for "
                                  "ahead of itself, per run and column, in both modes "
                                  f"(default {DEFAULT_PREFETCH_WINDOW}; 0 is off)")
    run_command.add_argument("--drivers", type=Path,
                             help="the directory of drivers built by the command drivers, in place "
                                  "of the images' own, for a driver change that leaves images valid")
    drivers_command = commands.add_parser("drivers", help="build both release drivers only")
    drivers_command.set_defaults(func=drivers)
    drivers_command.add_argument("--out", type=Path, required=True)
    drivers_command.add_argument("--views", choices=VIEW_SETS, default=VIEW_SETS[0])
    build_command.add_argument("--inputs", type=Path, required=True,
                               help=f"the directory of dbgen's files: {', '.join(TABLES)} .tbl")
    build_command.add_argument("--views", choices=VIEW_SETS, default=VIEW_SETS[0],
                               help="the views both drivers maintain (default: every view)")
    build_command.add_argument("--batch", type=int, default=1_000_000)
    run_command.add_argument("--refresh-list", type=Path, required=True)
    run_command.add_argument("--out", type=Path, required=True, help="where reports go")
    run_command.add_argument("--runs", type=int, default=3)
    run_command.add_argument("--cgroup-root", type=Path, default=Path("/sys/fs/cgroup/q14"))
    run_command.add_argument("--memory-max", type=int, default=GIB)
    run_command.add_argument("--memory-target-bytes", type=int, default=512 * MIB)
    run_command.add_argument("--smoke", action="store_true",
                             help="no cgroup, eviction or /usr/bin/time (any platform); the runs "
                                  "never qualify, and the small-scale check's pilot uses it")
    summary = commands.add_parser("summarize")
    summary.add_argument("out", type=Path)
    summary.set_defaults(func=lambda args: summarize(args.out))
    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
