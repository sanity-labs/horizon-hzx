use clap::{CommandFactory, Parser};
use clap_complete::generate;
use hzx::cli::{
    parse_duration, parse_jitter_pct, AuthCommand, Cli, Command, ConfigCommand, CursorsCommand,
    EmitArg, ExecArgs, ProfileCommand, SessionCommand, SkillsCommand, ToolsCommand, WaitArgs,
};
use hzx::config::layers::{CliFlagsLayer, EnvLayer, OutputFormat, ResolvedConfig};
use hzx::config::load_resolved;
use hzx::config::profile::{ConfigFile, ProfileConfig};
use hzx::error::{HzxError, Result};
use hzx::horizon::exec::{
    make_truncation_hint, parse_truncation_path, run_exec, wrap_with_heredoc, ExecResult,
};
use hzx::horizon::guide::{embedded_guide_as_skill, read_server_guide, EMBEDDED_GUIDE};
use hzx::horizon::skills::{list_skills, read_skill, read_skill_supporting_file};
use hzx::horizon::spaces::{list_spaces, resolve_space_id, save_spaces_cache};
use hzx::mcp::client::{map_tool_is_error, CallOptions, McpClient, RetryPolicy};
use hzx::output::Output;
use hzx::secret::redact::{install_panic_hook, redact, token_random_prefix};
use hzx::secret::{default_store, delete_token, resolve_token, store_token, ResolvedToken};
use hzx::state::cursor::{default_cursor_key, list_cursors, remove_cursor};
use hzx::state::paths::{validate_segment, AppPaths};
use hzx::state::session::{
    clear_sessions_in_space, list_sessions, load_session, lock_session, remove_session,
    save_session, SessionState,
};
use hzx::wait::clock::{install_ctrlc_flag, SystemClock};
use hzx::wait::cond::{compile_regex, CompiledJq, WaitConditions};
use hzx::wait::engine::{run_wait_loop, EmitMode, WaitConfig, WaitOutcome, MIN_INTERVAL};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    install_panic_hook();

    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                e.exit();
            }
            let (want_json, want_jsonl) = detect_json_mode_from_raw_args();
            let raw_msg = e.to_string();
            let clean_msg = raw_msg
                .strip_prefix("error: ")
                .unwrap_or(&raw_msg)
                .trim()
                .to_string();
            let err = HzxError::usage(clean_msg);
            Output::new(want_json, false, false)
                .with_jsonl(want_jsonl)
                .error(&err);
            return ExitCode::from(err.exit_code() as u8);
        }
    };
    let Some(cmd) = cli.command else {
        let mut c = Cli::command();
        let _ = c.print_help();
        return ExitCode::SUCCESS;
    };

    let sub_json = command_has_json(&cmd);
    let is_stream = matches!(&cmd, Command::Wait(w) if matches!(w.emit, EmitArg::Stream));
    let env_json = std::env::var("HZX_OUTPUT")
        .map(|v| v.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    let early_json = cli.json || sub_json || env_json;

    let paths = match AppPaths::discover() {
        Ok(p) => p,
        Err(err) => {
            Output::new(early_json, cli.quiet, cli.no_color)
                .with_jsonl(is_stream)
                .error(&err);
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    let cli_layer = CliFlagsLayer {
        profile: cli.profile.clone(),
        origin: cli.origin.clone(),
        space: cli.space.clone(),
        session: cli.session.clone(),
        json: cli.json || sub_json,
    };
    let env_layer = EnvLayer::from_env();

    let (config_file, resolved) = match load_resolved(cli_layer, env_layer, &paths) {
        Ok(v) => v,
        Err(err) => {
            Output::new(early_json, cli.quiet, cli.no_color)
                .with_jsonl(is_stream)
                .error(&err);
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    let output = Output::new(
        resolved.output.value == OutputFormat::Json,
        cli.quiet,
        cli.no_color,
    )
    .with_jsonl(is_stream);

    let root_timeout = match cli.timeout.as_deref().map(parse_duration).transpose() {
        Ok(t) => t,
        Err(err) => {
            output.error(&err);
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    let ctx = AppCtx {
        paths,
        config_file,
        resolved,
        output,
        debug: cli.debug,
        root_timeout,
    };

    match dispatch(cmd, ctx) {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            output.error(&err);
            ExitCode::from(err.exit_code() as u8)
        }
    }
}

fn detect_json_mode_from_raw_args() -> (bool, bool) {
    let mut want_json = std::env::var("HZX_OUTPUT")
        .map(|v| v.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    let mut want_jsonl = false;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut saw_tools = false;
    let mut saw_tools_call = false;
    let mut saw_wait = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            break;
        }
        if !a.starts_with('-') {
            if !saw_tools && !saw_wait {
                if a == "tools" {
                    saw_tools = true;
                } else if a == "wait" {
                    saw_wait = true;
                }
            } else if saw_tools && !saw_tools_call && a == "call" {
                saw_tools_call = true;
            }
        } else if a == "--json" {
            if !saw_tools_call {
                want_json = true;
            }
        } else if saw_wait && a == "--emit=stream" {
            want_jsonl = true;
        } else if saw_wait && a == "--emit" && args.get(i + 1).map(String::as_str) == Some("stream")
        {
            want_jsonl = true;
            i += 1;
        }
        i += 1;
    }

    (want_json, want_jsonl)
}

struct AppCtx {
    paths: AppPaths,
    config_file: ConfigFile,
    resolved: ResolvedConfig,
    output: Output,
    debug: bool,
    root_timeout: Option<Duration>,
}

impl AppCtx {
    fn active_profile_cfg(&self) -> Option<&ProfileConfig> {
        self.config_file.profiles.get(&self.resolved.profile.value)
    }

    fn resolve_token(&self) -> Result<ResolvedToken> {
        resolve_token(
            self.resolved.env_token.as_deref(),
            &self.resolved.profile.value,
            self.active_profile_cfg(),
            &self.paths,
        )
    }

    fn client(&self) -> Result<(McpClient, ResolvedToken)> {
        let tok = self.resolve_token()?;
        let client = McpClient::new(&self.resolved.origin.value, &tok.value, self.debug);
        Ok((client, tok))
    }

    fn effective_timeout(&self, sub_timeout: Option<&str>) -> Result<Option<Duration>> {
        match sub_timeout {
            Some(s) => Ok(Some(parse_duration(s)?)),
            None => Ok(self.root_timeout),
        }
    }

    fn require_space_id(&self, client: &McpClient, timeout: Option<Duration>) -> Result<String> {
        let raw_space = self
            .resolved
            .space
            .as_ref()
            .map(|s| s.value.as_str())
            .ok_or_else(|| {
                HzxError::usage("no space specified")
                    .with_hint("Pass `--space <id|name>`, set `HZX_SPACE`, or run `hzx spaces` to list available spaces.")
            })?;
        resolve_space_id(
            raw_space,
            client,
            &self.paths,
            &self.resolved.profile.value,
            timeout,
        )
    }

    fn optional_space_id(
        &self,
        client: &McpClient,
        timeout: Option<Duration>,
    ) -> Result<Option<String>> {
        match self.resolved.space.as_ref() {
            Some(s) => Ok(Some(resolve_space_id(
                &s.value,
                client,
                &self.paths,
                &self.resolved.profile.value,
                timeout,
            )?)),
            None => Ok(None),
        }
    }
}

fn command_has_json(cmd: &Command) -> bool {
    match cmd {
        Command::Guide { json, .. }
        | Command::Spaces { json, .. }
        | Command::Doctor { json, .. }
        | Command::Version { json } => json.json,
        Command::Exec(args) => args.json.json,
        Command::Wait(args) => args.json.json,
        Command::Auth { command } => match command {
            AuthCommand::Login { json, .. }
            | AuthCommand::Logout { json }
            | AuthCommand::Status { json, .. } => json.json,
        },
        Command::Profile { command } => match command {
            ProfileCommand::Add { json, .. }
            | ProfileCommand::List { json }
            | ProfileCommand::Show { json, .. }
            | ProfileCommand::Use { json, .. } => json.json,
        },
        Command::Config { command } => match command {
            ConfigCommand::Show { json, .. } => json.json,
        },
        Command::Skills { command } => match command {
            SkillsCommand::List { json, .. } | SkillsCommand::Read { json, .. } => json.json,
        },
        Command::Session { command } => match command {
            SessionCommand::List { json }
            | SessionCommand::Show { json, .. }
            | SessionCommand::Rm { json, .. }
            | SessionCommand::Clear { json } => json.json,
        },
        Command::Cursors { command } => match command {
            CursorsCommand::List { json } | CursorsCommand::Rm { json, .. } => json.json,
        },
        Command::Tools { .. } | Command::Completions { .. } => false,
    }
}

fn dispatch(cmd: Command, mut ctx: AppCtx) -> Result<i32> {
    match cmd {
        Command::Version { .. } => {
            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "name": "hzx",
                    "version": env!("CARGO_PKG_VERSION"),
                }))?;
            } else {
                ctx.output
                    .println_text(&format!("hzx {}", env!("CARGO_PKG_VERSION")))?;
            }
            Ok(0)
        }

        Command::Completions { shell } => {
            let mut c = Cli::command();
            generate(shell, &mut c, "hzx", &mut io::stdout());
            Ok(0)
        }

        Command::Guide {
            server,
            skill,
            timeout,
            ..
        } => {
            if server {
                let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
                let (client, _) = ctx.client()?;
                let space_id = ctx.optional_space_id(&client, t)?;
                let guide = read_server_guide(&client, space_id, t)?;
                if ctx.output.json {
                    ctx.output
                        .print_json(&json!({ "source": "server", "guide": guide }))?;
                } else {
                    ctx.output.println_text(&guide)?;
                }
            } else if skill {
                let text = embedded_guide_as_skill();
                if ctx.output.json {
                    ctx.output
                        .print_json(&json!({ "source": "embedded-skill", "guide": text }))?;
                } else {
                    ctx.output.print_text(&text)?;
                }
            } else if ctx.output.json {
                ctx.output
                    .print_json(&json!({ "source": "embedded", "guide": EMBEDDED_GUIDE }))?;
            } else {
                ctx.output.print_text(EMBEDDED_GUIDE)?;
            }
            Ok(0)
        }

        Command::Auth { command } => handle_auth(command, &mut ctx),
        Command::Profile { command } => handle_profile(command, &mut ctx),
        Command::Config { command } => handle_config(command, &ctx),

        Command::Spaces { timeout, .. } => {
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
            let (client, _) = ctx.client()?;
            let spaces = list_spaces(&client, t)?;
            let _ = save_spaces_cache(
                &ctx.paths,
                &ctx.resolved.profile.value,
                &ctx.resolved.origin.value,
                &spaces,
            );
            if ctx.output.json {
                ctx.output.print_json(&spaces)?;
            } else if spaces.is_empty() {
                ctx.output.println_text("No spaces found.")?;
            } else {
                ctx.output.println_text(&format!(
                    "{:<12}  {:<28}  {:<8}  {}",
                    "ID", "NAME", "ROLE", "MEMBERS"
                ))?;
                for s in &spaces {
                    let members = s
                        .member_count
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string());
                    ctx.output.println_text(&format!(
                        "{:<12}  {:<28}  {:<8}  {}",
                        s.space_id, s.name, s.role, members
                    ))?;
                }
            }
            Ok(0)
        }

        Command::Skills { command } => handle_skills(command, &ctx),
        Command::Exec(args) => handle_exec(args, &ctx),
        Command::Wait(args) => handle_wait(args, &ctx),
        Command::Session { command } => handle_session(command, &ctx),
        Command::Cursors { command } => handle_cursors(command, &ctx),
        Command::Tools { command } => handle_tools(command, &ctx),
        Command::Doctor { timeout, .. } => handle_doctor(timeout.timeout.as_deref(), &ctx),
    }
}

