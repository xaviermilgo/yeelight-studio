//! The Wi-Fi form of setup's second step: which networks it offers, which
//! one it starts on, when the password is filled in, and what may be sent.
//!
//! The light only has a 2.4 GHz radio. It accepts the details of any network
//! and then vanishes if it can't join, so the form offers only what is on
//! 2.4 GHz and holds back what is known not to be.

use yeelight_core::provision::nmcli::{joinable_ssids, reach, Reach, VisibleNetwork};
use yeelight_core::WifiCreds;

/// Where the "Network" choice stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choice {
    /// Nothing chosen yet.
    #[default]
    None,
    /// One of the networks on offer.
    Listed(String),
    /// A name typed by hand, for a hidden network.
    Other,
}

/// Whether the form's network can be sent to the light.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing is chosen or typed yet.
    Unfinished,
    Fine,
    /// It may be sent, but there is no telling whether the light can join.
    Unchecked(&'static str),
    /// The light can't join it.
    Refused(&'static str),
}

/// The form. No `Debug`: it holds a password.
#[derive(Default)]
pub struct WifiForm {
    networks: Vec<VisibleNetwork>,
    /// What this computer uses.
    current: Option<WifiCreds>,
    choice: Choice,
    /// The name typed for [`Choice::Other`].
    pub typed: String,
    pub password: String,
}

impl WifiForm {
    /// Take in a fresh look at the networks. A choice that still holds is
    /// kept, with its password, so that a second try starts from the first.
    pub fn refresh(&mut self, networks: Vec<VisibleNetwork>, current: Option<WifiCreds>) {
        self.networks = networks;
        self.current = current;
        let keep = match &self.choice {
            Choice::None => false,
            Choice::Listed(name) => self.names().contains(name),
            Choice::Other => true,
        };
        if !keep {
            self.choose(self.starting_choice());
        } else if self.password.is_empty() {
            self.password = self.saved_password();
        }
    }

    /// This computer's network if the light can join it. Otherwise the user
    /// decides.
    fn starting_choice(&self) -> Choice {
        if self.networks.is_empty() {
            return Choice::Other;
        }
        match &self.current {
            Some(c) if self.names().contains(&c.ssid) => Choice::Listed(c.ssid.clone()),
            _ => Choice::None,
        }
    }

    /// The names on offer, strongest first.
    pub fn names(&self) -> Vec<String> {
        joinable_ssids(&self.networks)
    }

    pub fn choice(&self) -> &Choice {
        &self.choice
    }

    /// Change the choice. The password goes with the network: it is filled
    /// in for this computer's own, and starts empty for any other.
    pub fn choose(&mut self, choice: Choice) {
        if choice != self.choice {
            self.choice = choice;
            self.password = self.saved_password();
        }
    }

    /// The password this computer has for the chosen network, or nothing.
    fn saved_password(&self) -> String {
        match (&self.choice, &self.current) {
            (Choice::Listed(name), Some(c)) if *name == c.ssid => {
                c.password.clone().unwrap_or_default()
            }
            _ => String::new(),
        }
    }

    /// The name to send; empty when there is none yet.
    pub fn ssid(&self) -> &str {
        match &self.choice {
            Choice::None => "",
            Choice::Listed(name) => name,
            Choice::Other => self.typed.trim(),
        }
    }

    pub fn verdict(&self) -> Verdict {
        let ssid = self.ssid();
        if ssid.is_empty() {
            return Verdict::Unfinished;
        }
        match reach(&self.networks, ssid) {
            Reach::Joinable => Verdict::Fine,
            Reach::WrongBand => {
                Verdict::Refused("That network isn't on 2.4 GHz, so the light can't join it.")
            }
            Reach::NotVisible => {
                Verdict::Unchecked("That name isn't visible here, so it can't be checked.")
            }
        }
    }

    /// The details to send, if they may be sent.
    pub fn to_send(&self) -> Option<WifiCreds> {
        match self.verdict() {
            Verdict::Fine | Verdict::Unchecked(_) => Some(WifiCreds {
                ssid: self.ssid().to_owned(),
                password: Some(self.password.clone()),
            }),
            Verdict::Unfinished | Verdict::Refused(_) => None,
        }
    }

    /// What the step says above the form.
    pub fn line(&self) -> String {
        match &self.choice {
            Choice::Listed(_) if !self.password.is_empty() && self.password == self.saved_password() => {
                "These are the details this computer uses.".to_owned()
            }
            Choice::Listed(name) => format!("Type the password for {name}."),
            Choice::Other if self.networks.is_empty() => {
                "This computer can't list the networks in range. Type the name of a 2.4 GHz one; the light joins no other kind."
                    .to_owned()
            }
            Choice::Other => "Type the name and password of a 2.4 GHz network.".to_owned(),
            Choice::None => self.why_nothing_is_chosen(),
        }
    }

    fn why_nothing_is_chosen(&self) -> String {
        let on = self.networks.iter().find(|n| n.active);
        let band = match on.map(|n| n.freq_mhz) {
            Some(5925..) => Some("6 GHz"),
            Some(5000..) => Some("5 GHz"),
            _ => None,
        };
        match (band, self.names().is_empty()) {
            (Some(band), false) => format!(
                "This computer is on a {band} network. The light only joins 2.4 GHz, so pick your router's 2.4 GHz network."
            ),
            (Some(band), true) => format!(
                "This computer is on a {band} network. The light only joins 2.4 GHz, and none is in range. Switch on 2.4 GHz on your router, then look again."
            ),
            (None, false) => {
                "Pick your router's 2.4 GHz network. The light joins no other kind.".to_owned()
            }
            (None, true) => {
                "The light only joins 2.4 GHz networks, and none is in range. Switch on 2.4 GHz on your router, then look again."
                    .to_owned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeelight_core::provision::nmcli::parse_networks;

    const SAVED: &str = "lantern-path-42";

    /// A form as it first appears, with this computer on `current`.
    fn form(networks: &str, current: &str) -> WifiForm {
        let mut form = WifiForm::default();
        form.refresh(parse_networks(networks), creds(current));
        form
    }

    fn creds(ssid: &str) -> Option<WifiCreds> {
        Some(WifiCreds {
            ssid: ssid.to_owned(),
            password: Some(SAVED.to_owned()),
        })
    }

    fn listed(name: &str) -> Choice {
        Choice::Listed(name.to_owned())
    }

    const ON_BOTH: &str = "yes:Home:5180 MHz:80:WPA2
no:Home:2437 MHz:55:WPA2
no:Neighbour:2412 MHz:70:WPA2
no:Home-5G:5765 MHz:90:WPA2
";
    const ON_5GHZ: &str = "yes:Home-5G:5765 MHz:90:WPA2
no:Home:2437 MHz:55:WPA2
no:Neighbour:2412 MHz:70:WPA2
";

    #[test]
    fn starts_on_this_computers_network_when_the_light_can_join_it() {
        let form = form(ON_BOTH, "Home");
        assert_eq!(form.names(), ["Neighbour", "Home"], "strongest first");
        assert_eq!(form.choice(), &listed("Home"));
        assert_eq!(form.password, SAVED);
        assert_eq!(form.verdict(), Verdict::Fine);
        assert_eq!(form.line(), "These are the details this computer uses.");
    }

    #[test]
    fn starts_on_nothing_from_a_5ghz_network_and_says_why() {
        let form = form(ON_5GHZ, "Home-5G");
        assert_eq!(form.choice(), &Choice::None);
        assert_eq!(form.password, "");
        assert_eq!(form.to_send(), None);
        assert!(form.line().contains("on a 5 GHz network"));
        assert!(!form.names().contains(&"Home-5G".to_owned()));
    }

    #[test]
    fn starts_on_nothing_when_this_computer_is_not_on_wifi() {
        let mut form = WifiForm::default();
        form.refresh(parse_networks("no:Home:2437 MHz:55:WPA2\n"), None);
        assert_eq!(form.choice(), &Choice::None);
        assert!(!form.line().contains("This computer"));
    }

    #[test]
    fn says_when_nothing_is_on_2_4ghz() {
        let form = form("yes:Home-5G:5765 MHz:90:WPA2\n", "Home-5G");
        assert!(form.names().is_empty());
        assert!(form.line().contains("none is in range"));
    }

    #[test]
    fn an_unlistable_computer_leaves_typing() {
        let form = form("", "Home");
        assert_eq!(form.choice(), &Choice::Other);
        assert_eq!((form.ssid(), form.password.as_str()), ("", ""));
    }

    #[test]
    fn the_saved_password_belongs_to_this_computers_network_only() {
        let mut form = form(ON_BOTH, "Home");
        for other in [listed("Neighbour"), Choice::Other] {
            form.choose(other);
            assert_eq!(form.password, "");
            form.password = "typed".into();
            form.choose(listed("Home"));
            assert_eq!(form.password, SAVED);
        }
    }

    #[test]
    fn a_typed_name_is_checked_when_it_can_be() {
        let mut form = form(ON_BOTH, "Home");
        form.choose(Choice::Other);
        assert_eq!(form.verdict(), Verdict::Unfinished);

        form.typed = " Home-5G ".into();
        assert!(matches!(form.verdict(), Verdict::Refused(_)));
        assert_eq!(form.to_send(), None);

        form.typed = "Hidden".into();
        assert!(matches!(form.verdict(), Verdict::Unchecked(_)));
        assert_eq!(form.to_send().unwrap().ssid, "Hidden");

        form.typed = "Home".into();
        assert_eq!(form.verdict(), Verdict::Fine);
    }

    #[test]
    fn looking_again_keeps_a_choice_that_still_holds() {
        let mut form = form(ON_5GHZ, "Home-5G");
        form.choose(listed("Home"));
        form.password = "typed".into();
        form.refresh(parse_networks(ON_5GHZ), creds("Home-5G"));
        assert_eq!(form.choice(), &listed("Home"));
        assert_eq!(form.password, "typed");

        form.refresh(parse_networks("no:Neighbour:2412 MHz:70:WPA2\n"), None);
        assert_eq!(form.choice(), &Choice::None);
        assert_eq!(form.password, "");
    }
}
