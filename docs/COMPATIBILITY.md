# Forge 0.3.0 compatibility with Claude Code 2.1.347

Recorded 2026-12-14 on the Z440 with `tests/parity.py` and a slash-menu inventory.

Legend: **delegated** = the official client does it, inside `forge`; **native** = Forge's own code;
**unsupported** = not available.

`forge` starts the official binary with `exec`, so in the standard boundary the terminal, editor and
menus are Claude Code itself rather than a copy. **Verified** below says how far each row was checked.

## Features

| Area | Standard (`forge`) | Sealed (`forge sealed`) | Native (`forge native`) | Verified |
|---|---|---|---|---|
| Slash menu, search, aliases, namespaced plugin and project commands | delegated | delegated, fewer commands | fixed list, no menu | parity: identical menu |
| `@` file completion (nested, spaces, Unicode) | delegated | delegated | unsupported | parity: identical |
| Composer, keys, paste, history, Ctrl+R, Ctrl+G, vim mode, `~/.claude/keybindings.json` | delegated | delegated, user keybindings and settings not loaded | basic | parity: paste, resize, Ctrl+R, Shift+Tab, `?`, Ctrl+C. Undo, selection, external editor: not driven |
| Markdown, highlighting, diffs, tool rows, themes, scrollback | delegated | delegated | simpler renderer | diff and tool rows seen live |
| Permission dialogs and modes | delegated | delegated | yes/no | live, manual mode |
| Model, effort, fast mode, usage, context, compact | delegated | delegated | `/model` `/effort`; automatic routing | menus opened; fast mode and compaction not run |
| Sessions: resume, rename, branch, fork, rewind, export | delegated | delegated | resume and list only | resume live; fork, rewind, export not run |
| Background, `forge attach`, two clients | delegated | delegated (not run) | native daemon | live in standard |
| Remote Control (`--remote-control`, `/remote-control`, `/rc`) | delegated | delegated (not run) | unsupported (`/claude` first) | session URL issued and disconnected; **no phone connection made** |
| `claude remote-control` server mode | delegated, **without Forge's additions** | refused | unsupported | not run |
| SSH attach (`ssh -t`) | delegated | delegated | native daemon | **not verified: sshd is not running here** |
| Plugins, marketplaces, `--plugin-dir`, `/reload-plugins`, `claude plugin init/validate` | delegated | only `--plugin-dir` | approved skills only | `--plugin-dir` and reload live; install/update not run |
| Skills, agents, hooks, MCP, `/mcp` | delegated | Forge's MCP server only | approved set | your servers listed connected; a broken server not run |
| `forge` MCP tools (`code`, `run`, `remember`) | native | native | native | listed in `/mcp`; sealed `run` live |
| Saved-note recall | your AutoRouter hooks | the same hooks, passed by Forge | native | configured; recall content not asserted |
| Verified repair notes | native hook | native hook | native | standard live |

## Slash commands

All 164 commands in the menu on this machine. Every one is delegated in the standard boundary.
Some open a dialog, some need a signed-in service; the parity test compares the menu and the dialogs
of fourteen of them, and **does not execute the rest**. Names in the documentation that are absent
from both menus (for example `/cost`, `/stats`, `/vim`) are aliases, removed or provider-specific in
this release, the same for `claude`.

