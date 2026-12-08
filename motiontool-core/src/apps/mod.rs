//! The App Installer: a catalogue of apps, what's installed, and a queue
//! that installs through winget first and the vendor's own download second.

pub mod catalogue;
pub mod detect;
pub mod download;
pub mod engine;
pub mod winget;

pub use catalogue::{AppEntry, Bundle, Catalogue, Fallback, InstallerKind, Method};
pub use detect::{Detected, Installed};
pub use engine::{Job, Op, Stage, Summary};
