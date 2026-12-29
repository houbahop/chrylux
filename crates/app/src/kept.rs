// SPDX-License-Identifier: GPL-3.0-or-later

//! The lighting the user chose for each device, kept for the next start,
//! and the profiles of each device.
//!
//! A device that is opened shows again what the user chose for it last,
//! see the command that opens a device. What is kept changes with the
//! commands of the user and with nothing else: an effect or key colors
//! that the device confirmed, and handing the lighting back, after which
//! there is nothing to show again. The lighting also goes back to the
//! device when the application quits or scans, and that does not count:
//! the user did not ask for the lighting of the device then.
//!
//! A profile is lighting that the user gave a name. It is taken from what
//! the open device shows, and never from what the user interface sends,
//! which is the name alone.
//!
//! The user can also give up everything that is kept for a device, by its
//! name: see the command that forgets a device.
//!
//! The file is written a moment after a change and not with each one, so
//! that a color that is dragged does not write a file many times a second.
//! It is written once more when the application ends.

use std::time::{Duration, Instant};

use chrylux_control::Lighting;
use chrylux_store::{KeptDevice, LightingFile, ProfileError, SavedLighting};

/// How long a change waits to be written, for more changes to come.
const SAVE_AFTER: Duration = Duration::from_secs(1);

/// The lighting of each device, and the file it is kept in.
#[derive(Debug)]
pub struct Kept {
    /// `None` if the user has no directory for the file. The lighting is
    /// kept until the application ends then.
    file: Option<LightingFile>,
    saved: SavedLighting,
    /// When the oldest change that is not in the file was made.
    unsaved_since: Option<Instant>,
}

impl Kept {
    /// Reads what `file` keeps.
    ///
    /// A file that cannot be read or is not understood counts as nothing
    /// kept, and the next change of the lighting takes its place.
    pub fn load(file: Option<LightingFile>) -> Self {
        let saved = match &file {
            Some(file) => file.load().unwrap_or_else(|error| {
                eprintln!(
                    "chrylux: the lighting kept in {} is not used: {error}",
                    file.path().display()
                );
                SavedLighting::default()
            }),
            None => SavedLighting::default(),
        };
        Self {
            file,
            saved,
            unsaved_since: None,
        }
    }

    /// The lighting to show again on the device with the name `device`.
    pub fn of(&self, device: &str) -> Option<&Lighting> {
        self.saved.of(device)
    }

    /// Keeps `lighting` as what the user chose for `device`. Lighting that
    /// is empty means that there is nothing to show again.
    ///
    /// Nothing is kept for a device without a name: it could not be told
    /// from another one.
    pub fn note(&mut self, device: Option<&str>, lighting: &Lighting, now: Instant) {
        let Some(device) = device else {
            return;
        };
        if self.saved.set(device, lighting) {
            self.unsaved_since.get_or_insert(now);
        }
    }

    /// The names of the profiles of the device with the name `device`.
    pub fn profiles(&self, device: &str) -> Vec<String> {
        self.saved.profiles(device).map(str::to_owned).collect()
    }

    /// The lighting of the profile `name` of the device.
    pub fn profile(&self, device: &str, name: &str) -> Option<&Lighting> {
        self.saved.profile(device, name)
    }

    /// Keeps `lighting` as the profile `name` of the device, in place of a
    /// profile of that name.
    pub fn save_profile(
        &mut self,
        device: &str,
        name: &str,
        lighting: &Lighting,
        now: Instant,
    ) -> Result<(), ProfileError> {
        if self.saved.set_profile(device, name, lighting)? {
            self.unsaved_since.get_or_insert(now);
        }
        Ok(())
    }

    /// Gives up the profile `name` of the device, if there is one.
    pub fn delete_profile(&mut self, device: &str, name: &str, now: Instant) {
        if self.saved.remove_profile(device, name) {
            self.unsaved_since.get_or_insert(now);
        }
    }

