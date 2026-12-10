# Connect an MCP client

Lantern Film uses a local stdio child process. Build it with `cargo build --locked -p lantern-film-cli` and
use the absolute path to `target/debug/lantern-film-cli.exe` on Windows or `target/debug/lantern-film-cli`
on macOS and Linux. Substitute `release` for `debug` if you build with `--release`.

Pass both `--automation-read-root` and `--automation-write-root`. Use the same existing project
directory for both, or choose an existing output directory inside it as the write root. Relative
media and output paths resolve from the read root. The server rejects paths outside the roots
and refuses symbolic links, hard-linked files, Windows junctions and other reparse points in
project paths.

`--demo` opens a fresh example in each client process. Use `--project <path.fcproj>` to open your
own project, and save it explicitly through `file.saveAs`. A saved project can reference media
outside the selected folder, which remains offline in this session.

## Codex

Add the following to `.codex/config.toml` in a trusted project. Use forward slashes for Windows
paths in TOML.

```toml
[mcp_servers.lantern-film-headless]
command = "C:/path/to/lantern-film-cli.exe"
args = ["mcp", "--demo", "--automation-read-root", "C:/path/to/project", "--automation-write-root", "C:/path/to/project"]
startup_timeout_sec = 20
tool_timeout_sec = 300
```

Use `codex mcp list` to confirm the entry was loaded. Use `/mcp` in a Codex session to see its tools.

## Claude Code

The repository's `.mcp.json` supplies a project-scoped entry. Set `LANTERN_FILM_MCP_EXECUTABLE` in
Claude Code's launch environment if your binary is outside `target/debug`. Alternatively, from
another project, register the absolute executable there. On Windows, invoke the native
`claude.exe` if a PowerShell shim consumes the argument separator.

```text
claude mcp add --scope project lantern-film-headless -- <absolute-executable> mcp --demo --automation-read-root <project-dir> --automation-write-root <project-dir>
claude mcp list
```

Claude Code may ask you to approve the project MCP before using it in a chat.

## Antigravity and Gemini CLI

Merge the entry below into `.agents/mcp_config.json` for Antigravity or
`.gemini/settings.json` for Gemini CLI. Preserve other entries if the file already exists.

```json
{
  "mcpServers": {
    "lantern-film-headless": {
      "command": "C:/path/to/lantern-film-cli.exe",
      "args": ["mcp", "--demo", "--automation-read-root", "C:/path/to/project", "--automation-write-root", "C:/path/to/project"]
    }
  }
}
```

Check the server in Antigravity with `agy mcp list` or `/mcp`. In Gemini CLI use `gemini mcp list`
from a trusted project. These are local client configurations. Hosted Gemini and cloud MCP
connectors do not start the local stdio process.

## Project access and APIs

The scoped command list includes project open and save, media and caption imports, timeline edits,
preview renders, and software H.264 MP4 export. Native ingest, user presets, raw UI controls, and
other commands that can access files outside the scoped services are unavailable through MCP.
Use `captions.import` for subtitle files. Create output subdirectories before exporting to them.

The MCP entry point rejects `--bridge` because the desktop app runs with a separate filesystem
context. The [control protocol](control-protocol.md#desktop-control-channel) remains available to
trusted local clients of the desktop app. The browser build has its own
[JavaScript API](web.md#windowlantern-film-the-agent--test-api).

The Lantern Film MCP server and CLI make no calls to model APIs. For a model API integration, an
application can act as a local stdio client and forward tool calls to Lantern Film. A provider's hosted
HTTP MCP connector needs a separately deployed MCP server. The desktop TCP channel uses a
different protocol and should stay on loopback. Project scoping applies to agent commands in
Lantern Film. Run the process under OS isolation if other local processes can modify the project
directory concurrently. See the API references for
[OpenAI Responses](https://developers.openai.com/api/docs/guides/tools-connectors-mcp),
[Claude Messages](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector) and
[Gemini function calling](https://ai.google.dev/gemini-api/docs/function-calling).

## Verify the workflow

1. Run `doc_inspect` and confirm the demo project appears.
2. List commands with `command_list` and `{"filter":"vertical"}`.
3. In the demo, call `command_run` with `{"id":"file.newVerticalSequence","params":{"name":"MCP test"}}`.
4. Call `sequence_inspect` and check that width and height are 1080 and 1920.

The inspection tools return structured JSON and text. Frame preview tools return PNG content.
