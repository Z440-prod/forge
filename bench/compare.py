#!/usr/bin/env python3
"""Controlled comparison on identical fixtures (uses plan allowance).
Usage: bench/compare.py <v2 release forge> <output.jsonl> [repetitions]
Arms: A your Claude Code; B official made lean with Forge's instructions; C Forge v1; D Forge v2 on a
fixed model; E D without code mode; G v2 choosing model and effort itself."""
import json, os, shutil, subprocess, sys, tempfile, threading, time

forge, output = sys.argv[1:3]
repetitions = int(sys.argv[3]) if len(sys.argv) > 3 else 2
here = os.path.dirname(os.path.abspath(__file__))
home = os.path.expanduser("~")
V1 = home + "/.local/share/forge/releases/e4e0cee/forge"
MODEL, EFFORT = "sonnet", "medium"
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC"))}
# The task fixtures of the first pilot.
body = open(here + "/live.py").read()
live = {"os": os, "subprocess": subprocess, "json": json}
exec(body[body.index("def write("):body.index("ENV = {")], live)
write, run = live["write"], live["run"]


def feature(root):
    write(root, "shop/__init__.py", "")
    write(root, "shop/model.py", "from dataclasses import dataclass\n\n@dataclass\nclass Item:\n    name: str\n    cents: int\n")
    write(root, "shop/store.py", "from shop.model import Item\n\ndef load(rows):\n    return [Item(r['name'], r['cents']) for r in rows]\n\ndef dump(items):\n    return [{'name': i.name, 'cents': i.cents} for i in items]\n")
    write(root, "shop/report.py", "def lines(items):\n    return [f'{i.name}: {i.cents}' for i in items]\n")
    write(root, "test_shop.py", "from shop import store, report\nrows=[{'name':'a','cents':5}]\nassert report.lines(store.load(rows))\nprint('ok')\n")
    check = ("python3 test_shop.py && python3 -c \"from shop import store,report; "
             "i=store.load([{'name':'a','cents':5,'quantity':3},{'name':'b','cents':2}]); "
             "assert [x.quantity for x in i]==[3,1]; assert store.dump(i)[0]['quantity']==3; "
             "assert report.lines(i)==['a x3: 15','b x1: 2']\"")
    return ("Add an integer quantity to items: default 1 when a row has none, keep it through load and dump, and make each "
            "report line '<name> x<quantity>: <cents times quantity>'. Run the existing test.", lambda answer: run(root, check))


def trace(root):
    write(root, "app/__init__.py", "")
    write(root, "app/config.py", "TIMEOUT_MS = 30000\nRETRIES = 3\n")
    write(root, "app/client.py", "from app import config\n\ndef settings():\n    return {'timeout': config.TIMEOUT_MS, 'retries': config.RETRIES}\n")
    write(root, "app/retry.py", "def budget_seconds(s):\n    return s['timeout'] * (s['retries'] + 1)\n")
    write(root, "app/schedule.py", "from app.client import settings\nfrom app.retry import budget_seconds\n\ndef deadline(now_seconds):\n    return now_seconds + budget_seconds(settings())\n")
    for n in range(12):
        write(root, f"app/other_{n:02}.py", f"def f{n}(x):\n    return x * {n}\n" + "# unrelated\n" * 40)
    write(root, "test_app.py", "from app.schedule import deadline\nassert deadline(100) == 220, deadline(100)\nprint('ok')\n")
    return ("python3 test_app.py fails. Find the cause and fix it in the right layer without changing the test, "
            "then confirm it passes.", lambda answer: run(root, "python3 test_app.py"))


TASKS = [live["bugfix"], live["clamp"], feature, trace]


def tree_rss(roots):
    pids = list(roots)
    for pid in pids:
        found = subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()
        pids += [int(c) for c in found]
    total = 0
    for pid in set(pids):
        try:
            total += next(int(l.split()[1]) for l in open(f"/proc/{pid}/status") if l.startswith("VmRSS"))
        except (OSError, StopIteration):
            pass
    return total / 1024


class Peak:
    def __init__(self, roots):
        self.roots, self.peak, self.done = roots, 0.0, False
        self.thread = threading.Thread(target=self.watch)
        self.thread.start()

    def watch(self):
        while not self.done:
            self.peak = max(self.peak, tree_rss(self.roots()))
            time.sleep(0.2)

    def stop(self):
        self.done = True
        self.thread.join()
        return round(self.peak)


