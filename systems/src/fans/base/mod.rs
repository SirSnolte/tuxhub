//! The part of fan control that the root service (`tuxhub-systems-helper
//! fans`) and the service of the user share: data model, configuration,
//! reading hwmon and the control logic. The helper includes this folder by
//! path, so nothing here may use other modules of the crate.

pub mod amdgpu;
pub mod backend;
pub mod calibrate;
pub mod config;
pub mod engine;
#[cfg(all(test, unix))]
pub(crate) mod fake;
#[cfg(unix)]
pub mod hwmon;
pub mod lhm;
pub mod model;
#[cfg(unix)]
pub mod nvml;
#[cfg(all(test, unix))]
pub(crate) mod rig;
pub mod roles;
pub mod root;
