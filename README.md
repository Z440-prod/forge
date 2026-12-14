# Forge

A persistent, sandboxed environment around the official, unmodified Claude Code.
Personal tool: it runs your own `claude` with your own login and never reads credentials.

    forge                  open the newest session for this project, or start one
    forge run "fix X"      one prompt, printed
    forge ls / attach ID   sessions keep running when you detach
    forge capabilities     MCP servers and skills sessions may be given
    forge --help           everything else

Install: `scripts/install.sh`. Previous release: `scripts/rollback.sh`.
See docs/FORGE_HANDOVER.md for design, evidence and limits.
