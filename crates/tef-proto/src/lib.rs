//! tef-proto: pure, panic-free codecs for the protocols spoken by The Endless Forest 3 (v3.41) client.
//!
//! Layers, bottom to top:
//! * [`dpl8`]: DirectPlay 8 over UDP (frames, enumeration, core connect-info / process-completion messages).
//! * [`q3d`]: the Quest3D "Network Manage" channel protocol carried as DirectPlay application data.
//!
//! Every decoder takes untrusted bytes and returns `Result`; none of them panic on malformed input.

#![forbid(unsafe_code)]

pub mod dpl8;
mod guid;
pub mod q3d;
pub mod wire;

pub use guid::{Guid, TEF_APP_GUID};
pub use wire::DecodeError;
