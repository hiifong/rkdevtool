//! Browser host adapter. Firmware algorithms and protocol steps remain shared
//! with the native applications; JavaScript only supplies platform IO.

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
mod source;
#[cfg(target_arch = "wasm32")]
mod transport;

#[cfg(target_arch = "wasm32")]
pub use browser::*;
