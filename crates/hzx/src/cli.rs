use crate::config::profile::SecretStore;
use crate::error::{HzxError, Result};
use crate::wait::cond::StreamSelect;
use crate::wait::engine::EmitMode;
use clap::{Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use std::path::PathBuf;
use std::time::Duration;

const ROOT_AFTER_HELP: &str = "\
Examples:
  hzx auth login
  hzx spaces
  hzx exec --space <id> 'pwd && ls -la'
  hzx wait --space <id> --until-regex 'done' -- 'job status j-123'

New to Horizon or hzx (human or agent)? Run `hzx guide`.";

#[derive(Debug, Parser)]
#[command(
    name = "hzx",
    version,
    about = "Horizon execute — drive Horizon spaces through a user's MCP API token",
    after_help = ROOT_AFTER_HELP,
    disable_version_flag = false
)]
pub struct Cli {
    /// Profile name from config.toml [env: HZX_PROFILE]
    #[arg(long, global = true, value_name = "NAME")]
    pub profile: Option<String>,

    /// Horizon server origin URL [env: HZX_ORIGIN]
    #[arg(long, global = true, value_name = "URL")]
    pub origin: Option<String>,

    /// Target space ID or name [env: HZX_SPACE]
    #[arg(long, global = true, value_name = "ID|NAME")]
    pub space: Option<String>,

    /// Named shell session to persist cwd/env [env: HZX_SESSION]
    #[arg(long, global = true, value_name = "NAME")]
    pub session: Option<String>,

    /// Emit machine-readable JSON output [env: HZX_OUTPUT=json]
    #[arg(long)]
    pub json: bool,

    /// Per-request HTTP timeout (e.g. 30s, 2m)
    #[arg(long, value_name = "DUR")]
    pub timeout: Option<String>,

    /// Print redacted HTTP/MCP debug trace to stderr
    #[arg(long, global = true)]
    pub debug: bool,

    /// Suppress non-error hzx diagnostics on stderr
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Disable ANSI color output
    #[arg(long, global = true)]
    pub no_color: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Args, Default)]
pub struct JsonFlag {
    /// Emit machine-readable JSON output [env: HZX_OUTPUT=json]
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args, Default)]
pub struct TimeoutFlag {
    /// Per-request HTTP timeout (e.g. 30s, 2m)
    #[arg(long, value_name = "DUR")]
    pub timeout: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print the Horizon & hzx guide (for humans and external agents)
    #[command(after_help = "\
Examples:
  hzx guide
  hzx guide --server
  hzx guide --skill > ~/.claude/skills/hzx/SKILL.md")]
    Guide {
        /// Fetch and print the server's remote-agent guide verbatim (plus hzx notes)
        #[arg(long)]
        server: bool,

        /// Emit the embedded guide with SKILL.md YAML frontmatter
        #[arg(long, conflicts_with = "server")]
        skill: bool,

        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },

    /// Authenticate with Horizon and inspect token status
    #[command(after_help = "\
Examples:
  hzx auth login
  op read 'op://Private/Horizon/token' | hzx auth login --profile work
  hzx auth status")]
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },

    /// Manage named configuration profiles
    #[command(after_help = "\
Examples:
  hzx profile list
  hzx profile show work
  hzx profile use work")]
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },

    /// Inspect resolved configuration settings and their sources
    #[command(after_help = "\
Examples:
  hzx config show
  hzx config show --sources
  hzx config show --sources --json")]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// List accessible Horizon spaces
    #[command(after_help = "\
Examples:
  hzx spaces
  hzx spaces --json")]
    Spaces {
        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },

    /// List and read Horizon platform skills
    #[command(after_help = "\
Examples:
  hzx skills list
  hzx skills list --kind playbook
  hzx skills read using-threads
  hzx skills read horizon-api --file reference/api.md")]
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },

    /// Execute a bash command in a Horizon space
    #[command(after_help = "\
