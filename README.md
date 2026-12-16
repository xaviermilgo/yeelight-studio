# yeelight-studio

A small desktop app, tray icon and command-line tool for controlling a Yeelight colour bulb from Linux.
Everything stays on your own network. You do not need a cloud account or the phone app.

![The Yeelight Studio window, tinted warm and dim to match the light](docs/screenshots/on-warm-dim.png)

## What you need

- Linux.
- A Rust toolchain, version 1.91 or newer, to build it.
- On GNOME, the AppIndicator extension, if you want the tray icon.
- NetworkManager (`nmcli`), only to set up a new bulb.

## Install

```sh
git clone https://github.com/xaviermilgo/yeelight-studio.git
cd yeelight-studio
./install.sh
```

This builds both programs, puts them in `~/.local/bin`, and adds the app to your launcher.

To also start the app when you log in:

```sh
./install.sh --autostart
```

## Set up the bulb

If your bulb already has "LAN control" switched on, open the app and it finds the light.

If the bulb is new or was reset, the app walks you through three steps:

1. Put the bulb in pairing mode: switch it off and on five times, ending on, until it pulses.
2. Let the app find it.
3. Press "Connect light to Wi-Fi".

The app puts the bulb on the Wi-Fi your computer is using, and switches on LAN control for you.
This step needs NetworkManager (`nmcli`).

The bulb only works on 2.4 GHz Wi-Fi. If your computer is on a 5 GHz network, connect it to a 2.4 GHz one first.

## Use the app

Open "Yeelight Studio" from your launcher, or run `yeelight-studio`.

The window takes on the colour and brightness of the light.

- The large number is the brightness. Drag it, scroll on it, or use the arrow keys.
- One ribbon sets warmth (white light, 1700 to 6500 K). The other sets colour.
- The row of dots holds your scenes: six built in (Relax, Reading, Focus, Energize, Movie, Night) and any you save.
- "Follow daylight" changes the light slowly through the day.
- "Colour flow" cycles through colours.

Keys:

| Key | Does |
|---|---|
| Space | Turn the light on or off |
| Up / Down | Brightness |
| Left / Right | Warmth |
| 1 to 9 | Apply a scene |

The tray icon gives you power, brightness and scenes.
Closing the window keeps the app running in the tray.

## Use the command line

```sh
yeelightctl status
yeelightctl on
yeelightctl bright 40
yeelightctl ct 2700
```

Add `--ip <address>` to skip searching for the bulb, for example `yeelightctl --ip 192.168.0.42 status`.
Run `yeelightctl --help` to see every command.

## Uninstall

```sh
./install.sh --uninstall
```

## Good to know

- Settings live in `~/.config/yeelight/`: the bulb's address, the Wi-Fi it joined, your room name and your saved scenes.
- The code is in three crates: `crates/yeelight-core` (protocol, discovery, setup, scenes), `crates/yeelightctl` (command line) and `crates/yeelight-studio` (app and tray). Run the tests with `cargo test --workspace`.
- This is an unofficial project. It is not affiliated with Yeelight or Xiaomi.

## License

MIT. See [LICENSE](LICENSE).
