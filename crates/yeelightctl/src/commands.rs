//! What each command does, written against [`LightBackend`] and a writer so
//! it can be tested with [`yeelight_core::MockBulb`] and a `Vec<u8>`.

use std::io::Write;

use serde_json::json;
use yeelight_core::chrono::NaiveTime;
use yeelight_core::{
    circadian_target, mood, moods, party_flow, BulbInfo, ColorMode, LightBackend, LightState,
    Power, Preferences, Rgb, Scene, SceneColor, DEFAULT_BULB_NAME,
};

use crate::cli::BulbCommand;
use crate::error::CliError;

/// Everything a command needs besides the bulb and the writer.
#[derive(Debug, Clone)]
pub struct Context {
    /// `--json` was given.
    pub json: bool,
    /// Saved scenes and the default flow speed/intensity.
    pub prefs: Preferences,
    /// Local wall-clock time, for `auto`.
    pub now: NaiveTime,
}

/// Run one command against a connected bulb.
///
/// State-changing commands end by reading the state back and printing one
/// line describing it.
pub fn run(
    command: &BulbCommand,
    bulb: &mut dyn LightBackend,
    out: &mut dyn Write,
    ctx: &Context,
) -> Result<(), CliError> {
    let prefix = match command {
        BulbCommand::Status => return status(bulb, out, ctx.json),
        BulbCommand::On => {
            bulb.set_power(true)?;
            None
        }
        BulbCommand::Off => {
            bulb.set_power(false)?;
            None
        }
        BulbCommand::Toggle => {
            bulb.toggle()?;
            None
        }
        BulbCommand::Bright { percent } => {
            bulb.set_brightness(*percent)?;
            None
        }
        BulbCommand::Ct { kelvin } => {
            bulb.set_ct(*kelvin)?;
            None
        }
        BulbCommand::Rgb { r, g, b } => {
            bulb.set_rgb(Rgb::new(*r, *g, *b))?;
            None
        }
        BulbCommand::Hex { color } => {
            bulb.set_rgb(*color)?;
            None
        }
        BulbCommand::Scene { name } => {
            let scene = find_scene(name, &ctx.prefs.scenes)
                .ok_or_else(|| CliError::UnknownScene(name.clone()))?;
            bulb.apply_scene(&scene)?;
            Some(format!("Applied {}", scene.name))
        }
        BulbCommand::Auto => {
            let (kelvin, percent) = circadian_target(ctx.now);
            bulb.set_ct(kelvin)?;
            bulb.set_brightness(percent)?;
            Some(format!(
                "Time-of-day target for {} is {kelvin} K at {percent}%",
                ctx.now.format("%H:%M")
            ))
        }
        BulbCommand::Flow { speed, intensity } => {
            let speed = speed.unwrap_or(ctx.prefs.speed);
            let intensity = intensity.unwrap_or(ctx.prefs.intensity);
            bulb.start_flow(&party_flow(speed, intensity))?;
            Some(format!(
                "Started the colour flow ({speed} ms per colour, {intensity}%)"
            ))
        }
        BulbCommand::Stop => {
            bulb.stop_flow()?;
            None
        }
    };

    let state = bulb.state()?;
    match prefix {
        Some(prefix) => writeln!(out, "{prefix}: {}", state_line(&state))?,
        None => writeln!(out, "{}", state_line(&state))?,
    }
    Ok(())
}

/// Look a scene up by name, ignoring case: built-in moods first, then the
/// user's saved scenes in order.
pub fn find_scene(name: &str, saved: &[Scene]) -> Option<Scene> {
    let name = name.trim();
    mood(name).or_else(|| {
        saved
            .iter()
            .find(|scene| scene.name.trim().to_lowercase() == name.to_lowercase())
            .cloned()
    })
}

/// `yeelightctl status`.
fn status(bulb: &mut dyn LightBackend, out: &mut dyn Write, json: bool) -> Result<(), CliError> {
    let state = bulb.state()?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&state_json(&state))?
        )?;
        return Ok(());
    }
    let rows = [
        ("name", bulb_name(&state).to_owned()),
        ("power", power_word(state.power).to_owned()),
        ("brightness", format!("{}%", state.brightness)),
        ("mode", mode_word(&state).to_owned()),
        ("colour", colour_text(&state)),
    ];
    for (label, value) in rows {
        writeln!(out, "{:<11} {value}", format!("{label}:"))?;
    }
    Ok(())
}

