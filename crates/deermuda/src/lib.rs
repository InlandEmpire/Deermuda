//! Deermuda: an original multiplayer server compatible with The Endless Forest 3. Game-specific names and values
//! come from `deermuda_interop`; everything here is Deermuda's own.
//!
//! * [`dplay`]: DirectPlay 8 host (sessions, reliability, connect-info exchange).
//! * [`q3d_server`]: the shared-variable relay the client's networking talks to.
//! * [`server`]: both glued together, sans-IO.
//! * [`http`]: web login, only over Deermuda-Client-Launcher's encrypted connection.
//! * [`tls`]: the server's own key for that encrypted connection.
//! * [`run`]: sockets + event loop.
//! * [`guard`]: abuse limits for the internet-facing side.

#![forbid(unsafe_code)]

pub mod guard;
pub mod tls;
pub mod config;
pub mod dplay;
pub mod http;
pub mod q3d_server;
pub mod run;
pub mod server;
pub mod accounts;
pub mod console;
pub mod author;
