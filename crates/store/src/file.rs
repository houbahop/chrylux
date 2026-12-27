// SPDX-License-Identifier: GPL-3.0-or-later

//! The file with the lighting of each device.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::directory::{check_private, private_directory, settings_directory};
use crate::format::{FormatError, MAX_FILE_BYTES, SavedLighting};

const FILE: &str = "lighting.json";

/// What is written first and then given the name of the file, so that the
/// file is never there in part.
const NEW_FILE: &str = "lighting.json.new";

/// The file that keeps the lighting of each device from one run of the
/// application to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightingFile {
    directory: PathBuf,
}

impl LightingFile {
    /// The file of this user, or `None` if the user has no directory for
    /// it. Nothing is read or created.
    pub fn of_user() -> Option<Self> {
        settings_directory().map(Self::in_directory)
    }

    /// The file in `directory`.
    pub const fn in_directory(directory: PathBuf) -> Self {
        Self { directory }
    }

    /// Where the file is.
    pub fn path(&self) -> PathBuf {
        self.directory.join(FILE)
    }

    /// Reads the file. A file that is missing is nothing kept, and nothing
    /// is created.
    ///
    /// The file is not read from a directory that
    /// [`crate::private_directory`] refuses, not through a link, not if it
    /// is something else than a regular file, and not beyond
    /// [`MAX_FILE_BYTES`].
    pub fn load(&self) -> Result<SavedLighting, LoadError> {
        match check_private(&self.directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SavedLighting::default());
            }
            Err(error) => return Err(LoadError::Io(error)),
        }
        let path = self.path();
        // Of the entry itself, not of what a link there points to.
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SavedLighting::default());
            }
            Err(error) => return Err(LoadError::Io(error)),
        };
        if !metadata.is_file() {
            return Err(LoadError::NotAFile);
        }
        let limit = u64::try_from(MAX_FILE_BYTES).unwrap_or(u64::MAX);
        if metadata.len() > limit {
            return Err(LoadError::TooLarge);
        }
        // Something else can be there since it was looked at, and a file
        // can have grown.
        let file = open_regular(&path)?;
        let mut bytes = Vec::new();
        file.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(LoadError::Io)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(LoadError::TooLarge);
        }
        SavedLighting::from_json(&bytes).map_err(LoadError::Format)
    }

    /// Writes the file, in place of the one that is there.
    ///
    /// The directory is created for the user alone if it is missing, and
    /// nothing is written into one that others have access to. The content
    /// goes into a new file that then takes the name of the old one, so a
    /// link in the place of either is replaced and not followed.
    pub fn save(&self, saved: &SavedLighting) -> io::Result<()> {
        let bytes = saved.to_json()?;
        private_directory(&self.directory)?;
        let new = self.directory.join(NEW_FILE);
        match fs::remove_file(&new) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let written = write_new(&new, &bytes).and_then(|()| fs::rename(&new, self.path()));
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }
}

/// Opens the regular file `path` for reading. A link there is not
/// followed, and neither it nor anything else that is not a regular file
/// is opened for more than a look at what it is.
fn open_regular(path: &Path) -> Result<File, LoadError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Without waiting for the other end of a pipe that is there.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        /// Opens a link itself and not what it points to.
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(LoadError::NotAFile);
        }
        Err(error) => return Err(LoadError::Io(error)),
    };
    // Of what was opened, whatever has the name by now.
    if file.metadata().map_err(LoadError::Io)?.is_file() {
        Ok(file)
    } else {
        Err(LoadError::NotAFile)
    }
}

