// SPDX-License-Identifier: GPL-3.0-or-later

//! Command line arguments.

use std::fmt;
use std::time::Duration;

use chrylux_lighting::Rgb;
use chrylux_lighting::effects::{Effect, MAX_PERIOD_MS, MIN_PERIOD_MS};

/// Seconds the lighting stays set if `--seconds` is not given.
const DEFAULT_SECONDS: u64 = 10;

/// Longest time the lighting stays set.
const MAX_SECONDS: u64 = 3_600;

/// Period of an animated effect if `--period` is not given.
const DEFAULT_PERIOD_MS: u16 = 5_000;

/// What the tool is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Print the help text.
    Help,
    /// Print the version.
    Version,
    /// Print what the device reports about its lighting.
    Info,
    /// Print the brightness, or set it.
    Brightness(Option<u16>),
    /// Show an effect on every cluster that has it.
    Effect {
        /// The effect.
        effect: Effect,
        /// How long it stays.
        hold: Duration,
    },
    /// Hand the lighting back to the device.
    Release,
    /// Light single zones in one color and leave the others dark.
    Keys {
        /// The color.
        color: Rgb,
        /// The zone IDs.
        zones: Vec<u8>,
        /// How long they stay lit.
        hold: Duration,
    },
}

/// The arguments do not form a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgsError(String);

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn error<T>(message: impl Into<String>) -> Result<T, ArgsError> {
    Err(ArgsError(message.into()))
}

/// Positional arguments and the values of the two options.
struct Split<'a> {
    positional: Vec<&'a str>,
    seconds: Option<&'a str>,
    period: Option<&'a str>,
}

fn split(args: &[String]) -> Result<Split<'_>, ArgsError> {
    let mut split = Split {
        positional: Vec::new(),
        seconds: None,
        period: None,
    };
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let slot = match arg {
            "--seconds" => &mut split.seconds,
            "--period" => &mut split.period,
            _ if arg.starts_with("--") => return error(format!("unknown option {arg}")),
            _ => {
                split.positional.push(arg);
                continue;
            }
        };
        if slot.is_some() {
            return error(format!("{arg} is given twice"));
        }
        let Some(value) = rest.next() else {
            return error(format!("{arg} needs a value"));
        };
        *slot = Some(value);
    }
    Ok(split)
}

fn hold(seconds: Option<&str>) -> Result<Duration, ArgsError> {
    let seconds = match seconds {
        None => DEFAULT_SECONDS,
        Some(text) => match text.parse::<u64>() {
            Ok(value) if (1..=MAX_SECONDS).contains(&value) => value,
            _ => return error(format!("--seconds takes a number from 1 to {MAX_SECONDS}")),
        },
    };
    Ok(Duration::from_secs(seconds))
}

fn period(period: Option<&str>) -> Result<u16, ArgsError> {
    match period {
        None => Ok(DEFAULT_PERIOD_MS),
        Some(text) => match text.parse::<u16>() {
            Ok(value) if (MIN_PERIOD_MS..=MAX_PERIOD_MS).contains(&value) => Ok(value),
            _ => error(format!(
                "--period takes a number of milliseconds from {MIN_PERIOD_MS} to {MAX_PERIOD_MS}"
            )),
        },
    }
}

fn color(text: &str) -> Result<Rgb, ArgsError> {
    text.parse().map_err(|_| {
        ArgsError(format!(
            "{text} is not a color, use six hex digits such as ff8800"
        ))
    })
}

/// Refuses an option the command has no use for.
fn unused(name: &str, value: Option<&str>) -> Result<(), ArgsError> {
    match value {
        Some(_) => error(format!("{name} does not apply to this command")),
        None => Ok(()),
    }
}

