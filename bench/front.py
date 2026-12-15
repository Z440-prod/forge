#!/usr/bin/env python3
"""The 0.3 front end against plain Claude Code on identical fixtures (uses plan allowance).
Usage: bench/front.py <release forge> <output.jsonl> [repetitions]

A your Claude Code as configured; F `forge` (standard boundary); L Claude Code with no user
settings or MCP, the control for N and S; N `forge lean`; S `forge sealed`. Every arm gets the same model and effort.
Pass means the hidden check passed, not that the model said it did."""
import json, os, random, shutil, statistics, subprocess, sys, tempfile, time

forge, output = os.path.abspath(sys.argv[1]), sys.argv[2]
repetitions = int(sys.argv[3]) if len(sys.argv) > 3 else 3
here = os.path.dirname(os.path.abspath(__file__))
claude = os.path.expanduser("~/.local/bin/claude")
MODEL, EFFORT = "sonnet", "medium"
ENV = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC"))}


def block(path, start, stop):
    body = open(path).read()
    return body[body.index(start):body.index(stop)]


scope = {"os": os, "subprocess": subprocess, "json": json}
exec(block(here + "/live.py", "def write(", "ENV = {"), scope)
exec(block(here + "/compare.py", "def feature(", "TASKS = [live"), scope)
TASKS = [scope[n] for n in os.environ.get("BENCH_TASKS", "bugfix rename investigate clamp feature trace").split()]
COMMON = ["--output-format", "stream-json", "--verbose", "--model", MODEL, "--effort", EFFORT,
          "--permission-mode", "acceptEdits", "--no-session-persistence"]
ARMS = {
    "A claude as configured": [claude, "--allowedTools", "Bash"],
    "F forge standard": [forge, "--allowedTools", "Bash"],
    "L claude lean": [claude, "--setting-sources", "", "--strict-mcp-config", "--allowedTools", "Bash"],
    "N forge lean": [forge, "lean", "--allowedTools", "Bash"],
    "S forge sealed": [forge, "sealed"],
}


def call(argv, root, prompt):
    start, result, tools = time.time(), {}, []
    try:
        done = subprocess.run([*argv, "-p", *COMMON, "--", prompt], cwd=root, env=ENV, capture_output=True,
                              text=True, stdin=subprocess.DEVNULL, timeout=420)
        lines, error = done.stdout.splitlines(), done.stderr[-400:]
    except subprocess.TimeoutExpired:
        lines, error = [], "timeout"
    for line in lines:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("type") == "result":
            result = message
        if message.get("type") == "assistant":
            tools += [c["name"] for c in message["message"].get("content", []) if c.get("type") == "tool_use"]
    usage = result.get("usage", {})
    return {"wall_ms": int((time.time() - start) * 1000), "ok": bool(result) and not result.get("is_error"),
            "result": result.get("result", ""), "requests": result.get("num_turns"),
            "uncached_input": usage.get("input_tokens", 0) + usage.get("cache_creation_input_tokens", 0),
            "cached_input": usage.get("cache_read_input_tokens", 0), "output": usage.get("output_tokens", 0),
            "cost_usd": result.get("total_cost_usd"), "denied": len(result.get("permission_denials", [])),
            "tools": tools, "error": "" if result and not result.get("is_error") else (result.get("result") or error)[:300]}


rows = []
order = random.Random(1)
ARMS = {name: argv for name, argv in ARMS.items() if name[0] in os.environ.get("BENCH_ARMS", "AFLNS")}
with open(output, "a") as log:
    for repetition in range(repetitions):
        for task in TASKS:
            # Arm order is shuffled so that no arm always pays for, or always profits from, a warm cache.
            for arm in order.sample(list(ARMS), len(ARMS)):
                root = tempfile.mkdtemp(prefix="forge-task-")
                prompt, verify = task(root)
                subprocess.run("git init -q && git add -A && git -c user.name=b -c user.email=b@example.invalid commit -qm i",
                               shell=True, cwd=root, check=True)
                got = call(ARMS[arm], root, prompt)
                row = {"task": task.__name__, "arm": arm, "repetition": repetition,
                       "correct": got["ok"] and bool(verify(got.pop("result"))), **got}
                row.pop("result", None)
                if not row["ok"] and not row["output"]:
                    sys.exit("The service refused a call; stopping so it is not counted: " + row["error"])
                rows.append(row)
                log.write(json.dumps(row) + "\n")
                log.flush()
                print(row["task"], arm[0], row["correct"], row["wall_ms"], row["requests"], row["uncached_input"],
                      row["cached_input"], row["output"], row["denied"], row["error"][:160], flush=True)
                shutil.rmtree(root)

for arm in ARMS:
    mine = [r for r in rows if r["arm"] == arm]
    total = lambda key: sum(r[key] or 0 for r in mine)
    print(f"{arm:<24} pass {total('correct')}/{len(mine)}  median {statistics.median(r['wall_ms'] for r in mine) / 1000:.1f}s"
          f"  requests {total('requests')}  new {total('uncached_input')}  cached {total('cached_input')}"
          f"  out {total('output')}  usd {total('cost_usd'):.2f}")
