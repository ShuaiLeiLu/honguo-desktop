//! `hg-desktop`: desktop capability layer. Pure logic modules are shared from
//! `hg-core`; window/tray/power/shell/update/announcement services live here
//! with injectable system traits and real platform command backends.

pub mod announcement;
pub mod boss_key;
pub mod diagnostics;
pub mod passthrough;
pub mod power;
pub mod shell;
pub mod source_pack;
pub mod state;
pub mod stealth;
pub mod system;
pub mod tray;
pub mod update;
pub mod web_login;
pub mod window;

pub use hg_core::ipc_security;
pub use hg_core::preferences;
pub use hg_core::settings;
pub use hg_core::shortcuts;
pub use hg_core::sidebar;
pub use hg_net::proxy;
