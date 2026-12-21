//! The converter (src/main/converter/ and server/converter*.js), ported
//! piece by piece with every safety check, in the same order. See
//! lean/PORT_PLAN.md ("Converter") for what is done and what is left.
//!
//! Layers, bottom up:
//! - `owned`: the only ways a file the converter did not just create is
//!   removed or renamed (identity + SHA-256 with the file held open,
//!   quarantine rename, renameat2 RENAME_NOREPLACE).
//! - `mp4w`, `tesla_sei`, `timeline`, `lead_in`, `frame_num`, `h265`, `av1`,
//!   `adapters`: reading the original's telemetry and writing it into the
//!   encode, byte for byte as the Node code writes it.

pub mod adapters;
pub mod auto_convert;
pub mod benchmark;
pub mod av1;
pub mod contracts;
pub mod converted_index;
pub mod ctx;
pub mod devices;
pub mod error;
pub mod folder_access;
pub mod frame_num;
pub mod fs_hook;
pub mod h265;
pub mod host;
pub mod ipc;
pub mod keep_recent;
pub mod jobstore;
pub mod leftovers;
pub mod lead_in;
pub mod mount_place;
pub mod mp4_header;
pub mod mp4w;
pub mod owned;
pub mod planner;
pub mod preview;
pub mod process;
pub mod recovery;
mod replacement_storage;
pub mod rest_log;
pub mod runtime;
pub mod say;
pub mod scanner;
pub mod schedule;
pub mod service;
pub mod gpu_memory;
pub mod snapshot;
pub mod staging;
pub mod stats;
pub mod tesla_sei;
pub mod timeline;
pub mod verifier;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod parity_tests;
#[cfg(test)]
mod size_target_tests;
#[cfg(test)]
mod missing_reference_tests;
#[cfg(test)]
pub mod testutil;
