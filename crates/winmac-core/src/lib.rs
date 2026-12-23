//! Shared plumbing for every WinMac crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`profile`]: the user's title profile, the offsets the hooks need.
//! * [`run_config`]: unified run-configuration resolver, hardware policy,
//!   declarative user-intent profiles, safety fallbacks, and run fingerprints.

pub mod config;
pub mod logging;
pub mod pad;
pub mod policy;
pub mod profile;
pub mod run_config;

pub use config::{Config, normalize_host_path};
pub use policy::{PolicyError, ensure_outside_repo};
