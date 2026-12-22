"""Launch one Scale solver in a separate, resource-limited Linux process."""
import argparse
import os
from pathlib import Path
import resource

parser = argparse.ArgumentParser()
parser.add_argument("--engine", type=Path, default=Path("target/release/datasystem_team"))
parser.add_argument("--memory-mib", type=int, default=256)
parser.add_argument("--cpu-seconds", type=int, default=300)
parser.add_argument("--cores", type=int, default=1)
parser.add_argument("--file-mib", type=int, default=512)
parser.add_argument("command", nargs=argparse.REMAINDER)
args = parser.parse_args()
command = args.command
if command[:1] == ["--"]:
    command = command[1:]
if not command or command[0] not in ("--solve-stream", "--solve-quota", "--solve-model"):
    parser.error("expected -- followed by a Scale solver command")
if min(args.memory_mib, args.cpu_seconds, args.cores, args.file_mib) < 1:
    parser.error("limits must be positive")
os.nice(10)
os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[:args.cores])
for kind, limit in ((resource.RLIMIT_AS, args.memory_mib << 20),
                    (resource.RLIMIT_CPU, args.cpu_seconds),
                    (resource.RLIMIT_FSIZE, args.file_mib << 20)):
    soft, hard = resource.getrlimit(kind)
    cap = min(x for x in (soft, hard, limit) if x != resource.RLIM_INFINITY)
    resource.setrlimit(kind, (cap, cap))
os.execv(args.engine, [str(args.engine), *command])
