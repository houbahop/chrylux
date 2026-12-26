// SPDX-License-Identifier: GPL-3.0-or-later

//! Colors.

use std::fmt;
use std::str::FromStr;

/// A color with eight bits per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Rgb {
    /// All channels off.
    pub const BLACK: Self = Self::new(0, 0, 0);

    /// A color from its three channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// The channels in the order the device expects them.
    pub const fn to_bytes(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// The text is not a color of the form `rrggbb` or `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseRgbError;

impl fmt::Display for ParseRgbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a color is six hexadecimal digits, such as ff8800")
    }
}

impl std::error::Error for ParseRgbError {}

impl FromStr for Rgb {
    type Err = ParseRgbError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ParseRgbError);
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| ParseRgbError)?;
        let [_, r, g, b] = value.to_be_bytes();
        Ok(Self::new(r, g, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_six_hex_digits_with_or_without_hash() {
        assert_eq!("ff8800".parse(), Ok(Rgb::new(0xFF, 0x88, 0x00)));
        assert_eq!("#0A0b0C".parse(), Ok(Rgb::new(0x0A, 0x0B, 0x0C)));
        assert_eq!("000000".parse(), Ok(Rgb::BLACK));
    }

    #[test]
    fn rejects_everything_else() {
        for text in [
            "",
            "#",
            "fff",
            "ff880",
            "ff88000",
            "gg0000",
            "+f8800",
            "##ff8800",
            " ff8800",
            "ff 800",
            "\u{e9}\u{e9}00",
        ] {
            assert_eq!(text.parse::<Rgb>(), Err(ParseRgbError), "{text:?}");
        }
    }

    #[test]
    fn displays_as_lowercase_hex() {
        assert_eq!(Rgb::new(0xFF, 0x08, 0xA0).to_string(), "#ff08a0");
        assert_eq!(Rgb::new(1, 2, 3).to_bytes(), [1, 2, 3]);
    }
}
