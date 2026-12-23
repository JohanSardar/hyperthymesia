# hx

The server archive includes the client and its agent skill. After the standard
install, the executable is at `~/.local/share/hyperthymesia/current/hx` and
`SKILL.md` is in the same folder. From source, use
`cargo build -j 4 --locked --release -p hx-cli` and `target/release/hx`.
Use the absolute path if another program already uses the name `hx`.

Run `hx connect '<one-time link>'` once, or set `HX_URL` and `HX_TOKEN`
in the process environment. The link comes from the `agent_link` action.
An existing agent login can use the environment directly. Keep the token out
of command arguments. Use a separate `HX_CONFIG` path for a second home.

For Claude Desktop, put the installed client's absolute path in the local
MCP server configuration. Replace the example path with your own.

```json
{
  "mcpServers": {
    "hyperthymesia": {
      "command": "/absolute/path/to/hx",
      "args": ["mcp"]
    }
  }
}
```

The bridge uses the same login as `hx status`. Try `hx schema health`,
`hx actions recording` or `hx --help`. See the [agent skill](../../skills/hyperthymesia/SKILL.md)
for paging, measurement units and action receipts.
