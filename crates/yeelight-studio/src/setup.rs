//! The setup sequence's model and its voice: where setup has got to, what
//! each of the three steps shows, and how errors are put into words.
//!
//! Errors always say what happened and what to do next; the raw error goes
//! only to the details log.

use std::net::Ipv4Addr;

use yeelight_core::provision::nmcli::VisibleNetwork;
use yeelight_core::{Error, WifiCreds};

use crate::wifi::WifiForm;

/// How to make a light forget its Wi-Fi and open its own network again.
const RESET: &str =
    "switch it off and on five times, about two seconds each, until it pulses colours";

/// A problem in the interface's voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// What happened.
    pub what: String,
    /// The one thing to do about it.
    pub next: String,
}

impl Notice {
    pub fn new(what: &str, next: &str) -> Self {
        Self {
            what: what.to_owned(),
            next: next.to_owned(),
        }
    }
}

/// What the worker was doing when an error happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum During {
    Searching,
    Provisioning,
    Connecting,
    Controlling,
}

/// Put an error into words for the interface.
pub fn explain(error: &Error, during: During) -> Notice {
    use During::*;
    match (during, error) {
        (Searching, Error::NotFound) => Notice::new(
            "No light answered on this network.",
            "Switch the light on at the wall, then search again.",
        ),
        (Searching | Provisioning, Error::Command { program, .. }) if program == "nmcli" => {
            Notice::new(
                "This computer's Wi-Fi settings aren't available.",
                "Yeelight Studio sets up new lights through NetworkManager. Make sure it's running, then try again.",
            )
        }
        (Searching, _) => Notice::new(
            "The search stopped before it found the light.",
            "Check this computer is on your network, then search again.",
        ),
        (Provisioning, Error::WrongBand { .. }) => Notice::new(
            "That network isn't on 2.4 GHz, so the light can't join it. Nothing was sent.",
            "Pick your router's 2.4 GHz network, then press Connect light to Wi-Fi again.",
        ),
        (Provisioning, Error::Provision(message)) => Notice::new(
            &sentence(message),
            "Check the network name and password, then press Connect light to Wi-Fi again.",
        ),
        (Provisioning, Error::Miio(_) | Error::Io(_)) => Notice::new(
            "The light didn't take the Wi-Fi details.",
            "Move this computer closer to the light, then press Connect light to Wi-Fi again.",
        ),
        (Provisioning, _) => Notice::new(
            "Setting up the light's Wi-Fi stopped part way.",
            "Your computer is back on your Wi-Fi. Press Connect light to Wi-Fi to try again.",
        ),
        (Connecting, Error::NotFound) => Notice::new(
            "The light hasn't appeared on your Wi-Fi yet.",
            "A new light can take a minute or two. Wait until it stops blinking, then try connecting again.",
        ),
        (Connecting, e) if e.is_silence() => Notice::new(
            "The light is on your network but isn't answering.",
            "Switch it off and on at the wall; that fixes it. Yeelight Studio then finds it within ten minutes, or at once if you try connecting again.",
        ),
        (Connecting, Error::Unreachable(_) | Error::Io(_)) => Notice::new(
            "The light is on your network but isn't answering.",
            "Turn it off and on at the wall, wait ten seconds, then try connecting again.",
        ),
        (Connecting, _) => Notice::new(
            "The light answered in a way Yeelight Studio didn't understand.",
            "Turn it off and on at the wall, then try connecting again.",
        ),
        (Controlling, Error::Bulb { .. }) => Notice::new(
            "The light turned that change down.",
            "Try a different value, or turn the light off and on again.",
        ),
        (Controlling, Error::Unreachable(_) | Error::Io(_)) => Notice::new(
            "Lost touch with the light.",
            "Looking for it again.",
        ),
        (Controlling, _) => Notice::new(
            "That change didn't reach the light.",
            "Try it again in a moment.",
        ),
    }
}