fn handle_auth(cmd: AuthCommand, ctx: &mut AppCtx) -> Result<i32> {
    match cmd {
        AuthCommand::Login { store, timeout, .. } => {
            let profile_name = ctx.resolved.profile.value.clone();
            validate_segment(&profile_name, "profile")?;
            let origin = ctx.resolved.origin.value.clone();
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;

            let token = read_token_secret()?;
            if token.is_empty() {
                return Err(HzxError::auth_missing());
            }

            let client = McpClient::new(&origin, &token, ctx.debug);
            let spaces = list_spaces(&client, t)?;

            let chosen_store = store
                .map(Into::into)
                .or_else(|| ctx.active_profile_cfg().and_then(|p| p.store))
                .unwrap_or_else(default_store);

            let stored_at = store_token(chosen_store, &profile_name, &token, &ctx.paths)?;

            let entry = ctx
                .config_file
                .profiles
                .entry(profile_name.clone())
                .or_default();
            entry.origin = Some(origin.clone());
            entry.store = Some(chosen_store);
            if ctx.config_file.default_profile.is_none() {
                ctx.config_file.default_profile = Some(profile_name.clone());
            }
            ctx.config_file.save(&ctx.paths.config_file())?;
            let _ = save_spaces_cache(&ctx.paths, &profile_name, &origin, &spaces);

            let prefix = token_random_prefix(&token);
            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "profile": profile_name,
                    "origin": origin,
                    "store": stored_at,
                    "token_prefix": prefix,
                    "spaces": spaces,
                }))?;
            } else {
                ctx.output.println_text(&format!(
                    "Logged in (profile: {profile_name}, origin: {origin}, token: {prefix}, store: {stored_at})"
                ))?;
                if spaces.is_empty() {
                    ctx.output.println_text("Visible spaces: (none)")?;
                } else {
                    ctx.output
                        .println_text(&format!("Visible spaces ({}):", spaces.len()))?;
                    for s in &spaces {
                        ctx.output
                            .println_text(&format!("  {}  {} ({})", s.space_id, s.name, s.role))?;
                    }
                }
            }
            Ok(0)
        }

        AuthCommand::Status { timeout, .. } => {
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
            let (client, tok) = ctx.client()?;
            let spaces = list_spaces(&client, t)?;
            let prefix = token_random_prefix(&tok.value);

            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "authenticated": true,
                    "profile": ctx.resolved.profile.value,
                    "origin": ctx.resolved.origin.value,
                    "token_source": tok.source,
                    "token_prefix": prefix,
                    "spaces": spaces,
                }))?;
            } else {
                ctx.output.println_text(&format!(
                    "Profile:      {}\nOrigin:       {}\nToken source: {}\nToken prefix: {}\nSpaces:       {}",
                    ctx.resolved.profile.value,
                    ctx.resolved.origin.value,
                    tok.source,
                    prefix,
                    spaces.len()
                ))?;
                for s in &spaces {
                    ctx.output
                        .println_text(&format!("  {}  {} ({})", s.space_id, s.name, s.role))?;
                }
            }
            Ok(0)
        }

        AuthCommand::Logout { .. } => {
            let profile_name = ctx.resolved.profile.value.clone();
            let removed = delete_token(&profile_name, &ctx.paths)?;
            let reminder = "Remember to revoke the API token in the Horizon UI (Settings → API tokens); PATs cannot be revoked via API.";
            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "profile": profile_name,
                    "removed": removed,
                    "reminder": reminder,
                }))?;
            } else if removed.is_empty() {
                ctx.output.println_text(&format!(
                    "No stored token found for profile '{profile_name}'."
                ))?;
                ctx.output.diag(reminder);
            } else {
                ctx.output.println_text(&format!(
                    "Removed stored token for profile '{profile_name}' ({}).",
                    removed.join(", ")
                ))?;
                ctx.output.diag(reminder);
            }
            Ok(0)
        }
    }
}

