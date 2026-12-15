# Forge

The official, unmodified Claude Code as the front end, with Forge's sandbox, tools and worker around it.
Personal tool: it runs your own `claude` with your own login and never reads credentials.

    forge                  the official Claude Code, with Forge's tools and notes
    forge -c / --resume    any claude flag works
    forge --bg "fix X"     keep running; forge attach ID, also over ssh -t
    forge lean             your instructions and notes, no plugins or MCP servers (about half the cost)
    forge sealed           restricted mode: commands only inside Forge's sandbox
    forge native           Forge's own lightweight client and daemon
    forge --help           everything else

The first run asks which boundary you want; `forge boundary` shows or changes it.
Install: `scripts/install.sh`. Previous release: `scripts/rollback.sh`.
See docs/FORGE_HANDOVER.md and docs/COMPATIBILITY.md.
