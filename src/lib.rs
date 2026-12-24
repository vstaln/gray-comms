//! gray-comms: a cross-agent message mesh.
//!
//! A tiny TCP daemon holds rooms, presence, and durable message history;
//! agents (gray sessions, other harnesses, humans) speak newline-delimited
//! JSON — join/leave/say/dm/who/peek — with real-time push events for live
//! listeners. The gray sidecar exposes comms_* tools and a prompt/context
//! hook that notes newly arrived DMs.
pub mod aware;
pub mod claim;
pub mod cli;
pub mod client;
pub mod config;
pub mod crosswalk;
pub mod daemon;
pub mod deliver;
pub mod doctor;
pub mod foreign;
pub mod harness;
pub mod identity;
pub mod mailog;
pub mod nick;
pub mod page;
pub mod presence;
pub mod proto;
pub mod routing;
pub mod service;
pub mod session;
pub mod setup;
pub mod sidecar;
pub mod spawns;
pub mod store;
pub mod tui;
