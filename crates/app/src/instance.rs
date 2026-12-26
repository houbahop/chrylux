// SPDX-License-Identifier: GPL-3.0-or-later

//! One running application per user.
//!
//! Two applications that talk to the same device can take each other's
//! replies. The application also keeps running when its window is closed,
//! so a second start is likely. The second start therefore does not open a
//! device: it asks the running application to show its window, and ends.
//!
//! Both steps use files in a directory of the user and nothing else. The
//! running application holds a lock on one file for as long as it lives,
//! and the operating system drops that lock when the process ends, however
//! it ends. The second start creates another, empty file, which the running
//! application looks for a few times a second and removes. The file carries
//! no content, and all it can cause is that the window is shown.
//!
//! The directory has to belong to the user alone, because whoever can write
//! to it can put links in the place of the two files. On Windows it is in
//! the local application data of the user. On Linux it is in the run time
//! directory of the user, it is created without access for others, and it
//! is refused if others have access to it. Without such a directory the
//! application starts all the same and says that it cannot tell whether it
//! is already running.

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// The directory of the application below the base directory of the user.
/// It has the name of the identifier in `tauri.conf.json`.
const DIRECTORY: &str = "io.github.houbahop.chrylux";
const LOCK_FILE: &str = "instance.lock";
const REQUEST_FILE: &str = "instance.show";

/// How often the running application looks for a request.
const POLL: Duration = Duration::from_millis(250);

/// What this start of the application is.
#[derive(Debug)]
pub enum Start {
    /// No other application of this user is running.
    First(Instance),
    /// Another one is running. The value says whether it could be asked to
    /// show its window.
    AlreadyRunning(io::Result<()>),
    /// It could not be found out, for the reason given.
    Unknown(String),
}

/// Finds out whether the application is already running for this user.
pub fn start() -> Start {
    let Some(directory) = directory() else {
        return Start::Unknown("the user has no directory for the lock file".to_owned());
    };
    match claim(&directory) {
        Ok(Claim::First(instance)) => Start::First(instance),
        Ok(Claim::AlreadyRunning(asked)) => Start::AlreadyRunning(asked),
        Err(error) => Start::Unknown(format!("{}: {error}", directory.display())),
    }
}

/// The directory for the two files, which only this user can write to.
fn directory() -> Option<PathBuf> {
    directory_from(cfg!(windows), |name| env::var_os(name).map(PathBuf::from))
}

/// The directory, from what `variable` knows of the environment.
fn directory_from(windows: bool, variable: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let base = if windows {
        variable("LOCALAPPDATA")
    } else {
        // Belongs to the user alone and is gone after the user logs out.
        // There is no other place that is certain to be private.
        variable("XDG_RUNTIME_DIR")
    };
    // A relative path would depend on where the application was started.
    base.filter(|base| base.is_absolute())
        .map(|base| base.join(DIRECTORY))
}

/// Creates `directory`, if it is missing, without access for other users.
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

