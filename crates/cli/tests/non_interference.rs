//! 10.1 to 10.3: observation without side effects. Always over a static copy
//! (finding 17); nothing here touches the real `~/.claude`.

mod common;

use common::*;
use monitor::discovery::{Request, resolve};
use monitor::observer::{DEFAULT_LOG_CAP, Observer, STALENESS_INTERVAL, now};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

// --- 10.1: access audit ---

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn non_interference_audit_only_opens_for_reading() {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../monitor/src"),
        &mut files,
    );
    assert!(!files.is_empty());
    let forbidden = [
        "File::create",
        "fs::write",
        "fs::remove",
        "fs::rename",
        "fs::copy",
        "fs::create_dir",
        "fs::set_permissions",
        ".write(true)",
        ".append(true)",
        ".create(true)",
        ".create_new(true)",
        ".truncate(true)",
        "std::net",
    ];
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for forbidden in forbidden {
            assert!(
                !text.contains(forbidden),
                "{} uses {forbidden}",
                file.display()
            );
        }
        // Every OpenOptions declares `.read(true)`.
        if text.contains("OpenOptions::new()") {
            assert!(
                text.contains(".read(true)"),
                "{}: OpenOptions without read",
                file.display()
            );
        }
    }
}

// --- 10.1 (revised in the TUI change): no network access ---
//
// The criterion changed from "no network crate in Cargo.lock" to two proofs:
//
// 1. Static, only over what is ours: `domain/` and `app/` do not use `std::net`
//    nor a socket type, and do not declare a network crate as a direct dependency.
// 2. At runtime: the binary runs under `sandbox-exec` with `(deny network*)` and
//    observes normally. It is the requirement ("SHALL NOT perform any network
//    access") tested directly, not by heuristic.
//
// Why Cargo.lock stopped being the criterion: `crossterm` (feature
// `events`, needed to read keys) brings in `mio`, and `signal-hook-mio`
// enables its `net` feature. `crossterm` only uses `UnixStream` to wake up
// the loop on signals. The presence of the type in the transitive dependencies is not the criterion; the
// access is.

const NETWORK_CRATES: [&str; 18] = [
    "tokio",
    "hyper",
    "reqwest",
    "ureq",
    "h2",
    "mio",
    "socket2",
    "openssl",
    "rustls",
    "native-tls",
    "curl",
    "isahc",
    "surf",
    "attohttpc",
    "async-std",
    "smol",
    "tonic",
    "http",
];

#[test]
fn non_interference_no_network_in_own_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for crate_ in [
        "crates/monitor-domain",
        "crates/monitor",
        "crates/memory",
        "crates/cli",
    ] {
        let text = fs::read_to_string(root.join(crate_).join("Cargo.toml")).unwrap();
        let manifest: toml::Table = text.parse().unwrap();
        for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(deps) = manifest.get(table).and_then(|v| v.as_table()) {
                for name in NETWORK_CRATES {
                    assert!(
                        !deps.contains_key(name),
                        "{crate_}/Cargo.toml: direct network crate in [{table}]: {name}"
                    );
                }
            }
        }
        let mut rust_sources = Vec::new();
        sources(&root.join(crate_).join("src"), &mut rust_sources);
        // Names assembled in pieces so that this file does not match itself.
        let forbidden = [
            ["std", "::net"].concat(),
            ["Tcp", "Stream"].concat(),
            ["Tcp", "Listener"].concat(),
            ["Udp", "Socket"].concat(),
            ["Unix", "Stream"].concat(),
            ["Unix", "Listener"].concat(),
        ];
        for file in rust_sources {
            let text = fs::read_to_string(&file).unwrap();
            for p in &forbidden {
                assert!(!text.contains(p.as_str()), "{}: uses {p}", file.display());
            }
        }
    }
}

