# hzx

`hzx` ("horizon execute") is a single static CLI binary for driving Horizon spaces through a user's MCP API token. It is designed for both humans and external AI agents.

## Install

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/sanity-labs/horizon-hzx/releases/latest/download/hzx-installer.sh | sh
```

Or build from source (requires Rust 1.88+):

```sh
cargo install --path crates/hzx
```

To update an existing installation, run `hzx-update` (installed alongside `hzx`) or rerun the install script.

## Quick start

```sh
# 1. Authenticate with a Horizon user API token (Settings -> API tokens)
hzx auth login

# 2. List accessible spaces
hzx spaces

# 3. Read the built-in guide (works offline)
hzx guide

# 4. Run a command in a space (stateless by default)
hzx exec --space <space-id-or-name> 'pwd && ls -la'

# 5. Persist cwd and shell variables with an opt-in named session
hzx exec --space <space-id> --session my-agent 'cd /workspace/home && FOO=bar'
hzx exec --space <space-id> --session my-agent 'pwd && echo "$FOO"'
```

For CI and headless agents, set `HZX_TOKEN` (always takes precedence over stored credentials) and `HZX_SPACE`:

```sh
export HZX_TOKEN="persona_pat_..."
export HZX_SPACE="<space-id>"
hzx exec --json 'echo hello'
```

## Commands

| Command | Description |
|---|---|
| `hzx guide [--server \| --skill]` | Print the embedded Horizon & hzx guide (or the server's remote-agent guide) |
| `hzx auth login\|logout\|status` | Store, inspect, or remove a user API token |
| `hzx profile add\|list\|show\|use` | Manage named configuration profiles |
| `hzx config show [--sources]` | Inspect resolved configuration and which layer set each value |
| `hzx spaces` | List accessible Horizon spaces |
| `hzx skills list\|read` | List and read Horizon platform skills (and supporting files via `--file`) |
| `hzx exec [opts] [--] <cmd...>` | Execute a bash command in a space (stateless by default, or `--session`) |
| `hzx wait [opts] [--] <cmd...>` | Poll until exit/regex/jq/change/new-lines/records match, with persisted cursors |
| `hzx session list\|show\|rm\|clear` | Manage local named shell sessions |
| `hzx cursors list\|rm` | Manage persisted wait cursors |
| `hzx tools call <tool> [--json '{…}']` | Raw MCP tool escape hatch (no retries) |
| `hzx doctor` | Verify connectivity, auth, server version, MCP tools, and OAuth discovery |
| `hzx completions <shell>` | Generate shell completion scripts (`bash`, `zsh`, `fish`, `powershell`, `elvish`) |

## Exit codes

| Code | Meaning |
|---:|---|
| `0` | Success / `wait` matched |
| `1–255` | Remote command exit code (`exec` text mode) |
| `64` | Usage error |
| `65` | Bad input data (regex, jq, file, or payload > 1 MiB) |
| `69` | Server unavailable or unexpected response |
| `70` | Internal error |
| `75` | Outcome unknown (disconnect/timeout mid-exec, remote cancel, or session busy) |
| `77` | Authentication failed or missing |
| `78` | Configuration error |
| `79` | Not found |
| `124` | `wait` timed out |
| `130` | Interrupted |

## Other deployments

The default origin is `https://horizon.sanity.io`. To target another deployment, save a profile with `hzx auth login --profile <name> --origin <url>` (or `hzx profile add <name> --origin <url> [--space <id>]`), select it with `--profile` / `HZX_PROFILE` or `hzx profile use <name>`, or override once with `--origin` / `HZX_ORIGIN`.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## License

MIT — see [LICENSE](LICENSE).
