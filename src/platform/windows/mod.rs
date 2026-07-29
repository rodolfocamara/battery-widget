//! Windows implementation of the platform layer.

pub mod audio;
pub mod ble;
pub mod hidpp;
pub mod present;
pub mod sound;
pub mod time;
pub mod window;
pub mod winbatt;

/// The system battery poll on Windows is SetupDi over the BT devnodes.
pub use winbatt as devbatt;