fn read_token_secret() -> Result<String> {
    if io::stdin().is_terminal() {
        let tok = rpassword::prompt_password("Horizon API token: ")
            .map_err(|e| HzxError::internal(format!("failed reading token from terminal: {e}")))?;
        Ok(tok.trim().to_string())
    } else {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| HzxError::bad_data(format!("failed reading token from stdin: {e}")))?;
        let trimmed = buf.trim().to_string();
        if trimmed.is_empty() {
            return Err(HzxError::usage(
                "stdin is not a TTY and no token was piped on stdin",
            )
            .with_hint("Pipe a token (`printf '%s' \"$TOK\" | hzx auth login`) or run interactively in a TTY."));
        }
        Ok(trimmed)
    }
}

fn handle_profile(cmd: ProfileCommand, ctx: &mut AppCtx) -> Result<i32> {
    match cmd {
        ProfileCommand::Add { name, force, .. } => {
            validate_segment(&name, "profile")?;
            if ctx.resolved.origin.source != "cli" || ctx.resolved.origin.value.trim().is_empty() {
                return Err(HzxError::usage(
                    "`--origin <url>` is required for `hzx profile add`",
                ));
            }
            if ctx.config_file.profiles.contains_key(&name) && !force {
                return Err(HzxError::config(format!("profile '{name}' already exists"))
                    .with_hint("Pass `--force` to overwrite it."));
            }
            let origin = ctx.resolved.origin.value.clone();
            let space = ctx
                .resolved
                .space
                .as_ref()
                .filter(|s| s.source == "cli")
                .map(|s| s.value.clone());
            ctx.config_file.profiles.insert(
                name.clone(),
                hzx::config::profile::ProfileConfig {
                    origin: Some(origin.clone()),
                    space: space.clone(),
                    ..Default::default()
                },
            );
            ctx.config_file.save(&ctx.paths.config_file())?;
            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "name": name,
                    "origin": origin,
                    "space": space,
                }))?;
            } else {
                ctx.output
                    .println_text(&format!("Added profile '{name}' (origin: {origin})."))?;
            }
            Ok(0)
        }

        ProfileCommand::List { .. } => {
            let active = ctx.resolved.profile.value.as_str();
            let default_prof = ctx.config_file.default_profile.as_deref();
            if ctx.output.json {
                let items: Vec<Value> = ctx
                    .config_file
                    .profiles
                    .iter()
                    .map(|(name, cfg)| {
                        json!({
                            "name": name,
                            "active": name == active,
                            "default": default_prof == Some(name.as_str()),
                            "origin": cfg.origin,
                            "space": cfg.space,
                            "session": cfg.session,
                            "store": cfg.store,
                        })
                    })
                    .collect();
                ctx.output.print_json(&items)?;
            } else if ctx.config_file.profiles.is_empty() {
                ctx.output
                    .println_text("No profiles configured. Run `hzx auth login` to create one.")?;
            } else {
                for (name, cfg) in &ctx.config_file.profiles {
                    let marker = if name == active { "*" } else { " " };
                    let origin = cfg.origin.as_deref().unwrap_or("(default)");
                    let space = cfg.space.as_deref().unwrap_or("-");
                    ctx.output.println_text(&format!(
                        "{marker} {name:<16}  {origin:<32}  space={space}"
                    ))?;
                }
            }
            Ok(0)
        }

        ProfileCommand::Show { name, .. } => {
            let target = name.unwrap_or_else(|| ctx.resolved.profile.value.clone());
            let Some(cfg) = ctx.config_file.profiles.get(&target) else {
                return Err(HzxError::not_found(format!("profile '{target}' not found"))
                    .with_hint("Run `hzx profile list` or `hzx auth login --profile <name>`."));
            };
            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "name": target,
                    "default": ctx.config_file.default_profile.as_deref() == Some(target.as_str()),
                    "origin": cfg.origin,
                    "space": cfg.space,
                    "session": cfg.session,
                    "store": cfg.store,
                    "token_command": cfg.token_command,
                }))?;
            } else {
                ctx.output.println_text(&format!("Profile: {target}"))?;
                if let Some(o) = &cfg.origin {
                    ctx.output.println_text(&format!("  origin:  {o}"))?;
                }
                if let Some(s) = &cfg.space {
                    ctx.output.println_text(&format!("  space:   {s}"))?;
                }
                if let Some(sess) = &cfg.session {
                    ctx.output.println_text(&format!("  session: {sess}"))?;
                }
                if let Some(st) = cfg.store {
                    ctx.output
                        .println_text(&format!("  store:   {}", st.as_str()))?;
                }
                if let Some(tc) = &cfg.token_command {
                    ctx.output
                        .println_text(&format!("  token_command: {}", tc.join(" ")))?;
                }
            }
            Ok(0)
        }

        ProfileCommand::Use { name, .. } => {
            validate_segment(&name, "profile")?;
            if !ctx.config_file.profiles.contains_key(&name) {
                return Err(HzxError::not_found(format!("profile '{name}' not found"))
                    .with_hint("Create it first with `hzx auth login --profile <name>`."));
            }
            ctx.config_file.default_profile = Some(name.clone());
            ctx.config_file.save(&ctx.paths.config_file())?;
            if ctx.output.json {
                ctx.output.print_json(&json!({ "default_profile": name }))?;
            } else {
                ctx.output
                    .println_text(&format!("Default profile set to '{name}'."))?;
            }
            Ok(0)
        }
    }
}

