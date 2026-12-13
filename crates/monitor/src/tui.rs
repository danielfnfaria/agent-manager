//! Terminal interface. The layout is a pure function over an immutable
//! snapshot (D4); only `draw`, `terminal` and `event_loop` touch
//! `ratatui`/`crossterm`.

pub mod config;
pub mod console;
pub mod cpu_meter;
pub mod divider;
pub mod draw;
pub mod event_loop;
pub mod frame;
pub mod graph;
pub mod keys;
pub mod layout;
pub mod swarm_art;
pub mod term_gfx;
pub mod terminal;
pub mod theme;
pub mod tmux_resize;
