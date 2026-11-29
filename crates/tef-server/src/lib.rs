//! tef-server: an emulator of The Endless Forest 3 multiplayer service.
//!
//! * [`dplay`]: DirectPlay 8 host (sessions, reliability, connect-info exchange).
//! * [`q3d_server`]: the Quest3D Network Manage server logic that the game's network graphs talk to.
//! * [`server`]: both glued together, sans-IO.
//! * [`http`]: the plain-HTTP bootstrap files.
//! * [`run`]: sockets + event loop.
//! * [`guard`]: abuse limits for the internet-facing side.

#![forbid(unsafe_code)]

pub mod guard;
pub mod config;
pub mod dplay;
pub mod http;
pub mod q3d_server;
pub mod run;
pub mod server;
pub mod accounts;
pub mod console;
pub mod author;
