//! Monitors and controls the whole PC: programs, hardware and automations.

pub mod act;
pub mod backup;
pub mod client;
pub mod collect;
pub mod config;
pub mod daemon;
pub mod engine;
pub mod history;
pub mod integration;
pub mod live;
pub(crate) mod monitor;
pub mod paths;
pub mod platform;
pub mod programs;
pub(crate) mod runner;
pub mod service;
pub mod window;
