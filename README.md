# yeelight-studio

A small desktop app, tray icon and command-line tool for controlling a Yeelight colour bulb from Linux.
Everything stays on your own network. You do not need a cloud account or the phone app.

![The Yeelight Studio window, tinted warm and dim to match the light](docs/screenshots/on-warm-dim.png)

## What you need

- Linux.
- A Rust toolchain, version 1.91 or newer, to build it.
- On GNOME, the AppIndicator extension, if you want the tray icon.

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

## License

MIT. See [LICENSE](LICENSE).
