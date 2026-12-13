//! Load fixture (11.2): 36 subagents and a 1,000-entry log, generated at
//! test time in a temporary directory, from `session_deep`.
//! Nothing is added to `tests/fixtures/`.

use super::{SESSION, agents_dir, copy_dir, fixture};
use std::fs;
use std::path::{Path, PathBuf};

pub const AGENTS: usize = 36;
/// Prompt + response pairs appended to the main transcript; together with what the
/// base fixture already has, they exceed the log's 1,000-entry cap.
const PAIRS: usize = 520;
const PROJECT: &str = "projects/-Users-dev-proj-demo";

fn synthetic_id(n: usize) -> String {
    format!("a{n:016}")
}

/// Generates the load session under `root` (which will be the `--root`) and returns the
/// path of the main transcript.
pub fn generate(root: &Path) -> PathBuf {
    copy_dir(&fixture("session_deep"), root);
    let transcript = root.join(PROJECT).join(format!("{SESSION}.jsonl"));
    let dir = agents_dir(&transcript);

    // Template: the first agent of the base fixture (transcript and meta).
    let id_template = "a0000000000000001";
    let jsonl_template =
        fs::read_to_string(dir.join(format!("agent-{id_template}.jsonl"))).expect("jsonl template");
    let meta_template = fs::read_to_string(dir.join(format!("agent-{id_template}.meta.json")))
        .expect("meta template");

    let existing = fs::read_dir(&dir)
        .expect("ler subagents")
        .filter(|e| {
            e.as_ref()
                .ok()
                .and_then(|e| e.file_name().into_string().ok())
                .is_some_and(|n| n.starts_with("agent-") && n.ends_with(".jsonl"))
        })
        .count();
    for n in 100..(100 + AGENTS - existing) {
        let id = synthetic_id(n);
        fs::write(
            dir.join(format!("agent-{id}.jsonl")),
            jsonl_template.replace(id_template, &id),
        )
        .expect("write agent");
        let meta = meta_template
            .replace(id_template, &id)
            .replace("toolu_21ae632410a1223d94ea36d1", &format!("toolu_load_{n}"));
        fs::write(dir.join(format!("agent-{id}.meta.json")), meta).expect("write meta");
    }

    let mut body = fs::read_to_string(&transcript).expect("ler principal");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    for i in 0..PAIRS {
        let minutes = i / 60;
        let seconds = i % 60;
        let stamp = format!("2026-11-10T08:{minutes:02}:{seconds:02}.000Z");
        body.push_str(&format!(
            r#"{{"type":"user","sessionId":"{SESSION}","timestamp":"{stamp}","message":{{"role":"user","content":"question {i}"}}}}"#
        ));
        body.push('\n');
        body.push_str(&format!(
            r#"{{"type":"assistant","sessionId":"{SESSION}","timestamp":"{stamp}","message":{{"id":"msg_load_{i}","role":"assistant","model":"claude-opus-5","content":[{{"type":"text","text":"answer {i}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":2,"output_tokens":10,"cache_read_input_tokens":100,"cache_creation_input_tokens":5}}}}}}"#
        ));
        body.push('\n');
    }
    fs::write(&transcript, body).expect("write main");
    transcript
}
