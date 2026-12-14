#!/usr/bin/env python3
"""Drives the official `claude` and `forge` side by side in terminals and compares what each shows.
No prompt is sent to a model. Usage (needs `pip install pyte`):

    tests/parity.py <forge binary> [<claude binary>]

It makes a disposable project and plugin under a temporary directory. Claude Code will record that
directory as trusted."""
import json, os, re, shutil, subprocess, sys, tempfile, time

from pty_drive import T

FORGE = os.path.abspath(sys.argv[1])
CLAUDE = sys.argv[2] if len(sys.argv) > 2 else os.path.expanduser("~/.local/bin/claude")
BASE = tempfile.mkdtemp(prefix="forge-parity-")
PROJECT = os.path.join(BASE, "project")
PLUGIN = os.path.join(BASE, "plugin")
ENV = {"FORGE_HOME": os.path.join(BASE, "forge-home")}
results = []


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as out:
        out.write(text)


def command(name, description):
    return f"---\ndescription: {description}\n---\nSay {name}.\n"


write(f"{PROJECT}/calc.py", "def add(a, b):\n    return a + b\n")
write(f"{PROJECT}/nested/deeper/target_file.txt", "x\n")
write(f"{PROJECT}/nested/héllo wörld.txt", "x\n")
write(f"{PROJECT}/.claude/commands/greet.md", command("hi", "Demo project command"))
write(f"{PLUGIN}/.claude-plugin/plugin.json", json.dumps({"name": "demo", "version": "0.1.0"}))
write(f"{PLUGIN}/commands/hello.md", command("hello", "Demo plugin command"))
subprocess.run(["git", "init", "-q"], cwd=PROJECT, check=True)
subprocess.run(["git", "add", "-A"], cwd=PROJECT, check=True)
subprocess.run([FORGE, "boundary", "standard"], env={**os.environ, **ENV}, check=True,
               capture_output=True)


def check(name, ok, detail=""):
    results.append((name, ok))
    print(("PASS " if ok else "FAIL ") + name + ("" if ok else "\n" + detail), flush=True)


def start(binary, *args, rows=60, cols=160):
    t = T([binary, *args], PROJECT, rows=rows, cols=cols, env=ENV)
    t.pump(25, quiet=3)
    if "trust this folder" in t.text().lower():
        t.send("\x1b[B", 0.5)
        t.send("\r")
        t.pump(15, quiet=3)
    return t


def clear(t):
    t.send("\x1b", 0.4)
    t.send("\x15", 0.4)


def composer(t):
    """What is between the two rules around the input."""
    lines = t.text().split("\n")
    rules = [i for i, line in enumerate(lines) if line.startswith("───")]
    return "\n".join(lines[rules[-2] + 1 : rules[-1]]) if len(rules) >= 2 else ""


def menu(t):
    t.send("/", 1.5)
    found, idle = [], 0
    for _ in range(500):
        names = re.findall(r"^\s{2}(?:❯ |  )(/[A-Za-z0-9:_.-]+)", t.text(), re.M)
        new = [n for n in names if n not in found]
        found += new
        idle = 0 if new else idle + 1
        if idle > 25:
            break
        t.send("\x1b[B", 0.12)
    clear(t)
    return set(found)


def typed(t, text, wait=1.2):
    t.send(text, wait)
    shown = t.text()
    clear(t)
    return shown


def offered(screen):
    return sorted(re.findall(r"^\s*(?:❯ )?\+ (\S.*?)\s*$", screen, re.M))


def dialog(t, name):
    """The names in a dialog, without counters that change between runs."""
    t.send(name, 0.8)
    t.send("\r")
    t.pump(10, quiet=2)
    screen = t.text()
    t.send("\x1b", 1.0)
    t.send("\x1b", 0.5)
    t.send("\x15", 0.3)
    if "▔▔▔" not in screen:
        return ""
    body = screen.split("▔▔▔")[-1].split("\n")[1:]
    return next((re.sub(r"\d+", "N", line.strip()) for line in body if line.strip()), "")