/// Creates the file `path`, for the user alone, with `bytes` in it. Fails
/// if something is there already.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Why the file could not be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// The operating system refused, or the directory of the file is a
    /// link or open to other users.
    Io(io::Error),
    /// A link, a directory or something else is in the place of the file.
    NotAFile,
    /// The file is larger than [`MAX_FILE_BYTES`].
    TooLarge,
    /// The content is not what the application writes.
    Format(FormatError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::NotAFile => f.write_str("it is not a regular file"),
            Self::TooLarge => f.write_str("it is larger than a file of the application can be"),
            Self::Format(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LoadError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::tests::TestDirectory;
    use crate::format::tests::{largest, static_red};

    fn file(directory: &TestDirectory) -> LightingFile {
        LightingFile::in_directory(directory.0.join("settings"))
    }

    fn one_device() -> SavedLighting {
        let mut saved = SavedLighting::default();
        saved.set("Kb", &static_red());
        saved
    }

    #[test]
    fn missing_file_is_nothing_kept_and_nothing_is_created() {
        let directory = TestDirectory::new("missing");
        let file = file(&directory);
        assert_eq!(file.load().unwrap(), SavedLighting::default());
        assert!(!directory.0.exists());
    }

    #[test]
    fn what_is_saved_is_loaded_again() {
        let directory = TestDirectory::new("saved");
        let file = file(&directory);
        file.save(&one_device()).unwrap();
        assert_eq!(file.load().unwrap(), one_device());

        // The next save takes the place of the first one.
        file.save(&largest()).unwrap();
        assert_eq!(file.load().unwrap(), largest());
        file.save(&SavedLighting::default()).unwrap();
        assert_eq!(file.load().unwrap(), SavedLighting::default());

        let names: Vec<_> = fs::read_dir(directory.0.join("settings"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [FILE]);
    }

    #[test]
    fn content_that_is_not_understood_is_refused_and_can_be_replaced() {
        let directory = TestDirectory::new("garbage");
        let file = file(&directory);
        private_directory(&directory.0.join("settings")).unwrap();
        fs::write(file.path(), b"{\"version\":1,\"devices\":[],\"more\":1}").unwrap();
        assert!(matches!(
            file.load(),
            Err(LoadError::Format(FormatError::Syntax { line: 1, .. }))
        ));

        file.save(&one_device()).unwrap();
        assert_eq!(file.load().unwrap(), one_device());
    }

    #[test]
    fn file_beyond_the_limit_is_not_read() {
        let directory = TestDirectory::new("large");
        let file = file(&directory);
        private_directory(&directory.0.join("settings")).unwrap();

        // Valid up to the limit: blanks may follow the content.
        let mut bytes = one_device().to_json().unwrap();
        bytes.resize(MAX_FILE_BYTES, b' ');
        fs::write(file.path(), &bytes).unwrap();
        assert_eq!(file.load().unwrap(), one_device());

        bytes.push(b' ');
        fs::write(file.path(), &bytes).unwrap();
        assert!(matches!(file.load(), Err(LoadError::TooLarge)));
    }

    #[test]
    fn directory_in_the_place_of_the_file_is_not_read() {
        let directory = TestDirectory::new("directory");
        let file = file(&directory);
        private_directory(&file.path()).unwrap();
        assert!(matches!(file.load(), Err(LoadError::NotAFile)));
        // And it is not replaced by a save.
        assert!(file.save(&one_device()).is_err());
        assert!(file.path().is_dir());
        assert!(!directory.0.join("settings").join(NEW_FILE).exists());
    }

    #[test]
    fn leftover_of_a_save_that_did_not_finish_does_not_stop_the_next_one() {
        let directory = TestDirectory::new("leftover");
        let file = file(&directory);
        private_directory(&directory.0.join("settings")).unwrap();
        fs::write(directory.0.join("settings").join(NEW_FILE), b"{\"vers").unwrap();

        assert_eq!(file.load().unwrap(), SavedLighting::default());
        file.save(&one_device()).unwrap();
        assert_eq!(file.load().unwrap(), one_device());
    }

    #[test]
    fn regular_file_is_opened_and_a_directory_is_not() {
        let directory = TestDirectory::new("regular");
        private_directory(&directory.0).unwrap();
        let path = directory.0.join("file");
        fs::write(&path, b"content").unwrap();

        let mut read = String::new();
        open_regular(&path)
            .unwrap()
            .read_to_string(&mut read)
            .unwrap();
        assert_eq!(read, "content");
        assert!(open_regular(&directory.0).is_err());
        assert!(matches!(
            open_regular(&directory.0.join("missing")),
            Err(LoadError::Io(error)) if error.kind() == io::ErrorKind::NotFound
        ));
    }

    #[cfg(unix)]
    #[test]
    fn link_is_not_followed_when_the_file_is_opened() {
        let directory = TestDirectory::new("nofollow");
        private_directory(&directory.0).unwrap();
        let target = directory.0.join("target");
        fs::write(&target, b"content").unwrap();
        let link = directory.0.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(matches!(open_regular(&link), Err(LoadError::NotAFile)));
        assert!(matches!(
            open_regular(&directory.0),
            Err(LoadError::NotAFile)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn file_in_a_directory_that_is_not_private_is_not_read() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let directory = TestDirectory::new("shared");
        let file = file(&directory);
        file.save(&one_device()).unwrap();
        assert_eq!(file.load().unwrap(), one_device());

        // Through a link to the directory.
        let link = directory.0.join("link");
        symlink(directory.0.join("settings"), &link).unwrap();
        let through = LightingFile::in_directory(link);
        assert!(matches!(
            through.load(),
            Err(LoadError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
        ));

        // And once others have access to the directory.
        let settings = directory.0.join("settings");
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            file.load(),
            Err(LoadError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
        ));
    }

    #[cfg(windows)]
    #[test]
    fn junction_in_the_place_of_the_directory_is_neither_read_nor_written_through() {
        use crate::directory::tests::junction;
        let directory = TestDirectory::new("junction-file");
        let file = file(&directory);
        file.save(&one_device()).unwrap();

        let link = directory.0.join("link");
        junction(&link, &directory.0.join("settings"));
        let through = LightingFile::in_directory(link);
        assert!(matches!(
            through.load(),
            Err(LoadError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied
        ));
        let error = through.save(&SavedLighting::default()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(file.load().unwrap(), one_device());
    }

    #[cfg(unix)]
    #[test]
    fn file_is_written_for_the_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TestDirectory::new("mode");
        let file = file(&directory);
        file.save(&one_device()).unwrap();
        let mode = fs::metadata(file.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn link_in_the_place_of_the_file_is_neither_read_nor_written_through() {
        use std::os::unix::fs::symlink;
        let directory = TestDirectory::new("file-link");
        let file = file(&directory);
        let settings = directory.0.join("settings");
        private_directory(&settings).unwrap();

        // Elsewhere is a file with lighting, and links point to it from
        // both names the application uses.
        let elsewhere = directory.0.join("elsewhere.json");
        let content = one_device().to_json().unwrap();
        fs::write(&elsewhere, &content).unwrap();
        symlink(&elsewhere, file.path()).unwrap();
        symlink(&elsewhere, settings.join(NEW_FILE)).unwrap();

        assert!(matches!(file.load(), Err(LoadError::NotAFile)));

        file.save(&SavedLighting::default()).unwrap();
        assert_eq!(fs::read(&elsewhere).unwrap(), content);
        assert!(fs::symlink_metadata(file.path()).unwrap().is_file());
        assert_eq!(file.load().unwrap(), SavedLighting::default());
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_into_a_directory_open_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TestDirectory::new("file-open");
        let file = file(&directory);
        let settings = directory.0.join("settings");
        fs::create_dir_all(&settings).unwrap();
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o777)).unwrap();

        let error = file.save(&one_device()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_dir(&settings).unwrap().count(), 0);
    }
}
