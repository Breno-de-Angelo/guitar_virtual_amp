mod devices;
pub mod gui;
mod lib;
pub mod style;
mod ui;

// Offline rendering can exercise the real batch view with a missing local
// executable. No account or test-only state constructor in the shipping app.
#[cfg(feature = "ui-snapshots")]
pub use ui::transcribe_batch::{BatchItem, BatchJob};
