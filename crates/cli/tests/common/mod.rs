//! Test utilities: temporary directory with no extra dependency.
#![allow(dead_code)]

pub mod load;
pub mod synthetic;

use monitor_domain::Event;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("agent-manager-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temporary directory");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn fixture(name: &str) -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "..",
        "tests",
        "fixtures",
        name,
    ]
    .iter()
    .collect()
}

pub fn copy_dir(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create destination");
    for entry in fs::read_dir(source).expect("read source") {
        let entry = entry.expect("entry");
        let target = destination.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy");
        }
    }
}

/// User prompt line, valid for the anticorruption layer.
pub fn prompt_line(text: &str) -> String {
    format!(
        r#"{{"type":"user","sessionId":"test-session","timestamp":"2026-11-20T18:44:32.754Z","message":{{"role":"user","content":"{text}"}}}}"#
    )
}

pub fn append(path: &Path, text: &str) {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open to append");
    file.write_all(text.as_bytes()).expect("append");
}

pub fn prompts(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::UserPrompt { summary, .. } => Some(summary.clone()),
            _ => None,
        })
        .collect()
}

// --- sessions copied to a temporary directory (phase D) ---

pub const SESSION: &str = "5e55105e-0000-4000-8000-000000000001";
const PROJECT: &str = "projects/-Users-dev-proj-demo";

/// Copies the fixture to a temporary directory and returns the path of the main transcript.
pub fn copy_session(tmp: &TempDir, fixture_name: &str) -> PathBuf {
    let root = tmp.path().join("claude");
    copy_dir(&fixture(fixture_name), &root);
    root.join(PROJECT).join(format!("{SESSION}.jsonl"))
}

pub fn agents_dir(transcript: &Path) -> PathBuf {
    transcript.with_extension("").join("subagents")
}

pub fn agent_transcript(transcript: &Path, id: &str) -> PathBuf {
    agents_dir(transcript).join(format!("agent-{id}.jsonl"))
}

pub fn agent_meta(transcript: &Path, id: &str) -> PathBuf {
    agents_dir(transcript).join(format!("agent-{id}.meta.json"))
}

/// Sets the mtime to "now - seconds_ago" (only on temporary copies).
pub fn mtime_ago(path: &Path, seconds_ago: u64) {
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
    let f = OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open for mtime");
    f.set_times(std::fs::FileTimes::new().set_modified(t))
        .expect("set mtime");
}

/// Makes the agent's transcript and meta "cold" (very old).
pub fn cool_agent(transcript: &Path, id: &str) {
    mtime_ago(&agent_transcript(transcript, id), 9_000);
    if agent_meta(transcript, id).exists() {
        mtime_ago(&agent_meta(transcript, id), 9_000);
    }
}

/// Rewrites the agent's meta by applying `f` to the JSON (the mtime becomes "now").
pub fn rewrite_meta(transcript: &Path, id: &str, f: impl FnOnce(&mut serde_json::Value)) {
    let path = agent_meta(transcript, id);
    let mut value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("ler meta")).expect("valid meta");
    f(&mut value);
    fs::write(
        &path,
        serde_json::to_string_pretty(&value).expect("serialize"),
    )
    .expect("write meta");
}

pub fn replace_file(file: &Path, new: &str) {
    let temp_file = file.with_extension("novo");
    fs::write(&temp_file, new).expect("write temporary file");
    fs::rename(&temp_file, file).expect("replace");
}
