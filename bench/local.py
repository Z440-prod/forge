#!/usr/bin/env python3
"""Local overhead only; sends no prompts. Usage: bench/local.py <release forge> <git fixture>"""
import json, os, pty, select, signal, socket, statistics, subprocess, sys, tempfile, time

forge, fixture = sys.argv[1:3]
home = tempfile.mkdtemp(prefix="forge-bench-")
env = dict(os.environ, FORGE_HOME=home)


def timed(argv, runs=15):
    samples = []
    for _ in range(runs):
        start = time.perf_counter()
        subprocess.run(argv, env=env, cwd=fixture, capture_output=True, check=True)
        samples.append((time.perf_counter() - start) * 1000)
    return statistics.median(samples)


def status(pid, key):
    for line in open(f"/proc/{pid}/status"):
        if line.startswith(key):
            return int(line.split()[1])


def cpu_ticks(pid):
    fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def first_paint(argv, marker, extra=None):
    """Milliseconds until the terminal UI shows `marker`, and the tree's resident memory."""
    start = time.perf_counter()
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(fixture)
        os.execvpe(argv[0], argv, dict(extra or env, TERM="xterm-256color", COLUMNS="110", LINES="34"))
    import fcntl, struct, termios
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 34, 110, 0, 0))
    seen, at = b"", None
    while time.perf_counter() - start < 20 and at is None:
        if select.select([fd], [], [], 0.002)[0]:
            seen += os.read(fd, 65536)
            if b"\x1b[6n" in seen:
                os.write(fd, b"\x1b[1;1R")
            if marker in seen:
                at = (time.perf_counter() - start) * 1000
    time.sleep(2)
    tree = [pid]
    for p in tree:
        tree += [int(c) for c in subprocess.run(["pgrep", "-P", str(p)], capture_output=True, text=True).stdout.split()]
    rss = sum(status(p, "VmRSS") or 0 for p in tree) / 1024
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    return at, rss


report = {"forge_version_ms": timed([forge, "--version"]),
          "claude_version_ms": timed([os.path.expanduser("~/.local/bin/claude"), "--version"], 7)}
start = time.perf_counter()
subprocess.run([forge, "ls"], env=env, cwd=fixture, capture_output=True, check=True)
report["daemon_cold_start_and_list_ms"] = (time.perf_counter() - start) * 1000
report["warm_attach_and_list_ms"] = timed([forge, "ls"])
pid = int(subprocess.run([forge, "status"], env=env, capture_output=True, text=True).stdout.split("pid ")[1].split(",")[0])
sock = socket.socket(socket.AF_UNIX)
sock.connect(os.path.join(home, "run", "forge.sock"))
reader = sock.makefile()
trips = []
for _ in range(2000):
    start = time.perf_counter()
    sock.sendall(b'{"op":"ping"}\n')
    reader.readline()
    trips.append((time.perf_counter() - start) * 1000)
report["ipc_p95_ms"] = statistics.quantiles(trips, n=20)[18]
report["daemon_rss_mb"] = status(pid, "VmRSS") / 1024
before = cpu_ticks(pid)
time.sleep(30)
report["daemon_idle_cpu_percent"] = (cpu_ticks(pid) - before) / os.sysconf("SC_CLK_TCK") / 30 * 100
for _ in range(10):
    sock.sendall((json.dumps({"op": "new", "dir": fixture}) + "\n").encode())
    reader.readline()
report["daemon_rss_with_10_idle_sessions_mb"] = status(pid, "VmRSS") / 1024
report["forge_tui_first_paint_ms"], report["forge_tui_tree_rss_mb"] = first_paint([forge, fixture], b"subscription")
claude_env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC"))}
report["claude_tui_first_paint_ms"], report["claude_tui_tree_rss_mb"] = first_paint(
    [os.path.expanduser("~/.local/bin/claude")], b"Claude", claude_env)
subprocess.run([forge, "shutdown"], env=env, capture_output=True)
print(json.dumps({k: None if v is None else round(v, 3) for k, v in report.items()}, indent=1))
