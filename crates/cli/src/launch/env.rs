use super::tmux::{run_tmux_raw_output, run_tmux_vec_quiet};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Environment variables forwarded into new tmux panes (`-e KEY=VAL`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForwardedEnv {
    pub path: Option<String>,
    pub colorterm: Option<String>,
    pub home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub xdg_config_home: Option<String>,
    pub claude_config_dir: Option<String>,
    pub codex_home: Option<String>,
}

impl ForwardedEnv {
    pub fn from_current_env() -> Self {
        Self {
            path: std::env::var("PATH").ok().filter(|s| !s.is_empty()),
            colorterm: std::env::var("COLORTERM").ok().filter(|s| !s.is_empty()),
            home: std::env::var("HOME").ok().filter(|s| !s.is_empty()),
            xdg_data_home: std::env::var("XDG_DATA_HOME")
                .ok()
                .filter(|s| !s.is_empty()),
            xdg_config_home: std::env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|s| !s.is_empty()),
            claude_config_dir: std::env::var("CLAUDE_CONFIG_DIR")
                .ok()
                .filter(|s| !s.is_empty()),
            codex_home: std::env::var("CODEX_HOME").ok().filter(|s| !s.is_empty()),
        }
    }

    pub(super) fn push_tmux_flags(&self, args: &mut Vec<String>) {
        for (key, val) in [
            ("PATH", &self.path),
            ("COLORTERM", &self.colorterm),
            ("HOME", &self.home),
            ("XDG_DATA_HOME", &self.xdg_data_home),
            ("XDG_CONFIG_HOME", &self.xdg_config_home),
            ("CLAUDE_CONFIG_DIR", &self.claude_config_dir),
            ("CODEX_HOME", &self.codex_home),
        ] {
            if let Some(v) = val {
                args.push("-e".to_owned());
                args.push(format!("{key}={v}"));
            }
        }
    }

    pub(super) fn emits_key(&self, key: &str) -> bool {
        match key {
            "PATH" => self.path.is_some(),
            "COLORTERM" => self.colorterm.is_some(),
            "HOME" => self.home.is_some(),
            "XDG_DATA_HOME" => self.xdg_data_home.is_some(),
            "XDG_CONFIG_HOME" => self.xdg_config_home.is_some(),
            "CLAUDE_CONFIG_DIR" => self.claude_config_dir.is_some(),
            "CODEX_HOME" => self.codex_home.is_some(),
            _ => false,
        }
    }
}

/// Entry parsed from `tmux show-environment` (`KEY=VAL` or `-KEY`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxEnvEntry {
    Set(String),
    Removed,
}

/// Returns `true` when `key` is a valid POSIX shell environment variable name.
fn is_valid_env_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Returns `true` for tmux/terminal/shell-internal variables that must never be
/// overridden or unset when propagating the caller's environment into a tmux pane.
pub fn is_tmux_managed_env_key(key: &str) -> bool {
    matches!(
        key,
        "TMUX"
            | "TMUX_PANE"
            | "TERM"
            | "TERM_PROGRAM"
            | "TERM_PROGRAM_VERSION"
            | "SHLVL"
            | "PWD"
            | "OLDPWD"
            | "_"
            | "LINES"
            | "COLUMNS"
    )
}

/// Returns `true` for environment variable names likely holding credentials/secrets,
/// used strictly to redact values in `--dry-run` previews.
pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "PRIVATE_KEY",
        "ACCESS_KEY",
        "AUTH_KEY",
        "CREDENTIAL",
        "COOKIE",
        "BEARER",
        "SIGNING_KEY",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
        || upper.ends_with("_PAT")
}

/// Parses `tmux show-environment` stdout (`KEY=VAL` or `-KEY`) into a deterministic map.
pub fn parse_tmux_show_environment(raw: &str) -> BTreeMap<String, TmuxEnvEntry> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        if let Some(removed) = line.strip_prefix('-') {
            if is_valid_env_key(removed) {
                map.insert(removed.to_owned(), TmuxEnvEntry::Removed);
            }
        } else if let Some((key, val)) = line.split_once('=') {
            if is_valid_env_key(key) {
                map.insert(key.to_owned(), TmuxEnvEntry::Set(val.to_owned()));
            }
        }
    }
    map
}

/// Resolves the effective environment a newly created tmux pane would inherit before
/// `-e` overrides by starting from `global` (`show-environment -g`) and overlaying
/// optional `session` (`show-environment`) entries.
pub fn resolve_effective_tmux_env(
    global: &BTreeMap<String, TmuxEnvEntry>,
    session: Option<&BTreeMap<String, TmuxEnvEntry>>,
) -> BTreeMap<String, String> {
    let mut resolved = BTreeMap::new();
    for (k, entry) in global {
        if let TmuxEnvEntry::Set(v) = entry {
            resolved.insert(k.clone(), v.clone());
        }
    }
    if let Some(sess) = session {
        for (k, entry) in sess {
            match entry {
                TmuxEnvEntry::Set(v) => {
                    resolved.insert(k.clone(), v.clone());
                }
                TmuxEnvEntry::Removed => {
                    resolved.remove(k);
                }
            }
        }
    }
    resolved
}

