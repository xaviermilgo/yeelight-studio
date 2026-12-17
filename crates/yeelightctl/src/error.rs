//! Turning failures into one plain sentence for stderr: what went wrong and
//! what to try next.

use std::fmt;
use std::io;
use std::net::Ipv4Addr;

use yeelight_core::Error;

/// Advice shared by every "cannot reach the bulb" message.
const REACH_HINT: &str = "check that it is powered on and on the same network as this computer, \
                          and that LAN control is enabled in the Yeelight app";

/// Everything that can make `yeelightctl` fail after argument parsing.
#[derive(Debug)]
pub enum CliError {
    /// Connecting failed; `ip` is the address we tried, if one was known.
    Connect { ip: Option<Ipv4Addr>, source: Error },
    /// A command sent to a connected bulb failed.
    Bulb(Error),
    /// `discover` finished without finding a bulb.
    NotFound,
    /// `scene <name>` matched neither a mood nor a saved scene.
    UnknownScene(String),
    /// Writing to stdout failed.
    Output(io::Error),
}

impl From<Error> for CliError {
    fn from(err: Error) -> Self {
        CliError::Bulb(err)
    }
}

impl From<io::Error> for CliError {
    fn from(err: io::Error) -> Self {
        CliError::Output(err)
    }
}

impl CliError {
    /// True when stdout was closed early (e.g. piped into `head`), which is
    /// not worth reporting.
    pub fn is_broken_pipe(&self) -> bool {
        matches!(self, CliError::Output(e) if e.kind() == io::ErrorKind::BrokenPipe)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::NotFound
            | CliError::Connect {
                ip: None,
                source: Error::NotFound,
            }
            | CliError::Bulb(Error::NotFound) => write!(
                f,
                "No Yeelight bulb was found on the network; {REACH_HINT}, \
                 or pass its address with --ip."
            ),
            CliError::Connect { ip: Some(ip), .. }
            | CliError::Bulb(Error::Unreachable(ip))
            | CliError::Connect {
                source: Error::Unreachable(ip),
                ..
            } => write!(
                f,
                "The bulb at {ip} is not answering; {REACH_HINT}, \
                 or leave out --ip to search for it."
            ),
            CliError::Connect { ip: None, source } => write!(
                f,
                "Could not connect to the bulb ({}); {REACH_HINT}.",
                detail(source)
            ),
            CliError::Bulb(err) => bulb_error(f, err),
            CliError::UnknownScene(name) => write!(
                f,
                "There is no scene called \"{name}\"; run `yeelightctl scenes` \
                 to see the built-in moods and your saved scenes."
            ),
            CliError::Output(err) => write!(f, "Could not write the output ({err})."),
        }
    }
}

fn bulb_error(f: &mut fmt::Formatter<'_>, err: &Error) -> fmt::Result {
    match err {
        // A socket read timeout surfaces as `WouldBlock` ("Resource
        // temporarily unavailable") on Linux and `TimedOut` elsewhere.
        Error::Io(io)
            if matches!(
                io.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            write!(
                f,
                "The bulb accepted the connection but did not reply; it sometimes \
                 stops answering commands for several minutes while still on the \
                 network, so wait a few minutes and try again."
            )
        }
        // Seen when all of the bulb's connection slots are taken: it
        // accepts, then hangs up at once.
        Error::Io(io) if io.kind() == io::ErrorKind::UnexpectedEof => write!(
            f,
            "The bulb hung up without replying; it allows only four connections \
             at once, so close other apps controlling it and try again."
        ),
        Error::Io(_) => write!(
            f,
            "Lost contact with the bulb ({}); {REACH_HINT}, then try again.",
            detail(err)
        ),
        Error::Bulb { code, message } => write!(
            f,
            "The bulb rejected the command ({message}, code {code}); wait a few \
             seconds and try again, as the bulb limits how many commands it accepts per minute."
        ),
        Error::Json(_) | Error::Protocol(_) => write!(
            f,
            "The bulb sent a reply that could not be understood ({}); try again, \
             and check that the address belongs to a Yeelight bulb.",
            detail(err)
        ),
        other => write!(f, "{}.", capitalise(&detail(other))),
    }
}

