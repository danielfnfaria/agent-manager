//! Discovery of nodes from disk (D3): one node per `agent-<id>.jsonl`.
//!
//! The key is the `<id>` **from the file name**, never the `toolUseId`. Read-only:
//! lists directories, reads the meta and queries mtimes.

use chrono::{DateTime, Utc};
use monitor_domain::{AgentId, AgentMeta, AgentNode, ToolUseId};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A node and the path of the transcript that originated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNode {
    pub node: AgentNode,
    pub transcript: PathBuf,
}

/// Directory of a session's agents: the transcript without the extension
/// (`<session>.jsonl` -> `<session>/`).
pub fn session_dir(transcript: &Path) -> PathBuf {
    transcript.with_extension("")
}

fn mtime(path: &Path) -> io::Result<DateTime<Utc>> {
    fs::metadata(path)?.modified().map(DateTime::<Utc>::from)
}

/// `agent-<id>.jsonl` -> `<id>`. The `.meta.json` does not end in `.jsonl`.
fn id_from_file(name: &str) -> Option<&str> {
    let id = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?;
    (!id.is_empty()).then_some(id)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

/// Meta cache invalidation key, taken from a single `stat`.
///
/// Measured on APFS (task 11.5): the mtime has nanosecond resolution and
/// distinguished 4,000 of 4,000 immediate rewrites, including same-size ones.
/// Even so the key includes size and inode, at no extra cost (same `stat`),
/// because other file systems have coarse mtimes (1 s on HFS+/ext3) and a
/// rewrite in the same window would go unnoticed: the resumed agent would go
/// back to being stuck in "completed" (finding no. 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MetaKey {
    mtime: DateTime<Utc>,
    size: u64,
    inode: u64,
}

fn meta_key(path: &Path) -> io::Result<MetaKey> {
    let m = fs::metadata(path)?;
    Ok(MetaKey {
        mtime: m.modified().map(DateTime::<Utc>::from)?,
        size: m.len(),
        inode: m.ino(),
    })
}

/// Reads the meta snapshot. Missing, unreadable or still half-written becomes
/// `None` (unknown fields, not invented defaults); the next round rereads.
fn read_meta(path: &Path) -> io::Result<Option<AgentMeta>> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(value) = serde_json::from_str::<Value>(&content) else {
        return Ok(None);
    };
    Ok(Some(AgentMeta {
        kind: text(&value, "agentType"),
        description: text(&value, "description"),
        tool_use_id: text(&value, "toolUseId").map(ToolUseId::new),
        depth: value
            .get("spawnDepth")
            .and_then(Value::as_u64)
            .and_then(|d| u32::try_from(d).ok()),
        parent: text(&value, "parentAgentId").map(AgentId::new),
        model: text(&value, "model"),
        finished: value.get("finished").and_then(Value::as_bool),
        stopped_by_user: value.get("stoppedByUser").and_then(Value::as_bool),
    }))
}

/// Per-file cache of the meta snapshot (11.5). It is a **cache, not state**: it
/// only avoids rereading and reparsing a file that did not change; the agent's
/// state remains derived on each round from (snapshot, mtimes, now) (D5). Only
/// readable snapshots enter: a half-written meta is never stored, and the next
/// round rereads.
#[derive(Debug, Default)]
pub struct Discoverer {
    meta: HashMap<PathBuf, (MetaKey, AgentMeta)>,
}

impl Discoverer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Does a `stat` (cheap) and only reads + parses when the key changed. Returns
    /// the snapshot and the meta's mtime.
    fn meta(&mut self, path: &Path) -> io::Result<(Option<AgentMeta>, Option<DateTime<Utc>>)> {
        let key = match meta_key(path) {
            Ok(c) => c,
            Err(e) => {
                self.meta.remove(path);
                return if e.kind() == io::ErrorKind::NotFound {
                    Ok((None, None))
                } else {
                    Err(e)
                };
            }
        };
        if let Some((stored, meta)) = self.meta.get(path) {
            if *stored == key {
                return Ok((Some(meta.clone()), Some(key.mtime)));
            }
        }
        // `stat` before the read: if the file changes between the two, the new
        // content stays under the old key and the next round rereads (errs on the safe side).
        let meta = read_meta(path)?;
        match &meta {
            Some(m) => {
                self.meta.insert(path.to_owned(), (key, m.clone()));
            }
            None => {
                self.meta.remove(path);
            }
        }
        Ok((meta, Some(key.mtime)))
    }

    /// Discovers the nodes under `session_dir`, at any depth. A missing
    /// directory is not an error: the session simply has no agents. A node whose
    /// transcript vanished in the middle of the scan is ignored (the next round decides).
    pub fn discover(&mut self, session_dir: &Path) -> io::Result<Vec<DiscoveredNode>> {
        let mut files = Vec::new();
        scan(session_dir, &mut files)?;
        files.sort();
        let mut nodes: BTreeMap<AgentId, DiscoveredNode> = BTreeMap::new();
        for transcript in files {
            let Some(id) = transcript
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(id_from_file)
            else {
                continue;
            };
            let id = AgentId::new(id);
            if nodes.contains_key(&id) {
                continue;
            }
            let transcript_mtime = match mtime(&transcript) {
                Ok(m) => Some(m),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let (meta, meta_mtime) = self.meta(&transcript.with_extension("meta.json"))?;
            nodes.insert(
                id.clone(),
                DiscoveredNode {
                    node: AgentNode {
                        id,
                        meta,
                        meta_mtime,
                        transcript_mtime,
                    },
                    transcript,
                },
            );
        }
        // The meta of an agent that vanished from disk does not stay in the cache.
        let alive: std::collections::HashSet<PathBuf> = nodes
            .values()
            .map(|n| n.transcript.with_extension("meta.json"))
            .collect();
        self.meta.retain(|path, _| alive.contains(path));
        Ok(nodes.into_values().collect())
    }
}

fn scan(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        // `file_type` comes from `readdir` itself; `Path::is_dir` would do a `stat` per entry.
        let is_dir = entry.file_type()?.is_dir();
        let path = entry.path();
        if is_dir {
            scan(&path, found)?;
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(id_from_file)
            .is_some()
        {
            found.push(path);
        }
    }
    Ok(())
}

/// Discovery without a cache (each call rereads all the meta). Continuous
/// observation uses [`Discoverer`].
pub fn discover_nodes(session_dir: &Path) -> io::Result<Vec<DiscoveredNode>> {
    Discoverer::new().discover(session_dir)
}
