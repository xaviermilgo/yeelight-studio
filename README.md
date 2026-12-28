<img src="assets/yeelight-studio.svg" width="96" alt="Yeelight Studio logo: a dusk-blue window lit by a warm lamp rising from its lower edge">

# yeelight-studio

A small desktop app, tray icon and command-line tool for controlling a Yeelight colour bulb from Linux.
Everything stays on your own network. You do not need a cloud account or the phone app.

<img src="docs/screenshots/on-warm-dim.png" width="320" alt="The Yeelight Studio window at 12 percent and 2700 K: the whole window is tinted warm brown to match the light, with the Warmth and Colour ribbons, Follow daylight and Colour flow switches, and the scene dots along the bottom">

<img src="docs/screenshots/on-color-red.png" width="200" alt="The window turned red, showing the light set to #FF0000 at 100 percent"> <img src="docs/screenshots/off.png" width="200" alt="The window in dark blue with a large Off, when the light is switched off"> <img src="docs/screenshots/setup-wifi-step.png" width="200" alt="The Set up your light screen: step 1 Find the light is done, step 2 Put it on your Wi-Fi shows the chosen network, a hidden password and the Connect light to Wi-Fi button">

## What you need

- Linux.
- A Rust toolchain, version 1.91 or newer, to build it. No other packages are needed to build.
- On GNOME, the AppIndicator extension, if you want the tray icon.
- NetworkManager (`nmcli`), only to set up a new bulb.

## Install

```sh
git clone https://github.com/xaviermilgo/yeelight-studio.git
cd yeelight-studio
./install.sh
```

This builds both programs, puts them in `~/.local/bin`, and adds the app and its icon to your launcher.

If you run the app without `install.sh`, it adds its own menu entry and icon under `~/.local/share` the first time it starts. It leaves an entry that still works alone. Start it with `--no-menu-entry` to skip this.

To also start the app when you log in:

```sh
./install.sh --autostart
```

## Set up the bulb

If your bulb already has "LAN control" switched on, open the app and it finds the light.

If not, the app shows "Set up your light" with three steps:

1. Find the light. Switch it on at the wall. A new or reset light opens its own network within a minute.
   If it does not, reset it: switch it off and on five times, about two seconds each, until it pulses colours.
2. Put it on your Wi-Fi. Pick a network and type its password; the app fills both in when the light can join the network this computer uses. Then press "Connect light to Wi-Fi".
   Your computer leaves your Wi-Fi for about a minute while it talks to the light.
3. Connect. The app waits for the light to answer on your Wi-Fi.

The app also switches on LAN control for you. This step needs NetworkManager (`nmcli`).
The bulb only works on 2.4 GHz Wi-Fi, so the app offers only 2.4 GHz networks.
If the bulb got the wrong network or password, it disappears. Reset it as in step 1, then press "Search again".

## Use the app

Open "Yeelight Studio" from your launcher, or run `yeelight-studio`.
To try it without a bulb, run `yeelight-studio --demo`.

The window takes on the colour and brightness of the light.

- The large number is the brightness. Drag it, scroll on it, or use the arrow keys.
- "Warmth" sets white light, from 1700 to 6500 K. "Colour" sets a colour, or type a hex code in "Hex".
- The row of dots holds your scenes: six built in (Relax, Reading, Focus, Energize, Movie, Night) and any you save with "Save scene".
- "Follow daylight" changes the light slowly through the day.
- "Colour flow" cycles through colours, with its own "Transition" and "Intensity".

Keys:

| Key | Does |
|---|---|
| Space | Turn the light on or off |
| Up / Down | Brightness |
| Left / Right | Warmth (colour, when the colour ribbon is selected) |
| 1 to 9 | Apply a scene |

Hold Shift with an arrow key for smaller steps.

The tray icon shows the light's state. Its menu has Open, Turn on or off, Brightness, the built-in scenes and Quit.
Click the icon to open the window. Middle-click it to turn the light on or off.

Closing the window keeps the app running in the tray; use Quit there to stop it.
Without a tray, closing the window quits the app.

Only one copy of the app runs at a time: opening it again brings back the window of the one already running.
`yeelight-studio --toggle` turns the light on or off, starting the app if it is not running, and `yeelight-studio --quit` stops it.

## Use the command line

```sh
yeelightctl status
yeelightctl on
yeelightctl bright 40
yeelightctl ct 2700
yeelightctl hex FF9966
yeelightctl scene Reading
yeelightctl flow
yeelightctl stop
```

Add `--ip <address>` to skip searching for the bulb, for example `yeelightctl --ip 192.168.0.42 status`.
Add `--json` to `status`, `scenes` or `discover` for output a script can read.
Run `yeelightctl --help` to see every command.

## Uninstall

```sh
./install.sh --uninstall
```

Your settings and saved scenes stay in place.

## Good to know

- The bulb accepts only a few connections at once. If the app or a command says the light did not reply in time, close other apps controlling it and try again in a few seconds.
- If the window says the light is on your network but isn't answering, switch the light off and on at the wall. The app leaves a light in that state mostly alone, trying again after longer and longer pauses of up to ten minutes. Press "Try connecting again" to try at once.
- Settings live in `~/.config/yeelight/`: the bulb's address, the Wi-Fi it joined, your room name, your saved scenes and your colour flow settings.
- The code is in three crates: `crates/yeelight-core` (protocol, discovery, setup, scenes), `crates/yeelightctl` (command line) and `crates/yeelight-studio` (app and tray). Run the tests with `cargo test --workspace`.
- This is an unofficial project. It is not affiliated with Yeelight or Xiaomi.

## License

MIT. See [LICENSE](LICENSE).
