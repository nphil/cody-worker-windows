//! The program on the PC (`cody-worker.exe`), its rules apart from Windows. `docs/windows.md` says how it works.

pub mod agent;
pub mod cli;
#[cfg(test)]
mod fake;
pub mod icons;
pub mod keeper;
pub mod log;
pub mod punktfunk;
pub mod settings;
pub mod view;
#[cfg(windows)]
pub mod win;
pub mod wire;