/// `yeelightctl scenes`.
pub fn list_scenes(saved: &[Scene], out: &mut dyn Write, json: bool) -> Result<(), CliError> {
    let builtin = moods();
    if json {
        let tag = |scenes: &[Scene], source: &str| -> Vec<serde_json::Value> {
            scenes
                .iter()
                .map(|scene| {
                    let mut value = json!(scene);
                    value["source"] = json!(source);
                    value
                })
                .collect()
        };
        let mut all = tag(&builtin, "built-in");
        all.extend(tag(saved, "saved"));
        writeln!(out, "{}", serde_json::to_string_pretty(&all)?)?;
        return Ok(());
    }

    let width = builtin
        .iter()
        .chain(saved)
        .map(|scene| scene.name.chars().count())
        .max()
        .unwrap_or(0);
    writeln!(out, "Built-in moods:")?;
    for scene in &builtin {
        writeln!(out, "  {:<width$}  {}", scene.name, scene_summary(scene))?;
    }
    writeln!(out, "Saved scenes:")?;
    if saved.is_empty() {
        writeln!(out, "  (none yet; save one in Yeelight Studio)")?;
    }
    for scene in saved {
        writeln!(out, "  {:<width$}  {}", scene.name, scene_summary(scene))?;
    }
    Ok(())
}

/// `yeelightctl discover`, given what discovery returned.
pub fn print_discovered(
    found: Option<BulbInfo>,
    out: &mut dyn Write,
    json: bool,
) -> Result<(), CliError> {
    let info = found.ok_or(CliError::NotFound)?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&info)?)?;
    } else if info.model.is_empty() {
        writeln!(out, "Found {} at {}", info.name, info.ip)?;
    } else {
        writeln!(out, "Found {} ({}) at {}", info.name, info.model, info.ip)?;
    }
    Ok(())
}

/// The one-line confirmation printed after a change, e.g.
/// `Desk is on at 75%, white 2700 K`.
pub fn state_line(state: &LightState) -> String {
    let name = bulb_name(state);
    match state.power {
        Power::On if state.flowing => {
            format!(
                "{name} is on at {}%, running a colour flow",
                state.brightness
            )
        }
        Power::On => format!(
            "{name} is on at {}%, {}",
            state.brightness,
            colour_phrase(state)
        ),
        Power::Off => format!("{name} is off"),
        Power::Unknown => format!("{name} did not report its power state"),
    }
}

fn state_json(state: &LightState) -> serde_json::Value {
    json!({
        "name": state.name,
        "power": state.power,
        "brightness": state.brightness,
        "color_mode": state.color_mode,
        "ct": state.ct,
        "rgb": state.rgb.to_hex(),
        "flowing": state.flowing,
    })
}

fn bulb_name(state: &LightState) -> &str {
    state
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_BULB_NAME)
}

fn power_word(power: Power) -> &'static str {
    match power {
        Power::On => "on",
        Power::Off => "off",
        Power::Unknown => "unknown",
    }
}

fn mode_word(state: &LightState) -> &'static str {
    if state.flowing {
        return "colour flow";
    }
    match state.color_mode {
        ColorMode::Temperature => "white",
        ColorMode::Rgb => "colour (RGB)",
        ColorMode::Hsv => "colour (HSV)",
    }
}

/// The colour the bulb is set to, in the units of its current mode.
fn colour_text(state: &LightState) -> String {
    match state.color_mode {
        ColorMode::Temperature => format!("{} K", state.ct),
        ColorMode::Rgb | ColorMode::Hsv => state.rgb.to_hex(),
    }
}

fn colour_phrase(state: &LightState) -> String {
    match state.color_mode {
        ColorMode::Temperature => format!("white {} K", state.ct),
        ColorMode::Rgb | ColorMode::Hsv => format!("colour {}", state.rgb.to_hex()),
    }
}