fn handle_config(cmd: ConfigCommand, ctx: &AppCtx) -> Result<i32> {
    match cmd {
        ConfigCommand::Show { sources, .. } => {
            let r = &ctx.resolved;
            if ctx.output.json {
                if sources {
                    ctx.output.print_json(&json!({
                        "profile": r.profile,
                        "origin": r.origin,
                        "space": r.space,
                        "session": r.session,
                        "output": r.output,
                        "config_file": ctx.paths.config_file().display().to_string(),
                    }))?;
                } else {
                    ctx.output.print_json(&json!({
                        "profile": r.profile.value,
                        "origin": r.origin.value,
                        "space": r.space.as_ref().map(|s| &s.value),
                        "session": r.session.as_ref().map(|s| &s.value),
                        "output": r.output.value,
                        "config_file": ctx.paths.config_file().display().to_string(),
                    }))?;
                }
            } else {
                let fmt = |k: &str, v: &str, src: &str| {
                    if sources {
                        format!("{k:<10} = {v:<36} ({src})")
                    } else {
                        format!("{k:<10} = {v}")
                    }
                };
                ctx.output
                    .println_text(&fmt("profile", &r.profile.value, &r.profile.source))?;
                ctx.output
                    .println_text(&fmt("origin", &r.origin.value, &r.origin.source))?;
                if let Some(sp) = &r.space {
                    ctx.output
                        .println_text(&fmt("space", &sp.value, &sp.source))?;
                } else {
                    ctx.output.println_text(&fmt("space", "(unset)", "none"))?;
                }
                if let Some(se) = &r.session {
                    ctx.output
                        .println_text(&fmt("session", &se.value, &se.source))?;
                } else {
                    ctx.output
                        .println_text(&fmt("session", "(unset)", "none"))?;
                }
                ctx.output.println_text(&fmt(
                    "output",
                    r.output.value.as_str(),
                    &r.output.source,
                ))?;
            }
            Ok(0)
        }
    }
}

fn handle_skills(cmd: SkillsCommand, ctx: &AppCtx) -> Result<i32> {
    match cmd {
        SkillsCommand::List { kind, timeout, .. } => {
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
            let (client, _) = ctx.client()?;
            let space_id = ctx.optional_space_id(&client, t)?;
            let skills = list_skills(&client, space_id, kind.map(|k| k.as_str()), t)?;

            if ctx.output.json {
                ctx.output.print_json(&skills)?;
            } else if skills.is_empty() {
                ctx.output.println_text("No skills found.")?;
            } else {
                for s in &skills {
                    let desc = s.description.lines().next().unwrap_or("");
                    ctx.output
                        .println_text(&format!("{:<30}  {:<9}  {}", s.name, s.kind, desc))?;
                }
            }
            Ok(0)
        }

        SkillsCommand::Read {
            name,
            file,
            local,
            timeout,
            ..
        } => {
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
            let (client, _) = ctx.client()?;
            let content = if file.is_some() || local {
                let space_id = ctx.require_space_id(&client, t)?;
                read_skill_supporting_file(&client, &space_id, &name, file.as_deref(), local, t)?
            } else {
                let space_id = ctx.optional_space_id(&client, t)?;
                read_skill(&client, space_id, &name, t)?
            };

            if ctx.output.json {
                ctx.output.print_json(&json!({
                    "name": name,
                    "file": file,
                    "local": local,
                    "content": content,
                }))?;
            } else {
                ctx.output.print_text(&content)?;
                if !content.ends_with('\n') {
                    ctx.output.println_text("")?;
                }
            }
            Ok(0)
        }
    }
}

fn handle_exec(args: ExecArgs, ctx: &AppCtx) -> Result<i32> {
    let t = ctx.effective_timeout(args.timeout.timeout.as_deref())?;
    let mut command = resolve_exec_command(&args)?;

    if args.stdin {
        let mut data = String::new();
        io::stdin()
            .read_to_string(&mut data)
            .map_err(|e| HzxError::bad_data(format!("failed reading --stdin: {e}")))?;
        command = wrap_with_heredoc(&command, &data)?;
    } else if let Some(path) = &args.stdin_file {
        let data = fs::read_to_string(path).map_err(|e| {
            HzxError::bad_data(format!(
                "failed reading --stdin-file {}: {e}",
                path.display()
            ))
        })?;
        command = wrap_with_heredoc(&command, &data)?;
    }

    let extra_env = parse_env_pairs(&args.env_vars)?;

    let (client, _) = ctx.client()?;
    let space_id = ctx.require_space_id(&client, t)?;

    let res = if let Some(sess_name) = ctx.resolved.session.as_ref().map(|s| s.value.clone()) {
        let sess_path =
            ctx.paths
                .session_file(&ctx.resolved.profile.value, &space_id, &sess_name)?;
        let _lock = lock_session(&sess_path, &sess_name)?;
        let existing = load_session(&sess_path)?;

        let mut env_map = existing.as_ref().map(|s| s.env.clone()).unwrap_or_default();
        for (k, v) in extra_env {
            env_map.insert(k, v);
        }
        let cwd_opt = args
            .cwd
            .clone()
            .or_else(|| existing.as_ref().map(|s| s.cwd.clone()));

        let env_arg = if env_map.is_empty() && existing.is_none() {
            None
        } else {
            Some(&env_map)
        };
        let res = run_exec(&client, &space_id, &command, cwd_opt.as_deref(), env_arg, t)?;
        let next_state = SessionState::from_exec_result(res.cwd.clone(), res.env.clone());
        save_session(&sess_path, &next_state)?;
        res
    } else {
        let env_arg = if extra_env.is_empty() {
            None
        } else {
            Some(&extra_env)
        };
        run_exec(
            &client,
            &space_id,
            &command,
            args.cwd.as_deref(),
            env_arg,
            t,
        )?
    };

    emit_exec_result(&res, &ctx.output)
}

