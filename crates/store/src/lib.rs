// SPDX-License-Identifier: GPL-3.0-or-later

//! What Chrylux keeps for a user in files.
//!
//! That is one file with the lighting the user chose for each device, to
//! show it again at the next start, and with the profiles of each device:
//! lighting the user gave a name. The file holds data and nothing that is
//! run: names of devices and profiles, effects, periods and colors.
//!
//! The file is not trusted when it is read, because every program of the
//! user can write to it:
//!
//! - It is read only if it is a regular file of at most
//!   [`MAX_FILE_BYTES`], never through a link, and only from a directory
//!   that belongs to the user alone and is not a link, see
//!   [`private_directory`]. The directory is checked before the file is
//!   written as well.
//! - Its content has to have the form that [`SavedLighting::to_json`]
//!   writes, or that of version 1 without profiles: a field that is
//!   unknown, missing or of another type makes the whole file count as
//!   unreadable, and so do more entries than the limits allow and an entry
//!   that is there twice.
//! - What is read is lighting and nothing else. Whether a device has the
//!   clusters, effects and zones is checked where the lighting is shown,
//!   as for every other lighting command.

#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic
    )
)]

mod directory;
mod file;
mod format;

pub use directory::{DIRECTORY, private_directory, settings_directory};
pub use file::{LightingFile, LoadError};
pub use format::{
    FormatError, KeptDevice, MAX_DEVICES, MAX_FILE_BYTES, MAX_PROFILES, ProfileError, SavedLighting,
};
