//! Command-line syntax: every argument is range-checked here, so bad input
//! is rejected by clap before any network traffic.

use std::net::Ipv4Addr;

use clap::{Parser, Subcommand};
use yeelight_core::flow::{FLOW_SPEED_MAX_MS, FLOW_SPEED_MIN_MS};
use yeelight_core::{Rgb, BRIGHTNESS_MAX, BRIGHTNESS_MIN, CT_MAX, CT_MIN};

#[derive(Debug, Parser)]
#[command(
    name = "yeelightctl",
    version,
    about = "Control a Yeelight bulb on your LAN",
    after_help = "Without --ip the bulb is found automatically (SSDP, then the last \
                  address that worked, then a scan of the local network)."
)]
pub struct Cli {
    /// Bulb address; skips discovery.
    #[arg(long, global = true, value_name = "ADDR")]
    pub ip: Option<Ipv4Addr>,

    /// Machine-readable JSON output for `status`, `scenes` and `discover`.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

/// Every subcommand. Those that talk to an already-connected bulb live in
/// [`BulbCommand`]; `scenes` needs no bulb and `discover` finds one.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    #[command(flatten)]
    Bulb(BulbCommand),

    /// List built-in and saved scenes.
    #[command(display_order = 10)]
    Scenes,

    /// Find the bulb and print its address.
    #[command(display_order = 14)]
    Discover,
}

/// Commands that need a connected bulb.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum BulbCommand {
    /// Show power, brightness, colour, mode and name.
    #[command(display_order = 1)]
    Status,

    /// Turn the light on.
    #[command(display_order = 2)]
    On,

    /// Turn the light off.
    #[command(display_order = 3)]
    Off,

    /// Turn the light on if it is off, and off if it is on.
    #[command(display_order = 4)]
    Toggle,

    /// Set brightness, in percent.
    #[command(display_order = 5)]
    Bright {
        /// Brightness, 1-100.
        #[arg(value_name = "1-100", allow_negative_numbers = true, value_parser = clap::value_parser!(u8)
            .range(i64::from(BRIGHTNESS_MIN)..=i64::from(BRIGHTNESS_MAX)))]
        percent: u8,
    },

    /// Set white light at a colour temperature, in kelvin.
    #[command(display_order = 6)]
    Ct {
        /// Colour temperature, 1700 (warm) to 6500 (cool).
        #[arg(value_name = "1700-6500", allow_negative_numbers = true, value_parser = clap::value_parser!(u16)
            .range(i64::from(CT_MIN)..=i64::from(CT_MAX)))]
        kelvin: u16,
    },

    /// Set a colour from red, green and blue values (0-255 each).
    #[command(display_order = 7)]
    Rgb {
        /// Red, 0-255.
        #[arg(allow_negative_numbers = true)]
        r: u8,
        /// Green, 0-255.
        #[arg(allow_negative_numbers = true)]
        g: u8,
        /// Blue, 0-255.
        #[arg(allow_negative_numbers = true)]
        b: u8,
    },

    /// Set a colour from a hex code such as FF9966.
    #[command(display_order = 8)]
    Hex {
        /// `#RRGGBB` or `RRGGBB`. Quote it if it starts with `#`, or your
        /// shell will treat the rest of the line as a comment.
        #[arg(value_name = "#RRGGBB", value_parser = parse_hex)]
        color: Rgb,
    },

    /// Apply a built-in mood or one of your saved scenes (case-insensitive).
    #[command(display_order = 9)]
    Scene {
        /// Scene name; see `yeelightctl scenes`.
        name: String,
    },

    /// Match the light to the time of day, once.
    #[command(display_order = 11)]
    Auto,

    /// Start the colour flow.
    #[command(display_order = 12)]
    Flow {
        /// Transition time per colour, in milliseconds (300-5000).
        /// Defaults to the speed saved in Yeelight Studio.
        #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u32)
            .range(i64::from(FLOW_SPEED_MIN_MS)..=i64::from(FLOW_SPEED_MAX_MS)))]
        speed: Option<u32>,

        /// Brightness of the flow, in percent (1-100).
        /// Defaults to the intensity saved in Yeelight Studio.
        #[arg(long, value_name = "PCT", value_parser = clap::value_parser!(u8)
            .range(i64::from(BRIGHTNESS_MIN)..=i64::from(BRIGHTNESS_MAX)))]
        intensity: Option<u8>,
    },

    /// Stop the colour flow.
    #[command(display_order = 13)]
    Stop,
}