    /// The devices something is kept for.
    pub fn devices(&self) -> impl Iterator<Item = KeptDevice<'_>> {
        self.saved.devices()
    }

    /// Gives up everything that is kept for the device with the name
    /// `device`: its lighting and its profiles.
    pub fn forget(&mut self, device: &str, now: Instant) {
        if self.saved.forget(device) {
            self.unsaved_since.get_or_insert(now);
        }
    }

    /// How long until the file is due to be written, if it is at all.
    pub fn due_in(&self, now: Instant) -> Option<Duration> {
        let since = self.unsaved_since?;
        Some((since + SAVE_AFTER).saturating_duration_since(now))
    }

    /// Writes the file if a change has waited long enough.
    pub fn save_if_due(&mut self, now: Instant) {
        if self.due_in(now) == Some(Duration::ZERO) {
            self.save();
        }
    }

    /// Writes the file if it lacks a change.
    ///
    /// A change that could not be written is not tried again on its own:
    /// the next change writes all of it.
    pub fn save(&mut self) {
        if self.unsaved_since.take().is_none() {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        if let Err(error) = file.save(&self.saved) {
            eprintln!(
                "chrylux: the lighting could not be kept in {}: {error}",
                file.path().display()
            );
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use chrylux_lighting::Rgb;
    use chrylux_lighting::effects::Effect;

    /// A directory for one test, removed when the test ends.
    pub(crate) struct TestDirectory(PathBuf);

    impl TestDirectory {
        pub(crate) fn new(test: &str) -> Self {
            let name = format!("chrylux-kept-{}-{test}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        pub(crate) fn file(&self) -> LightingFile {
            LightingFile::in_directory(self.0.clone())
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn lighting(color: Rgb) -> Lighting {
        Lighting::new(
            BTreeMap::from([(0, Effect::Static { color })]),
            BTreeMap::new(),
        )
    }

    pub(crate) const RED: Rgb = Rgb::new(0xFF, 0, 0);
    const BLUE: Rgb = Rgb::new(0, 0, 0xFF);

    #[test]
    fn change_is_written_a_moment_after_the_first_one_that_waits() {
        let directory = TestDirectory::new("moment");
        let start = Instant::now();
        let mut kept = Kept::load(Some(directory.file()));
        assert_eq!(kept.due_in(start), None);

        kept.note(Some("Kb"), &lighting(RED), start);
        assert_eq!(kept.due_in(start), Some(SAVE_AFTER));
        // A later change does not move the moment.
        let later = start + SAVE_AFTER / 2;
        kept.note(Some("Kb"), &lighting(BLUE), later);
        assert_eq!(kept.due_in(later), Some(SAVE_AFTER / 2));

        kept.save_if_due(later);
        assert!(!directory.file().path().exists());
        kept.save_if_due(start + SAVE_AFTER);
        assert_eq!(kept.due_in(start + SAVE_AFTER), None);

        let read = Kept::load(Some(directory.file()));
        assert_eq!(read.of("Kb"), Some(&lighting(BLUE)));
    }

    #[test]
    fn lighting_that_did_not_change_is_not_written() {
        let directory = TestDirectory::new("same");
        let now = Instant::now();
        let mut kept = Kept::load(Some(directory.file()));
        kept.note(Some("Kb"), &lighting(RED), now);
        kept.save();
        std::fs::remove_file(directory.file().path()).unwrap();

        kept.note(Some("Kb"), &lighting(RED), now);
        kept.note(Some("Other"), &Lighting::default(), now);
        kept.note(None, &lighting(BLUE), now);
        assert_eq!(kept.due_in(now), None);
        kept.save();
        assert!(!directory.file().path().exists());
    }

    #[test]
    fn handing_back_leaves_nothing_to_show_again() {
        let directory = TestDirectory::new("back");
        let now = Instant::now();
        let mut kept = Kept::load(Some(directory.file()));
        kept.note(Some("Kb"), &lighting(RED), now);
        kept.save();
        kept.note(Some("Kb"), &Lighting::default(), now);
        assert_eq!(kept.of("Kb"), None);
        kept.save();

        assert_eq!(Kept::load(Some(directory.file())).of("Kb"), None);
    }

    #[test]
    fn file_that_is_not_understood_counts_as_nothing_kept() {
        let directory = TestDirectory::new("unreadable");
        chrylux_store::private_directory(&directory.0).unwrap();
        std::fs::write(directory.file().path(), b"{}").unwrap();
        let now = Instant::now();

        let mut kept = Kept::load(Some(directory.file()));
        assert_eq!(kept.of("Kb"), None);
        // Nothing changed, so the file stays as it is.
        kept.save();
        assert_eq!(std::fs::read(directory.file().path()).unwrap(), b"{}");

        kept.note(Some("Kb"), &lighting(RED), now);
        kept.save();
        assert_eq!(
            Kept::load(Some(directory.file())).of("Kb"),
            Some(&lighting(RED))
        );
    }

    #[test]
    fn profiles_are_written_and_read_like_the_lighting() {
        let directory = TestDirectory::new("profiles");
        let now = Instant::now();
        let mut kept = Kept::load(Some(directory.file()));
        assert_eq!(kept.save_profile("Kb", "Work", &lighting(RED), now), Ok(()));
        assert_eq!(kept.due_in(now), Some(SAVE_AFTER));
        kept.save();
        // The same again is no change.
        assert_eq!(kept.save_profile("Kb", "Work", &lighting(RED), now), Ok(()));
        kept.delete_profile("Kb", "Other", now);
        assert_eq!(kept.due_in(now), None);
        assert_eq!(
            kept.save_profile("Kb", " ", &lighting(RED), now),
            Err(ProfileError::Name)
        );
        assert_eq!(kept.due_in(now), None);

        let mut read = Kept::load(Some(directory.file()));
        assert_eq!(read.profiles("Kb"), ["Work"]);
        assert_eq!(read.profile("Kb", "Work"), Some(&lighting(RED)));
        assert_eq!(read.of("Kb"), None);

        read.delete_profile("Kb", "Work", now);
        assert_eq!(read.due_in(now), Some(SAVE_AFTER));
        read.save();
        assert!(Kept::load(Some(directory.file())).profiles("Kb").is_empty());
    }

    #[test]
    fn without_a_file_the_lighting_is_kept_until_the_end() {
        let now = Instant::now();
        let mut kept = Kept::load(None);
        kept.note(Some("Kb"), &lighting(RED), now);
        assert_eq!(kept.of("Kb"), Some(&lighting(RED)));
        kept.save();
        assert_eq!(kept.due_in(now), None);
    }
}
