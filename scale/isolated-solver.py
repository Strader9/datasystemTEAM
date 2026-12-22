"""Launch one Scale solver in a separate, resource-limited Linux process."""
import argparse
import fcntl
import signal
import os
from pathlib import Path
import resource

parser = argparse.ArgumentParser()
parser.add_argument("--engine", type=Path, default=Path("target/release/datasystem_team"))
parser.add_argument("--memory-mib", type=int, default=256)
parser.add_argument("--cpu-seconds", type=int, default=300)
parser.add_argument("--cores", type=int, default=1)
parser.add_argument("--reserve-cores", type=int, default=0)
parser.add_argument("--open-files", type=int, default=256)
parser.add_argument("--file-mib", type=int, default=512)
parser.add_argument("--pool", type=Path, help="shared admission directory for solver processes")
parser.add_argument("--slots", type=int, default=1)
parser.add_argument("--wall-seconds", type=int, default=600)
parser.add_argument("command", nargs=argparse.REMAINDER)
args = parser.parse_args()
command = args.command
if command[:1] == ["--"]:
    command = command[1:]
if not command or command[0] not in ("--solve-stream", "--solve-quota", "--solve-model"):
    parser.error("expected -- followed by a Scale solver command")
if min(args.memory_mib, args.cpu_seconds, args.cores, args.file_mib, args.wall_seconds, args.slots) < 1:
    parser.error("limits must be positive")
cpus = sorted(os.sched_getaffinity(0))
if not 0 <= args.reserve_cores < len(cpus) or args.open_files < 16:
    parser.error("leave at least one solver CPU and 16 file descriptors")
cpus = cpus[args.reserve_cores:]
slot = 0
if args.pool:
    args.pool.mkdir(mode=0o700, parents=True, exist_ok=True)
    # Serialize admission only. The slot lock follows the solver across exec
    # and is released by the kernel even on SIGKILL.
    admission = (args.pool / ".admission").open("a+b")
    fcntl.flock(admission, fcntl.LOCK_EX)
    # Operator ceilings apply even if a caller asks for more slots or cores.
    for name, attr in (("max-slots", "slots"), ("max-cores", "cores")):
        path = args.pool / name
        if path.exists():
            maximum = int(path.read_text().strip())
            if maximum < 1:
                parser.error("pool limits must be positive")
            setattr(args, attr, min(maximum, getattr(args, attr)))
    budget = args.pool / "memory-mib"
    if budget.exists():
        capacity = int(budget.read_text().strip())
        reserved = 0
        for path in args.pool.glob("slot-*.lock"):
            with path.open("rb") as active:
                try:
                    fcntl.flock(active, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    value = active.read(32).strip()
                    if not value.isdigit() or int(value) <= 0:
                        parser.exit(75, "unknown active reservation\n")
                    reserved += int(value)
        if reserved + args.memory_mib > capacity:
            parser.exit(75, "solver memory budget busy\n")
    for i in range(args.slots):
        lease = (args.pool / f"slot-{i}.lock").open("a+b")
        try:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            lease.close()
            continue
        lease.truncate(0)
        lease.write(str(args.memory_mib).encode())
        lease.flush()
        slot = i
        os.set_inheritable(lease.fileno(), True)
        break
    else:
        parser.exit(75, "solver admission pool busy\n")
    admission.close()
# Linux preserves the timer and inherited lock across exec.
signal.signal(signal.SIGALRM, signal.SIG_DFL)
signal.alarm(args.wall_seconds)
os.nice(10)
start = (slot * args.cores) % len(cpus)
os.sched_setaffinity(0, (cpus[start:] + cpus[:start])[:args.cores])
for kind, limit in ((resource.RLIMIT_CORE, 0),
                    (resource.RLIMIT_AS, args.memory_mib << 20),
                    (resource.RLIMIT_CPU, args.cpu_seconds),
                    (resource.RLIMIT_NOFILE, args.open_files),
                    (resource.RLIMIT_FSIZE, args.file_mib << 20)):
    soft, hard = resource.getrlimit(kind)
    cap = min(x for x in (soft, hard, limit) if x != resource.RLIM_INFINITY)
    resource.setrlimit(kind, (cap, cap))
os.execv(args.engine, [str(args.engine), *command])
