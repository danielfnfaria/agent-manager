//! Isolated loopback-only (`127.0.0.1`) HTTP/1.1 web server exposing the
//! read-only memory inspector and effective-usage dashboard.
//!
//! Architectural guarantees:
//! - Zero external network/HTTP/async crates (`std::net::TcpListener` only).
//! - Binds strictly to `127.0.0.1` (`Ipv4Addr::LOCALHOST`); never binds wildcard
//!   interfaces and never performs any outbound network connections.
//! - Strictly read-only over agent session transcripts and never records fake
//!   usage telemetry while browsing the dashboard.

pub mod api;
pub mod http;

use crate::api::WebContext;
use crate::http::{HttpResponse, ParseError, read_request, write_response};
use memory::DEFAULT_ANALYTICS_DAYS;
use monitor::discovery::default_claude_root;
use monitor::nodes_codex::default_codex_root;
use monitor::opencode::default_opencode_root;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Default loopback TCP port for `agent-manager memory web`.
pub const DEFAULT_WEB_PORT: u16 = 7878;

/// Configuration for the local memory web dashboard server.
#[derive(Debug, Clone)]
pub struct WebConfig {
    pub vault_dir: PathBuf,
    pub project_dir: PathBuf,
    pub port: u16,
    pub open_browser: bool,
    pub default_days: usize,
    pub claude_root: Option<PathBuf>,
    pub agy_root: Option<PathBuf>,
    pub opencode_root: Option<PathBuf>,
    pub codex_root: Option<PathBuf>,
}

impl WebConfig {
    /// Populates platform session roots from standard `$HOME` / `$CLAUDE_CONFIG_DIR` / `$XDG_DATA_HOME` / `$CODEX_HOME` locations.
    pub fn with_default_platform_roots(
        vault_dir: PathBuf,
        project_dir: PathBuf,
        port: u16,
        open_browser: bool,
    ) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let claude_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let xdg_data = std::env::var("XDG_DATA_HOME").ok();
        let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
        let claude_root = default_claude_root(home.as_deref(), claude_config_dir.as_deref());
        let agy_root = home
            .as_ref()
            .map(|h| h.join(".gemini").join("antigravity-cli"));
        let opencode_root = default_opencode_root(xdg_data.as_deref(), home.as_deref());
        let codex_root = default_codex_root(home.as_deref(), codex_home.as_deref());
        Self {
            vault_dir,
            project_dir,
            port,
            open_browser,
            default_days: DEFAULT_ANALYTICS_DAYS,
            claude_root,
            agy_root,
            opencode_root,
            codex_root,
        }
    }
}

/// Handle to a running background loopback server (useful for integration tests).
pub struct ServerHandle {
    addr: SocketAddrV4,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Returns the bound loopback URL (`http://127.0.0.1:<port>`).
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    /// Returns the bound loopback port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Signals the accept loop to stop and waits for it to join.
    pub fn shutdown(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn build_context(cfg: &WebConfig) -> WebContext {
    WebContext {
        vault_dir: cfg.vault_dir.clone(),
        default_project_id: memory::resolve_project_id(&cfg.project_dir),
        default_days: cfg.default_days.clamp(1, 365),
        claude_root: cfg.claude_root.clone(),
        agy_root: cfg.agy_root.clone(),
        opencode_root: cfg.opencode_root.clone(),
        codex_root: cfg.codex_root.clone(),
    }
}

fn bind_loopback(port: u16) -> io::Result<(TcpListener, SocketAddrV4)> {
    let bind_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let listener = TcpListener::bind(bind_addr)?;
    let local = match listener.local_addr()? {
        std::net::SocketAddr::V4(v4) => v4,
        std::net::SocketAddr::V6(_) => {
            return Err(io::Error::other("expected IPv4 loopback address"));
        }
    };
    Ok((listener, local))
}

/// Starts the loopback server on a background thread and returns a [`ServerHandle`].
pub fn start_background(cfg: WebConfig) -> io::Result<ServerHandle> {
    let (listener, local) = bind_loopback(cfg.port)?;
    listener.set_nonblocking(true)?;
    let ctx = Arc::new(build_context(&cfg));
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_loop = Arc::clone(&shutdown);

    let join = thread::spawn(move || {
        accept_loop(listener, ctx, shutdown_loop);
    });

    Ok(ServerHandle {
        addr: local,
        shutdown,
        join: Some(join),
    })
}

/// Runs the loopback web server in the foreground until interrupted (`Ctrl+C`).
pub fn serve(cfg: WebConfig) -> Result<(), String> {
    let (listener, local) = bind_loopback(cfg.port).map_err(|e| {
        format!(
            "failed to bind memory web server on 127.0.0.1:{}: {e}",
            cfg.port
        )
    })?;
    let ctx = Arc::new(build_context(&cfg));
    let url = format!("http://127.0.0.1:{}", local.port());

    println!("agent-manager memory web UI listening on {url}");
    println!("  vault:   {}", ctx.vault_dir.display());
    println!("  project: {}", ctx.default_project_id);
    println!("  mode:    read-only loopback (127.0.0.1 only) — press Ctrl+C to stop");

    if cfg.open_browser {
        open_in_browser(&url);
    }

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let ctx_clone = Arc::clone(&ctx);
                thread::spawn(move || handle_connection(stream, &ctx_clone));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => break,
            Err(_) => thread::sleep(Duration::from_millis(25)),
        }
    }
    Ok(())
}

fn accept_loop(listener: TcpListener, ctx: Arc<WebContext>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let ctx_clone = Arc::clone(&ctx);
                thread::spawn(move || handle_connection(stream, &ctx_clone));
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn handle_connection(stream: TcpStream, ctx: &WebContext) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let Ok(mut writer) = stream.try_clone() else {
        return;
    };

    match read_request(stream) {
        Ok(req) => {
            let head_only = req.method == "HEAD";
            let resp = api::dispatch(ctx, &req);
            let _ = write_response(&mut writer, &resp, head_only);
        }
        Err(ParseError::Empty | ParseError::Io(_)) => {}
        Err(ParseError::BadRequest(msg)) => {
            let resp = HttpResponse::error(400, msg);
            let _ = write_response(&mut writer, &resp, false);
        }
    }
}

fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();

    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).spawn();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = url;
}