fn resolve_exec_command(args: &ExecArgs) -> Result<String> {
    if let Some(script_path) = &args.file {
        if !args.command.is_empty() {
            return Err(HzxError::usage(
                "cannot pass both `-f/--file` and positional command arguments",
            ));
        }
        return fs::read_to_string(script_path).map_err(|e| {
            HzxError::bad_data(format!(
                "failed reading script file {}: {e}",
                script_path.display()
            ))
        });
    }

    if args.command.is_empty() || (args.command.len() == 1 && args.command[0] == "-") {
        if args.stdin {
            return Err(
                HzxError::usage("cannot read both command and `--stdin` data from stdin")
                    .with_hint(
                        "Pass the command as an argument or `-f script`, or use `--stdin-file`.",
                    ),
            );
        }
        if io::stdin().is_terminal() {
            return Err(HzxError::usage("no command provided").with_hint(
                "Pass a command (`hzx exec 'pwd'`), `-f script`, or pipe a script on stdin.",
            ));
        }
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| HzxError::bad_data(format!("failed reading command from stdin: {e}")))?;
        return Ok(buf);
    }

    Ok(args.command.join(" "))
}

fn parse_env_pairs(pairs: &[String]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for item in pairs {
        let Some((k, v)) = item.split_once('=') else {
            return Err(HzxError::usage(format!(
                "invalid --env value '{item}': expected KEY=VALUE"
            )));
        };
        if k.is_empty() {
            return Err(HzxError::usage(format!(
                "invalid --env value '{item}': key must not be empty"
            )));
        }
        map.insert(k.to_string(), v.to_string());
    }
    Ok(map)
}

fn emit_exec_result(res: &ExecResult, output: &Output) -> Result<i32> {
    if res.is_remote_cancelled() {
        return Err(HzxError::outcome_unknown(
            "remote command was cancelled (exit 130)",
        ));
    }

    if output.json {
        output.print_json(&res.to_json_output())?;
        return Ok(0);
    }

    // Text mode: passthrough stdout and stderr byte-for-byte (redacting any Horizon tokens).
    {
        let mut out = io::stdout().lock();
        out.write_all(redact(&res.stdout).as_bytes())
            .map_err(|e| HzxError::internal(format!("failed writing stdout: {e}")))?;
        out.flush()
            .map_err(|e| HzxError::internal(format!("failed flushing stdout: {e}")))?;
    }
    {
        let mut err = io::stderr().lock();
        err.write_all(redact(&res.stderr).as_bytes())
            .map_err(|e| HzxError::internal(format!("failed writing stderr: {e}")))?;
        err.flush()
            .map_err(|e| HzxError::internal(format!("failed flushing stderr: {e}")))?;
    }

    if let Some(path) = parse_truncation_path(&res.stdout) {
        output.diag_always(&make_truncation_hint("stdout", &path));
    }
    if let Some(path) = parse_truncation_path(&res.stderr) {
        output.diag_always(&make_truncation_hint("stderr", &path));
    }

    Ok(res.exit_code.clamp(0, 255))
}