def official(root, prompt, lean):
    argv = [home + "/.local/bin/claude", "-p", prompt, "--output-format", "stream-json", "--verbose",
            "--include-partial-messages", "--model", MODEL, "--effort", EFFORT, "--permission-mode", "acceptEdits",
            "--no-session-persistence", "--allowedTools", "Bash"]
    if lean:
        instructions = "".join(open(p).read() for p in (home + "/.claude/CLAUDE.md", root + "/CLAUDE.md") if os.path.exists(p))
        argv += ["--setting-sources", "", "--strict-mcp-config", "--disable-slash-commands",
                 "--tools", "Read,Edit,Write,Glob,Grep,Bash,WebSearch", "--append-system-prompt", instructions or " "]
    start, first, result = time.time(), None, {}
    process = subprocess.Popen(argv, cwd=root, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               stdin=subprocess.DEVNULL, text=True)
    peak = Peak(lambda: [process.pid])
    for line in process.stdout:
        message = json.loads(line)
        if first is None and message.get("type") == "stream_event" and message["event"].get("delta", {}).get("type") == "text_delta":
            first = int((time.time() - start) * 1000)
        if message.get("type") == "result":
            result = message
    process.wait()
    return {"wall_ms": int((time.time() - start) * 1000), "first_text_ms": first, "usage": result.get("usage", {}),
            "requests": result.get("num_turns"), "result": result.get("result", ""), "ok": not result.get("is_error", True),
            "api_ms": result.get("duration_api_ms"), "claude_ms": result.get("duration_ms"), "peak_mb": peak.stop()}


def forged(binary, state, root, prompt, extra):
    env = dict(ENV, FORGE_HOME=state)
    pick = [] if "--auto" in extra else ["--model", MODEL, "--effort", EFFORT]
    argv = [binary, "run", "--json", *pick, *[a for a in extra if a != "--auto"], prompt]

    def roots():
        status = subprocess.run([binary, "status"], env=env, capture_output=True, text=True).stdout
        return [int(status.split("pid ")[1].split(",")[0])] if "pid " in status else []

    subprocess.run([binary, "ls"], env=env, capture_output=True, cwd=root)
    daemon = roots()
    peak = Peak(lambda: daemon)
    done = subprocess.run(argv, cwd=root, env=env, capture_output=True, text=True, timeout=600)
    got = json.loads(done.stdout.strip().splitlines()[-1])
    got["first_text_ms"] = got.pop("first_token_ms", None)
    got["peak_mb"] = peak.stop()
    # One worker at a time, so the next run's memory is its own.
    subprocess.run([binary, "shutdown"], env=env, capture_output=True)
    time.sleep(2.5)
    return got


states = {name: tempfile.mkdtemp(prefix=f"forge-cmp-{name}-") for name in "CDEG"}
for name in "DEG":
    subprocess.run([forge, "capabilities", "refresh"], env=dict(ENV, FORGE_HOME=states[name]), capture_output=True, timeout=200)
    for allow in (["context7", "--trusted"], ["playwright"]):
        subprocess.run([forge, "capabilities", "allow", *allow], env=dict(ENV, FORGE_HOME=states[name]), capture_output=True)

ARMS = {
    "A official, full configuration": lambda r, p: official(r, p, False),
    "B official, lean and equivalent": lambda r, p: official(r, p, True),
    "C forge v1": lambda r, p: forged(V1, states["C"], r, p, []),
    "D forge v2": lambda r, p: forged(forge, states["D"], r, p, []),
    "E forge v2, no code mode": lambda r, p: forged(forge, states["E"], r, p, ["--no-code"]),
    "G forge v2, auto model": lambda r, p: forged(forge, states["G"], r, p, ["--auto"]),
}
with open(output, "a") as log:
    for repetition in range(repetitions):
        for task in TASKS:
            for arm, call in ARMS.items():
                root = tempfile.mkdtemp(prefix="forge-task-")
                prompt, verify = task(root)
                subprocess.run("git init -q && git add -A && git -c user.name=b -c user.email=b@example.invalid commit -qm i",
                               shell=True, cwd=root, check=True)
                got = call(root, prompt)
                usage = got.get("usage") or {}
                row = {"task": task.__name__, "arm": arm, "repetition": repetition,
                       "correct": bool(got["ok"] and verify(got.get("result") or "")), "model": got.get("model", MODEL),
                       "wall_ms": got["wall_ms"], "first_text_ms": got.get("first_text_ms"), "requests": got.get("requests"),
                       "uncached_input": usage.get("input_tokens", 0) + usage.get("cache_creation_input_tokens", 0),
                       "cached_input": usage.get("cache_read_input_tokens", 0), "output": usage.get("output_tokens", 0),
                       "non_api_ms": (got.get("claude_ms") or 0) - (got.get("api_ms") or 0), "peak_mb": got.get("peak_mb"),
                       "tools": got.get("tools")}
                log.write(json.dumps(row) + "\n")
                log.flush()
                print(task.__name__, arm[0], row["correct"], row["wall_ms"], row["requests"], row["uncached_input"],
                      row["cached_input"], row["output"], row["peak_mb"], flush=True)
                shutil.rmtree(root)