/// Caller environment delta to synchronize into a launched tmux agent pane (and, for
/// standalone `new-session` launches, into the newly created session's environment)
/// so the active shell profile (e.g. `ACTIVE_PROFILE`, `GIT_SSH_COMMAND`, `AWS_*`,
/// `KUBECONFIG`, `GH_TOKEN`, etc.) is preserved without leaking stale tmux server vars.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentEnvSync {
    pub set_vars: Vec<(String, String)>,
    pub unset_vars: Vec<String>,
}

impl AgentEnvSync {
    pub fn is_empty(&self) -> bool {
        self.set_vars.is_empty() && self.unset_vars.is_empty()
    }

    /// Computes the exact delta between `caller_env` and an existing `tmux_env`,
    /// excluding tmux-managed internals and keys overridden by `extra_agent_env`.
    ///
    /// When `tmux_env` is `None` (no running tmux server yet), returns an empty sync
    /// because `tmux new-session` starts the server inheriting `caller_env` directly.
    pub fn compute(
        caller_env: &BTreeMap<String, String>,
        tmux_env: Option<&BTreeMap<String, String>>,
        extra_agent_env: &[(String, String)],
    ) -> Self {
        let Some(tmux_env) = tmux_env else {
            return Self::default();
        };
        let extra_keys: HashSet<&str> = extra_agent_env.iter().map(|(k, _)| k.as_str()).collect();

        let mut set_vars = Vec::new();
        for (k, v) in caller_env {
            if !is_valid_env_key(k) || is_tmux_managed_env_key(k) || extra_keys.contains(k.as_str())
            {
                continue;
            }
            if tmux_env.get(k).map(String::as_str) != Some(v.as_str()) {
                set_vars.push((k.clone(), v.clone()));
            }
        }

        let mut unset_vars = Vec::new();
        for k in tmux_env.keys() {
            if !is_valid_env_key(k) || is_tmux_managed_env_key(k) || extra_keys.contains(k.as_str())
            {
                continue;
            }
            if !caller_env.contains_key(k) {
                unset_vars.push(k.clone());
            }
        }

        Self {
            set_vars,
            unset_vars,
        }
    }

    /// Selects the `-e KEY=VAL` pairs (skipping keys already emitted by `forwarded`) and
    /// `-u KEY` unset names that fit safely within `max_bytes` so tmux never hits `IMSG_MAXSIZE`.
    pub(super) fn budgeted_pane_overrides<'a>(
        &'a self,
        forwarded: &ForwardedEnv,
        max_bytes: usize,
    ) -> (Vec<(&'a str, &'a str)>, Vec<String>) {
        let filtered_sets: Vec<(&'a str, &'a str)> = self
            .set_vars
            .iter()
            .filter(|(k, _)| !forwarded.emits_key(k))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let unset_cost = |k: &str| k.len() + 6;
        let set_cost = |k: &str, v: &str| k.len() + v.len() + 6;

        let total_bytes: usize = filtered_sets
            .iter()
            .map(|(k, v)| set_cost(k, v))
            .sum::<usize>()
            + self.unset_vars.iter().map(|k| unset_cost(k)).sum::<usize>();

        if total_bytes <= max_bytes {
            return (filtered_sets, self.unset_vars.clone());
        }

        let mut used = 0usize;
        let mut chosen_unsets = Vec::new();
        for k in &self.unset_vars {
            let cost = unset_cost(k);
            if used + cost <= max_bytes {
                used += cost;
                chosen_unsets.push(k.clone());
            }
        }

        // Pack smaller overrides first so compact profile/auth vars are never crowded out
        // by multi-kilobyte variables (e.g. LS_COLORS / TERMCAP), then restore key order.
        let mut by_size = filtered_sets;
        by_size.sort_by_key(|(k, v)| (set_cost(k, v), *k));
        let mut chosen_sets = Vec::new();
        for (k, v) in by_size {
            let cost = set_cost(k, v);
            if used + cost <= max_bytes {
                used += cost;
                chosen_sets.push((k, v));
            }
        }
        chosen_sets.sort_by_key(|(k, _)| *k);

        (chosen_sets, chosen_unsets)
    }
}