/// What went wrong, in plain words, for the details log. More specific
/// than [`explain`], but still a sentence a person can read: no protocol
/// names and no raw error text. The raw error goes to the program's log.
pub fn cause(error: &Error) -> String {
    match error {
        Error::Io(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            "the light didn't reply in time".to_owned()
        }
        Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            "the light refused the connection, which usually means LAN control is off".to_owned()
        }
        Error::Io(_) => "the connection to the light dropped".to_owned(),
        Error::Json(_) | Error::Protocol(_) => {
            "the light sent a reply that couldn't be read".to_owned()
        }
        Error::NotFound => "no light answered".to_owned(),
        Error::Unreachable(ip) => format!("nothing answered at {ip}"),
        Error::Bulb { .. } => "the light turned the command down".to_owned(),
        Error::InvalidInput(_) => "a value was out of range".to_owned(),
        Error::Command { .. } => "this computer's network settings couldn't be read".to_owned(),
        Error::Miio(_) => "the light's pairing handshake didn't finish".to_owned(),
        Error::WrongBand { ssid } => {
            format!("{ssid} isn't on 2.4 GHz, and the light joins no other kind")
        }
        Error::Provision(message) => {
            let s = sentence(message);
            let mut chars = s.trim_end_matches('.').chars();
            match chars.next() {
                Some(c) => c.to_lowercase().chain(chars).collect(),
                None => String::new(),
            }
        }
        _ => "something unexpected happened".to_owned(),
    }
}

/// Capitalise the first letter and end with a full stop.
fn sentence(text: &str) -> String {
    let text = text.trim().trim_end_matches('.');
    let mut chars = text.chars();
    let mut out = match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>(),
        None => return String::new(),
    };
    out.push_str(chars.as_str());
    out.push('.');
    out
}

/// Where setup has got to, as reported by the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Step 1 in progress.
    Searching,
    /// Step 1 found nothing.
    NotFound { last_seen: Option<Ipv4Addr> },
    /// Step 1 could not run.
    SearchFailed(Notice),
    /// Step 1 found the light's pairing network; step 2 is next.
    NeedsWifi {
        pairing_network: String,
        creds: Option<WifiCreds>,
        networks: Vec<VisibleNetwork>,
    },
    /// Step 2 in progress.
    Provisioning,
    /// Step 2 failed.
    ProvisionFailed(Notice),
    /// Step 2 seemed to work, but the light never appeared on the network.
    /// It has left its own network too, so only a reset brings it back.
    NeverJoined,
    /// Step 3 in progress.
    Connecting,
    /// Step 3 failed.
    ConnectFailed(Notice),
}

/// How a step stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Working,
    Done,
    /// Needs the user (a choice or an action), not a failure.
    YourTurn,
    Failed,
}

/// One numbered step as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: &'static str,
    pub status: Status,
    /// What is happening, or what happened.
    pub line: String,
    /// The one thing to do next, if anything.
    pub next: Option<String>,
    /// Something worth knowing, said quietly under the step's button.
    pub aside: Option<String>,
}

