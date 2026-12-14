#!/usr/bin/env python3
"""Drives the real TUI in a pseudo-terminal. Usage (live, uses plan allowance):
FORGE_HOME=<dir> tests/tui_pty.py <forge binary> <git fixture directory>"""
import fcntl, os, pty, re, select, struct, subprocess, sys, termios, time

ROWS, COLS = 34, 110
forge, fixture = sys.argv[1:3]
screen = [[" "] * COLS for _ in range(ROWS)]
row = col = 0
pending = ""


def feed(data):
    global row, col, pending
    pending += data
    while pending:
        if pending[0] == "\x1b":
            m = re.match(r"\x1b\[([0-9;?<>=]*)([A-Za-z~])|\x1b\][^\x07]*\x07|\x1b[=>78]", pending)
            if not m:
                if len(pending) < 32:
                    return
                pending = pending[1:]
                continue
            if m.group(2) == "H":
                p = (m.group(1) or "1;1").split(";")
                row, col = int(p[0]) - 1, int(p[1]) - 1
            elif m.group(2) == "J" and m.group(1) == "2":
                for line in screen:
                    line[:] = [" "] * COLS
            pending = pending[m.end():]
            continue
        c, pending = pending[0], pending[1:]
        if c == "\r":
            col = 0
        elif c == "\n":
            row += 1
        elif c >= " " and row < ROWS and col < COLS:
            screen[row][col] = c
            col += 1


def text():
    return "\n".join("".join(line).rstrip() for line in screen)


pid, fd = pty.fork()
if pid == 0:
    os.chdir(fixture)
    os.environ["TERM"] = "xterm-256color"
    os.execv(forge, [forge, "new", fixture, "--mode", "ask", "--model", "sonnet"])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))


def pump(seconds, until=None):
    end = time.time() + seconds
    while time.time() < end:
        if select.select([fd], [], [], 0.05)[0]:
            try:
                data = os.read(fd, 65536).decode("utf-8", "replace")
            except OSError:
                return False
            if "\x1b[6n" in data:
                os.write(fd, b"\x1b[1;1R")
            feed(data)
        if until and until in text():
            return True
    return until is None


def check(name, ok):
    print(("PASS " if ok else "FAIL ") + name)
    if not ok:
        print(text())
        sys.exit(1)


def send(value):
    os.write(fd, value.encode())


def sleepers():
    return subprocess.run(["pgrep", "-fx", "sleep 4242"], capture_output=True).returncode == 0


check("starts and shows the backend", pump(10, "claude-code (subscription login)"))
started = time.time()
send("zzq")
check("typing echoes", pump(2, "zzq"))
print(f"     keystroke echo {1000 * (time.time() - started):.0f} ms to screen")
send("\x15")
send("Use the forge run tool to run exactly: echo made > made.txt\r")
check("ask mode raises a permission popup", pump(90, "y = yes, n = no"))
check("nothing ran before the answer", not os.path.exists(os.path.join(fixture, "made.txt")))
send("y")
check("approved command ran", pump(90, "request(s)") and os.path.exists(os.path.join(fixture, "made.txt")))
send("Use the forge run tool to run exactly: sleep 4242\r")
check("second permission popup", pump(90, "y = yes, n = no"))
send("y")
pump(30, None) if False else None
end = time.time() + 30
while time.time() < end and not sleepers():
    pump(0.2)
check("sandboxed command is running", sleepers())
send("\x03")
check("Ctrl+C reports the cancel", pump(10, "Cancelled."))
pump(3)
check("the sandboxed process tree is gone", not sleepers())
send("/usage\r")
check("usage is shown", pump(5, "This session:"))
send("\x04")
check("detach prints how to return", pump(5, "Detached. forge attach"))