| Command | Standard | In sealed menu |
|---|---|---|
| `/access` | delegated | yes |
| `/add-dir` | delegated | yes |
| `/advisor` | delegated | yes |
| `/android-widget-builder` | delegated | no |
| `/architect` | delegated | no |
| `/artifact-capabilities` | delegated | yes |
| `/artifact-diagramming` | delegated | yes |
| `/artifacts` | delegated | yes |
| `/auto-mode-setup` | delegated | yes |
| `/autocompact` | delegated | yes |
| `/autofix-pr` | delegated | yes |
| `/background` | delegated | yes |
| `/batch` | delegated | yes |
| `/benchmark` | delegated | no |
| `/branch` | delegated | yes |
| `/btw` | delegated | yes |
| `/bug` | delegated | yes |
| `/built-in-browser` | delegated | no |
| `/cd` | delegated | yes |
| `/changelog` | delegated | yes |
| `/checkpoint` | delegated | no |
| `/chrome` | delegated | yes |
| `/chrome-browser` | delegated | no |
| `/claude-api` | delegated | yes |
| `/claude-approvals` | delegated | yes |
| `/claude-in-chrome` | delegated | yes |
| `/clear` | delegated | yes |
| `/code-review` | delegated | yes |
| `/codex:adversarial-review` | delegated | no |
| `/codex:cancel` | delegated | no |
| `/codex:rescue` | delegated | no |
| `/codex:result` | delegated | no |
| `/codex:review` | delegated | no |
| `/codex:setup` | delegated | no |
| `/codex:status` | delegated | no |
| `/codex:transfer` | delegated | no |
| `/collaborate` | delegated | no |
| `/color` | delegated | yes |
| `/compact` | delegated | yes |
| `/computer-use` | delegated | no |
| `/config` | delegated | yes |
| `/context` | delegated | yes |
| `/context-engineering` | delegated | no |
| `/context7:context7-mcp` | delegated | no |
| `/copy` | delegated | yes |
| `/dataviz` | delegated | yes |
| `/debug` | delegated | yes |
| `/deep-research` | delegated | no |
| `/design` | delegated | yes |
| `/design-login` | delegated | yes |
| `/design-sync` | delegated | yes |
| `/desktop` | delegated | yes |
| `/diff` | delegated | yes |
| `/docs` | delegated | no |
| `/doctor` | delegated | yes |
| `/docx` | delegated | no |
| `/effort` | delegated | yes |
| `/eval-builder` | delegated | yes |
| `/exit` | delegated | yes |
| `/export` | delegated | yes |
| `/fast` | delegated | yes |
| `/feedback` | delegated | yes |
| `/fewer-permission-prompts` | delegated | yes |
| `/focus` | delegated | yes |
| `/fork` | delegated | yes |
| `/fusion-review` | delegated | no |
| `/fusion-status` | delegated | no |
| `/fusion-submit` | delegated | no |
| `/fusion-task` | delegated | no |
| `/goal` | delegated | yes |
| `/google-workspace` | delegated | no |
| `/help` | delegated | yes |
| `/hooks` | delegated | yes |
| `/humanizer:humanizer` | delegated | no |
| `/ide` | delegated | yes |
| `/import` | delegated | yes |
| `/import-memory` | delegated | no |
| `/init` | delegated | yes |
| `/insights` | delegated | yes |
| `/install-github-app` | delegated | yes |
| `/install-slack-app` | delegated | yes |
| `/iphone-widget-builder` | delegated | no |
| `/keybindings` | delegated | yes |
| `/list-agents` | delegated | yes |
| `/login` | delegated | yes |
| `/logout` | delegated | yes |
| `/loop` | delegated | yes |
| `/mcp` | delegated | yes |
| `/memory` | delegated | yes |
| `/mobile` | delegated | yes |
| `/model` | delegated | yes |
| `/morning` | delegated | no |
| `/optimize` | delegated | no |
| `/output-style` | delegated | yes |
| `/pdf` | delegated | no |
| `/permissions` | delegated | yes |
| `/plan` | delegated | yes |
| `/plugin` | delegated | yes |
| `/plugin-authoring` | delegated | yes |
| `/powerup` | delegated | yes |
| `/pptx` | delegated | no |
| `/privacy-settings` | delegated | yes |
| `/radio` | delegated | yes |
| `/rate-limit-options` | delegated | yes |
| `/recap` | delegated | yes |
| `/reload-plugins` | delegated | yes |
| `/reload-skills` | delegated | yes |
| `/remote-control` | delegated | yes |
| `/remote-env` | delegated | yes |
| `/rename` | delegated | yes |
| `/research` | delegated | no |
| `/restart` | delegated | yes |
| `/resume` | delegated | yes |
| `/rewind` | delegated | yes |
| `/run` | delegated | yes |
| `/run-skill-generator` | delegated | yes |
| `/sandbox` | delegated | yes |
| `/schedule` | delegated | yes |
| `/scroll-speed` | delegated | yes |
| `/security-audit` | delegated | no |
| `/security-review` | delegated | yes |
| `/send-to-project` | delegated | yes |
| `/ship` | delegated | yes |
| `/simplify` | delegated | yes |
| `/skill-creator` | delegated | no |
| `/skill-doctor` | delegated | yes |
| `/skills` | delegated | yes |
| `/slides` | delegated | yes |
| `/status` | delegated | yes |
| `/statusline` | delegated | yes |
| `/steward` | delegated | yes |
| `/stickers` | delegated | yes |
| `/subtask` | delegated | yes |
| `/superpowers:brainstorming` | delegated | no |
| `/superpowers:diagnosing-superpowers` | delegated | no |
| `/superpowers:dispatching-parallel-agents` | delegated | no |
| `/superpowers:executing-plans` | delegated | no |
| `/superpowers:finishing-a-development-branch` | delegated | no |
| `/superpowers:receiving-code-review` | delegated | no |
| `/superpowers:requesting-code-review` | delegated | no |
| `/superpowers:subagent-driven-development` | delegated | no |
| `/superpowers:systematic-debugging` | delegated | no |
| `/superpowers:test-driven-development` | delegated | no |
| `/superpowers:using-git-worktrees` | delegated | no |
| `/superpowers:using-superpowers` | delegated | no |
| `/superpowers:verification-before-completion` | delegated | no |
| `/superpowers:writing-plans` | delegated | no |
| `/superpowers:writing-skills` | delegated | no |
| `/tasks` | delegated | yes |
| `/team-onboarding` | delegated | yes |
| `/teleport` | delegated | yes |
| `/terminal-setup` | delegated | yes |
| `/theme` | delegated | yes |
| `/tui` | delegated | yes |
| `/ultrareview` | delegated | yes |
| `/update-config` | delegated | yes |
| `/upgrade` | delegated | yes |
| `/usage` | delegated | yes |
| `/usage-credits` | delegated | yes |
| `/verify` | delegated | yes |
| `/voice` | delegated | yes |
| `/web-setup` | delegated | yes |
| `/whiteboard` | delegated | yes |
| `/xlsx` | delegated | no |

## Bugs fixed in 0.3.0

| Defect in 0.2.0 | Fix | Test |
|---|---|---|
| Ctrl+C did nothing while a permission question or the session picker was open | cancels the turn / closes the picker | `tui::tests` |
| A `y` typed as the question appeared approved it | `y` is ignored for 600 ms | `tui::tests` |
| Up/Down discarded the unsent draft | draft is restored | `tui::tests` |
| `/claude` opened an unrestricted client whatever the boundary | goes through `forge`, so your choice applies | code path only |
| A daemon from an older build kept serving after an install | replaced when no turn is running | live, temporary state directory |

## Not done

- The native client was not rebuilt to match Claude Code; it is the lightweight option now.
- Automatic per-prompt model routing and dependency-aware note injection run only in the native
  client. The standard client uses your model setting (`opusplan`) and your AutoRouter hooks.
- No QR, status or session list of Forge's own: Claude Code shows them.