Examples:
  hzx exec --space <id> 'pwd && ls'
  hzx exec --session agent-1 'cd /workspace/home && FOO=bar'
  hzx exec --stdin -- 'threads message t-0lpmzm' < msg.txt
  hzx exec --json 'echo hello'")]
    Exec(ExecArgs),

    /// Poll a command until a condition matches or new lines/records appear
    #[command(after_help = "\
Examples:
  hzx wait --until-regex '(?m)^(completed|failed)\\b' -- 'job status j-123'
  hzx wait --records '^  \\d{4}-\\d\\d-\\d\\dT[\\d:.]+Z  ' \\
           --match '(?m)^  \\S+  \\S+  message$' --exclude '(?m)^  \\S+  mcp:' \\
           --cursor t-0lpmzm -- 'threads show t-0lpmzm --full'
  hzx wait --new-lines --emit stream --count 3 -- 'cat /workspace/home/log.txt'")]
    Wait(WaitArgs),

    /// Manage local named shell sessions
    #[command(after_help = "\
Examples:
  hzx session list
  hzx session show my-agent
  hzx session show my-agent --values
  hzx session rm my-agent")]
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },

    /// Manage persisted wait cursors
    #[command(
        alias = "cursor",
        after_help = "\
Examples:
  hzx cursors list
  hzx cursors rm t-0lpmzm"
    )]
    Cursors {
        #[command(subcommand)]
        command: CursorsCommand,
    },

    /// Raw MCP tool escape hatch (no automatic retries)
    #[command(after_help = "\
Examples:
  hzx tools call list_spaces
  hzx tools call read_skill --json '{\"name\":\"using-threads\"}'
  hzx --json tools call list_skills")]
    Tools {
        #[command(subcommand)]
        command: ToolsCommand,
    },

    /// Check connectivity, auth, server version, MCP tools, and OAuth status
    #[command(after_help = "\
Examples:
  hzx doctor
  hzx doctor --space <id> --json")]
    Doctor {
        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },

    /// Print hzx version information
    Version {
        #[command(flatten)]
        json: JsonFlag,
    },

    /// Generate shell completion scripts
    #[command(after_help = "\
