//! The Old Oak Opry: a home audio bridge.
//!
//! Roots are sound sources. The trunk is the bridge. Branches are stream addresses, the thing
//! a speaker plays. Sound passes through memory only and is never stored.

pub mod api;
pub mod appdoor;
pub mod apps;
pub mod auth;
pub mod browser;
pub mod cli;
pub mod config;
pub mod controllers;
mod direct;
pub mod encode;
pub mod flac;
pub mod frontdoor;
#[cfg(unix)]
mod gateway;
pub mod guesses;
mod guidance;
pub mod homenet;
mod hostnames;
pub mod integrations;
pub mod metrics;
pub mod net;
pub mod pages;
pub mod pcm;
pub(crate) mod purchases;
mod remote_stream;
pub mod request_id;
pub mod rootlink;
pub mod secret;
mod soundcheck;
pub mod speaker_list;
pub mod speakers;
pub mod stamp;
pub mod store;
pub mod streamdoor;
mod tls;
mod transcode;
pub mod trunk;
pub mod wav;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locks a mutex. A panic elsewhere while it was held does not stop the bridge: the data
/// behind every mutex here stays usable.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
