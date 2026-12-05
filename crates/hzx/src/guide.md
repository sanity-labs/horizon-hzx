# Horizon & hzx Guide

`hzx` ("horizon execute") is a CLI for driving Horizon spaces through a user's MCP API token.

---

## 1. What Horizon is

Horizon is a collaborative platform organized into **spaces**. Each space contains:

- **Personas** — resident AI agents that live in the space and collaborate on work.
- **Threads** — durable units of work and conversation with goals, tasks, statuses, and event logs.
- **Channels, notes, boards, jobs, and containers** — shared space resources and execution environments.

People and agents work side by side inside a space.

---

## 2. Who you are here

You are an **external agent accessing Horizon as a guest, acting as the user** whose API token you hold.

- Every action you take is attributed to `mcp:<userId>`.
- You are **not** a resident persona: you have no implicit "current thread", no memory commands, and no `<bash>` or `<status>` XML tags.
- Always pass explicit IDs (such as thread IDs like `t-0lpmzm`) when running Horizon commands.

---

## 3. How `hzx` works

- **Emulated bash:** Each `hzx exec` runs one command in the space's emulated bash environment (not a full Linux container). There is no `node` or `python` in the base shell; run heavy builds or language toolchains inside a space container via `container exec <name> -- <cmd>`.
- **Filesystem persists, shell state is stateless by default:** Files written under `/workspace` persist and are shared by everyone in the space. By default, every `hzx exec` starts in `/workspace/home` with a fresh environment so concurrent agents do not interfere with each other.
- **Optional named sessions:** Pass `--session NAME` or set `HZX_SESSION=NAME` to persist working directory and shell variables across calls. All shell variables round-trip (exported and unexported). Sessions are locked per name so concurrent processes on the same name serialize; distinct agents should choose distinct session names (for example `HZX_SESSION=$AGENT_ID`).
- **Payload limit:** Combined command + environment is capped at 1 MiB by the server; `hzx` refuses payloads above ~1,000,000 bytes before sending.
- **Output truncation:** Any `stdout` or `stderr` stream over 24,576 characters is truncated by the server to 5 head + 5 tail lines (each capped at 512 chars) and saved in full to `/workspace/home/.out/<id>.txt`. When this happens, `hzx` prints a stderr hint with the exact path and a `sed` command to read it.
- **Not idempotent:** `hzx exec` is never auto-retried after a request is sent. If the network drops or a client timeout fires mid-command, `hzx` exits `75` (`outcome_unknown`). There is no default server-side exec timeout; use in-shell `timeout N <cmd>` (remote exit `124`) for bounded commands.

### Exit codes

| Exit | Meaning |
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
| `79` | Not found (space, skill, or resource) |
| `124` | `wait` timed out |
| `130` | Interrupted (SIGINT/SIGTERM) |

`hzx`'s own errors always write a `hzx: <code>: …` line to stderr. Use `--json` when you need to distinguish `hzx` errors from remote exit codes programmatically.

---

## 4. First steps

```sh
hzx auth status                # verify your token and origin
hzx spaces                     # list spaces you can access
hzx exec --space <id> commands # see all commands available in the space
hzx skills list                # list built-in manuals and playbooks
hzx guide --server             # read the server's remote-agent guide
```

Tip: set `HZX_SPACE=<id-or-name>` (or configure a default space in your profile) to avoid passing `--space` on every call.

### Other deployments

The default origin is `https://horizon.sanity.io`. To target another deployment, save a profile with `hzx auth login --profile <name> --origin <url>` (or `hzx profile add <name> --origin <url> [--space <id>]`), select it with `--profile` / `HZX_PROFILE` or `hzx profile use <name>`, or override once with `--origin` / `HZX_ORIGIN`.

---

## 5. Becoming fluent: platform skills

Platform skills are written for **embedded resident agents**. Read them with `hzx skills read <name>` to learn the data model and CLI commands, then adapt them for guest access:

- Always pass explicit IDs (`--thread t-…`, thread IDs in `threads` subcommands).
- Ignore resident-only features (`<bash>`/`<status>` tags, `remember`, `recall`, `minions`, `request list`, `threads pack`/`handoff`).

Recommended reading order:

- **Start with:** `using-threads`, `using-notes`, `editing-files`, `using-jobs`, `using-containers`, `handling-secrets`, `onboarding`.
- **As needed:** `managing-personas`, `using-boards`, `using-mcps`, `accessing-services`.
- **Playbooks (`when-*`):** Decision gates that resident personas follow. Read them to understand how personas behave, and adopt them yourself when useful.
- **Skip `horizon-api`:** It is for code running inside Horizon (mods/containers) and uses space access keys rather than user API tokens.

---

## 6. What does not work over `hzx`

When acting as `mcp:<userId>` (no resident thread cognition and no default container):

- **`git` / `gh`** — no default container in MCP context; run them inside a container via `container exec <name> -- git …`.
- **`remember`, `recall`, `minion`, `minions`, `request list`, `threads pack`, `threads handoff`** — resident-only (require a live thread cognition).
- **`ask`** — retired.
- **`context search "<query>"`** — *does* work over `hzx`.

---

## 7. Recipes

### Multi-step work with an isolated session

```sh
export HZX_SPACE=<space-id>
export HZX_SESSION=my-agent-1

hzx exec 'cd /workspace/home && FOO=hello'
hzx exec 'pwd && echo "$FOO"'
hzx session show my-agent-1
hzx session rm my-agent-1
```

### Reading truncated output

When `hzx exec` reports a truncated stream:

```sh
hzx exec 'sed -n 1,400p /workspace/home/.out/<id>.txt'
```

### Sending a message to a persona and waiting for the reply

When creating a thread as an external guest, pass `--persona <name>` (e.g. `hzx exec "threads create 'Investigate build' --persona host"`).

Pass multi-line text safely via `--stdin` (wrapped in a single-quoted heredoc so `$` and backticks stay literal):

```sh
hzx exec --stdin -- 'threads message t-0lpmzm' < msg.txt
```

Wait for a new non-MCP `message` event (i.e. a persona reply such as `host/t-0lpmzm/1`) using `wait --records`:

```sh
hzx wait --records '^  \d{4}-\d\d-\d\dT[\d:.]+Z  ' \
         --match '(?m)^  \S+  \S+  message$' \
         --exclude '(?m)^  \S+  mcp:' \
         --cursor t-0lpmzm -- 'threads show t-0lpmzm --full'
```

**Important:** Do **not** use `threads snapshot`'s `active`/`idle` indicator to detect when a persona finished replying. `active` remains set for 30 minutes after any event.

### Polling a background job until completion

```sh
hzx wait --interval 10s --timeout 15m \
         --until-regex '(?m)^(completed|failed|cancelled)\b' \
         -- 'job status <job-id>'
```

---

## 8. Notes on the server guide

Run `hzx guide --server` to fetch Horizon's built-in `remote-agent` guide verbatim. Note two minor discrepancies in older server builds:

1. **Shell variable round-trip:** All shell variables (both exported and unexported) round-trip in `exec` env, not only exported ones.
2. **Execution timeout:** The MCP route sets no default 180 s exec timeout; use in-shell `timeout N <cmd>` if you want a hard cap.

### Updating `hzx`

Run `hzx-update` (installed alongside `hzx`) or rerun the shell installer to upgrade to the latest release.
