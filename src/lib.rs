//! Vocal Forge: a desktop voice-training prototype.
//!
//! The library holds everything that can be tested without a window or a
//! sound card: pitch detection ([`pitch`]), note naming ([`notes`]),
//! frame tracking and exercise scoring ([`analysis`]), tone/voice generators
//! ([`synth`]) and the SQLite layer ([`db`]). The egui app and cpal audio I/O
//! live in [`app`] and [`audio`].

pub mod analysis;
pub mod app;
pub mod audio;
pub mod db;
pub mod exercises;
pub mod holds;
pub mod notes;
pub mod pitch;
pub mod quality;
pub mod range;
pub mod ring;
pub mod scope;
pub mod scoring;
pub mod spectrum;
pub mod synth;
pub mod theme;
pub mod tour;
mod ui_exercises;
mod ui_range;
mod views;