/// Refuses a directory that other users have access to, or that is a link.
///
/// A directory that passes and that this user can write to is the user's
/// own: nobody else could have created it with these rights and left it
/// usable. On Windows the rights come from the directory above, which is
/// the user's.
fn check_private(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::symlink_metadata(directory)?;
        let private = metadata.file_type().is_dir() && metadata.permissions().mode() & 0o077 == 0;
        if !private {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the directory is open to other users",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

/// Leaves the request for the running application.
///
/// The file is only ever created, never opened if it exists, so a link in
/// its place is not followed.
fn leave_request(request: &Path) -> io::Result<()> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(request)
    {
        Ok(_) => Ok(()),
        // A request is waiting already.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[derive(Debug)]
enum Claim {
    First(Instance),
    AlreadyRunning(io::Result<()>),
}

/// Takes the lock in `directory`, or leaves a request for its holder.
fn claim(directory: &Path) -> io::Result<Claim> {
    create_private(directory)?;
    check_private(directory)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join(LOCK_FILE))?;
    let request = directory.join(REQUEST_FILE);

    match lock.try_lock() {
        Ok(()) => {
            // A request for an application that has ended is not for this one.
            let _ = fs::remove_file(&request);
            Ok(Claim::First(Instance {
                _lock: lock,
                request,
            }))
        }
        Err(TryLockError::WouldBlock) => Ok(Claim::AlreadyRunning(leave_request(&request))),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// The right to be the running application of this user.
#[derive(Debug)]
pub struct Instance {
    /// Locked until the process ends.
    _lock: File,
    request: PathBuf,
}

impl Instance {
    /// Whether a later start asked for the window. Asking again is needed
    /// before this answers `true` again.
    fn take_request(&self) -> bool {
        fs::remove_file(&self.request).is_ok()
    }

    /// Calls `on_request` each time a later start asks for the window, for
    /// as long as the process runs.
    ///
    /// If the thread for this cannot be started, the lock is given up with
    /// the error, and a later start becomes an application of its own.
    pub fn watch<F>(self, on_request: F) -> io::Result<()>
    where
        F: Fn() + Send + 'static,
    {
        thread::Builder::new()
            .name("chrylux-instance".to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(POLL);
                    if self.take_request() {
                        on_request();
                    }
                }
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own for one test, removed when the test ends.
    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(test: &str) -> Self {
            let path = env::temp_dir().join(format!("chrylux-{}-{test}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn first(directory: &TestDirectory) -> Instance {
        match claim(&directory.0).unwrap() {
            Claim::First(instance) => instance,
            Claim::AlreadyRunning(_) => panic!("the lock is already held"),
        }
    }

    #[test]
    fn second_start_leaves_one_request_for_the_first() {
        let directory = TestDirectory::new("second");
        let running = first(&directory);
        assert!(!running.take_request());

        match claim(&directory.0).unwrap() {
            Claim::AlreadyRunning(asked) => asked.unwrap(),
            Claim::First(_) => panic!("two starts hold the lock"),
        }
        assert!(running.take_request());
        assert!(!running.take_request());
    }

    #[test]
    fn lock_is_free_again_when_the_first_has_ended() {
        let directory = TestDirectory::new("ended");
        drop(first(&directory));
        let _running = first(&directory);
    }

    #[test]
    fn request_for_an_ended_application_is_dropped() {
        let directory = TestDirectory::new("leftover");
        create_private(&directory.0).unwrap();
        File::create(directory.0.join(REQUEST_FILE)).unwrap();

        let running = first(&directory);
        assert!(!running.take_request());
    }

    /// An absolute path on the system the tests run on.
    fn absolute(name: &str) -> PathBuf {
        env::temp_dir().join(name)
    }

    #[test]
    fn directory_is_below_the_base_directory_of_the_user() {
        let found = directory_from(true, |name| {
            (name == "LOCALAPPDATA").then(|| absolute("local"))
        });
        assert_eq!(found, Some(absolute("local").join(DIRECTORY)));

        let found = directory_from(false, |name| {
            (name == "XDG_RUNTIME_DIR").then(|| absolute("run"))
        });
        assert_eq!(found, Some(absolute("run").join(DIRECTORY)));

        // No other place is used on Linux, the home directory included.
        let found = directory_from(false, |name| (name == "HOME").then(|| absolute("home")));
        assert_eq!(found, None);
    }

    #[test]
    fn second_request_does_not_touch_the_first() {
        let directory = TestDirectory::new("twice");
        let running = first(&directory);
        for _ in 0..2 {
            match claim(&directory.0).unwrap() {
                Claim::AlreadyRunning(asked) => asked.unwrap(),
                Claim::First(_) => panic!("two starts hold the lock"),
            }
        }
        assert!(running.take_request());
        assert!(!running.take_request());
    }

    #[cfg(unix)]
    #[test]
    fn directory_is_created_for_the_user_alone() {
        use std::os::unix::fs::PermissionsExt;

        let directory = TestDirectory::new("private");
        let _running = first(&directory);
        let mode = fs::metadata(&directory.0).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn directory_open_to_others_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let directory = TestDirectory::new("open");
        fs::create_dir_all(&directory.0).unwrap();
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o750)).unwrap();

        let error = claim(&directory.0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!directory.0.join(LOCK_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn link_in_the_place_of_the_request_is_not_followed() {
        let directory = TestDirectory::new("link");
        let running = first(&directory);
        let target = directory.0.join("target");
        fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, directory.0.join(REQUEST_FILE)).unwrap();

        match claim(&directory.0).unwrap() {
            Claim::AlreadyRunning(asked) => asked.unwrap(),
            Claim::First(_) => panic!("two starts hold the lock"),
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
        // The running application removes the link, not what it points to.
        assert!(running.take_request());
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
    }

    #[test]
    fn missing_or_relative_base_directory_gives_none() {
        assert_eq!(directory_from(true, |_| None), None);
        assert_eq!(directory_from(false, |_| None), None);
        assert_eq!(
            directory_from(true, |_| Some(PathBuf::from("relative"))),
            None
        );
        assert_eq!(directory_from(false, |_| Some(PathBuf::new())), None);
    }
}
