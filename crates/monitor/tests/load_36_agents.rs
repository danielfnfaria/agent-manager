//! 11.2: the load fixture generated at test time.

mod common;

use common::load::{self, AGENTS};
use common::*;
use monitor::nodes::discover_nodes;
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL};
use monitor::reader::IncrementalReader;
use std::fs;
use std::time::Duration;

#[test]
fn load_has_36_agents_with_no_malformed_line_and_36_nodes() {
    let tmp = TempDir::new();
    let transcript = load::generate(&tmp.path().join("claude"));
    let dir = agents_dir(&transcript);

    let files: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| n.starts_with("agent-") && n.ends_with(".jsonl"))
        .collect();
    assert_eq!(files.len(), AGENTS);

    // Anticorruption layer: no transcript (main or agent) has a malformed line.
    let mut reader = IncrementalReader::new(&transcript);
    reader.read_new().unwrap();
    assert_eq!(reader.malformed(), 0, "principal");
    for name in &files {
        let mut reader = IncrementalReader::new(dir.join(name));
        reader.read_new().unwrap();
        assert_eq!(reader.malformed(), 0, "{name}");
    }

    assert_eq!(
        discover_nodes(&session_dir(&transcript)).unwrap().len(),
        AGENTS
    );
}

#[test]
fn load_fills_the_log_to_the_cap_and_produces_36_nodes_in_the_observer() {
    let tmp = TempDir::new();
    let transcript = load::generate(&tmp.path().join("claude"));
    let (_, observer) = Observer::start(
        &transcript,
        Duration::from_millis(200),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .unwrap();
    assert_eq!(observer.nodes().len(), AGENTS);
    assert_eq!(observer.state().log().len(), DEFAULT_LOG_CAP);
}

fn session_dir(transcript: &std::path::Path) -> std::path::PathBuf {
    transcript.with_extension("")
}

/// Not a test: generates the load fixture in the directory given by `LOAD_DESTINATION`,
/// for the `--release` binary measurement (11.4). `cargo test -- --ignored generate_load_for_measurement`.
#[test]
#[ignore = "only for the CPU measurement (11.4)"]
fn generate_load_for_measurement() {
    let destination = std::env::var("LOAD_DESTINATION").expect("set LOAD_DESTINATION");
    load::generate(std::path::Path::new(&destination));
}
