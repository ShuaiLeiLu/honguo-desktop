//! `hg-account`: phone/web login, encrypted account session service, official
//! favorites/folders, interactions, creator APIs, cloud progress sync and
//! offline pending-sync queue orchestration.

pub mod creator_album;
pub mod extras;
pub mod favorites;
pub mod http;
pub mod pending_sync;
pub mod phone_login;
pub mod session;
pub mod session_ops;
pub mod web_login;