#[test]
fn non_interference_memory_web_loopback_only_no_network_crates() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let crate_dir = root.join("crates/memory-web");
    let text = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap();
    let manifest: toml::Table = text.parse().unwrap();
    for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = manifest.get(table).and_then(|v| v.as_table()) {
            for name in NETWORK_CRATES {
                assert!(
                    !deps.contains_key(name),
                    "crates/memory-web/Cargo.toml: direct network crate in [{table}]: {name}"
                );
            }
        }
    }
    let mut rust_sources = Vec::new();
    sources(&crate_dir.join("src"), &mut rust_sources);
    assert!(!rust_sources.is_empty());
    let forbidden_outbound = [
        ["Tcp", "Stream::connect"].concat(),
        ["Udp", "Socket"].concat(),
        ["0.0", ".0.0"].concat(),
        ["Ipv4Addr::", "UNSPECIFIED"].concat(),
        ["Ipv6Addr::", "UNSPECIFIED"].concat(),
    ];
    for file in rust_sources {
        let src = fs::read_to_string(&file).unwrap();
        for p in &forbidden_outbound {
            assert!(
                !src.contains(p.as_str()),
                "{}: uses forbidden outbound/non-loopback pattern {p}",
                file.display()
            );
        }
    }
}

#[cfg(target_os = "macos")]
const NO_NETWORK_PROFILE: &str = "(version 1)(allow default)(deny network*)";

/// Requires a usable `sandbox-exec`, **failing** when it is not.
///
/// An earlier version of this returned `false` and the test returned early with a
/// "SKIPPED" message. The problem: `cargo test` counts an early return as
/// `ok`, so the non-interference guarantee passed by **not having run** —
/// which is worse than having no test, because the green suite asserts something nobody
/// verified.
///
/// The two tests that depend on this are `#[cfg(target_os = "macos")]`: on
/// another system they do not exist, which is honest. Inside macOS, the absence
/// of `sandbox-exec` is a **regression of the guarantee**, not a circumstance —
/// `sandbox-exec` is deprecated and may disappear in a future system version, and
/// when it disappears this has to fail loudly so that someone picks the
/// replacement, instead of the suite staying green while proving nothing.
#[cfg(target_os = "macos")]
fn require_sandbox() {
    match Command::new("/usr/bin/sandbox-exec")
        .args(["-p", NO_NETWORK_PROFILE, "/usr/bin/true"])
        .output()
    {
        Ok(o) if o.status.success() => {}
        Ok(o) => panic!(
            "sandbox-exec returned an error ({:?}): {}\n\
             The proof that the observer does not access the network depends on it. If the \
             system removed it, replace the proof (another confinement, or \
             syscall checking) instead of skipping the test.",
            o.status.code(),
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(e) => panic!(
            "sandbox-exec unavailable: {e}\n\
             The proof that the observer does not access the network depends on it. If the \
             system removed it, replace the proof (another confinement, or \
             syscall checking) instead of skipping the test."
        ),
    }
}

/// Minimal local HTTP server: the control does not depend on the internet.
#[cfg(target_os = "macos")]
fn local_server() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            let mut c = connection;
            let mut buf = [0u8; 512];
            let _ = c.read(&mut buf);
            let _ = c.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    port
}

#[cfg(target_os = "macos")]
fn local_curl(port: u16, under_sandbox: bool) -> Option<i32> {
    let url = format!("http://127.0.0.1:{port}/");
    let mut cmd = if under_sandbox {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", NO_NETWORK_PROFILE, "/usr/bin/curl"]);
        c
    } else {
        Command::new("/usr/bin/curl")
    };
    cmd.args(["-s", "--max-time", "3", "-o", "/dev/null", &url])
        .status()
        .unwrap()
        .code()
}

/// Control: proves that the sandbox really blocks the network. Without it, the
/// observer test could pass with a sandbox that blocks nothing.
#[test]
#[cfg(target_os = "macos")]
fn non_interference_control_the_sandbox_blocks_network() {
    require_sandbox();
    let port = local_server();
    assert_eq!(
        local_curl(port, false),
        Some(0),
        "control without sandbox must connect"
    );
    assert_ne!(
        local_curl(port, true),
        Some(0),
        "under (deny network*) curl must not connect"
    );
}

