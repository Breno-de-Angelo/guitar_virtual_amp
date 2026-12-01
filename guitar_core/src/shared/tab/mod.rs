//! Tablature support: Guitar Pro import, a simplified score model, and the
//! playback timeline shared by the tab view and the song player.

pub mod chords;
pub mod edit;
pub mod edited_copy;
pub mod export;
mod gpif_archive;
pub mod import;
pub mod library;
pub mod model;
pub mod repository;
pub mod rse;
pub mod timeline;
pub mod tone;
