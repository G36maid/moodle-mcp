# Configuration

moodle-mcp needs exactly one thing configured: the Moodle site and token
(its _credential_). The credential comes either from environment
variables on the server process or from the file `moodle-mcp auth` writes
— every other option is an environment variable.

## Credentials: Environment or Stored File

`moodle-mcp auth` (run once, interactive) stores the credential under the
platform data directory and both the MCP server and every CLI subcommand
pick it up automatically — client configs need no secrets at all:

| Platform | File                                                        |
| -------- | ----------------------------------------------------------- |
| Linux    | `~/.local/share/moodle-mcp/credentials.json`                |
| macOS    | `~/Library/Application Support/moodle-mcp/credentials.json` |
| Windows  | `%APPDATA%\moodle-mcp\credentials.json`                     |

The file holds `{url, token, service, obtained_at}`, is written `0600`
inside a `0700` directory, and its token value is never printed back —
`moodle-mcp auth status` shows the site, your name, and the token age
with a masked tail only.

Environment variables override the file — the same order `gh` uses for
`GH_TOKEN`:

1. **Both `MOODLE_URL` and `MOODLE_TOKEN` set** — env wins entirely
   (CI, containers, multi-account setups)
2. **Neither set** — the stored credential file
3. **Exactly one set** — startup fails with a message: a token is
   site-bound, and mixing one source's URL with the other's token would
   only surface later as a baffling `invalidtoken` error
4. **No file either** — startup fails with `no credentials found — run
moodle-mcp auth`

Credential commands:

```sh
moodle-mcp auth           # interactive login; stores the credential (alias: auth login)
moodle-mcp auth status    # site, user, token age — verifies against the site
moodle-mcp auth logout    # delete the stored credential
```

`auth` accepts `--url`, `--username`, `--password`, `--service` and
`--allow-http` flags for non-interactive use, and `--output env|json`
for scripting (the default output masks the token).

## Required Variables

Only required when no credential file exists (see above):

| Variable       | Description                                                        |
| -------------- | ------------------------------------------------------------------ |
| `MOODLE_URL`   | Site base URL, no trailing slash                                   |
| `MOODLE_TOKEN` | Web service token (see [Security & Authentication](./security.md)) |

## All Variables

| Variable                      | Required | Default                | Description                                                                                                                  |
| ----------------------------- | :------: | ---------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `MOODLE_URL`                  |   ✔\*   | —                      | Site base URL, no trailing slash (\* or the stored credential file)                                                          |
| `MOODLE_TOKEN`                |   ✔\*   | —                      | Web service token (as above)                                                                                                 |
| `MOODLE_TIMEOUT_SECS`         |    —     | `60`                   | Per-request timeout; also bounds the startup timezone lookup                                                                 |
| `MOODLE_TIMEZONE`             |    —     | auto / `UTC`           | IANA name (`Asia/Taipei`) for rendering timestamps. The default detects the zone Moodle uses for you and falls back to `UTC` |
| `MOODLE_ALLOW_EXTERNAL_FETCH` |    —     | off                    | Lets `fetch_file`/`download_file` fetch URLs outside the configured site (off: only same-site Moodle file URLs)              |
| `MOODLE_ALLOW_HTTP`           |    —     | off                    | `true` allows a plain-http `MOODLE_URL` — otherwise http is rejected to protect the token. Loopback hosts are always exempt  |
| `MOODLE_READ_ONLY`            |    —     | off                    | `true` hides all write/upload tools from the tool list — read-only LLM access                                                |
| `MOODLE_ENABLE_WS_FUNCTION`   |    —     | off                    | `true` exposes the `call_ws_function` escape hatch — any web-service function your token allows, including writes            |
| `MOODLE_DISABLE_TOOLS`        |    —     | —                      | Comma-separated tool names to hide on top (e.g. `send_message,upload_file`); unknown names warn at startup                   |
| `MOODLE_LOG_LEVEL`            |    —     | `info`                 | Log verbosity: `error`/`warn`/`info`/`debug`/`trace`. `trace` logs response-body snippets — avoid on shared machines         |
| `MOODLE_UA`                   |    —     | `moodle-mcp/{version}` | User-Agent override for institutional-filtering edge cases                                                                   |
| `RUST_LOG`                    |    —     | `info`                 | Advanced log filter override (logs go to stderr; stdout is the MCP stream)                                                   |