fn handle_wait(args: WaitArgs, ctx: &AppCtx) -> Result<i32> {
    let (client, _) = ctx.client()?;
    let space_id = ctx.require_space_id(&client, ctx.root_timeout)?;

    if let Some(reset_name) = &args.reset_cursor {
        let path = ctx
            .paths
            .cursor_file(&ctx.resolved.profile.value, &space_id, reset_name)?;
        let removed = remove_cursor(&path)?;
        if args.command.is_empty() {
            if ctx.output.json {
                ctx.output
                    .print_json(&json!({ "cursor": reset_name, "removed": removed }))?;
            } else if removed {
                ctx.output
                    .println_text(&format!("Reset cursor '{reset_name}'."))?;
            } else {
                ctx.output
                    .println_text(&format!("Cursor '{reset_name}' did not exist."))?;
            }
            return Ok(0);
        }
    }

    if args.command.is_empty() {
        return Err(HzxError::usage("wait requires a command to poll")
            .with_hint("Example: `hzx wait --until-exit 0 -- 'test -f /workspace/home/ready'`"));
    }

    let interval = parse_duration(&args.interval)?;
    if interval < MIN_INTERVAL {
        return Err(HzxError::usage(format!(
            "--interval must be at least 2s, got '{}'",
            args.interval
        )));
    }
    let timeout_dur = parse_duration(&args.timeout)?;
    let total_timeout = if timeout_dur.is_zero() {
        None
    } else {
        Some(timeout_dur)
    };
    let jitter_pct = parse_jitter_pct(&args.jitter)?;

    let until_regex = args
        .until_regex
        .as_deref()
        .map(|p| compile_regex(p, "--until-regex"))
        .transpose()?;
    let until_jq = args
        .until_jq
        .as_deref()
        .map(CompiledJq::compile)
        .transpose()?;
    let records_header = args
        .records
        .as_deref()
        .map(|p| compile_regex(p, "--records"))
        .transpose()?;
    let filter_match = args
        .filter_match
        .as_deref()
        .map(|p| compile_regex(p, "--match"))
        .transpose()?;
    let filter_exclude = args
        .filter_exclude
        .as_deref()
        .map(|p| compile_regex(p, "--exclude"))
        .transpose()?;

    let has_any_condition = args.until_exit.is_some()
        || until_regex.is_some()
        || until_jq.is_some()
        || args.until_change
        || args.new_lines
        || records_header.is_some();

    let conds = WaitConditions {
        until_exit: if has_any_condition {
            args.until_exit
        } else {
            Some(0)
        },
        until_regex,
        until_jq,
        until_change: args.until_change,
        new_lines: args.new_lines,
        records_header,
        filter_match,
        filter_exclude,
        stream: args.on.into(),
    };

    let command_str = args.command.join(" ");
    let mode_sig = format!(
        "on={}|change={}|lines={}|rec={:?}|m={:?}|e={:?}",
        conds.stream.as_str(),
        args.until_change,
        args.new_lines,
        args.records,
        args.filter_match,
        args.filter_exclude
    );

    let (cursor_key, cursor_path) = if args.no_cursor {
        (None, None)
    } else {
        let key = args.cursor.clone().unwrap_or_else(|| {
            default_cursor_key(
                &ctx.resolved.origin.value,
                &space_id,
                &command_str,
                &mode_sig,
            )
        });
        let path = ctx
            .paths
            .cursor_file(&ctx.resolved.profile.value, &space_id, &key)?;
        (Some(key), Some(path))
    };

    let wait_cfg = WaitConfig {
        interval,
        timeout: total_timeout,
        jitter_pct,
        emit: args.emit.into(),
        count: args.count,
        verbose: args.verbose,
        cursor_key,
        cursor_path,
    };

    let interrupted = install_ctrlc_flag();
    let mut clock = SystemClock::new();

    let session_name = ctx.resolved.session.as_ref().map(|s| s.value.clone());

    let outcome = run_wait_loop(
        &wait_cfg,
        &conds,
        &mut clock,
        &interrupted,
        |poll_timeout| {
            // Load session snapshot if --session is set (wait polls are read-only, no retries within tick).
            let (cwd, env) = if let Some(ref sname) = session_name {
                let spath =
                    ctx.paths
                        .session_file(&ctx.resolved.profile.value, &space_id, sname)?;
                match load_session(&spath)? {
                    Some(st) => (Some(st.cwd), Some(st.env)),
                    None => (None, None),
                }
            } else {
                (None, None)
            };

            let mut call_args = serde_json::Map::new();
            call_args.insert("command".to_string(), Value::String(command_str.clone()));
            if let Some(dir) = cwd {
                call_args.insert("cwd".to_string(), Value::String(dir));
            }
            if let Some(map) = env {
                let mut env_obj = serde_json::Map::new();
                for (k, v) in map {
                    env_obj.insert(k, Value::String(v));
                }
                call_args.insert("env".to_string(), Value::Object(env_obj));
            }

            let opts = CallOptions {
                timeout: Some(poll_timeout),
                retry: RetryPolicy::Never,
                scoped_space: Some(space_id.clone()),
            };
            let tool_res = client.call_tool("exec", Value::Object(call_args), &opts)?;
            let text = tool_res.text();
            match serde_json::from_str::<ExecResult>(&text) {
                Ok(r) => Ok(r),
                Err(e) => {
                    if tool_res.is_error {
                        Err(map_tool_is_error(&text))
                    } else {
                        Err(HzxError::server_unavailable(format!(
                            "invalid exec JSON payload during wait: {e}"
                        )))
                    }
                }
            }
        },
        |event, res| {
            match wait_cfg.emit {
                EmitMode::First => {
                    if !ctx.output.json {
                        if conds.is_incremental() {
                            for item in &event.new {
                                ctx.output.println_text(item)?;
                            }
                        } else {
                            let s = conds.stream.extract(res);
                            ctx.output.print_text(&s)?;
                        }
                    }
                }
                EmitMode::Stream => {
                    if ctx.output.json {
                        ctx.output.print_jsonl(event)?;
                    } else {
                        for item in &event.new {
                            ctx.output.println_text(item)?;
                        }
                    }
                }
            }
            Ok(())
        },
    )?;

    match outcome {
        WaitOutcome::Matched(final_json) => {
            if ctx.output.json {
                ctx.output.print_json(&final_json)?;
            }
            Ok(0)
        }
        WaitOutcome::StreamFinished { .. } => Ok(0),
        WaitOutcome::TimedOut(final_json) => {
            if ctx.output.json {
                if wait_cfg.emit == EmitMode::First {
                    ctx.output.print_json(&final_json)?;
                }
                Ok(124)
            } else {
                Err(HzxError::wait_timeout())
            }
        }
    }
}

fn handle_session(cmd: SessionCommand, ctx: &AppCtx) -> Result<i32> {
    let profile = &ctx.resolved.profile.value;
    match cmd {
        SessionCommand::List { .. } => {
            let space_filter = resolve_local_space_filter(ctx);
            let sessions = list_sessions(&ctx.paths, profile, space_filter.as_deref())?;
            if ctx.output.json {
                ctx.output.print_json(&sessions)?;
            } else if sessions.is_empty() {
                ctx.output.println_text("No sessions found.")?;
            } else {
                ctx.output.println_text(&format!(
                    "{:<12}  {:<20}  {:<24}  {:<5}  {}",
                    "SPACE", "SESSION", "CWD", "VARS", "UPDATED"
                ))?;
                for s in &sessions {
                    ctx.output.println_text(&format!(
                        "{:<12}  {:<20}  {:<24}  {:<5}  {}",
                        s.space, s.name, s.cwd, s.env_count, s.updated_at
                    ))?;
                }
            }
            Ok(0)
        }

        SessionCommand::Show { name, values, .. } => {
            let space = require_space_raw(ctx)?;
            let path = ctx.paths.session_file(profile, &space, &name)?;
            let Some(state) = load_session(&path)? else {
                return Err(HzxError::not_found(format!(
                    "session '{name}' not found in space '{space}'"
                )));
            };
            if ctx.output.json {
                if values {
                    let redacted_env: BTreeMap<String, String> = state
                        .env
                        .iter()
                        .map(|(k, v)| (k.clone(), redact(v)))
                        .collect();
                    ctx.output.print_json(&json!({
                        "name": name,
                        "space": space,
                        "cwd": state.cwd,
                        "env": redacted_env,
                        "updated_at": state.updated_at,
                    }))?;
                } else {
                    let keys: Vec<&String> = state.env.keys().collect();
                    ctx.output.print_json(&json!({
                        "name": name,
                        "space": space,
                        "cwd": state.cwd,
                        "env_keys": keys,
                        "updated_at": state.updated_at,
                    }))?;
                }
            } else {
                ctx.output.println_text(&format!(
                    "Session: {name} (space: {space})\nCWD:     {}\nUpdated: {}",
                    state.cwd, state.updated_at
                ))?;
                if state.env.is_empty() {
                    ctx.output.println_text("Env:     (empty)")?;
                } else {
                    ctx.output
                        .println_text(&format!("Env ({} vars):", state.env.len()))?;
                    for (k, v) in &state.env {
                        if values {
                            ctx.output.println_text(&format!("  {k}={v}"))?;
                        } else {
                            ctx.output.println_text(&format!("  {k}"))?;
                        }
                    }
                }
            }
            Ok(0)
        }

        SessionCommand::Rm { name, .. } => {
            let space = require_space_raw(ctx)?;
            let path = ctx.paths.session_file(profile, &space, &name)?;
            let existed = remove_session(&path)?;
            if !existed {
                return Err(HzxError::not_found(format!(
                    "session '{name}' not found in space '{space}'"
                )));
            }
            if ctx.output.json {
                ctx.output
                    .print_json(&json!({ "name": name, "space": space, "removed": true }))?;
            } else {
                ctx.output
                    .println_text(&format!("Removed session '{name}'."))?;
            }
            Ok(0)
        }

        SessionCommand::Clear { .. } => {
            let space = require_space_raw(ctx)?;
            let removed = clear_sessions_in_space(&ctx.paths, profile, &space)?;
            if ctx.output.json {
                ctx.output
                    .print_json(&json!({ "space": space, "removed": removed }))?;
            } else {
                ctx.output
                    .println_text(&format!("Removed {removed} session(s) in space '{space}'."))?;
            }
            Ok(0)
        }
    }
}