#[test]
#[cfg(target_os = "macos")]
fn non_interference_observer_works_without_network() {
    require_sandbox();
    let tmp = TempDir::new();
    let transcript = copy_session(&tmp, "session_deep");
    let output = Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            NO_NETWORK_PROFILE,
            env!("CARGO_BIN_EXE_agent-manager"),
        ])
        .args(["--headless", "--duration", "0.5", "--interval", "100"])
        .arg(&transcript)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    for expected in ["round 0:", "tokens input=", "measurement:"] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
}

// --- 10.2: non-interference over a static copy ---

#[derive(Debug, PartialEq, Eq)]
struct Capture {
    directory: bool,
    size: u64,
    mtime: Option<SystemTime>,
    mode: u32,
    content: Option<Vec<u8>>,
}

fn capture(root: &Path) -> BTreeMap<PathBuf, Capture> {
    let mut map = BTreeMap::new();
    fn visit(root: &Path, current: &Path, map: &mut BTreeMap<PathBuf, Capture>) {
        for entry in fs::read_dir(current).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::metadata(&path).unwrap();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            map.insert(
                relative,
                Capture {
                    directory: meta.is_dir(),
                    size: meta.len(),
                    mtime: meta.modified().ok(),
                    mode: meta.mode(),
                    content: (!meta.is_dir()).then(|| fs::read(&path).unwrap()),
                },
            );
            if meta.is_dir() {
                visit(root, &path, map);
            }
        }
    }
    visit(root, root, &mut map);
    map
}