/// Builds strictly session-scoped `tmux set-environment -t <session_id> ...` commands
/// (never `-g`) so future panes/windows created inside a standalone `launch` session
/// inherit the caller's active profile instead of the tmux server's global environment.
pub fn build_session_env_commands(session_id: &str, sync: &AgentEnvSync) -> Vec<Vec<String>> {
    let mut cmds = Vec::with_capacity(sync.set_vars.len() + sync.unset_vars.len());
    for (key, val) in &sync.set_vars {
        cmds.push(vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            session_id.to_owned(),
            "--".to_owned(),
            key.clone(),
            val.clone(),
        ]);
    }
    for key in &sync.unset_vars {
        cmds.push(vec![
            "set-environment".to_owned(),
            "-t".to_owned(),
            session_id.to_owned(),
            "-r".to_owned(),
            "--".to_owned(),
            key.clone(),
        ]);
    }
    cmds
}

/// Builds a direct-exec command vector prefixed with `/usr/bin/env` so tmux 3.5
/// always receives >= 2 arguments and invokes `execvp` directly (never `/bin/sh -c`).
pub fn build_env_exec_argv(bin: &Path, extra_args: &[String]) -> Vec<String> {
    build_env_exec_argv_with_unsets(bin, extra_args, &[])
}

/// Builds a direct-exec command vector prefixed with `/usr/bin/env` and optional
/// `-u KEY` flags to strip stale tmux server variables absent from the caller's
/// environment before `execvp`ing `bin`.
pub fn build_env_exec_argv_with_unsets(
    bin: &Path,
    extra_args: &[String],
    unset_vars: &[String],
) -> Vec<String> {
    let bin_str = bin.to_string_lossy().into_owned();
    let needs_sep = !unset_vars.is_empty() && (bin_str.starts_with('-') || bin_str.contains('='));
    let mut argv =
        Vec::with_capacity(2 + unset_vars.len() * 2 + usize::from(needs_sep) + extra_args.len());
    argv.push("/usr/bin/env".to_owned());
    for key in unset_vars {
        argv.push("-u".to_owned());
        argv.push(key.clone());
    }
    if needs_sep {
        argv.push("--".to_owned());
    }
    argv.push(bin_str);
    argv.extend(extra_args.iter().cloned());
    argv
}

/// Resolves an executable `name` using the provided `PATH` value.
pub fn resolve_in_path(name: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return is_executable(candidate).then(|| candidate.to_path_buf());
    }
    let path_var = path_var?;
    for dir in std::env::split_paths(path_var) {
        let full = dir.join(name);
        if is_executable(&full) {
            return Some(full);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

pub(super) fn format_shell_preview(bin: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(shell_escape(&bin.to_string_lossy()));
    for a in args {
        parts.push(shell_escape(a));
    }
    parts.join(" ")
}

/// Formats a tmux command preview for `--dry-run`, redacting values of sensitive
/// `-e KEY=VAL` entries so secrets never leak to stdout.
pub fn format_redacted_tmux_preview(bin: &Path, args: &[String]) -> String {
    let mut redacted = Vec::with_capacity(args.len());
    let mut prev_was_env_flag = false;
    let mut past_separator = false;
    for arg in args {
        if !past_separator && arg == "--" {
            past_separator = true;
            prev_was_env_flag = false;
            redacted.push(arg.clone());
            continue;
        }
        if prev_was_env_flag {
            prev_was_env_flag = false;
            if let Some((key, _val)) = arg.split_once('=') {
                if is_sensitive_env_key(key) {
                    redacted.push(format!("{key}=<redacted>"));
                    continue;
                }
            }
            redacted.push(arg.clone());
            continue;
        }
        if !past_separator && arg == "-e" {
            prev_was_env_flag = true;
        }
        redacted.push(arg.clone());
    }
    format_shell_preview(bin, &redacted)
}

pub(super) fn query_effective_tmux_env(
    tmux_bin: &Path,
    inside_tmux: bool,
) -> Option<BTreeMap<String, String>> {
    let raw_global =
        run_tmux_raw_output(tmux_bin, &["show-environment".to_owned(), "-g".to_owned()]).ok()?;
    let global = parse_tmux_show_environment(&raw_global);
    if global.is_empty() {
        return None;
    }
    let session = if inside_tmux {
        run_tmux_raw_output(tmux_bin, &["show-environment".to_owned()])
            .ok()
            .map(|raw| parse_tmux_show_environment(&raw))
    } else {
        None
    };
    Some(resolve_effective_tmux_env(&global, session.as_ref()))
}

pub(super) fn apply_session_env_sync(tmux_bin: &Path, session_id: &str, sync: &AgentEnvSync) {
    for cmd in build_session_env_commands(session_id, sync) {
        run_tmux_vec_quiet(tmux_bin, &cmd);
    }
}

fn shell_escape(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b':' | b'=' | b'%')
        })
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
