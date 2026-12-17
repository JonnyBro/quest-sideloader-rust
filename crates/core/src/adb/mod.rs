//! Async client for the ADB server protocol (the one `adb` itself speaks to
//! `adb server` on 127.0.0.1:5037). The `adb` binary is only used to start the server.

mod actions;
pub mod browse;
mod device;
mod error;
mod firmware;
mod network;
mod parse;
mod protocol;
mod root;
mod server;
mod sync;
#[cfg(test)]
pub(crate) mod testing;

pub use actions::{
	AppUsage, BatteryHealth, Blockable, Chips, Controller, ControllerSide, CpuCluster,
	DeviceDetails, Leftover, Power, PowerSource, RebootMode, SafetyCheck, Tweak, WifiLink,
};
pub(crate) use actions::{CHIPS, SENSORS};
pub use browse::RemoteEntry;
pub use device::{Device, OutputStream, ShellOutput};
pub use error::AdbError;
pub use parse::{Battery, DeviceEntry, DeviceInfo, DeviceState, Package, Storage};
pub use root::{allow_root, root_allowed};
pub(crate) use root::{root_path, su};
pub use server::{AdbServer, DEFAULT_PORT, DeviceTracker, MdnsService};
pub use sync::{LocalFile, Progress, list_files};