plugin = ["--plugin-dir", PLUGIN]
claude, forge = start(CLAUDE, *plugin), start(FORGE, *plugin)

a, b = menu(claude), menu(forge)
check(f"same slash commands ({len(a)})", a == b and len(a) > 50, f"only claude {a - b}\nonly forge {b - a}")
check("project command is listed", "/greet" in b)
check("plugin command is listed under its namespace", "/demo:hello" in b, str(sorted(b)[:20]))

for label, text in [
    ("search by part of a command name", "/debugging"),
    ("command aliases", "/plug"),
    ("@ lists files", "@"),
    ("@ finds a nested file", "@target_f"),
    ("@ finds spaces and Unicode", "@héllo"),
]:
    one, two = typed(claude, text), typed(forge, text)
    picks = (lambda s: offered(s)) if text.startswith("@") else (
        lambda s: re.findall(r"^\s{2}(?:❯ |  )(/\S+)", s, re.M))
    check(label, picks(one) == picks(two) and picks(two) != [], f"claude {picks(one)}\nforge {picks(two)}")

for name in ["/model", "/config", "/permissions", "/plugin", "/resume", "/status", "/mcp",
             "/memory", "/hooks", "/agents", "/skills", "/theme", "/tasks", "/help"]:
    one, two = dialog(claude, name), dialog(forge, name)
    check(f"{name} opens the same dialog", one == two, f"claude {one!r}\nforge {two!r}")

write(f"{PLUGIN}/commands/later.md", command("later", "Added while running"))
for t in (claude, forge):
    t.send("/reload-plugins", 0.8)
    t.send("\r")
    t.pump(10, quiet=3)
    clear(t)
check("/reload-plugins picks up a new command", "/demo:later" in typed(forge, "/demo:la"))

paste = "\x1b[200~first line\nsecond wörld 漢字 🎉\x1b[201~"
for t in (claude, forge):
    t.send(paste, 1.0)
one, two = composer(claude), composer(forge)
check("multiline Unicode paste stays in the composer", one == two and "second wörld" in two, f"{one!r}\n{two!r}")

for t in (claude, forge):
    t.resize(30, 70)
    t.pump(4, quiet=1.5)
one, two = composer(claude), composer(forge)
check("narrow resize keeps the draft", one == two and "first line" in two, f"{one!r}\n{two!r}")
for t in (claude, forge):
    t.resize(60, 160)
    t.pump(4, quiet=1.5)
    t.send("\x15\x15\x15\x15", 0.5)

for key, label in [("\x1b[Z", "Shift+Tab changes the permission mode"), ("\x12", "Ctrl+R searches history"),
                   ("?", "? shows shortcuts")]:
    for t in (claude, forge):
        t.send(key, 1.5)
    footer = lambda t: re.sub(r"\d+", "N", re.sub(r"\s+", " ", "\n".join(t.text().split("\n")[-4:])))
    check(label, footer(claude) == footer(forge), f"claude {footer(claude)}\nforge  {footer(forge)}")
    for t in (claude, forge):
        clear(t)

for label, t in [("claude", claude), ("forge", forge)]:
    clear(t)
    t.send("\x03", 0.5)
    t.send("\x03", 0.3)
    done, deadline = 0, time.time() + 25
    while done != t.pid and time.time() < deadline:
        t.pump(0.3)
        done, _ = os.waitpid(t.pid, os.WNOHANG)
    check(f"Ctrl+C twice leaves {label}", done == t.pid, t.text()[-600:])
    if done != t.pid:
        t.close()

left = subprocess.run(["pgrep", "-f", f"mcp --interactive --root {PROJECT}"], capture_output=True)
check("no Forge process is left behind", left.returncode != 0, left.stdout.decode())
shutil.rmtree(BASE, ignore_errors=True)
failed = [name for name, ok in results if not ok]
print(f"{len(results) - len(failed)}/{len(results)} passed")
sys.exit(1 if failed else 0)