Examples:
  hzx completions zsh > ~/.zfunc/_hzx
  hzx completions bash > /etc/bash_completion.d/hzx")]
    Completions {
        /// Target shell
        shell: Shell,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StoreArg {
    Keychain,
    File,
}

impl From<StoreArg> for SecretStore {
    fn from(v: StoreArg) -> Self {
        match v {
            StoreArg::Keychain => SecretStore::Keychain,
            StoreArg::File => SecretStore::File,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Store and validate a Horizon user API token (reads from no-echo TTY prompt or stdin)
    Login {
        /// Credential storage backend (macOS defaults to keychain, Linux to file)
        #[arg(long, value_enum)]
        store: Option<StoreArg>,

        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },
    /// Remove the stored token for the active profile
    Logout {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Validate the active token and show its source and accessible spaces
    Status {
        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// Add a profile to config.toml without logging in
    #[command(
        after_help = "Example:\n  hzx profile add staging --origin https://staging.example.com --space sp_123"
    )]
    Add {
        name: String,
        /// Overwrite an existing profile
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// List configured profiles
    List {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Show settings for a profile (defaults to active profile)
    Show {
        name: Option<String>,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Set the default profile in config.toml
    Use {
        name: String,
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Show resolved settings
    Show {
        /// Display which configuration layer provided each value
        #[arg(long)]
        sources: bool,
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SkillKindArg {
    Manual,
    Playbook,
}

impl SkillKindArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Playbook => "playbook",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    /// List platform skills
    List {
        /// Filter by skill kind
        #[arg(long, value_enum)]
        kind: Option<SkillKindArg>,
        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },
    /// Read a skill or one of its supporting files
    Read {
        /// Skill name (see `hzx skills list`)
        name: String,
        /// Relative path to a supporting file inside the skill directory
        #[arg(long, value_name = "RELPATH")]
        file: Option<String>,
        /// Read from `/skills/local` instead of `/skills/core`
        #[arg(long)]
        local: bool,
        #[command(flatten)]
        json: JsonFlag,
        #[command(flatten)]
        timeout: TimeoutFlag,
    },
}

#[derive(Debug, Args)]
pub struct ExecArgs {
    /// Read the bash script to execute from a local file
    #[arg(short = 'f', long = "file", value_name = "SCRIPT")]
    pub file: Option<PathBuf>,

    /// Feed local stdin to the remote command via a single-quoted heredoc
    #[arg(long, conflicts_with = "stdin_file")]
    pub stdin: bool,

    /// Feed a local file's contents to the remote command via a single-quoted heredoc
    #[arg(long, value_name = "PATH")]
    pub stdin_file: Option<PathBuf>,

    /// Working directory for this execution
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<String>,

    /// Set environment variable(s) for this execution (repeatable, KEY=VALUE)
    #[arg(long = "env", value_name = "K=V")]
    pub env_vars: Vec<String>,

    #[command(flatten)]
    pub json: JsonFlag,

    #[command(flatten)]
    pub timeout: TimeoutFlag,

    /// Command to run remotely (or `-` / omitted to read command from stdin)
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StreamArg {
    Stdout,
    Stderr,
    Both,
}

impl From<StreamArg> for StreamSelect {
    fn from(s: StreamArg) -> Self {
        match s {
            StreamArg::Stdout => StreamSelect::Stdout,
            StreamArg::Stderr => StreamSelect::Stderr,
            StreamArg::Both => StreamSelect::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum EmitArg {
    First,
    Stream,
}

impl From<EmitArg> for EmitMode {
    fn from(e: EmitArg) -> Self {
        match e {
            EmitArg::First => EmitMode::First,
            EmitArg::Stream => EmitMode::Stream,
        }
    }
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    /// Polling interval (default 10s, minimum 2s)
    #[arg(long, default_value = "10s", value_name = "DUR")]
    pub interval: String,

    /// Total wait timeout (default 10m; 0 disables timeout)
    #[arg(long, default_value = "10m", value_name = "DUR")]
    pub timeout: String,

    /// Random jitter percentage applied to interval (default 10%)
    #[arg(long, default_value = "10%", value_name = "PCT")]
    pub jitter: String,

    /// Match when remote exit code equals N
    #[arg(long, value_name = "N")]
    pub until_exit: Option<i32>,

    /// Match when chosen stream matches regex
    #[arg(long, value_name = "RE")]
    pub until_regex: Option<String>,

    /// Match when stdout JSON evaluates to truthy under jq expression
    #[arg(long, value_name = "EXPR")]
    pub until_jq: Option<String>,

    /// Match when chosen stream hash differs from baseline
    #[arg(long)]
    pub until_change: bool,

    /// Match when new lines appear (multiset diff against baseline)
    #[arg(long, conflicts_with = "records")]
    pub new_lines: bool,

    /// Split output into records starting at lines matching HEADER_RE and match on new records
    #[arg(long, value_name = "HEADER_RE")]
    pub records: Option<String>,

    /// Require new lines/records to match this regex
    #[arg(long = "match", value_name = "RE")]
    pub filter_match: Option<String>,

    /// Exclude new lines/records matching this regex
    #[arg(long = "exclude", value_name = "RE")]
    pub filter_exclude: Option<String>,

    /// Which stream to inspect
    #[arg(long, value_enum, default_value_t = StreamArg::Stdout)]
    pub on: StreamArg,

    /// Persisted cursor name (defaults to hash of origin, space, command, mode)
    #[arg(long, value_name = "NAME", conflicts_with = "no_cursor")]
    pub cursor: Option<String>,

    /// Use an ephemeral in-memory baseline; do not read or write cursor state
    #[arg(long)]
    pub no_cursor: bool,

    /// Delete a named cursor (if no command is given, exits immediately)
    #[arg(long, value_name = "NAME")]
    pub reset_cursor: Option<String>,

    /// Emission mode: stop after first match or keep streaming batches
    #[arg(long, value_enum, default_value_t = EmitArg::First)]
    pub emit: EmitArg,

    /// Stop streaming after N matched batches
    #[arg(long, value_name = "N")]
    pub count: Option<usize>,

    /// Log transient poll failures to stderr
    #[arg(short, long)]
    pub verbose: bool,

    #[command(flatten)]
    pub json: JsonFlag,

    /// Read-only command to poll remotely
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum SessionCommand {
    /// List stored sessions
    List {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Show a session's cwd and variable names (use --values to include values)
    Show {
        name: String,
        /// Include variable values (redacted for Horizon tokens)
        #[arg(long)]
        values: bool,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Remove a named session
    Rm {
        name: String,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Remove all sessions in the current space
    Clear {
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
pub enum CursorsCommand {
    /// List stored wait cursors
    List {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Remove a stored wait cursor by name or hash key
    Rm {
        name: String,
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    /// Invoke a raw MCP tool by name (no automatic retries)
    Call {
        /// MCP tool name (e.g. list_spaces, list_skills, read_skill, exec)
        tool: String,

        /// JSON object of tool arguments (default: {})
        #[arg(long = "json", value_name = "JSON")]
        args_json: Option<String>,

        #[command(flatten)]
        timeout: TimeoutFlag,
    },
}

/// Parse a human duration string such as `0`, `500ms`, `10s`, `5m`, `1h30m`, or bare seconds.
pub fn parse_duration(input: &str) -> Result<Duration> {
    let s = input.trim();
    if s.is_empty() {
        return Err(HzxError::usage("duration must not be empty"));
    }
    if s == "0" {
        return Ok(Duration::ZERO);
    }
    if let Ok(secs) = s.parse::<u64>() {
        return Ok(Duration::from_secs(secs));
    }

    let mut total_ms: u64 = 0;
    let mut rest = s;
    let mut parsed_any = false;
    while !rest.is_empty() {
        let num_end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if num_end == 0 {
            return Err(HzxError::usage(format!("invalid duration '{input}'")));
        }
        let val: u64 = rest[..num_end]
            .parse()
            .map_err(|_| HzxError::usage(format!("invalid duration '{input}'")))?;
        rest = &rest[num_end..];

        let unit_end = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let unit = &rest[..unit_end];
        rest = &rest[unit_end..];

        let mult_ms: u64 = match unit {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            _ => {
                return Err(HzxError::usage(format!(
                    "invalid duration unit '{unit}' in '{input}'"
                )))
            }
        };
        total_ms = total_ms
            .checked_add(val.saturating_mul(mult_ms))
            .ok_or_else(|| HzxError::usage(format!("duration overflow in '{input}'")))?;
        parsed_any = true;
    }

    if !parsed_any {
        return Err(HzxError::usage(format!("invalid duration '{input}'")));
    }
    Ok(Duration::from_millis(total_ms))
}

pub fn parse_jitter_pct(input: &str) -> Result<u8> {
    let trimmed = input.trim().trim_end_matches('%');
    let pct: u8 = trimmed
        .parse()
        .map_err(|_| HzxError::usage(format!("invalid jitter percentage '{input}'")))?;
    if pct > 100 {
        return Err(HzxError::usage(format!(
            "jitter percentage must be 0..=100, got '{input}'"
        )));
    }
    Ok(pct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations_and_jitter() {
        assert_eq!(parse_duration("0").unwrap(), Duration::ZERO);
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("10s").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
        assert_eq!(parse_duration("1h30m").unwrap(), Duration::from_secs(5400));
        assert!(parse_duration("abc").is_err());

        assert_eq!(parse_jitter_pct("10%").unwrap(), 10);
        assert_eq!(parse_jitter_pct("0").unwrap(), 0);
        assert!(parse_jitter_pct("150%").is_err());
    }
}
