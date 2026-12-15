# Forge handover, 2026-12-15 (0.3.1)

## 0.3.1: security fixes, `forge lean`, and a measurement of the front end

An independent review escaped 0.3.0's sealed boundary: in a folder that is not a git repository a
sandboxed command could create one whose settings host git then ran. Fixed: the sandbox needs a real
repository that does not hold the home folder, and `.claude`, `.codex` or `.mcp.json` created by a
command is mounted read-only. Still open: a new or moved nested folder (`sub/.claude`, a nested
repository's `.git`) can receive configuration that a later session or host git in that folder
would act on; `-w` leaves Forge's tools on the main checkout; switching to plan mode inside a
sealed session keeps the allow rule.

`bench/front.py`, six small tasks, 3 repetitions, Sonnet medium, hidden checks, list-price cost.
Every arm passed 18/18, so these tasks show no quality difference.

| arm | cost | median | requests |
|---|---|---|---|
| plain Claude Code, your configuration | $1.82 | 8.5 s | 75 |
| `forge` standard (0.3.0) | $1.83 | 9.4 s | 73 |
| `forge lean` | $0.98 | 7.5 s | 69 |
| plain Claude Code, lean flags (control) | $0.94 | 7.4 s | 64 |
| `forge sealed` (0.3.0) | $1.10 | 15.0 s | 259 |
| `forge sealed` (0.3.1) | $0.71 | 8.6 s | 90 |

- Standard mode adds nothing measurable; its tools were never called.
- Lean's saving is the dropped configuration, not Forge: the plain flags get the same.
- Sealed now allows its own `run` and `code` without asking.
- Velocity is now pinned to its public repository (`d945ad1`, 6.2.1), not a folder on one machine.
- Rows 1, 2 and 5 are from `bench/front-0.3.0.jsonl`, the others from `bench/front-0.3.1.jsonl`,
  about half an hour apart.

# 0.3.0 (2026-12-14)

## 0.3.0: the official client is the front end

`forge` now `exec`s the unmodified interactive `claude` with documented flags (`src/official.rs`):
`--mcp-config` (Forge's tools) and `--settings` (credential deny rules; SessionStart and Bash hooks).
Nothing is written to your Claude configuration, and `claude` itself is untouched.

**Why.** Three options were weighed. A, growing the Ratatui client, would chase 166 commands and
every dialog by hand. B, relaying the client through a Forge PTY, adds a layer that can corrupt the
screen and is not needed, since `claude --bg` and `claude attach` already give detach and reattach.
What was built is C without the relay: the official client by default, the old client as `native`.
No PTY relay was prototyped, for that reason.

**Boundary.** This is a real change in security and is not chosen for you: the first interactive run
asks, `forge boundary` changes it.

| | standard | sealed |
|---|---|---|
| Commands (Bash) | your user, files and network, under Claude Code's permission mode (yours is `auto`) | none; only `run`/`code` in Bubblewrap |
| Your settings, plugins, custom commands, MCP | loaded | not loaded |
| Credential deny rules on file tools | added (does not stop a shell command) | added |

Checked live in sealed mode with fake files: a file outside the project and `.env` were unreadable
through `Read` and through `run`, with no network, no `~/.ssh` and no Bash. Flags that would undo it
are refused. `/sandbox` can harden the standard mode if `socat` is installed (it is not).

**What is added in each mode.** Standard: the three MCP tools, verified-repair notes, credential deny
rules, a one-line banner. Recall and the context policy already come from your AutoRouter hooks, so
Forge adds neither. Model choice is Claude Code's. `ANTHROPIC_*` and `CLAUDE_CODE_*` variables are
removed from the environment, as before.

**Two workers, one conversation.** The SessionStart hook records which process has a conversation
and releases the native daemon's worker; the daemon refuses a prompt while that process lives.
`forge native attach <full id>` adopts a conversation begun in the official client. Two official
clients are Claude Code's own matter.

**Remote.** `forge --remote-control` or `/rc`. Over SSH: `ssh -t z440 '~/.local/bin/forge attach ID'`
(`sshd` is installed but not running: `sudo systemctl enable --now ssh`, and prefer key sign-in).

**Tests.** `cargo test` (15 unit, 7 daemon, no allowance); `tests/parity.py BIN` (31 side-by-side
checks against `claude`, no model call, needs `pip install pyte`); `tests/tui_pty.py` for `native`
(uses allowance; not rerun for 0.3.0).

**Release gates, build 4612aa6:** `cargo test`, strict Clippy, `cargo fmt --check`, `cargo audit`
(344 crate dependencies, no advisories), `tests/parity.py` 31/31 on the release binary. Install,
rollback to 0d15793 and restore were run. Velocity was not touched.

**Rollback.** `scripts/rollback.sh 0d15793` (0.2.0) or `e4e0cee` (V1).

**Not verified:** phone connection, SSH from another machine, fast mode, compaction, fork/rewind/export,
plugin install and update, a broken MCP server, a real plan limit. Token and latency cost of the
standard mode was not measured; the figures below are the 0.2.0 native client's and do not describe it.

The rest of this document describes the native client and `forge run`.

Forge 0.2.0 (V2) is installed as `~/.local/bin/forge`. Velocity stays frozen at 8f7f966; Forge pins it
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
| `src/route.rs`, `src/profile.rs` | model, effort, profile and capabilities, without a model call |
| `src/caps.rs` | MCP servers, skills, subagents: discovery, approval, sandboxing |
| `src/learn.rs` | verified records in the shared notes |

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

## V2 capabilities

`forge capabilities [refresh | allow NAME [--trusted] | deny NAME]`. Discovery uses `claude mcp list`
and `claude plugin list --json`; Claude's config files are never read. Nothing is used until approved.

| Capability | When it is attached | Permission |
|---|---|---|
| Context7 (remote) | prompt mentions docs, library, upgrade, SDK, or a `deep` task | runs without asking |
| Playwright (local) | prompt mentions browser, website, screenshot, localhost | asks each call |
| Personal skills | prompt names one, or says "skill" | listed by name and description |
| `explorer`, `reviewer` subagents | `deep`, or a prompt asking for delegation; `/agents off\|auto\|on` | read-only |
| Code Mode | `standard` and `deep` | as V1 |
| fusion MCP, plugin skills (superpowers etc.) | off until you allow them | |

- **Profiles** (`quick`, `standard`, `deep`) come from the prompt and only go up within a
  conversation. `/profile` fixes one, and then also fixes the model: Haiku low, Sonnet medium, Opus high.
- Attaching something restarts the worker at the next turn and resumes the conversation. This is not
  dynamic tool loading. MCP schemas are deferred with Claude's own `ToolSearch`; Forge's own server
  is `alwaysLoad` (without it every command cost an extra request).
- Measured with Haiku: Context7 and Playwright add about 9.5k input tokens loaded up front, 3.5k
  deferred, nothing when not attached.
- Local MCP servers run in Bubblewrap with network, their runtime, a private cache and nothing else:
  no home directory, no project. `browser_run_code_unsafe` and `browser_file_upload` are denied.
  Claude.ai connectors and servers needing headers or a query key cannot be attached.
- Project `.claude` skills and `.mcp.json` servers are never loaded. Copied skills lose their
  frontmatter grants; their supporting files are outside the project and cannot be read.
- The `remote` server receives whatever Claude puts in a query.
- Limits: 2 concurrent subagents, no nesting, 12 turns each; MCP call 120 s, output 12,000 tokens.
  The timeout and output cap are passed to Claude Code and were not exercised.

**Verified records.** `remember` with a `check` is marked verified only if the command passes and
fails when each listed file is emptied, and the note's statement is that fact; the model's sentence is
labelled unproven. A test or build that fails and later passes, with files changed in between, is
recorded automatically. `test; echo` or `test | tail` do not count, because their exit status is not
the test's. No model call either way. A check that empties files can pass this test trivially if it
merely reads them; it shows dependence, not that the sentence is true.

## Measured

Local overhead (`bench/local.py`, release build): attach 1.3 ms, IPC p95 0.02 ms, idle daemon 5.2 MB at 0.0 % CPU,
TUI first paint 4 ms (Claude Code 135 ms). The whole tree with one worker peaked near 180 MB in the task
runs below (V1 the same); with more processes it has reached 350 MB.

One-word reply, Sonnet 5.5 medium, 3 runs, medians: V1 975 ms first and 544 ms follow-up, V2 912 ms
and 504 ms. Input 8,176 and 7,948 tokens.

Controlled comparison, `bench/compare.py`, rows in `bench/v2-compare.jsonl`: four tasks (one bug
fix, a 30-file conditional edit, a multi-file feature, a cross-layer fault), two repetitions, fixed
Sonnet 5.5 medium except G. Sums over 8 runs:

| arm | correct | median wall | requests | new input | cached input | output | peak memory |
|---|---|---|---|---|---|---|---|
| A official, your configuration | 8/8 | 10.9 s | 34 | 168,205 | 774,305 | 7,634 | 414 MB |
| B official, lean, same instructions | 8/8 | 8.5 s | 31 | 56,192 | 258,944 | 6,496 | 171 MB |
| C Forge V1 | 8/8 | 7.7 s | 27 | 34,679 | 240,737 | 6,538 | 181 MB |
| D Forge V2 | 8/8 | 7.1 s | 26 | 37,581 | 226,086 | 5,589 | 181 MB |
| E Forge V2, no code mode | 8/8 | 7.4 s | 28 | 32,226 | 243,352 | 6,166 | 179 MB |
| G Forge V2, automatic model | 8/8 | 7.2 s | 26 | 32,848 | 231,061 | 5,960 | 180 MB |

- **Most of V1's published advantage over "Claude Code" was configuration.** A to B (same official
  client, lean) removes about two thirds of the tokens. Forge's own margin over B is about 15 %
  less wall time, 4-5 fewer requests in 8 runs and, in total input, about 16 % fewer tokens.
- V2 did not cost anything against V1. Differences among C, D, E and G are within noise at this size.
- "New input" includes cache writes, which depend on run order.
- Model routing kept all these tasks on Sonnet, so G says nothing about routing quality.
- B uses unsandboxed Bash; A includes your plugins and MCP servers. Reduced extensions, instructions
  and Forge itself are separated only as far as B does it; memory retrieval was not measured (the
  fixtures have no notes).
- Subscription usage is exposed only as window percentages, too coarse to attribute. Jcode was not run.

**Code Mode.** V1's extra requests went away with V2's neutral wording (V1 told Claude to prefer
programs); it is now level with plain tools, not better. It stays available in `standard` and `deep`.

**Compaction**, live: after a real `/compact`, the project word, a file rule, the objective, a file
budget, a decision, the check and its outcome, and the sandbox's network limit were all recalled.
One conversation; automatic compaction at the context limit was not reached.

## Limits you will notice

- Permission prompts are yes or no, without "always". With nobody attached, and in `forge run`, the
  answer is no, so Playwright needs the TUI unless you `--trusted` it.
- Attachment is decided by words in the prompt. It will miss some needs: use `/use NAME`.
- Instructions are identical in every profile (Claude records them once per conversation), so `quick`
  drops tools, not instructions.
- `/claude` or `forge claude` gives the full official client. Its turns are not in Forge's transcript.
- Routing only moves a conversation up. `/model` overrides it.
- A turn is capped at 30 minutes. A plan limit holds the queue until `/resume`.
- Saving notes needs a granted folder: `autorouter workspace --target claude-code --vault DIR`.
- Not exercised live: a real plan limit, a 15-minute worker release, MCP timeouts.
- The separately billed API backend does not exist in Forge.

## Operate

    scripts/install.sh              build the committed revision and switch to it
    scripts/rollback.sh [BUILD]     previous or named release; --uninstall removes the command
    forge doctor                    sign-in type and sandbox check
    forge shutdown                  needed after install, when no turn is running
    cargo test                      10 unit and 5 daemon tests, no plan allowance
    tests/tui_pty.py BIN REPO       11 live TUI checks, uses allowance

State: `~/.local/state/forge`. Releases: `~/.local/share/forge/releases`.

## Releases and next

V1 is build `e4e0cee`: `scripts/rollback.sh e4e0cee`.

1. "Allow for this session" answers, mostly for Playwright.
2. Benchmark on real repositories with saved notes and long conversations.
3. Show context use against the model's window, not just the token count.
