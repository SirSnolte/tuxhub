//! Monitors and controls the whole PC: programs, hardware and automations.

pub mod act;
pub mod active;
pub mod backup;
pub mod cleanup;
pub mod client;
pub mod collect;
pub mod config;
pub mod daemon;
pub(crate) mod desktop;
pub mod elevate;
pub(crate) mod enforce;
pub mod engine;
pub mod fans;
pub mod folders;
pub mod helper;
pub mod history;
pub(crate) mod holds;
pub mod integration;
pub mod launch;
pub mod limits;
pub mod live;
pub(crate) mod logs;
pub(crate) mod monitor;
pub(crate) mod optimize;
pub mod paths;
pub mod platform;
pub mod programs;
pub mod progress;
#[cfg(unix)]
pub mod redirect;
pub(crate) mod runner;
pub mod service;
#[cfg(windows)]
pub mod shortcuts;
pub mod window;