/// Turns the arguments after the program name into a command.
pub fn parse(args: &[String]) -> Result<Command, ArgsError> {
    if let [flag] = args {
        match flag.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            _ => {}
        }
    }

    let split = split(args)?;
    match split.positional.as_slice() {
        ["info"] => {
            unused("--seconds", split.seconds)?;
            unused("--period", split.period)?;
            Ok(Command::Info)
        }
        ["release"] => {
            unused("--seconds", split.seconds)?;
            unused("--period", split.period)?;
            Ok(Command::Release)
        }
        ["brightness", value @ ..] => {
            unused("--seconds", split.seconds)?;
            unused("--period", split.period)?;
            match value {
                [] => Ok(Command::Brightness(None)),
                [text] => match text.parse::<u16>() {
                    Ok(value) => Ok(Command::Brightness(Some(value))),
                    Err(_) => error("brightness takes a number"),
                },
                _ => error("brightness takes one value"),
            }
        }
        ["static", text] => {
            unused("--period", split.period)?;
            Ok(Command::Effect {
                effect: Effect::Static {
                    color: color(text)?,
                },
                hold: hold(split.seconds)?,
            })
        }
        ["breathe", text] => Ok(Command::Effect {
            effect: Effect::Breathe {
                color: color(text)?,
                period_ms: period(split.period)?,
            },
            hold: hold(split.seconds)?,
        }),
        ["cycle"] => Ok(Command::Effect {
            effect: Effect::Cycle {
                period_ms: period(split.period)?,
            },
            hold: hold(split.seconds)?,
        }),
        ["off"] => {
            unused("--period", split.period)?;
            Ok(Command::Effect {
                effect: Effect::Off,
                hold: hold(split.seconds)?,
            })
        }
        ["keys", text, zones @ ..] => {
            unused("--period", split.period)?;
            if zones.is_empty() {
                return error("keys needs at least one zone ID");
            }
            let zones = zones
                .iter()
                .map(|zone| match zone.parse::<u8>() {
                    Ok(id) if id != 0 => Ok(id),
                    _ => error(format!("{zone} is not a zone ID from 1 to 255")),
                })
                .collect::<Result<Vec<u8>, ArgsError>>()?;
            Ok(Command::Keys {
                color: color(text)?,
                zones,
                hold: hold(split.seconds)?,
            })
        }
        [] => error("no command given"),
        [command, ..] => error(format!("unknown command or wrong arguments for {command}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_words(words: &[&str]) -> Result<Command, ArgsError> {
        let args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        parse(&args)
    }

    #[test]
    fn help_version_and_info() {
        assert_eq!(parse_words(&["--help"]), Ok(Command::Help));
        assert_eq!(parse_words(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_words(&["info"]), Ok(Command::Info));
        assert_eq!(parse_words(&["release"]), Ok(Command::Release));
    }

    #[test]
    fn brightness_with_and_without_a_value() {
        assert_eq!(parse_words(&["brightness"]), Ok(Command::Brightness(None)));
        assert_eq!(
            parse_words(&["brightness", "75"]),
            Ok(Command::Brightness(Some(75)))
        );
        assert!(parse_words(&["brightness", "bright"]).is_err());
        assert!(parse_words(&["brightness", "1", "2"]).is_err());
        assert!(parse_words(&["brightness", "-1"]).is_err());
    }

    #[test]
    fn effects_with_defaults_and_options() {
        assert_eq!(
            parse_words(&["static", "ff0000"]),
            Ok(Command::Effect {
                effect: Effect::Static {
                    color: Rgb::new(0xFF, 0, 0)
                },
                hold: Duration::from_secs(10),
            })
        );
        assert_eq!(
            parse_words(&["breathe", "#00ff00", "--period", "2000", "--seconds", "3"]),
            Ok(Command::Effect {
                effect: Effect::Breathe {
                    color: Rgb::new(0, 0xFF, 0),
                    period_ms: 2_000
                },
                hold: Duration::from_secs(3),
            })
        );
        assert_eq!(
            parse_words(&["--seconds", "60", "cycle"]),
            Ok(Command::Effect {
                effect: Effect::Cycle { period_ms: 5_000 },
                hold: Duration::from_secs(60),
            })
        );
        assert_eq!(
            parse_words(&["off"]),
            Ok(Command::Effect {
                effect: Effect::Off,
                hold: Duration::from_secs(10),
            })
        );
    }

    #[test]
    fn keys_with_zones() {
        assert_eq!(
            parse_words(&["keys", "0000ff", "1", "26", "255", "--seconds", "5"]),
            Ok(Command::Keys {
                color: Rgb::new(0, 0, 0xFF),
                zones: vec![1, 26, 255],
                hold: Duration::from_secs(5),
            })
        );
        assert!(parse_words(&["keys", "0000ff"]).is_err());
        assert!(parse_words(&["keys", "0000ff", "0"]).is_err());
        assert!(parse_words(&["keys", "0000ff", "256"]).is_err());
        assert!(parse_words(&["keys", "blue", "1"]).is_err());
    }

    #[test]
    fn wrong_arguments_are_refused() {
        for words in [
            &[][..],
            &["shine"],
            &["static"],
            &["static", "ff0000", "extra"],
            &["static", "ff00"],
            &["static", "ff0000", "--period", "2000"],
            &["cycle", "--period", "999"],
            &["cycle", "--period", "20001"],
            &["cycle", "--seconds", "0"],
            &["cycle", "--seconds", "3601"],
            &["cycle", "--seconds"],
            &["cycle", "--seconds", "1", "--seconds", "2"],
            &["cycle", "--speed", "1"],
            &["info", "--seconds", "1"],
            &["release", "--seconds", "1"],
            &["release", "now"],
            &["brightness", "50", "--seconds", "1"],
            &["info", "--help"],
        ] {
            assert!(parse_words(words).is_err(), "{words:?}");
        }
    }
}