/// What the three steps show for `stage`. `pairing_network` is the light's
/// own network if one was seen earlier (it survives into later stages), and
/// `provisioned` whether step 2 was done in this session.
pub fn steps(
    stage: &Stage,
    pairing_network: Option<&str>,
    provisioned: bool,
    wifi: &WifiForm,
) -> [Step; 3] {
    let found = |line: String| Step {
        title: "Find the light",
        status: Status::Done,
        line,
        next: None,
        aside: None,
    };
    let found_line = match pairing_network {
        Some(net) => format!("Found the light's own network, {net}."),
        None => "Found the light on your network.".to_owned(),
    };
    let step = |title, status, line: &str, next: Option<&str>| Step {
        title,
        status,
        line: line.to_owned(),
        next: next.map(str::to_owned),
        aside: None,
    };
    let wifi_waiting = step(
        "Put it on your Wi-Fi",
        Status::Waiting,
        "Comes after the light is found.",
        None,
    );
    let connect_waiting = step(
        "Connect",
        Status::Waiting,
        "Comes after the light is on your Wi-Fi.",
        None,
    );
    let wifi_done = step(
        "Put it on your Wi-Fi",
        Status::Done,
        if provisioned {
            "The light has your Wi-Fi details."
        } else {
            "Already on your Wi-Fi."
        },
        None,
    );
    match stage {
        Stage::Searching => [
            step(
                "Find the light",
                Status::Working,
                "Looking on your network, and for the light's own network.",
                None,
            ),
            wifi_waiting,
            connect_waiting,
        ],
        Stage::NotFound { last_seen } => {
            let line = match last_seen {
                Some(ip) => format!("Your light was last at {ip}, but it isn't answering."),
                None => "No light answered, and no light's own network is in range.".to_owned(),
            };
            [
                Step {
                    title: "Find the light",
                    status: Status::YourTurn,
                    line,
                    next: Some(
                        "Switch it on at the wall. A new or reset light opens its own network within a minute. The app keeps looking; search again to check for that network too."
                            .to_owned(),
                    ),
                    aside: Some(format!("To reset a light, {RESET}.")),
                },
                wifi_waiting,
                connect_waiting,
            ]
        }
        Stage::SearchFailed(n) => [
            Step {
                title: "Find the light",
                status: Status::Failed,
                line: n.what.clone(),
                next: Some(n.next.clone()),
aside: None,
            },
            wifi_waiting,
            connect_waiting,
        ],
        Stage::NeedsWifi { .. } => [
            found(found_line),
            Step {
                title: "Put it on your Wi-Fi",
                status: Status::YourTurn,
                line: wifi.line(),
                next: None,
                aside: Some(
                    "Your computer leaves your Wi-Fi for about a minute while it talks to the light."
                        .to_owned(),
                ),
            },
            connect_waiting,
        ],
        Stage::Provisioning => [
            found(found_line),
            step(
                "Put it on your Wi-Fi",
                Status::Working,
                "Handing your Wi-Fi details to the light. Your computer is briefly on the light's network.",
                None,
            ),
            connect_waiting,
        ],
        Stage::ProvisionFailed(n) => [
            found(found_line),
            Step {
                title: "Put it on your Wi-Fi",
                status: Status::Failed,
                line: n.what.clone(),
                next: Some(n.next.clone()),
aside: None,
            },
            connect_waiting,
        ],
        Stage::NeverJoined => [
            found(found_line),
            Step {
                title: "Put it on your Wi-Fi",
                status: Status::Failed,
                line: "The light probably couldn't join: wrong network or password.".to_owned(),
                next: Some(format!("To start again, {RESET}. Then search again.")),
                aside: None,
            },
            connect_waiting,
        ],
        Stage::Connecting => [
            found(found_line),
            wifi_done,
            step(
                "Connect",
                Status::Working,
                "Waiting for the light to answer. This can take a minute.",
                None,
            ),
        ],
        Stage::ConnectFailed(n) => [
            found(found_line),
            wifi_done,
            Step {
                title: "Connect",
                status: Status::Failed,
                line: n.what.clone(),
                next: Some(n.next.clone()),
aside: None,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_explained_without_jargon() {
        let cases = [
            (Error::NotFound, During::Searching),
            (
                Error::Unreachable(Ipv4Addr::new(192, 0, 2, 1)),
                During::Connecting,
            ),
            (
                Error::Miio("handshake timed out".into()),
                During::Provisioning,
            ),
            (
                Error::Command {
                    program: "nmcli".into(),
                    message: "not found".into(),
                },
                During::Searching,
            ),
            (
                Error::Io(std::io::ErrorKind::TimedOut.into()),
                During::Connecting,
            ),
            (Error::Protocol("bad json".into()), During::Connecting),
            (
                Error::Bulb {
                    code: -1,
                    message: "invalid params".into(),
                },
                During::Controlling,
            ),
            (
                Error::Provision("no pairing network in range".into()),
                During::Provisioning,
            ),
            (
                Error::WrongBand {
                    ssid: "Home-5G".into(),
                },
                During::Provisioning,
            ),
        ];
        for (e, during) in cases {
            let n = explain(&e, during);
            for text in [&n.what, &n.next] {
                assert!(text.ends_with('.'), "{text}");
                assert!(text.chars().next().unwrap().is_uppercase(), "{text}");
                for jargon in [
                    "error",
                    "Error",
                    "MiIO",
                    "nmcli",
                    "json",
                    "timed out",
                    "sorry",
                    "Sorry",
                ] {
                    assert!(!text.contains(jargon), "{text}");
                }
            }
        }
    }

    #[test]
    fn a_silent_light_is_told_apart_from_an_unreachable_one() {
        let silent = explain(
            &Error::Io(std::io::ErrorKind::WouldBlock.into()),
            During::Connecting,
        );
        assert!(silent.what.contains("on your network but isn't answering"));
        assert!(silent.next.contains("off and on at the wall"));
        let gone = explain(
            &Error::Unreachable(Ipv4Addr::new(192, 0, 2, 1)),
            During::Connecting,
        );
        assert_ne!(silent, gone);
    }

    #[test]
    fn log_causes_are_plain() {
        let cases = [
            Error::Miio("handshake timed out".into()),
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "os error 11",
            )),
            Error::Command {
                program: "nmcli".into(),
                message: "x".into(),
            },
            Error::Protocol("bad json".into()),
        ];
        for e in cases {
            let c = cause(&e);
            for jargon in ["MiIO", "nmcli", "os error", "json", "JSON"] {
                assert!(!c.contains(jargon), "{c}");
            }
        }
        assert_eq!(
            cause(&Error::Miio("x".into())),
            "the light's pairing handshake didn't finish"
        );
    }

    #[test]
    fn provision_messages_are_passed_through_as_sentences() {
        let n = explain(
            &Error::Provision("no pairing network in range".into()),
            During::Provisioning,
        );
        assert_eq!(n.what, "No pairing network in range.");
    }

    #[test]
    fn steps_follow_the_stage() {
        let wifi = WifiForm::default();
        let s = steps(&Stage::Searching, None, false, &wifi);
        assert_eq!(
            s.map(|s| s.status),
            [Status::Working, Status::Waiting, Status::Waiting]
        );

        let s = steps(
            &Stage::NeedsWifi {
                pairing_network: "yeelink-light-color1_miap0000".into(),
                creds: None,
                networks: Vec::new(),
            },
            Some("yeelink-light-color1_miap0000"),
            false,
            &wifi,
        );
        assert_eq!(
            s.clone().map(|s| s.status),
            [Status::Done, Status::YourTurn, Status::Waiting]
        );
        assert!(s[0].line.contains("yeelink-light-color1_miap0000"));

        let s = steps(&Stage::Connecting, None, false, &wifi);
        assert_eq!(s[1].line, "Already on your Wi-Fi.");
        let s = steps(
            &Stage::ConnectFailed(Notice::new("A.", "B.")),
            None,
            true,
            &wifi,
        );
        assert_eq!(
            s.clone().map(|s| s.status),
            [Status::Done, Status::Done, Status::Failed]
        );
        assert_eq!(s[2].next.as_deref(), Some("B."));
    }

    #[test]
    fn a_light_that_is_nowhere_comes_with_the_reset() {
        let wifi = WifiForm::default();
        let [_, joined, _] = steps(&Stage::NeverJoined, None, true, &wifi);
        assert_eq!(joined.status, Status::Failed);
        assert!(joined.next.unwrap().contains("five times"));
        let [find, ..] = steps(&Stage::NotFound { last_seen: None }, None, false, &wifi);
        assert!(find.aside.unwrap().contains("five times"));
    }
}
