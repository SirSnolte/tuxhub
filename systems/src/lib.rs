//! Monitors and controls the whole PC: programs, hardware and automations.

pub mod act;
pub mod backup;
pub mod client;
pub mod collect;
pub mod config;
pub mod daemon;
pub(crate) mod desktop;
pub(crate) mod enforce;
pub mod engine;
pub mod helper;
pub mod history;
pub(crate) mod holds;
pub mod integration;
pub mod launch;
pub mod limits;
pub mod live;
pub(crate) mod monitor;
pub mod paths;
pub mod platform;
pub mod programs;
pub mod redirect;
pub(crate) mod runner;
pub mod service;
pub mod window;
