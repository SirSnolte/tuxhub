//! The part of fan control that the root service (`tuxhub-systems-helper
//! fans`) and the service of the user share: data model, configuration,
//! reading hwmon and the control logic. The helper includes this folder by
//! path, so nothing here may use other modules of the crate.

pub mod backend;
pub mod config;
pub mod engine;
#[cfg(all(test, unix))]
pub(crate) mod fake;
#[cfg(unix)]
pub mod hwmon;
pub mod model;
pub mod roles;
#[cfg(unix)]
pub mod root;
