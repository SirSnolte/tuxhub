//! The commands the interface calls, and what they do, by subject.

pub(crate) mod hub_settings;
pub(crate) mod install;
pub(crate) mod installed;
pub(crate) mod manage;
pub(crate) mod panels;
pub(crate) mod pins;
pub(crate) mod rpc;
pub(crate) mod running;
pub(crate) mod serve;
pub(crate) mod startup;
pub(crate) mod workshop;

pub(crate) use install::*;
pub(crate) use installed::*;
pub(crate) use manage::*;
pub(crate) use pins::*;
pub(crate) use rpc::*;
pub(crate) use running::*;
pub(crate) use serve::*;
pub(crate) use startup::*;
pub(crate) use workshop::*;
