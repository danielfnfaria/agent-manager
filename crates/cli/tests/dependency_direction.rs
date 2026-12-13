//! Smoke test for the dependency direction (D1): the `domain` must not
//! declare any adapter or TUI library in its `Cargo.toml`.

const FORBIDDEN: [&str; 5] = ["serde_json", "serde", "toml", "ratatui", "crossterm"];
const TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

#[test]
fn core_does_not_depend_on_adapters_or_tui() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../monitor-domain/Cargo.toml");
    let text = std::fs::read_to_string(path).expect("monitor-domain/Cargo.toml readable");
    let manifest: toml::Table = text
        .parse()
        .expect("monitor-domain/Cargo.toml is valid TOML");

    let mut violations = Vec::new();
    for table in TABLES {
        if let Some(deps) = manifest.get(table).and_then(|v| v.as_table()) {
            for name in FORBIDDEN {
                if deps.contains_key(name) {
                    violations.push(format!("[{table}] {name}"));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "monitor-domain/Cargo.toml declares a forbidden dependency: {violations:?}"
    );
}
