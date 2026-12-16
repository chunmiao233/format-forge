//! Library interface for `format-forge`.
//!
//! This crate exposes every processing module and the unified command-line
//! execution entry point used by both the binary and integration tests.

pub mod cli;
pub mod diagnostics;
pub mod engine;
pub mod error;
pub mod image_formats;
pub mod image_ops;
pub mod jobs;
pub mod media_formats;
pub mod page_list;
pub mod path;
pub mod pdf;
pub mod platform;
pub mod run;
pub mod staging;
pub mod tasks;

pub use run::*;