Boolean switches accept `true`/`false` — also `1`/`0`, `yes`/`no`,
`on`/`off`, case-insensitive. Any other value fails at startup with the
correct spelling, so a typo can never silently disable a safety switch.

## Read-Only Mode

Set `MOODLE_READ_ONLY=true` to hide every write and upload tool
(`create_forum_discussion`, `reply_to_discussion`, `submit_assignment`,
`send_message`, `upload_file`, `call_ws_function`). The agent can still read
everything your token can see, but nothing you say can make it post.

To hide individual tools while keeping the rest writable, list them in
`MOODLE_DISABLE_TOOLS`:

```sh
MOODLE_DISABLE_TOOLS=send_message,upload_file
```

> **Tip:** For a shared or classroom machine, `MOODLE_READ_ONLY=true` plus
> `MOODLE_LOG_LEVEL=warn` keeps the agent useful and the logs quiet.

## The Escape Hatch

`call_ws_function` can invoke any of the ~350 web-service functions your
token allows — including writes — so the escape hatch pair is not on the
default tool list. Opt in when the 20 curated tools are not enough:

```sh
MOODLE_ENABLE_WS_FUNCTION=true
```

Every call still passes through your client's confirmation for destructive
tools, and `MOODLE_READ_ONLY` hides `call_ws_function` again regardless of
this setting. The opt-in covers `list_ws_functions` too — a discovery tool
whose calls cannot be executed would just dead-end the agent — but being
read-only, it survives when `MOODLE_READ_ONLY` and this setting are both
on.

## Timeouts and Timezones

`MOODLE_TIMEOUT_SECS` bounds each API request and the startup timezone
lookup. A value that is not a number of seconds (or is `0`) fails at
startup — the same rule the boolean switches follow, so a typo can never
silently shorten every timeout to nothing. File downloads stream to disk
and use a read timeout instead of a total timeout, so large files finish
while stalled connections still die.

By default timestamps render in the timezone Moodle itself uses for you:
the site's forced timezone, then your profile timezone if the site shows
it, then the site default (the site-level values need Moodle 4.2+), and
`UTC` otherwise. Set `MOODLE_TIMEZONE` to an IANA name to override
detection.

## Example: Read-Only Server for Claude Code

With a stored credential the config carries no secrets — flags only:

```json
{
  "mcpServers": {
    "moodle": {
      "command": "/path/to/moodle-mcp",
      "env": {
        "MOODLE_READ_ONLY": "true"
      }
    }
  }
}
```

Add `MOODLE_URL`/`MOODLE_TOKEN` to the env block instead of the file when
you prefer env (CI, containers, a second account) — env always wins.

## Example: Codex

`~/.codex/config.toml` — one file shared by the Codex CLI, the ChatGPT
desktop app, and the IDE extension — or `.codex/config.toml` for a single
trusted project:

```toml
[mcp_servers.moodle]
command = "/path/to/moodle-mcp"
```

````

## Example: OpenCode

`opencode.json` (project) or `~/.config/opencode/opencode.json` (global):

```json
{
  "mcp": {
    "moodle": {
      "type": "local",
      "command": ["/path/to/moodle-mcp"]
    }
  }
}
````

## Example: pi

`.pi/mcp.json` (project) or `~/.pi/agent/mcp.json` (global):

```json
{
  "mcpServers": {
    "moodle": {
      "command": "/path/to/moodle-mcp"
    }
  }
}
```

Or register it from the terminal:

```sh
pi mcp add moodle -- /path/to/moodle-mcp
```

The command writes the user-level config by default; add `-l` to write the
project file instead. Run `/reload` inside pi after editing either file
outside a session.

> **Note:** a config that does carry `MOODLE_TOKEN` (the env path) must
> stay out of version control — never commit tokens.
