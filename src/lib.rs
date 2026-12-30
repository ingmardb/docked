//! Minimalist, controller-driven Linux game-streaming launcher.
//!
//! This crate powers the launcher's input handling, focus navigation,
//! on-screen keyboard, configuration, and `eframe`/`egui` (`glow`) UI.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod addons;
pub mod config;
pub mod error;
pub mod input;
pub mod moonlight;
pub mod state;
pub mod system;
pub mod ui;
