# Forge handover, 2026-12-14

Forge 0.1.0 is installed as `~/.local/bin/forge`. Velocity stays frozen at 8f7f966; Forge pins it
by git revision (`Cargo.toml`) and never edits it. Nothing is pushed; there is no remote.

## Shape

    forge (TUI / CLI) ──Unix socket──> forge daemon ──stream-json──> official claude -p
                                          ^                              │ MCP (stdio)
                                          └──── permission relay ──── forge mcp ──> Bubblewrap

| File | Role |
|---|---|
| `src/daemon.rs` | sessions, persisted prompt queue, permissions, limits, recovery |
| `src/claude.rs` | how the official binary is launched and its events read |
| `src/mcp.rs`, `src/code.rs`, `src/sandbox.rs` | tools: `code`, `run`, `remember`, `approve` |
| `src/tui.rs`, `src/markdown.rs` | terminal client |
| `src/route.rs` | model and effort choice without a model call |

Reused from Velocity: Bubblewrap command line and toolchain discovery, judged note recall under
existing folder grants, note recording, demand assessment, credential filtering, private state
directories, the context policy. Not reused: its daemon and RPC (Codex protocol), workbench (works
on staged candidates, not a live tree), scheduler and MCP server (memory-specific).

## Subscription and terms

The worker is the unmodified `claude`, signed in by itself. Forge reads no credential file, removes
every `ANTHROPIC_*` and `CLAUDE_CODE_*` variable from the worker, stops a session if Claude reports
an API key or paid overage, and refuses `fable`, `best` and `[1m]` without `--allow-billed`.

Anthropic's legal page says subscription sign-in is for "ordinary use of Claude Code and other
native Anthropic applications", that developers building products should use API keys, and that it
may enforce this without notice. It does not name `claude -p`. Forge is a personal tool driving your
own login on your own machine. **Do not distribute it for others to use with subscription logins.**
https://code.claude.com/docs/en/legal-and-compliance

**Native API architecture: not built.** There is no API path in Forge. Velocity's
`autorouter_providers::Anthropic` is where one would start, after separate authorization.

## Security

Verified against the installed binary on fake files: reads and writes outside the project, a symlink
out, `.env` and a key file (through `Read`, `Grep`, `run`, `code`), writes to `.git`, and a direct
TCP connect all failed. Ctrl+C removed the whole sandboxed process tree.

- File tools are confined by Claude Code's own `--restricted`; that guarantee is Anthropic's.
- Commands see the project (at `/repo`), system directories and the toolchain. No network, no home.
- Edits land in the live working tree. There is no staging and no file undo; use git.
- `.git`, `.claude`, `.codex`, `.mcp.json` are read-only to commands, so Claude cannot commit.
- Credential files are recognized by name. A secret in an ordinary file, or in git history, is readable.
- Masking skips `.git`, `target`, `node_modules`.
- Forge needs a git repository.

## Measured

Local overhead (release build, `bench/local.py`, no prompts sent):

| | Forge | Target | Claude Code |
|---|---|---|---|
| `--version` | 1.5 ms | <50 ms | 10.9 ms |
| attach to warm daemon | 1.5 ms | <25 ms | |
| IPC p95 | 0.02 ms | <2 ms | |
| idle daemon memory / CPU | 5.0 MB / 0.0 % | <40 MB / <0.1 % | |
| 10 idle sessions | +0.2 MB | <10 MB each | |
| TUI first paint | 5 ms | | 153 ms |

The whole process tree matters: daemon plus one idle Claude worker was **about 350 MB in 5
processes**. Workers are released after 15 idle minutes. Claude's TUI was 130 MB before any prompt,
which is not a like-for-like comparison.

Latency with a one-word reply, Sonnet 5.5 medium, 3 runs each, medians:

| | `claude -p` as configured | `forge run` |
|---|---|---|
| first turn | 2782 ms | 940 ms |
| follow-up | 2526 ms (`--resume`) | 527 ms (warm worker) |

Task pilot: `bench/live.py`, raw rows in `bench/pilot-2026-12-14.jsonl`. Four synthetic tasks, two
repetitions, Sonnet 5.5 medium, run before the last hardening commits. Sums over 8 runs per arm:

| arm | correct | median wall | requests | new + cache-write input | cached input | output |
|---|---|---|---|---|---|---|
| official, as configured | 8/8 | 7.8 s | 31 | 167,965 | 772,360 | 5,471 |
| official, no user settings | 8/8 | 5.6 s | 26 | 81,070 | 398,624 | 4,177 |
| Forge, no code mode | 8/8 | 4.2 s | 24 | 31,983 | 190,129 | 3,928 |
| Forge, code mode | 8/8 | 4.9 s | 27 | 29,158 | 233,191 | 4,614 |

What it does and does not show: on small tasks Forge was faster and sent far less input, mostly
because restricted mode leaves out your plugins, skills and MCP servers. It says nothing about large
repositories or model quality. The first-token values in the raw rows are not comparable between
arms. Jcode was not run: it is not installed or configured, and it signs in by its own means.

**Code Mode showed no benefit** here: more cached input, more requests and slower than the same Forge
without it, including a 30-file conditional edit, because one sandboxed shell command already does
such a step. It is on by default as requested; `--no-code` or `/code off` turns it off. Re-measure on
real work and turn the default off if it stays that way.

## Limits you will notice

- No user skills, plugins, subagents or MCP servers (Playwright, Context7) in Forge sessions.
  `/claude` or `forge claude` gives the full official client. Claude Code's own experimental Code
  Mode is interactive only.
- Permission prompts are yes or no, without "always". With nobody attached the answer is no.
- Turns made inside `/claude` are in the conversation but not in Forge's transcript.
- Routing only moves a conversation up, to keep its prompt cache. `/model` overrides it.
- A turn is capped at 30 minutes (`FORGE_TURN_MINUTES`). A plan limit holds the queue until
  `/resume`; nothing retries by itself.
- After a daemon restart, running turns are marked interrupted and queued prompts wait.
- Notes Claude saves are stored unverified. Forge verifies nothing automatically; use
  `autorouter knowledge record ... -- CHECK` for that. Saving needs a granted folder:
  `autorouter workspace --target claude-code --vault DIR`.
- Not exercised live: compaction (notes are re-sent after it), a real plan limit, a 15-minute worker
  release.

## Operate

    scripts/install.sh              build the committed revision and switch to it
    scripts/rollback.sh             previous release; --uninstall removes the command
    forge doctor                    sign-in type and sandbox check
    forge shutdown                  needed after install, when no turn is running
    cargo test                      6 unit and 4 daemon tests, no plan allowance
    tests/tui_pty.py BIN REPO       11 live TUI checks, uses allowance

State: `~/.local/state/forge`. Releases: `~/.local/share/forge/releases`.

## Next, in order of expected value

1. Let chosen user MCP servers into Forge sessions.
2. Benchmark on real repositories, long conversations included; decide Code Mode's default from it.
3. Show Claude Code's subagent and compaction activity in the TUI.
4. "Allow for this session" answers.