fn fixtures() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fixture(""))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn non_interference_data_directory_intact_in_all_fixtures() {
    let names = fixtures();
    assert!(names.len() >= 10, "{names:?}");
    for name in names {
        let tmp = TempDir::new();
        let root = tmp.path().join("data");
        copy_dir(&fixture(&name), &root);
        let before = capture(&root);
        assert!(!before.is_empty(), "{name}");

        let chosen = if name.starts_with("agy_") {
            // Find the first conversation directory under `brain/`.
            let first_id = fs::read_dir(root.join("brain"))
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .min()
                .unwrap_or_else(|| panic!("{name}: no conversation under brain/"));
            monitor::discovery::resolve_antigravity(
                &root,
                &Request {
                    session: Some(first_id),
                    current_dir: tmp.path().to_path_buf(),
                    ..Request::default()
                },
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"))
        } else {
            resolve(
                &root,
                &Request {
                    session: Some(SESSION.into()),
                    current_dir: tmp.path().to_path_buf(),
                    ..Request::default()
                },
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"))
        };

        let (mut poller, mut observer) = Observer::start_for_session(
            &chosen,
            Duration::from_millis(10),
            STALENESS_INTERVAL,
            DEFAULT_LOG_CAP,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        for _ in 0..3 {
            let round = poller.poll().unwrap();
            observer.update(round);
            let now = now();
            let _ = observer.tree(now).counts();
            let _ = observer.busy(now);
        }

        let after = capture(&root);
        assert_eq!(before, after, "the observation changed the copy of {name}");
    }
}

// --- 10.3: transcript no read permission ---

struct RestorePermission(PathBuf, u32);

impl Drop for RestorePermission {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
}

#[test]
fn non_interference_transcript_without_read_permission() {
    // SAFETY: `geteuid` has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: running as root, chmod 000 does not prevent reading");
        return;
    }
    let tmp = TempDir::new();
    let root = tmp.path().join("claude");
    let transcript = copy_session(&tmp, "session_basic");
    let original_mode = fs::metadata(&transcript).unwrap().mode() & 0o7777;
    let _restaura = RestorePermission(transcript.clone(), original_mode);
    fs::set_permissions(&transcript, fs::Permissions::from_mode(0o000)).unwrap();

    // Headless mode is what reads the transcript; without `--headless` the binary only resolves the session.
    let output = Command::new(env!("CARGO_BIN_EXE_agent-manager"))
        .args(["--root", &root.to_string_lossy()])
        .args(["--headless", "--duration", "0.2", "--session", SESSION])
        .output()
        .unwrap();
    assert_ne!(output.status.code(), Some(0));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("no read permission"), "{error}");
    assert!(error.contains(&*transcript.to_string_lossy()), "{error}");
    // `ls -l` the same before and after: the binary did not touch the permission.
    assert_eq!(fs::metadata(&transcript).unwrap().mode() & 0o7777, 0o000);
}

// --- 17.2 (finding 17): the TUI loop over a static copy ---

/// Virtual clock that only delivers touches; it writes nowhere.
struct TouchClock {
    now: Duration,
    base: chrono::DateTime<chrono::Utc>,
    touches: std::collections::VecDeque<Option<monitor::tui::keys::Input>>,
}

impl monitor::tui::event_loop::Environment for TouchClock {
    fn now(&self) -> Duration {
        self.now
    }

    fn now_utc(&self) -> chrono::DateTime<chrono::Utc> {
        self.base + self.now
    }

    fn wait(&mut self, limit: Duration) -> std::io::Result<Option<monitor::tui::keys::Input>> {
        self.now += limit.min(Duration::from_millis(250));
        Ok(self.touches.pop_front().flatten())
    }
}

#[test]
fn non_interference_tui_loop_on_test_backend_leaves_the_copy_intact() {
    use monitor::tui::cpu_meter::Meter;
    use monitor::tui::event_loop::{Parameters, run};
    use monitor::tui::keys::Input as Touch;
    use monitor::tui::theme::Theme;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let tmp = TempDir::new();
    // Static copy of the fixture in a temporary directory; never the real `~/.claude`.
    let transcript = copy_session(&tmp, "session_basic");
    let root = tmp.path().join("claude");
    assert!(transcript.starts_with(tmp.path()));
    let before = capture(&root);
    assert!(before.len() >= 2, "the copy should have files: {before:?}");

    let (mut poller, mut observer) = Observer::start(
        &transcript,
        Duration::from_millis(200),
        STALENESS_INTERVAL,
        DEFAULT_LOG_CAP,
    )
    .expect("observer");
    let mut terminal = Terminal::new(TestBackend::new(140, 30)).expect("test terminal");
    // Several rounds without a touch, pause/resume and help, and finally `q`.
    let mut touches = std::collections::VecDeque::from(vec![None; 8]);
    touches.extend([
        Some(Touch::character('p')),
        Some(Touch::character('?')),
        Some(Touch::character('p')),
        None,
        Some(Touch::character('q')),
    ]);
    let mut environment = TouchClock {
        now: Duration::ZERO,
        base: now(),
        touches,
    };
    let mut meter = Meter::new(|| None, Duration::from_secs(1));
    let output = run(
        &mut terminal,
        &mut environment,
        &mut poller,
        &mut observer,
        &mut meter,
        &Parameters {
            frame_rate: 4,
            theme: Theme::default(),
            config_warnings: Vec::new(),
            initial_view: monitor::tui::layout::View::default(),
        },
    )
    .expect("loop without error");
    assert_eq!(output.code, 0);
    assert!(output.draws >= 1, "the loop should have drawn");

    let after = capture(&root);
    // File tree.
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "the file tree changed"
    );
    // Sizes and mtimes, file by file.
    for (path, a) in &before {
        let d = &after[path];
        assert_eq!(a.size, d.size, "size changed in {path:?}");
        assert_eq!(a.mtime, d.mtime, "mtime changed in {path:?}");
    }
    assert_eq!(before, after, "the TUI loop changed the static copy");
}
