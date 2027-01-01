//! The node's modules, as a library for the binary (main.rs) and the fuzz targets.

pub mod api;
mod called;
#[cfg(windows)]
pub mod client;
pub mod config;
#[cfg(test)]
pub(crate) mod counted;
pub mod encryption_keys;
pub mod exchange;
pub mod guard;
pub mod guest;
pub(crate) mod held;
pub mod invite;
pub mod kel;
pub mod key_records;
pub mod late;
pub mod leaving;
pub mod live;
pub mod mcpl;
pub mod meter;
pub mod net;
pub mod node;
pub mod people;
pub mod take_off;
mod places;
pub mod port;
pub mod private_fs;
mod away;
mod free_again;
mod given_again;
mod put_back;
mod shut;
pub mod questions;
pub mod reactions;
mod refusals;
mod relay_tls;
pub mod restart;
pub mod search;
pub mod store;
pub mod ui;
pub mod waits;
pub mod wake;
pub(crate) mod ways;
pub mod welcome;
pub mod words;