/// The core error's own text, without a trailing full stop.
fn detail(err: &Error) -> String {
    match err {
        Error::Io(io) => io.to_string(),
        other => other.to_string(),
    }
    .trim_end_matches('.')
    .to_owned()
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: Ipv4Addr = Ipv4Addr::new(10, 1, 2, 3);

    fn timed_out() -> Error {
        Error::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            "connection timed out",
        ))
    }

    /// One line, one sentence-ish shape, no debug formatting.
    fn assert_plain(message: &str) {
        assert!(!message.contains('\n'), "{message}");
        assert!(message.ends_with('.'), "{message}");
        assert!(message.chars().next().unwrap().is_uppercase(), "{message}");
        for noise in ["Error:", "Io(", "Custom {", "kind:"] {
            assert!(!message.contains(noise), "{noise} in {message}");
        }
    }

    #[test]
    fn not_found_says_what_to_check() {
        for err in [
            CliError::NotFound,
            CliError::Bulb(Error::NotFound),
            CliError::Connect {
                ip: None,
                source: Error::NotFound,
            },
        ] {
            let message = err.to_string();
            assert_plain(&message);
            assert!(
                message.starts_with("No Yeelight bulb was found"),
                "{message}"
            );
            for hint in ["powered", "same network", "LAN control", "--ip"] {
                assert!(message.contains(hint), "{hint} missing: {message}");
            }
        }
    }

    #[test]
    fn unreachable_names_the_address() {
        for err in [
            CliError::Bulb(Error::Unreachable(IP)),
            CliError::Connect {
                ip: Some(IP),
                source: timed_out(),
            },
            CliError::Connect {
                ip: None,
                source: Error::Unreachable(IP),
            },
        ] {
            let message = err.to_string();
            assert_plain(&message);
            assert!(message.contains("10.1.2.3 is not answering"), "{message}");
            assert!(message.contains("LAN control"), "{message}");
        }
    }

    #[test]
    fn io_failures_mid_command() {
        let reset = Error::Io(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "connection reset by peer",
        ));
        let message = CliError::Bulb(reset).to_string();
        assert_plain(&message);
        assert!(message.starts_with("Lost contact with the bulb (connection reset by peer)"));

        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
            let message = CliError::Bulb(Error::Io(io::Error::from(kind))).to_string();
            assert_plain(&message);
            assert!(message.contains("did not reply"), "{message}");
            assert!(message.contains("wait a few minutes"), "{message}");
            assert!(!message.contains("os error"), "{message}");
        }

        let eof = Error::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "bulb closed the connection",
        ));
        let message = CliError::Bulb(eof).to_string();
        assert_plain(&message);
        assert!(message.contains("hung up"), "{message}");
        assert!(message.contains("four connections"), "{message}");
    }

    #[test]
    fn bulb_rejections_carry_the_bulb_message() {
        let message = CliError::Bulb(Error::Bulb {
            code: -1,
            message: "client quota exceeded".into(),
        })
        .to_string();
        assert_plain(&message);
        assert!(
            message.contains("client quota exceeded, code -1"),
            "{message}"
        );
    }

    #[test]
    fn protocol_and_other_errors() {
        let message = CliError::Bulb(Error::Protocol("missing result".into())).to_string();
        assert_plain(&message);
        assert!(message.contains("missing result"), "{message}");

        let message = CliError::Bulb(Error::InvalidInput("bad thing".into())).to_string();
        assert_plain(&message);
        assert_eq!(message, "Invalid input: bad thing.");
    }

    #[test]
    fn unknown_scene_points_at_the_list() {
        let message = CliError::UnknownScene("Disco".into()).to_string();
        assert_plain(&message);
        assert!(message.contains("\"Disco\""), "{message}");
        assert!(message.contains("yeelightctl scenes"), "{message}");
    }

    #[test]
    fn broken_pipe_is_recognised() {
        let err = CliError::from(io::Error::from(io::ErrorKind::BrokenPipe));
        assert!(err.is_broken_pipe());
        assert!(!CliError::NotFound.is_broken_pipe());
    }
}
