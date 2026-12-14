#!/usr/bin/env python3
"""A small live pilot on identical fixtures (uses plan allowance).
Usage: bench/live.py <release forge> <output.jsonl> [repetitions]"""
import json, os, shutil, subprocess, sys, tempfile, time

forge, output = sys.argv[1:3]
repetitions = int(sys.argv[3]) if len(sys.argv) > 3 else 2
MODEL, EFFORT = "sonnet", "medium"


def write(root, name, body):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "w").write(body)


def bugfix(root):
    write(root, "cart.py", "def total(items):\n    result = 0\n    for price, quantity in items:\n        result += price + quantity\n    return result\n")
    write(root, "test_cart.py", "from cart import total\nassert total([(2, 3), (5, 2)]) == 16\nprint('ok')\n")
    return "The test in test_cart.py fails. Fix the bug and confirm the test passes.", lambda answer: run(root, "python3 test_cart.py")


def rename(root):
    write(root, "shop/__init__.py", "")
    write(root, "shop/money.py", "def fmt_price(cents):\n    return f'${cents / 100:.2f}'\n")
    for name in ("cart", "invoice", "report", "email", "export", "admin"):
        write(root, f"shop/{name}.py", f"from shop.money import fmt_price\n\ndef {name}_line(cents):\n    return '{name}: ' + fmt_price(cents)\n")
    write(root, "check.py", "".join(f"from shop.{n} import {n}_line\n" for n in ("cart", "invoice", "report", "email", "export", "admin"))
          + "assert cart_line(150) == 'cart: $1.50'\nassert admin_line(5) == 'admin: $0.05'\nprint('ok')\n")
    check = "python3 check.py && ! grep -rn fmt_price shop && test $(grep -rl format_price shop --include=*.py | wc -l) -eq 7"
    return "Rename the function fmt_price to format_price everywhere and verify that check.py passes.", lambda answer: run(root, check)


def investigate(root):
    for index in range(40):
        write(root, f"pkg/module_{index:02}.py", f"def helper_{index}(value):\n    return value + {index}\n\n" + "# filler\n" * 60)
    write(root, "pkg/module_17.py", "LIMIT_FACTOR = 37\n\ndef quota(users):\n    return users * LIMIT_FACTOR\n")
    write(root, "pkg/module_31.py", "from pkg.module_17 import quota\n\ndef admission(users, active):\n    return active < quota(users)\n")
    write(root, "pkg/__init__.py", "")
    return ("Which function decides admission, what constant does its limit depend on, and what is that constant's value? Answer briefly.",
            lambda answer: all(w in answer for w in ("admission", "LIMIT_FACTOR", "37")))


def clamp(root):
    """Conditional edits over many files: what a program is for."""
    for index in range(30):
        timeout = 40 + (index * 37) % 200
        write(root, f"services/s{index:02}/config.py",
              f"NAME = 's{index:02}'\nENABLED = {index % 3 != 0}\nTIMEOUT = {timeout}\n" + "# notes\n" * 30)
    check = ("python3 -c \"import glob,runpy\n"
             "for i,f in enumerate(sorted(glob.glob('services/*/config.py'))):\n"
             "    t=40+(i*37)%200; c=runpy.run_path(f)\n"
             "    assert c['TIMEOUT']==(min(t,100) if i%3 else t), f\"")
    return ("In every services/*/config.py where ENABLED is True and TIMEOUT is above 100, set TIMEOUT to 100. "
            "Leave all other files unchanged and verify the result.", lambda answer: run(root, check))


def run(root, command):
    return subprocess.run(command, shell=True, cwd=root, capture_output=True, timeout=60).returncode == 0


ENV = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC"))}


def official(root, prompt, lean):
    argv = [os.path.expanduser("~/.local/bin/claude"), "-p", prompt, "--output-format", "stream-json", "--verbose",
            "--include-partial-messages", "--model", MODEL, "--effort", EFFORT, "--permission-mode", "acceptEdits",
            "--allowedTools", "Bash", "--no-session-persistence"]
    if lean:
        argv += ["--setting-sources", "", "--strict-mcp-config"]
    start, first, result = time.time(), None, {}
    with subprocess.Popen(argv, cwd=root, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL, text=True) as process:
        for line in process.stdout:
            message = json.loads(line)
            if first is None and message.get("type") == "stream_event" and message["event"]["type"] == "content_block_delta":
                first = int((time.time() - start) * 1000)
            if message.get("type") == "result":
                result = message
    return {"wall_ms": int((time.time() - start) * 1000), "first_token_ms": first, "usage": result.get("usage", {}),
            "requests": result.get("num_turns"), "result": result.get("result", ""), "ok": not result.get("is_error", True)}


def forged(root, prompt, code, home):
    argv = [forge, "run", "--json", "--model", MODEL, "--effort", EFFORT] + ([] if code else ["--no-code"]) + [prompt]
    done = subprocess.run(argv, cwd=root, env=dict(ENV, FORGE_HOME=home), capture_output=True, text=True, timeout=600)
    return json.loads(done.stdout.strip().splitlines()[-1])


ARMS = {"A official, as configured": lambda r, p, h: official(r, p, False),
        "A2 official, no user settings": lambda r, p, h: official(r, p, True),
        "B forge, no code mode": lambda r, p, h: forged(r, p, False, h),
        "C forge, code mode": lambda r, p, h: forged(r, p, True, h)}
TASKS = os.environ.get("BENCH_TASKS", "bugfix rename investigate clamp").split()
home = tempfile.mkdtemp(prefix="forge-live-")
with open(output, "a") as log:
    for repetition in range(repetitions):
        for task in [t for t in (bugfix, rename, investigate, clamp) if t.__name__ in TASKS]:
            for arm, call in ARMS.items():
                root = tempfile.mkdtemp(prefix="forge-task-")
                prompt, verify = task(root)
                subprocess.run("git init -q && git add -A && git -c user.name=b -c user.email=b@example.invalid commit -qm i", shell=True, cwd=root, check=True)
                got = call(root, prompt, home)
                usage = got.get("usage") or {}
                row = {"task": task.__name__, "arm": arm, "repetition": repetition, "correct": bool(got["ok"] and verify(got.get("result") or "")),
                       "wall_ms": got["wall_ms"], "first_token_ms": got.get("first_token_ms"), "requests": got.get("requests"),
                       "uncached_input": usage.get("input_tokens", 0) + usage.get("cache_creation_input_tokens", 0),
                       "cached_input": usage.get("cache_read_input_tokens", 0), "output": usage.get("output_tokens", 0),
                       "tools": got.get("tools")}
                log.write(json.dumps(row) + "\n")
                log.flush()
                print(row["task"], arm, row["correct"], row["wall_ms"], row["requests"], row["uncached_input"], row["cached_input"], row["output"], flush=True)
                shutil.rmtree(root)
subprocess.run([forge, "shutdown"], env=dict(ENV, FORGE_HOME=home), capture_output=True)