/// `Rgb::from_hex`, with a message that reads well after clap's
/// "invalid value ... for '<#RRGGBB>':" prefix.
fn parse_hex(text: &str) -> Result<Rgb, String> {
    Rgb::from_hex(text).map_err(|_| "expected six hex digits, such as FF9966 or '#FF9966'".into())
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use clap::CommandFactory;

    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("yeelightctl").chain(args.iter().copied()))
    }

    fn command(args: &[&str]) -> Command {
        parse(args).expect("should parse").command
    }

    fn rejects(args: &[&str]) -> ErrorKind {
        parse(args).expect_err("should be rejected").kind()
    }

    #[test]
    fn clap_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn simple_commands() {
        use BulbCommand::*;
        for (word, expected) in [
            ("status", Status),
            ("on", On),
            ("off", Off),
            ("toggle", Toggle),
            ("auto", Auto),
            ("stop", Stop),
        ] {
            assert_eq!(command(&[word]), Command::Bulb(expected), "{word}");
        }
        assert_eq!(command(&["scenes"]), Command::Scenes);
        assert_eq!(command(&["discover"]), Command::Discover);
    }

    #[test]
    fn a_subcommand_is_required() {
        assert_eq!(
            rejects(&[]),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
        assert_eq!(rejects(&["party"]), ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn global_options_work_before_and_after_the_subcommand() {
        let cli = parse(&["--ip", "10.0.0.7", "status", "--json"]).unwrap();
        assert_eq!(cli.ip, Some(Ipv4Addr::new(10, 0, 0, 7)));
        assert!(cli.json);
        let cli = parse(&["on", "--ip", "10.0.0.7"]).unwrap();
        assert_eq!(cli.ip, Some(Ipv4Addr::new(10, 0, 0, 7)));
        assert!(!cli.json);
        assert_eq!(
            rejects(&["--ip", "bulb.local", "on"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            rejects(&["--ip", "10.0.0.256", "on"]),
            ErrorKind::ValueValidation
        );
    }

    #[test]
    fn bright_accepts_1_to_100() {
        for pct in [1u8, 50, 100] {
            assert_eq!(
                command(&["bright", &pct.to_string()]),
                Command::Bulb(BulbCommand::Bright { percent: pct })
            );
        }
        for bad in ["0", "101", "-5", "half", "50.5"] {
            assert_eq!(
                rejects(&["bright", bad]),
                ErrorKind::ValueValidation,
                "{bad}"
            );
        }
        assert_eq!(rejects(&["bright"]), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn bright_error_names_the_range() {
        let message = parse(&["bright", "150"]).unwrap_err().to_string();
        assert!(message.contains("1..=100"), "{message}");
    }

    #[test]
    fn ct_accepts_1700_to_6500() {
        for k in [1700u16, 4000, 6500] {
            assert_eq!(
                command(&["ct", &k.to_string()]),
                Command::Bulb(BulbCommand::Ct { kelvin: k })
            );
        }
        for bad in ["1699", "6501", "0", "70000", "warm"] {
            assert_eq!(rejects(&["ct", bad]), ErrorKind::ValueValidation, "{bad}");
        }
    }

    #[test]
    fn rgb_takes_three_bytes() {
        assert_eq!(
            command(&["rgb", "255", "0", "128"]),
            Command::Bulb(BulbCommand::Rgb {
                r: 255,
                g: 0,
                b: 128
            })
        );
        assert_eq!(
            rejects(&["rgb", "256", "0", "0"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            rejects(&["rgb", "0", "-1", "0"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            rejects(&["rgb", "1", "2"]),
            ErrorKind::MissingRequiredArgument
        );
        assert_eq!(
            rejects(&["rgb", "1", "2", "3", "4"]),
            ErrorKind::UnknownArgument
        );
    }

    #[test]
    fn hex_accepts_with_or_without_hash() {
        let expected = Command::Bulb(BulbCommand::Hex {
            color: Rgb::new(0xFF, 0x99, 0x66),
        });
        assert_eq!(command(&["hex", "#FF9966"]), expected);
        assert_eq!(command(&["hex", "ff9966"]), expected);
        for bad in ["#FF996", "#FF99661", "#GG0000", "red", ""] {
            assert_eq!(
                rejects(&["hex", bad]),
                ErrorKind::ValueValidation,
                "{bad:?}"
            );
        }
        let message = parse(&["hex", "red"]).unwrap_err().to_string();
        assert!(message.contains("six hex digits"), "{message}");
    }

    #[test]
    fn scene_takes_a_name() {
        assert_eq!(
            command(&["scene", "Movie night"]),
            Command::Bulb(BulbCommand::Scene {
                name: "Movie night".into()
            })
        );
        assert_eq!(rejects(&["scene"]), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn flow_options_are_optional_and_range_checked() {
        assert_eq!(
            command(&["flow"]),
            Command::Bulb(BulbCommand::Flow {
                speed: None,
                intensity: None
            })
        );
        assert_eq!(
            command(&["flow", "--speed", "300", "--intensity", "100"]),
            Command::Bulb(BulbCommand::Flow {
                speed: Some(300),
                intensity: Some(100)
            })
        );
        assert_eq!(
            command(&["flow", "--intensity", "1", "--speed", "5000"]),
            Command::Bulb(BulbCommand::Flow {
                speed: Some(5000),
                intensity: Some(1)
            })
        );
        for bad in [
            ["--speed", "299"],
            ["--speed", "5001"],
            ["--intensity", "0"],
            ["--intensity", "101"],
        ] {
            assert_eq!(
                rejects(&["flow", bad[0], bad[1]]),
                ErrorKind::ValueValidation,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn legacy_names_are_gone() {
        for old in ["mood", "party"] {
            assert_eq!(rejects(&[old]), ErrorKind::InvalidSubcommand, "{old}");
        }
    }

    #[test]
    fn help_lists_commands_in_reference_order() {
        let help = Cli::command().render_help().to_string();
        let order = [
            "status", "on", "off", "toggle", "bright", "ct", "rgb", "hex", "scene ", "scenes",
            "auto", "flow", "stop", "discover",
        ];
        let positions: Vec<usize> = order
            .iter()
            .map(|word| {
                help.find(&format!("  {word}"))
                    .unwrap_or_else(|| panic!("{word:?} missing from help:\n{help}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|w| w[0] < w[1]),
            "help is out of order:\n{help}"
        );
    }
}
