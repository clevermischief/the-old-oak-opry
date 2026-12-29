//! The test suite. Everything runs offline; one test runs FFmpeg if it is installed.
// Integration test helpers intentionally panic on setup/assertion failures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod activity;
mod add_on_port;
mod alignment;
mod apps;
mod auth;
mod authz;
mod common;
mod controllers;
mod db_migration;
mod encoder;
mod formats;
mod front_door;
mod gates;
mod hardening;
mod metrics;
mod multi_browser;
mod private_door;
mod rules;
mod small;
mod speakers_view;
mod stream_door;
mod streams;
