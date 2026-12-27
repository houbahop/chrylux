// SPDX-License-Identifier: GPL-3.0-or-later

//! The environment the application starts in.
//!
//! The web view of the operating system reads variables of the environment
//! when it is set up, and some of them open a way into the window from
//! outside. Whoever uses it runs script in the window, as with the
//! developer tools that a release build leaves out, and can call the
//! commands of the application.
//!
//! - On Windows the names of these variables begin with `WEBVIEW2_`. One
//!   hands the web view arguments, among them a port for remote debugging.
//!   Others name the program that is run as the web view and the folder of
//!   its data.
//! - On Linux the names begin with `WEBKIT_INSPECTOR_`, and they make the
//!   web view listen for a remote inspector. Other variables of that web
//!   view are left alone: they choose how it draws, which some graphics
//!   drivers need.
//!
//! A release build shows no window with such a variable set: it starts
//! itself again without them. A build for development keeps them, because
//! that way in is how its window is looked at in tests.

use std::ffi::{OsStr, OsString};
use std::io;
use std::process::Command;

/// How the names of the variables begin that open a way into the web view.
const PREFIX: &str = if cfg!(windows) {
    "WEBVIEW2_"
} else {
    "WEBKIT_INSPECTOR_"
};

/// Whether upper and lower case are the same in the name of a variable,
/// as they are on Windows.
const ANY_CASE: bool = cfg!(windows);

/// Set for the start without those variables. A start that has it and
/// still finds one of them does not try again.
const STARTED_AGAIN: &str = "CHRYLUX_STARTED_WITHOUT_WEB_VIEW_VARIABLES";

/// What a start has to do about its environment.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    /// Nothing: no variable in it opens the web view.
    Go,
    /// Start again without these variables.
    StartAgain(Vec<OsString>),
    /// Give up: the variables are there although they were taken out.
    GiveUp,
}

/// How a start went on.
#[derive(Debug)]
pub enum Start {
    /// This process is the application.
    Here,
    /// Another process was started in place of this one, which ends.
    Elsewhere,
    /// The application cannot be started without the variables.
    Failed(String),
}

/// Makes sure, in a release build, that no variable of the environment
/// opens the web view. Before anything else: a process that ends here
/// must not open a device or take the place of a running Chrylux.
pub fn start() -> Start {
    if cfg!(debug_assertions) {
        return Start::Here;
    }
    let names = std::env::vars_os().map(|(name, _)| name);
    let started_again = std::env::var_os(STARTED_AGAIN).is_some();
    match decide(names, started_again, PREFIX, ANY_CASE) {
        Decision::Go => Start::Here,
        Decision::StartAgain(unwanted) => match start_again(&unwanted) {
            Ok(()) => Start::Elsewhere,
            Err(error) => Start::Failed(error.to_string()),
        },
        Decision::GiveUp => Start::Failed("they are set again in the new start".to_owned()),
    }
}

fn decide(
    names: impl Iterator<Item = OsString>,
    started_again: bool,
    prefix: &str,
    any_case: bool,
) -> Decision {
    let unwanted: Vec<OsString> = names
        .filter(|name| begins_with(name, prefix, any_case))
        .collect();
    match (unwanted.is_empty(), started_again) {
        (true, _) => Decision::Go,
        (false, false) => Decision::StartAgain(unwanted),
        (false, true) => Decision::GiveUp,
    }
}

fn begins_with(name: &OsStr, prefix: &str, any_case: bool) -> bool {
    let name = name.to_string_lossy();
    if any_case {
        name.to_ascii_uppercase().starts_with(prefix)
    } else {
        name.starts_with(prefix)
    }
}

/// This program once more, with what it was started with and without the
/// variables `unwanted`.
fn again(unwanted: &[OsString]) -> io::Result<Command> {
    let mut again = Command::new(std::env::current_exe()?);
    again
        .args(std::env::args_os().skip(1))
        .env(STARTED_AGAIN, "1");
    for name in unwanted {
        again.env_remove(name);
    }
    Ok(again)
}

/// Starts the program again in place of this process, which keeps its
/// number and whatever waits for it. Returns only if that failed.
#[cfg(unix)]
fn start_again(unwanted: &[OsString]) -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    Err(again(unwanted)?.exec())
}

/// Starts the program again as a process of its own. This one ends.
#[cfg(not(unix))]
fn start_again(unwanted: &[OsString]) -> io::Result<()> {
    again(unwanted)?.spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: (&str, bool) = ("WEBVIEW2_", true);
    const LINUX: (&str, bool) = ("WEBKIT_INSPECTOR_", false);

    fn decide_on(
        names: &[&str],
        started_again: bool,
        (prefix, any_case): (&str, bool),
    ) -> Decision {
        let names: Vec<OsString> = names.iter().map(OsString::from).collect();
        decide(names.into_iter(), started_again, prefix, any_case)
    }

    fn named(names: &[&str]) -> Decision {
        Decision::StartAgain(names.iter().map(OsString::from).collect())
    }

    #[test]
    fn start_goes_on_without_variables_that_open_the_web_view() {
        assert_eq!(decide_on(&[], false, WINDOWS), Decision::Go);
        // Names that only look like them are of no interest.
        let others = [
            "PATH",
            "WEBVIEW",
            "WEBVIEW2",
            "MY_WEBVIEW2_FOLDER",
            " WEBVIEW2_X",
        ];
        assert_eq!(decide_on(&others, false, WINDOWS), Decision::Go);
        assert_eq!(decide_on(&others, true, WINDOWS), Decision::Go);
        // On Linux, the variables that choose how the web view draws stay.
        let drawing = [
            "WEBKIT_DISABLE_DMABUF_RENDERER",
            "WEBKIT_DISABLE_COMPOSITING_MODE",
            "WEBKIT_INSPECTOR",
            "webkit_inspector_server",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        ];
        assert_eq!(decide_on(&drawing, false, LINUX), Decision::Go);
    }

    #[test]
    fn variables_that_open_the_web_view_are_left_out_of_a_new_start() {
        let found = [
            "PATH",
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            "webview2_browser_executable_folder",
            "WebView2_User_Data_Folder",
            "WEBVIEW2_",
        ];
        assert_eq!(
            decide_on(&found, false, WINDOWS),
            named(found.get(1..).unwrap())
        );

        let found = [
            "WEBKIT_INSPECTOR_SERVER",
            "HOME",
            "WEBKIT_INSPECTOR_HTTP_SERVER",
        ];
        assert_eq!(
            decide_on(&found, false, LINUX),
            named(&["WEBKIT_INSPECTOR_SERVER", "WEBKIT_INSPECTOR_HTTP_SERVER"])
        );
    }

    #[test]
    fn start_is_not_tried_a_third_time() {
        let found = ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"];
        assert_eq!(decide_on(&found, true, WINDOWS), Decision::GiveUp);
        let found = ["WEBKIT_INSPECTOR_SERVER"];
        assert_eq!(decide_on(&found, true, LINUX), Decision::GiveUp);
    }
}
