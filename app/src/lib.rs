//! Observer adapters: everything that touches disk, JSON and Claude Code's internal format.

pub mod auto_discovery;
pub mod cli;
pub mod cpu;
pub mod discovery;
pub mod headless;
pub mod launch;
pub mod nodes;
pub mod nodes_antigravity;
pub mod observer;
pub mod opencode;
pub mod polling;
pub mod reader;
pub mod sqlite_ro;
pub mod summary;
pub mod tmux_status;
pub mod translation;
pub mod tui;