fn handle_cursors(cmd: CursorsCommand, ctx: &AppCtx) -> Result<i32> {
    let profile = &ctx.resolved.profile.value;
    match cmd {
        CursorsCommand::List { .. } => {
            let space_filter = resolve_local_space_filter(ctx);
            let cursors = list_cursors(&ctx.paths, profile, space_filter.as_deref())?;
            if ctx.output.json {
                ctx.output.print_json(&cursors)?;
            } else if cursors.is_empty() {
                ctx.output.println_text("No cursors found.")?;
            } else {
                ctx.output.println_text(&format!(
                    "{:<12}  {:<24}  {:<6}  {}",
                    "SPACE", "CURSOR", "SEEN", "UPDATED"
                ))?;
                for c in &cursors {
                    ctx.output.println_text(&format!(
                        "{:<12}  {:<24}  {:<6}  {}",
                        c.space, c.key, c.seen_count, c.updated_at
                    ))?;
                }
            }
            Ok(0)
        }

        CursorsCommand::Rm { name, .. } => {
            let space = require_space_raw(ctx)?;
            let path = ctx.paths.cursor_file(profile, &space, &name)?;
            let existed = remove_cursor(&path)?;
            if !existed {
                return Err(HzxError::not_found(format!(
                    "cursor '{name}' not found in space '{space}'"
                )));
            }
            if ctx.output.json {
                ctx.output
                    .print_json(&json!({ "cursor": name, "space": space, "removed": true }))?;
            } else {
                ctx.output
                    .println_text(&format!("Removed cursor '{name}'."))?;
            }
            Ok(0)
        }
    }
}

fn require_space_raw(ctx: &AppCtx) -> Result<String> {
    if let Some(sp) = ctx.resolved.space.as_ref() {
        // Resolve space name via cache/API if possible, else use raw ID cleanly offline.
        if let Ok((client, _)) = ctx.client() {
            if let Ok(id) = resolve_space_id(
                &sp.value,
                &client,
                &ctx.paths,
                &ctx.resolved.profile.value,
                ctx.root_timeout,
            ) {
                return Ok(id);
            }
        }
        return Ok(sp.value.clone());
    }
    Err(HzxError::usage("no space specified").with_hint("Pass `--space <id>` or set `HZX_SPACE`."))
}

fn resolve_local_space_filter(ctx: &AppCtx) -> Option<String> {
    ctx.resolved.space.as_ref().map(|sp| {
        if let Ok((client, _)) = ctx.client() {
            if let Ok(id) = resolve_space_id(
                &sp.value,
                &client,
                &ctx.paths,
                &ctx.resolved.profile.value,
                ctx.root_timeout,
            ) {
                return id;
            }
        }
        sp.value.clone()
    })
}

fn handle_tools(cmd: ToolsCommand, ctx: &AppCtx) -> Result<i32> {
    match cmd {
        ToolsCommand::Call {
            tool,
            args_json,
            timeout,
        } => {
            let t = ctx.effective_timeout(timeout.timeout.as_deref())?;
            let args_val: Value = match args_json {
                Some(raw) if raw == "-" => {
                    let mut buf = String::new();
                    io::stdin().read_to_string(&mut buf).map_err(|e| {
                        HzxError::bad_data(format!("failed to read --json from stdin: {e}"))
                    })?;
                    serde_json::from_str(&buf).map_err(|e| {
                        HzxError::bad_data(format!("invalid JSON for --json arguments: {e}"))
                    })?
                }
                Some(raw) => serde_json::from_str(&raw).map_err(|e| {
                    HzxError::bad_data(format!("invalid JSON for --json arguments: {e}"))
                })?,
                None => json!({}),
            };
            if !args_val.is_object() {
                return Err(HzxError::usage(
                    "--json tool arguments must be a JSON object",
                ));
            }

            let (client, _) = ctx.client()?;
            let scoped_space = if tool == "list_spaces" {
                None
            } else {
                ctx.optional_space_id(&client, t)?
            };

            let opts = CallOptions::raw(t, scoped_space);
            let res = client.call_tool(&tool, args_val, &opts)?;
            let text = res.text();
            if res.is_error && tool != "exec" {
                return Err(map_tool_is_error(&text));
            }

            if ctx.output.json {
                let parsed: Value =
                    serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.clone()));
                ctx.output.print_json(&json!({
                    "tool": tool,
                    "is_error": res.is_error,
                    "result": parsed,
                }))?;
            } else {
                ctx.output.println_text(&text)?;
            }
            Ok(0)
        }
    }
}

