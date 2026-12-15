//! Opens clicked or cursor-selected Markdown (`.md` / `.markdown`) links and paths
//! in a floating tmux popup rendered with `glow -p` (`agent-manager tmux-open`).

use super::resolve_in_path;
use super::term_popup::{
    TermPopupAttachSpec, build_term_popup_attach_args, build_term_scratch_option_commands,
    resolve_socket_path,
};
use super::tmux::{
    ensure_popup_escape_binding, run_tmux_output, run_tmux_quiet, run_tmux_vec_quiet,
};
use crate::cli::TmuxOpenOptions;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Name prefix shared by transient Markdown viewer sessions (`am-md-<pid>`),
/// allowing `bind-key -n Escape` to close the viewer popup cleanly on `Esc`.
pub const MD_POPUP_SESSION_PREFIX: &str = "am-md-";

/// Builds a transient tmux session name for `agent-manager tmux-open`.
pub fn md_popup_session_name(pid: u32) -> String {
    format!("{MD_POPUP_SESSION_PREFIX}{pid}")
}

/// Resolved Markdown target ready to be opened by `glow -p`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownTarget {
    LocalFile(PathBuf),
    RemoteUrl(String),
}

impl MarkdownTarget {
    /// Short human-readable title shown in the tmux popup border.
    pub fn popup_title(&self) -> String {
        match self {
            Self::LocalFile(path) => path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("markdown")
                .to_owned(),
            Self::RemoteUrl(url) => {
                let without_query = url.split(['?', '#']).next().unwrap_or(url);
                without_query
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("markdown")
                    .to_owned()
            }
        }
    }

    /// Argument passed to `glow -p`.
    pub fn as_glow_arg(&self) -> String {
        match self {
            Self::LocalFile(path) => path.to_string_lossy().into_owned(),
            Self::RemoteUrl(url) => url.clone(),
        }
    }
}

/// Decodes `%XX` percent-encoded sequences (UTF-8 aware).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_inline_markdown_target(raw: &str) -> &str {
    if let Some(pos) = raw.find("](") {
        let rest = &raw[pos + 2..];
        return rest.split(')').next().unwrap_or(rest);
    }
    raw
}

fn strip_enclosing_punctuation(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        let next = s
            .trim_start_matches(['(', '[', '{', '<', '\'', '"', '`'])
            .trim_end_matches([')', ']', '}', '>', '\'', '"', '`', ',', '.', ';', ':']);
        if next.len() == s.len() {
            return next;
        }
        s = next;
    }
}

/// Strips trailing `:line` or `:line:col` suffixes (e.g. `README.md:42:10` -> `README.md`).
fn strip_line_col_suffix(raw: &str) -> &str {
    let mut current = raw;
    for _ in 0..2 {
        let Some((prefix, suffix)) = current.rsplit_once(':') else {
            break;
        };
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            current = prefix;
        } else {
            break;
        }
    }
    current
}

/// Returns `true` when `path` ends with `.md` or `.markdown` (ASCII case-insensitive)
/// and has a non-empty filename stem before the extension.
pub fn has_markdown_extension(path: &str) -> bool {
    let file_part = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = file_part.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && (ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// Resolves a Markdown target from a tmux OSC 8 `hyperlink` or plain-text `word`.
///
/// Prefers `hyperlink` when non-empty; returns `None` for empty inputs or non-Markdown links.
pub fn resolve_markdown_target(
    hyperlink: Option<&str>,
    word: Option<&str>,
    cwd: &Path,
    home: Option<&Path>,
) -> Option<MarkdownTarget> {
    let raw = hyperlink
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| word.map(str::trim).filter(|s| !s.is_empty()))?;

    let cleaned = strip_enclosing_punctuation(extract_inline_markdown_target(raw));
    if cleaned.is_empty() {
        return None;
    }

    if cleaned.starts_with("http://") || cleaned.starts_with("https://") {
        let without_fragment = cleaned.split('#').next().unwrap_or(cleaned);
        let path_part = without_fragment
            .split('?')
            .next()
            .unwrap_or(without_fragment);
        if has_markdown_extension(path_part) {
            return Some(MarkdownTarget::RemoteUrl(without_fragment.to_owned()));
        }
        return None;
    }

    if let Some(rest) = cleaned.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        let without_frag = rest.split(['#', '?']).next().unwrap_or(rest);
        let decoded = percent_decode(without_frag);
        let path_str = strip_line_col_suffix(&decoded);
        if !has_markdown_extension(path_str) {
            return None;
        }
        return Some(MarkdownTarget::LocalFile(PathBuf::from(path_str)));
    }

    let without_frag = cleaned.split(['#', '?']).next().unwrap_or(cleaned);
    let path_str = strip_line_col_suffix(without_frag);
    if !has_markdown_extension(path_str) {
        return None;
    }

    let expanded = if let Some(rest) = path_str.strip_prefix("~/") {
        if let Some(home_dir) = home {
            home_dir.join(rest)
        } else {
            PathBuf::from(path_str)
        }
    } else {
        let p = PathBuf::from(path_str);
        if p.is_absolute() { p } else { cwd.join(p) }
    };

    Some(MarkdownTarget::LocalFile(expanded))
}

