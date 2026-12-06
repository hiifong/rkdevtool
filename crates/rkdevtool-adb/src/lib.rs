//! Native ADB commands isolated in a terminable worker process.
mod devices;
mod image;
mod keys;
mod server;
mod service;
mod streams;
mod terminal;
mod types;
mod usb;
mod worker;

pub use image::save_screenshot;
pub use service::{AdbCancellation, AdbService};
pub use types::{
    AdbDevice, AdbError, AdbEvent, AdbFile, AdbRebootTarget, AdbRequest, AdbTerminalInput, Result,
};
pub use worker::worker_main;