fn handle_doctor(sub_timeout: Option<&str>, ctx: &AppCtx) -> Result<i32> {
    let t = ctx.effective_timeout(sub_timeout)?;
    let origin = &ctx.resolved.origin.value;
    let profile = &ctx.resolved.profile.value;

    let mut checks: Vec<Value> = Vec::new();
    let mut all_ok = true;

    // 1. Token presence
    let tok_res = ctx.resolve_token();
    let (client_opt, token_source, token_prefix) = match tok_res {
        Ok(tok) => {
            let pref = token_random_prefix(&tok.value);
            let src = tok.source.clone();
            checks.push(json!({
                "check": "token",
                "ok": true,
                "source": src,
                "prefix": pref,
            }));
            (
                Some(McpClient::new(origin, &tok.value, ctx.debug)),
                Some(tok.source),
                Some(pref),
            )
        }
        Err(e) => {
            all_ok = false;
            checks.push(json!({
                "check": "token",
                "ok": false,
                "error": e.message,
                "hint": e.hint,
            }));
            (None, None, None)
        }
    };

    // 2. Connectivity + initialize + tools/list + auth validation
    let mut server_version: Option<String> = None;
    let mut protocol_version: Option<String> = None;
    let mut unscoped_tools: Vec<String> = Vec::new();
    let mut scoped_tools: Option<Vec<String>> = None;
    let mut oauth_status = "unknown".to_string();
    let mut oauth_note: Option<String> = None;

    if let Some(client) = &client_opt {
        match client.initialize(t) {
            Ok(init) => {
                protocol_version = init
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .map(String::from);
                server_version = init
                    .get("serverInfo")
                    .and_then(|s| s.get("version"))
                    .and_then(Value::as_str)
                    .map(String::from);
                checks.push(json!({
                    "check": "initialize",
                    "ok": true,
                    "protocol_version": protocol_version,
                    "server_info": init.get("serverInfo"),
                }));
            }
            Err(e) => {
                all_ok = false;
                checks.push(json!({
                    "check": "initialize",
                    "ok": false,
                    "code": e.code.as_str(),
                    "error": e.message,
                    "hint": e.hint,
                }));
            }
        }

        match client.list_tools(None, t) {
            Ok(val) => {
                if let Some(arr) = val.get("tools").and_then(Value::as_array) {
                    unscoped_tools = arr
                        .iter()
                        .filter_map(|t| t.get("name").and_then(Value::as_str).map(String::from))
                        .collect();
                }
                let expected = [
                    "list_spaces",
                    "exec",
                    "read_guide",
                    "list_skills",
                    "read_skill",
                ];
                let missing: Vec<&str> = expected
                    .iter()
                    .copied()
                    .filter(|e| !unscoped_tools.iter().any(|u| u == e))
                    .collect();
                let ok = missing.is_empty();
                if !ok {
                    all_ok = false;
                }
                checks.push(json!({
                    "check": "tools_unscoped",
                    "ok": ok,
                    "tools": unscoped_tools,
                    "missing": missing,
                }));
            }
            Err(e) => {
                all_ok = false;
                checks.push(json!({
                    "check": "tools_unscoped",
                    "ok": false,
                    "code": e.code.as_str(),
                    "error": e.message,
                }));
            }
        }

        match list_spaces(client, t) {
            Ok(spaces) => {
                checks.push(json!({
                    "check": "auth_list_spaces",
                    "ok": true,
                    "space_count": spaces.len(),
                }));
            }
            Err(e) => {
                all_ok = false;
                checks.push(json!({
                    "check": "auth_list_spaces",
                    "ok": false,
                    "code": e.code.as_str(),
                    "error": e.message,
                    "hint": e.hint,
                }));
            }
        }

        if let Some(raw_space) = ctx.resolved.space.as_ref().map(|s| s.value.clone()) {
            match resolve_space_id(&raw_space, client, &ctx.paths, profile, t)
                .and_then(|sid| client.list_tools(Some(sid.clone()), t).map(|v| (sid, v)))
            {
                Ok((sid, val)) => {
                    let tools: Vec<String> = val
                        .get("tools")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|t| {
                                    t.get("name").and_then(Value::as_str).map(String::from)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    scoped_tools = Some(tools.clone());
                    checks.push(json!({
                        "check": "space_scoped",
                        "ok": true,
                        "space_id": sid,
                        "tools": tools,
                    }));
                }
                Err(e) => {
                    all_ok = false;
                    checks.push(json!({
                        "check": "space_scoped",
                        "ok": false,
                        "space": raw_space,
                        "code": e.code.as_str(),
                        "error": e.message,
                    }));
                }
            }
        }

        // OAuth 2.1 discovery probe (informational; explains PERSONA_PUBLIC_ORIGIN if 404).
        match client.probe_get("/.well-known/oauth-protected-resource/mcp", t) {
            Ok(p) if p.status == 200 => {
                oauth_status = "enabled".to_string();
                checks.push(json!({
                    "check": "oauth_discovery",
                    "ok": true,
                    "status": "enabled",
                }));
            }
            Ok(p) if p.status == 404 => {
                oauth_status = "disabled".to_string();
                let note = "OAuth routes returned 404 (on local Docker, set PERSONA_PUBLIC_ORIGIN to enable OAuth 2.1 discovery).";
                oauth_note = Some(note.to_string());
                checks.push(json!({
                    "check": "oauth_discovery",
                    "ok": true,
                    "status": "disabled",
                    "note": note,
                }));
            }
            Ok(p) => {
                oauth_status = format!("http_{}", p.status);
                checks.push(json!({
                    "check": "oauth_discovery",
                    "ok": true,
                    "status": oauth_status,
                }));
            }
            Err(_) => {
                oauth_status = "unreachable".to_string();
            }
        }
    }

    if ctx.output.json {
        ctx.output.print_json(&json!({
            "ok": all_ok,
            "profile": profile,
            "origin": origin,
            "token_source": token_source,
            "token_prefix": token_prefix,
            "protocol_version": protocol_version,
            "server_version": server_version,
            "unscoped_tools": unscoped_tools,
            "scoped_tools": scoped_tools,
            "oauth": oauth_status,
            "checks": checks,
        }))?;
    } else {
        ctx.output.println_text(&format!(
            "hzx doctor (version {})\nProfile:  {profile}\nOrigin:   {origin}",
            env!("CARGO_PKG_VERSION")
        ))?;
        for c in &checks {
            let name = c.get("check").and_then(Value::as_str).unwrap_or("?");
            let ok = c.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let mark = if ok { "OK  " } else { "FAIL" };
            let detail = match name {
                "token" if ok => format!(
                    "source={} prefix={}",
                    c["source"].as_str().unwrap_or(""),
                    c["prefix"].as_str().unwrap_or("")
                ),
                "initialize" if ok => format!(
                    "protocol={} server={}",
                    protocol_version.as_deref().unwrap_or("?"),
                    server_version.as_deref().unwrap_or("?")
                ),
                "tools_unscoped" if ok => unscoped_tools.join(", "),
                "auth_list_spaces" if ok => {
                    format!("{} accessible space(s)", c["space_count"])
                }
                "space_scoped" if ok => format!(
                    "space={} tools={}",
                    c["space_id"].as_str().unwrap_or(""),
                    scoped_tools
                        .as_ref()
                        .map(|v| v.join(", "))
                        .unwrap_or_default()
                ),
                "oauth_discovery" => oauth_status.clone(),
                _ => c
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
            ctx.output
                .println_text(&format!("  [{mark}] {name:<18} {detail}"))?;
            if let Some(hint) = c.get("hint").and_then(Value::as_str) {
                ctx.output.println_text(&format!("         hint: {hint}"))?;
            }
        }
        if let Some(note) = oauth_note {
            ctx.output.println_text(&format!("  note: {note}"))?;
        }
    }

    if all_ok {
        Ok(0)
    } else {
        Ok(1)
    }
}