/// Resolves the `glow` binary in `PATH`, falling back to optional `fallback_dirs`.
pub fn resolve_glow_in(path_env: Option<&OsStr>, fallback_dirs: &[&Path]) -> Option<PathBuf> {
    if let Some(found) = resolve_in_path("glow", path_env) {
        return Some(found);
    }
    for dir in fallback_dirs {
        let candidate = dir.join("glow");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Inputs for [`build_md_popup_args`].
pub struct MdPopupSpec<'a> {
    pub width: &'a str,
    pub height: &'a str,
    pub client: Option<&'a str>,
    pub title: &'a str,
    pub cwd: &'a Path,
    pub glow_bin: &'a Path,
    pub target_arg: &'a str,
}

/// Builds the tmux `display-popup` arguments to render a Markdown target with `glow -p`.
pub fn build_md_popup_args(spec: &MdPopupSpec<'_>) -> Vec<String> {
    let mut args = vec!["display-popup".to_owned(), "-E".to_owned()];
    if let Some(c) = spec.client.filter(|s| !s.trim().is_empty()) {
        args.push("-c".to_owned());
        args.push(c.to_owned());
    }
    args.push("-w".to_owned());
    args.push(spec.width.to_owned());
    args.push("-h".to_owned());
    args.push(spec.height.to_owned());
    args.push("-T".to_owned());
    args.push(format!(" {} ", spec.title));
    args.push("-d".to_owned());
    args.push(spec.cwd.to_string_lossy().into_owned());
    args.push("--".to_owned());
    args.push(spec.glow_bin.to_string_lossy().into_owned());
    args.push("-p".to_owned());
    args.push(spec.target_arg.to_owned());
    args
}

/// Builds the tmux `display-message` arguments shown when `glow` is not installed.
pub fn build_missing_glow_message_args(client: Option<&str>) -> Vec<String> {
    let mut args = vec!["display-message".to_owned()];
    if let Some(c) = client.filter(|s| !s.trim().is_empty()) {
        args.push("-c".to_owned());
        args.push(c.to_owned());
    }
    args.push(
        "agent-manager: glow not found in PATH (install with `brew install glow`)".to_owned(),
    );
    args
}

/// Builds the tmux `new-session -d` arguments that host `glow -p` inside a transient
/// `am-md-*` session so pressing `Esc` closes the Markdown popup cleanly.
pub fn build_md_session_create_args(
    session_name: &str,
    cwd: &Path,
    glow_bin: &Path,
    target_arg: &str,
) -> Vec<String> {
    vec![
        "new-session".to_owned(),
        "-d".to_owned(),
        "-P".to_owned(),
        "-F".to_owned(),
        "#{session_id}".to_owned(),
        "-s".to_owned(),
        session_name.to_owned(),
        "-c".to_owned(),
        cwd.to_string_lossy().into_owned(),
        "--".to_owned(),
        glow_bin.to_string_lossy().into_owned(),
        "-p".to_owned(),
        target_arg.to_owned(),
    ]
}

struct KillSessionGuard<'a> {
    tmux_bin: &'a Path,
    session_target: String,
}

impl Drop for KillSessionGuard<'_> {
    fn drop(&mut self) {
        run_tmux_quiet(self.tmux_bin, &["kill-session", "-t", &self.session_target]);
    }
}

/// Executes `agent-manager tmux-open`: opens Markdown links/paths in a floating `glow -p`
/// tmux popup (closable with `Esc` or `q`), displays a status-line hint if `glow` is
/// unavailable, and silently ignores non-Markdown clicks or missing local files.
pub fn run_tmux_open(opts: &TmuxOpenOptions) -> Result<u8, String> {
    let cwd = opts
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let home = std::env::var_os("HOME").map(PathBuf::from);

    let Some(target) = resolve_markdown_target(
        opts.hyperlink.as_deref(),
        opts.word.as_deref(),
        &cwd,
        home.as_deref(),
    ) else {
        return Ok(0);
    };

    if let MarkdownTarget::LocalFile(ref path) = target {
        if !path.is_file() {
            return Ok(0);
        }
    }

    let path_env = std::env::var_os("PATH");
    let tmux_bin = resolve_in_path("tmux", path_env.as_deref())
        .ok_or_else(|| "tmux not found in PATH".to_owned())?;

    let Some(glow_bin) = resolve_glow_in(path_env.as_deref(), &[]) else {
        let msg_args = build_missing_glow_message_args(opts.client.as_deref());
        run_tmux_vec_quiet(&tmux_bin, &msg_args);
        return Ok(0);
    };

    let monitor_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-manager"));
    ensure_popup_escape_binding(&tmux_bin, &monitor_bin);

    let title = format!(" {} · Esc close ", target.popup_title());
    let target_arg = target.as_glow_arg();
    let session_name = md_popup_session_name(std::process::id());
    let create_args = build_md_session_create_args(&session_name, &cwd, &glow_bin, &target_arg);
    let md_session_id = run_tmux_output(&tmux_bin, &create_args)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| session_name.clone());
    let _cleanup = KillSessionGuard {
        tmux_bin: &tmux_bin,
        session_target: md_session_id.clone(),
    };
    for cmd in build_term_scratch_option_commands(&md_session_id) {
        run_tmux_vec_quiet(&tmux_bin, &cmd);
    }

    let socket_path = resolve_socket_path(&tmux_bin);
    let popup_args = build_term_popup_attach_args(&TermPopupAttachSpec {
        width: &opts.width,
        height: &opts.height,
        client: opts.client.as_deref(),
        title: &title,
        cwd: &cwd,
        tmux_bin: &tmux_bin,
        socket_path: socket_path.as_deref(),
        scratch_name: &session_name,
    });

    let status = Command::new(&tmux_bin)
        .args(&popup_args)
        .status()
        .map_err(|e| format!("failed to open tmux markdown popup: {e}"))?;
    if !status.success() {
        return Err(format!("tmux display-popup failed with status {status}"));
    }
    Ok(0)
}
