//! Project identity resolution and XDG data directory defaults.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Resolves a stable, filesystem-safe project identifier for `dir`.
///
/// Strategy:
/// 1. Canonicalizes `dir` if possible and walks upward looking for `.git`,
///    stopping strictly below `$HOME` or at the filesystem root.
/// 2. Reads `.git/config` (including worktree `.git` files with `gitdir:` and
///    `commondir`) for `[remote "origin"]` `url = ...` and normalizes it into
///    a slug such as `owner--repo`.
/// 3. Falls back to `<dir_name>-<8-hex-fnv1a64-hash-of-canonical-path>` when
///    no origin remote is present.
pub fn resolve_project_id(dir: &Path) -> String {
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let home = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .map(|p| fs::canonicalize(&p).unwrap_or(p));

    resolve_project_id_with_home(&canonical, home.as_deref())
}

/// Internal testable entrypoint that accepts an explicit `home` stop boundary.
pub(crate) fn resolve_project_id_with_home(canonical: &Path, home: Option<&Path>) -> String {
    if let Some(remote_url) = find_git_origin_url(canonical, home) {
        if let Some(slug) = normalize_git_remote_url(&remote_url) {
            return slug;
        }
    }

    fallback_project_id(canonical)
}

/// Default vault directory (`$XDG_DATA_HOME/agent-manager/memory` or
/// `$HOME/.local/share/agent-manager/memory`).
pub fn default_vault_dir() -> PathBuf {
    let xdg = env::var("XDG_DATA_HOME").ok();
    let home = env::var("HOME").ok();
    vault_dir_from_env(xdg.as_deref(), home.as_deref())
}

/// Default isolated Antigravity bundle directory (`$XDG_DATA_HOME/agent-manager/agy-bundle`
/// or `$HOME/.local/share/agent-manager/agy-bundle`).
pub fn default_agy_bundle_dir() -> PathBuf {
    let xdg = env::var("XDG_DATA_HOME").ok();
    let home = env::var("HOME").ok();
    agy_bundle_dir_from_env(xdg.as_deref(), home.as_deref())
}

/// Pure helper to resolve the vault directory from explicit environment values.
pub fn vault_dir_from_env(xdg_data_home: Option<&str>, home: Option<&str>) -> PathBuf {
    data_base_dir(xdg_data_home, home)
        .join("agent-manager")
        .join("memory")
}

/// Pure helper to resolve the Antigravity bundle directory from explicit environment values.
pub fn agy_bundle_dir_from_env(xdg_data_home: Option<&str>, home: Option<&str>) -> PathBuf {
    data_base_dir(xdg_data_home, home)
        .join("agent-manager")
        .join("agy-bundle")
}

fn data_base_dir(xdg_data_home: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(xdg) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg);
    }
    if let Some(h) = home.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(h).join(".local").join("share");
    }
    PathBuf::from(".local").join("share")
}

fn find_git_origin_url(start: &Path, home: Option<&Path>) -> Option<String> {
    let mut cur = start;
    loop {
        if let Some(h) = home {
            if cur == h {
                return None;
            }
        }

        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            return parse_git_config_origin(&dot_git.join("config"));
        }
        if dot_git.is_file() {
            return resolve_worktree_origin(&dot_git, cur);
        }

        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => return None,
        }
    }
}

fn resolve_worktree_origin(dot_git_file: &Path, repo_dir: &Path) -> Option<String> {
    let content = fs::read_to_string(dot_git_file).ok()?;
    let gitdir_raw = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if gitdir_raw.is_empty() {
        return None;
    }

    let gitdir = {
        let p = PathBuf::from(gitdir_raw);
        if p.is_absolute() { p } else { repo_dir.join(p) }
    };

    if let Some(url) = parse_git_config_origin(&gitdir.join("config")) {
        return Some(url);
    }

    // Git worktrees keep shared config in the parent common dir referenced by `commondir`.
    if let Ok(common_raw) = fs::read_to_string(gitdir.join("commondir")) {
        let trimmed = common_raw.trim();
        if !trimmed.is_empty() {
            let common_path = PathBuf::from(trimmed);
            let resolved = if common_path.is_absolute() {
                common_path
            } else {
                gitdir.join(common_path)
            };
            return parse_git_config_origin(&resolved.join("config"));
        }
    }

    None
}

fn parse_git_config_origin(config_path: &Path) -> Option<String> {
    let content = fs::read_to_string(config_path).ok()?;
    let mut in_origin_remote = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1].trim();
            in_origin_remote = is_origin_remote_header(header);
            continue;
        }
        if in_origin_remote {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim().eq_ignore_ascii_case("url") {
                    let url = v.trim();
                    if !url.is_empty() {
                        return Some(url.to_owned());
                    }
                }
            }
        }
    }
    None
}

fn is_origin_remote_header(header: &str) -> bool {
    let mut parts = header.splitn(2, char::is_whitespace);
    let Some(section) = parts.next() else {
        return false;
    };
    if !section.eq_ignore_ascii_case("remote") {
        return false;
    }
    let Some(rest) = parts.next() else {
        return false;
    };
    rest.trim() == "\"origin\""
}

/// Normalizes a Git remote URL (SSH, HTTPS, `ssh://`, `git://`) into a safe
/// filesystem slug such as `owner--repo`.
pub fn normalize_git_remote_url(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    if without_git.is_empty() {
        return None;
    }

    let path_part = if let Some(after_scheme) = without_git.split_once("://").map(|(_, r)| r) {
        // Drop authority (`user@host:port/`).
        after_scheme.split_once('/').map(|(_, p)| p)?
    } else if let Some((left, right)) = without_git.split_once(':') {
        // SCP-like syntax: `git@github.com:owner/repo`.
        if !left.contains('/') {
            right
        } else {
            without_git
        }
    } else {
        without_git
    };

    let segments: Vec<String> = path_part
        .trim_matches('/')
        .split('/')
        .filter_map(|seg| {
            let s = sanitize_segment(seg);
            if s.is_empty() { None } else { Some(s) }
        })
        .collect();

    if segments.is_empty() {
        None
    } else {
        Some(segments.join("--"))
    }
}

fn fallback_project_id(canonical: &Path) -> String {
    let base_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_segment)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "project".to_owned());

    let hash64 = fnv1a_64(canonical.to_string_lossy().as_bytes());
    let folded32 = ((hash64 >> 32) ^ hash64) as u32;
    format!("{base_name}-{folded32:08x}")
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}