fn scene_summary(scene: &Scene) -> String {
    let colour = match scene.kind {
        SceneColor::Ct(kelvin) => format!("white {kelvin} K"),
        SceneColor::Rgb(rgb) => format!("colour {}", rgb.to_hex()),
    };
    format!("{colour} at {}%", scene.brightness)
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        CliError::Output(err.into())
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use yeelight_core::{MockBulb, MockCall};

    use super::*;

    const NOON: NaiveTime = NaiveTime::from_hms_opt(12, 0, 0).unwrap();

    fn ctx() -> Context {
        Context {
            json: false,
            prefs: Preferences::default(),
            now: NOON,
        }
    }

    fn json_ctx() -> Context {
        Context {
            json: true,
            ..ctx()
        }
    }

    fn saved_scenes() -> Vec<Scene> {
        vec![
            Scene::rgb("Rose", Rgb::new(255, 0, 128), 34),
            Scene::ct("Late Reading", 3500, 60),
        ]
    }

    fn named_bulb() -> MockBulb {
        let mut bulb = MockBulb::new();
        bulb.state.name = Some("Desk".into());
        bulb
    }

    /// Run `command` on `bulb`, returning stdout as text.
    fn exec(command: BulbCommand, bulb: &mut MockBulb, ctx: &Context) -> String {
        let mut out = Vec::new();
        run(&command, bulb, &mut out, ctx).expect("command should succeed");
        String::from_utf8(out).unwrap()
    }

    fn exec_err(command: BulbCommand, bulb: &mut MockBulb, ctx: &Context) -> (CliError, String) {
        let mut out = Vec::new();
        let err = run(&command, bulb, &mut out, ctx).expect_err("command should fail");
        (err, String::from_utf8(out).unwrap())
    }

    // ---- status ---------------------------------------------------------

    #[test]
    fn status_prints_every_field() {
        let mut bulb = named_bulb();
        bulb.state.power = Power::On;
        bulb.state.brightness = 75;
        bulb.state.ct = 2700;
        let text = exec(BulbCommand::Status, &mut bulb, &ctx());
        assert_eq!(
            text,
            "name:       Desk\n\
             power:      on\n\
             brightness: 75%\n\
             mode:       white\n\
             colour:     2700 K\n"
        );
        assert_eq!(bulb.calls, vec![MockCall::State]);
    }

    #[test]
    fn status_in_colour_mode_and_flowing() {
        let mut bulb = MockBulb::new();
        bulb.state.name = None;
        bulb.state.power = Power::On;
        bulb.state.color_mode = ColorMode::Rgb;
        bulb.state.rgb = Rgb::new(255, 0, 128);
        let text = exec(BulbCommand::Status, &mut bulb, &ctx());
        assert!(text.starts_with("name:       Yeelight\n"), "{text}");
        assert!(text.contains("mode:       colour (RGB)\n"), "{text}");
        assert!(text.contains("colour:     #FF0080\n"), "{text}");

        bulb.state.flowing = true;
        let text = exec(BulbCommand::Status, &mut bulb, &ctx());
        assert!(text.contains("mode:       colour flow\n"), "{text}");
    }

    #[test]
    fn status_json() {
        let mut bulb = named_bulb();
        bulb.state.color_mode = ColorMode::Hsv;
        bulb.state.rgb = Rgb::new(0, 255, 0);
        let text = exec(BulbCommand::Status, &mut bulb, &json_ctx());
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            json!({
                "name": "Desk",
                "power": "off",
                "brightness": 50,
                "color_mode": "hsv",
                "ct": 4000,
                "rgb": "#00FF00",
                "flowing": false,
            })
        );
        assert_eq!(bulb.calls, vec![MockCall::State]);
    }

    // ---- power ----------------------------------------------------------

    #[test]
    fn on_off_toggle() {
        let mut bulb = named_bulb();
        assert_eq!(
            exec(BulbCommand::On, &mut bulb, &ctx()),
            "Desk is on at 50%, white 4000 K\n"
        );
        assert_eq!(bulb.calls, vec![MockCall::SetPower(true), MockCall::State]);

        bulb.calls.clear();
        assert_eq!(exec(BulbCommand::Off, &mut bulb, &ctx()), "Desk is off\n");
        assert_eq!(bulb.calls, vec![MockCall::SetPower(false), MockCall::State]);

        bulb.calls.clear();
        assert_eq!(
            exec(BulbCommand::Toggle, &mut bulb, &ctx()),
            "Desk is on at 50%, white 4000 K\n"
        );
        assert_eq!(
            bulb.calls,
            vec![MockCall::State, MockCall::SetPower(true), MockCall::State]
        );

        bulb.calls.clear();
        assert_eq!(
            exec(BulbCommand::Toggle, &mut bulb, &ctx()),
            "Desk is off\n"
        );
        assert_eq!(
            bulb.calls,
            vec![MockCall::State, MockCall::SetPower(false), MockCall::State]
        );
    }

    // ---- colour setters ------------------------------------------------

    #[test]
    fn bright() {
        let mut bulb = named_bulb();
        let text = exec(BulbCommand::Bright { percent: 30 }, &mut bulb, &ctx());
        assert_eq!(text, "Desk is on at 30%, white 4000 K\n");
        assert_eq!(
            bulb.calls,
            vec![MockCall::SetBrightness(30), MockCall::State]
        );
    }

    #[test]
    fn ct() {
        let mut bulb = named_bulb();
        let text = exec(BulbCommand::Ct { kelvin: 2700 }, &mut bulb, &ctx());
        assert_eq!(text, "Desk is on at 50%, white 2700 K\n");
        assert_eq!(bulb.calls, vec![MockCall::SetCt(2700), MockCall::State]);
    }

    #[test]
    fn rgb() {
        let mut bulb = named_bulb();
        let text = exec(
            BulbCommand::Rgb {
                r: 255,
                g: 0,
                b: 128,
            },
            &mut bulb,
            &ctx(),
        );
        assert_eq!(text, "Desk is on at 50%, colour #FF0080\n");
        assert_eq!(
            bulb.calls,
            vec![MockCall::SetRgb(Rgb::new(255, 0, 128)), MockCall::State]
        );
    }

    #[test]
    fn hex() {
        let mut bulb = named_bulb();
        let color = Rgb::new(0xFF, 0x99, 0x66);
        let text = exec(BulbCommand::Hex { color }, &mut bulb, &ctx());
        assert_eq!(text, "Desk is on at 50%, colour #FF9966\n");
        assert_eq!(bulb.calls, vec![MockCall::SetRgb(color), MockCall::State]);
    }

    #[test]
    fn confirmation_reports_what_the_bulb_reads_back() {
        // The line comes from the read-back, not from the request: a bulb
        // that clamps or ignores a value is reported truthfully.
        struct Stubborn(MockBulb);
        impl LightBackend for Stubborn {
            fn state(&mut self) -> yeelight_core::Result<LightState> {
                self.0.state()
            }
            fn pushed(&mut self) -> yeelight_core::Result<Option<LightState>> {
                self.0.pushed()
            }
            fn set_power(&mut self, on: bool) -> yeelight_core::Result<()> {
                self.0.set_power(on)
            }
            fn set_brightness(&mut self, _: u8) -> yeelight_core::Result<()> {
                self.0.set_brightness(12)
            }
            fn set_ct(&mut self, k: u16) -> yeelight_core::Result<()> {
                self.0.set_ct(k)
            }
            fn set_rgb(&mut self, c: Rgb) -> yeelight_core::Result<()> {
                self.0.set_rgb(c)
            }
            fn set_hsv(&mut self, h: u16, s: u8) -> yeelight_core::Result<()> {
                self.0.set_hsv(h, s)
            }
            fn start_flow(&mut self, f: &yeelight_core::Flow) -> yeelight_core::Result<()> {
                self.0.start_flow(f)
            }
            fn stop_flow(&mut self) -> yeelight_core::Result<()> {
                self.0.stop_flow()
            }
        }
        let mut bulb = Stubborn(named_bulb());
        let mut out = Vec::new();
        run(
            &BulbCommand::Bright { percent: 90 },
            &mut bulb,
            &mut out,
            &ctx(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Desk is on at 12%, white 4000 K\n"
        );
    }

    // ---- scenes ---------------------------------------------------------

    #[test]
    fn scene_builtin_mood_any_case() {
        for typed in ["relax", "RELAX", "Relax", " rElAx "] {
            let mut bulb = named_bulb();
            let text = exec(BulbCommand::Scene { name: typed.into() }, &mut bulb, &ctx());
            assert_eq!(
                text, "Applied Relax: Desk is on at 40%, white 2700 K\n",
                "{typed}"
            );
            assert_eq!(
                bulb.calls,
                vec![
                    MockCall::StopFlow,
                    MockCall::SetPower(true),
                    MockCall::SetCt(2700),
                    MockCall::SetBrightness(40),
                    MockCall::State,
                ]
            );
        }
    }

    #[test]
    fn scene_saved_any_case() {
        let ctx = Context {
            prefs: Preferences {
                scenes: saved_scenes(),
                ..Preferences::default()
            },
            ..ctx()
        };
        let mut bulb = named_bulb();
        let text = exec(
            BulbCommand::Scene {
                name: "rose".into(),
            },
            &mut bulb,
            &ctx,
        );
        assert_eq!(text, "Applied Rose: Desk is on at 34%, colour #FF0080\n");
        assert_eq!(
            bulb.calls,
            vec![
                MockCall::StopFlow,
                MockCall::SetPower(true),
                MockCall::SetRgb(Rgb::new(255, 0, 128)),
                MockCall::SetBrightness(34),
                MockCall::State,
            ]
        );

        let mut bulb = named_bulb();
        let text = exec(
            BulbCommand::Scene {
                name: "late reading".into(),
            },
            &mut bulb,
            &ctx,
        );
        assert_eq!(
            text,
            "Applied Late Reading: Desk is on at 60%, white 3500 K\n"
        );
    }

    #[test]
    fn builtin_moods_win_over_saved_scenes_with_the_same_name() {
        let saved = vec![Scene::rgb("focus", Rgb::new(1, 2, 3), 5)];
        let found = find_scene("FOCUS", &saved).unwrap();
        assert_eq!(found.name, "Focus");
        assert_eq!(found.kind, SceneColor::Ct(5000));
        assert_eq!(found.brightness, 90);
    }

    #[test]
    fn first_saved_scene_wins_among_duplicates() {
        let saved = vec![Scene::ct("Dup", 3000, 10), Scene::ct("DUP", 4000, 20)];
        assert_eq!(find_scene("dup", &saved), Some(saved[0].clone()));
    }

    #[test]
    fn unknown_scene_touches_nothing() {
        let mut bulb = named_bulb();
        let (err, text) = exec_err(
            BulbCommand::Scene {
                name: "Disco".into(),
            },
            &mut bulb,
            &ctx(),
        );
        assert!(matches!(err, CliError::UnknownScene(ref n) if n == "Disco"));
        assert_eq!(text, "");
        assert!(bulb.calls.is_empty());
    }

    #[test]
    fn scenes_lists_builtin_then_saved() {
        let mut out = Vec::new();
        list_scenes(&saved_scenes(), &mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Built-in moods:\n\
            \x20 Relax         white 2700 K at 40%\n\
            \x20 Reading       white 4000 K at 75%\n\
            \x20 Focus         white 5000 K at 90%\n\
            \x20 Energize      white 6000 K at 100%\n\
            \x20 Movie         white 2700 K at 12%\n\
            \x20 Night         white 2000 K at 4%\n\
            Saved scenes:\n\
            \x20 Rose          colour #FF0080 at 34%\n\
            \x20 Late Reading  white 3500 K at 60%\n"
        );
    }

    #[test]
    fn scenes_with_nothing_saved() {
        let mut out = Vec::new();
        list_scenes(&[], &mut out, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("  Night     white 2000 K at 4%\n"), "{text}");
        assert!(
            text.ends_with("Saved scenes:\n  (none yet; save one in Yeelight Studio)\n"),
            "{text}"
        );
    }

    #[test]
    fn scenes_json() {
        let mut out = Vec::new();
        list_scenes(&saved_scenes(), &mut out, true).unwrap();
        let value: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
        assert_eq!(value.len(), 8);
        assert_eq!(
            value[0],
            json!({"name": "Relax", "bright": 40, "ct": 2700, "source": "built-in"})
        );
        assert_eq!(
            value[6],
            json!({"name": "Rose", "bright": 34, "rgb": [255, 0, 128], "source": "saved"})
        );
        assert_eq!(value[7]["source"], "saved");
    }

    // ---- auto -----------------------------------------------------------

    #[test]
    fn auto_applies_the_circadian_target_for_the_given_time() {
        let mut bulb = named_bulb();
        let text = exec(BulbCommand::Auto, &mut bulb, &ctx());
        // Noon is a keyframe of the legacy curve: 5600 K at 100 %.
        assert_eq!(
            text,
            "Time-of-day target for 12:00 is 5600 K at 100%: Desk is on at 100%, white 5600 K\n"
        );
        assert_eq!(
            bulb.calls,
            vec![
                MockCall::SetCt(5600),
                MockCall::SetBrightness(100),
                MockCall::State
            ]
        );
    }

    #[test]
    fn auto_at_night() {
        let mut bulb = named_bulb();
        let ctx = Context {
            now: NaiveTime::from_hms_opt(23, 30, 0).unwrap(),
            ..ctx()
        };
        let (kelvin, percent) = circadian_target(ctx.now);
        exec(BulbCommand::Auto, &mut bulb, &ctx);
        assert_eq!(
            bulb.calls,
            vec![
                MockCall::SetCt(kelvin),
                MockCall::SetBrightness(percent),
                MockCall::State
            ]
        );
        assert!(kelvin < 2400 && percent < 10, "{kelvin} K {percent}%");
    }

    // ---- flow -----------------------------------------------------------

    #[test]
    fn flow_uses_saved_defaults() {
        let ctx = Context {
            prefs: Preferences {
                speed: 2000,
                intensity: 55,
                ..Preferences::default()
            },
            ..ctx()
        };
        let mut bulb = named_bulb();
        let text = exec(
            BulbCommand::Flow {
                speed: None,
                intensity: None,
            },
            &mut bulb,
            &ctx,
        );
        assert_eq!(
            text,
            "Started the colour flow (2000 ms per colour, 55%): Desk is on at 50%, running a colour flow\n"
        );
        assert_eq!(
            bulb.calls,
            vec![MockCall::StartFlow(party_flow(2000, 55)), MockCall::State]
        );
    }

    #[test]
    fn flow_options_override_defaults() {
        let mut bulb = named_bulb();
        exec(
            BulbCommand::Flow {
                speed: Some(400),
                intensity: Some(90),
            },
            &mut bulb,
            &ctx(),
        );
        assert_eq!(
            bulb.calls,
            vec![MockCall::StartFlow(party_flow(400, 90)), MockCall::State]
        );
        let MockCall::StartFlow(flow) = &bulb.calls[0] else {
            unreachable!()
        };
        assert_eq!(flow.repeat, 0, "the flow loops until stopped");
    }

    #[test]
    fn stop() {
        let mut bulb = named_bulb();
        bulb.state.power = Power::On;
        bulb.state.flowing = true;
        let text = exec(BulbCommand::Stop, &mut bulb, &ctx());
        assert_eq!(text, "Desk is on at 50%, white 4000 K\n");
        assert_eq!(bulb.calls, vec![MockCall::StopFlow, MockCall::State]);
    }

    // ---- discover -------------------------------------------------------

    #[test]
    fn discover_output() {
        let info = BulbInfo {
            ip: Ipv4Addr::new(10, 0, 0, 9),
            name: "Desk".into(),
            model: "color".into(),
        };
        let mut out = Vec::new();
        print_discovered(Some(info.clone()), &mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Found Desk (color) at 10.0.0.9\n"
        );

        let mut out = Vec::new();
        print_discovered(Some(BulbInfo::unnamed(info.ip)), &mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Found Yeelight at 10.0.0.9\n"
        );

        let mut out = Vec::new();
        print_discovered(Some(info), &mut out, true).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            value,
            json!({"ip": "10.0.0.9", "name": "Desk", "model": "color"})
        );
    }

    #[test]
    fn discover_finding_nothing_is_an_error() {
        let mut out = Vec::new();
        let err = print_discovered(None, &mut out, false).unwrap_err();
        assert!(matches!(err, CliError::NotFound));
        assert!(out.is_empty());
    }

    // ---- failures -------------------------------------------------------

    #[test]
    fn unreachable_bulb_fails_every_command_without_output() {
        let commands = [
            BulbCommand::Status,
            BulbCommand::On,
            BulbCommand::Off,
            BulbCommand::Toggle,
            BulbCommand::Bright { percent: 10 },
            BulbCommand::Ct { kelvin: 3000 },
            BulbCommand::Rgb { r: 1, g: 2, b: 3 },
            BulbCommand::Hex {
                color: Rgb::new(1, 2, 3),
            },
            BulbCommand::Stop,
        ];
        for command in commands {
            let mut bulb = named_bulb();
            bulb.unreachable = true;
            let (err, text) = exec_err(command.clone(), &mut bulb, &ctx());
            assert!(
                matches!(err, CliError::Bulb(yeelight_core::Error::Unreachable(_))),
                "{command:?}: {err:?}"
            );
            assert_eq!(text, "", "{command:?}");
            assert_eq!(
                bulb.calls.len(),
                1,
                "{command:?} kept going after a failure"
            );
        }
    }

    #[test]
    fn state_line_variants() {
        let mut state = LightState {
            power: Power::On,
            name: Some("  ".into()),
            ..LightState::unknown()
        };
        assert_eq!(state_line(&state), "Yeelight is on at 50%, white 4000 K");
        state.power = Power::Unknown;
        assert_eq!(
            state_line(&state),
            "Yeelight did not report its power state"
        );
    }
}
