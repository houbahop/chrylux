// SPDX-License-Identifier: GPL-3.0-or-later

//! The directories of the application that belong to one user.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The directory of the application below a base directory of the user.
/// It has the name of the identifier in `tauri.conf.json`.
pub const DIRECTORY: &str = "io.github.houbahop.chrylux";

/// Creates `directory`, if it is missing, without access for other users,
/// and refuses a directory that other users have access to or that is a
/// link.
///
/// Whoever can write to a directory can put links in the place of its
/// files, and a link in the place of the directory leads everything that
/// is written there to another place. A directory that passes and that
/// this user can write to is the user's own: nobody else could have
/// created it with these rights and left it usable. On Windows the rights
/// come from the directory above, which is the user's, and a link is every
/// directory that the file system resolves to something else, a junction
/// included.
pub fn private_directory(directory: &Path) -> io::Result<()> {
    create_private(directory)?;
    check_private(directory)
}

fn create_private(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)
}

/// Refuses `directory` as [`private_directory`] does, without creating
/// it. A directory that is missing is an error of the kind "not found".
pub(crate) fn check_private(directory: &Path) -> io::Result<()> {
    // Of the entry itself, not of what a link there points to.
    let metadata = fs::symlink_metadata(directory)?;
    if is_private(&metadata) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the directory is a link or open to other users",
        ))
    }
}

#[cfg(unix)]
fn is_private(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.file_type().is_dir() && metadata.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn is_private(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// Set for everything the file system resolves to something else:
    /// links, junctions and mount points.
    const REPARSE_POINT: u32 = 0x400;
    metadata.file_type().is_dir() && metadata.file_attributes() & REPARSE_POINT == 0
}

#[cfg(not(any(unix, windows)))]
fn is_private(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_dir()
}

/// The directory for what the application keeps for the user from one run
/// to the next, or `None` if the user has no place for it.
///
/// On Windows it is in the local application data of the user. On Linux it
/// is in the configuration directory of the user.
pub fn settings_directory() -> Option<PathBuf> {
    settings_directory_from(cfg!(windows), |name| env::var_os(name).map(PathBuf::from))
}

/// The directory, from what `variable` knows of the environment.
fn settings_directory_from(
    windows: bool,
    variable: impl Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    // A relative path would depend on where the application was started.
    let absolute = |name: &str| variable(name).filter(|path| path.is_absolute());
    let base = if windows {
        absolute("LOCALAPPDATA")
    } else {
        absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))
    };
    base.map(|base| base.join(DIRECTORY))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A directory for one test, removed when the test ends.
    pub(crate) struct TestDirectory(pub PathBuf);

    impl TestDirectory {
        pub(crate) fn new(test: &str) -> Self {
            let name = format!("chrylux-store-{}-{test}", std::process::id());
            let path = env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Makes `link` a junction to the directory `target`, which needs no
    /// right that a user lacks.
    #[cfg(windows)]
    pub(crate) fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(windows)]
    #[test]
    fn junction_in_the_place_of_the_directory_is_refused() {
        let directory = TestDirectory::new("junction");
        let target = directory.0.join("target");
        private_directory(&target).unwrap();
        let link = directory.0.join("link");
        junction(&link, &target);
        assert!(link.is_dir());

        let error = private_directory(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let error = check_private(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn checking_does_not_create_the_directory() {
        let directory = TestDirectory::new("checked");
        let error = check_private(&directory.0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!directory.0.exists());

        // A file in the place of the directory is not one.
        fs::write(&directory.0, b"").unwrap();
        let error = check_private(&directory.0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        fs::remove_file(&directory.0).unwrap();
    }

    fn absolute(name: &str) -> PathBuf {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        Path::new(root).join(name)
    }

    #[test]
    fn directory_is_created_with_the_ones_above_it() {
        let directory = TestDirectory::new("created");
        let inner = directory.0.join("a").join("b");
        private_directory(&inner).unwrap();
        assert!(inner.is_dir());
        // Once more, now that it is there.
        private_directory(&inner).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn directory_is_created_for_the_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TestDirectory::new("private");
        private_directory(&directory.0).unwrap();
        let mode = fs::metadata(&directory.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn directory_open_to_others_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let directory = TestDirectory::new("open");
        fs::create_dir_all(&directory.0).unwrap();
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o755)).unwrap();
        let error = private_directory(&directory.0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn link_in_the_place_of_the_directory_is_refused() {
        let directory = TestDirectory::new("link");
        let target = directory.0.join("target");
        private_directory(&target).unwrap();
        let link = directory.0.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let error = private_directory(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn settings_are_below_the_base_directory_of_the_user() {
        let local = absolute("local");
        let config = absolute("config");
        let home = absolute("home");
        let known = |name: &str| match name {
            "LOCALAPPDATA" => Some(local.clone()),
            "XDG_CONFIG_HOME" => Some(config.clone()),
            "HOME" => Some(home.clone()),
            _ => None,
        };
        assert_eq!(
            settings_directory_from(true, known),
            Some(local.join(DIRECTORY))
        );
        assert_eq!(
            settings_directory_from(false, known),
            Some(config.join(DIRECTORY))
        );

        let only_home = |name: &str| (name == "HOME").then(|| home.clone());
        assert_eq!(
            settings_directory_from(false, only_home),
            Some(home.join(".config").join(DIRECTORY))
        );
        assert_eq!(settings_directory_from(true, only_home), None);
    }

    #[test]
    fn missing_or_relative_base_directory_gives_none() {
        let relative = |_: &str| Some(PathBuf::from("somewhere"));
        assert_eq!(settings_directory_from(true, relative), None);
        assert_eq!(settings_directory_from(false, relative), None);
        assert_eq!(settings_directory_from(true, |_| None), None);
        assert_eq!(settings_directory_from(false, |_| None), None);

        // A relative directory for the configuration does not hide the
        // home directory.
        let home = absolute("home");
        let mixed = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(PathBuf::from("relative")),
            "HOME" => Some(home.clone()),
            _ => None,
        };
        assert_eq!(
            settings_directory_from(false, mixed),
            Some(home.join(".config").join(DIRECTORY))
        );
    }
}
