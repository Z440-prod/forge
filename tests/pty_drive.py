"""A terminal under test: a PTY with a real VT emulator (pip install pyte)."""
import os, pty, sys, time, select, struct, fcntl, termios, signal, json, pyte
class T:
    def __init__(s, argv, cwd, rows=40, cols=120, env=None):
        s.rows, s.cols = rows, cols
        s.screen = pyte.HistoryScreen(cols, rows, history=2000); s.stream = pyte.ByteStream(s.screen)
        e = {k:v for k,v in os.environ.items() if not (k.startswith(("ANTHROPIC_","CLAUDE_CODE_","CLAUDE_")) or k=="CLAUDECODE")}
        e["TERM"]="xterm-256color"; e.update(env or {})
        s.pid, s.fd = pty.fork()
        if s.pid == 0:
            os.chdir(cwd); os.execvpe(argv[0], argv, e)
        s.resize(rows, cols); s.raw = b""
    def resize(s, rows, cols):
        fcntl.ioctl(s.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        s.screen.resize(rows, cols); s.rows, s.cols = rows, cols
        try: os.kill(s.pid, signal.SIGWINCH)
        except Exception: pass
    def pump(s, secs, until=None, quiet=None):
        end = time.time()+secs; last = time.time()
        while time.time() < end:
            if select.select([s.fd],[],[],0.05)[0]:
                try: d = os.read(s.fd, 65536)
                except OSError: return False
                if not d: return False
                s.raw += d
                if b"\x1b[6n" in d: os.write(s.fd, b"\x1b[1;1R")
                if b"\x1b[c" in d: os.write(s.fd, b"\x1b[?62;22c")
                s.stream.feed(d); last = time.time()
            if until and until in s.text(): return True
            if quiet and time.time()-last > quiet: return until is None
        return until is None
    def text(s): return "\n".join(l.rstrip() for l in s.screen.display).rstrip()
    def send(s, v, pause=0.0):
        os.write(s.fd, v.encode() if isinstance(v,str) else v); 
        if pause: s.pump(pause)
    def shot(s, label): print(f"=================== {label} ===================\n{s.text()}\n", flush=True)
    def close(s):
        try: os.killpg(s.pid, signal.SIGKILL)
        except Exception: pass
        try: os.waitpid(s.pid, 0)
        except Exception: pass
