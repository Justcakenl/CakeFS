//! Shared safe core used by both screens: path protection, the action log,
//! the trash, delete/move/copy engines, mounts, config and theme.

pub mod config;
pub mod delete;
pub mod desktop;
pub mod entry;
pub mod fsops;
pub mod keys;
pub mod log;
pub mod mounts;
pub mod names;
pub mod prefs;
pub mod recent;
pub mod safety;
pub mod sha256;
pub mod signals;
pub mod system_theme;
pub mod theme;
pub mod transfer;
pub mod trash;
pub mod undo;
