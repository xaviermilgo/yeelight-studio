//! The app's own entry in the applications menu.
//!
//! On Wayland the dock and overview take a window's icon from the `.desktop`
//! file named after its app id, so without an installed entry the app has no
//! logo at all. `install.sh` writes one; this module covers running the bare
//! binary. Both render the same template, `assets/yeelight-studio.desktop`.
//!
//! An entry that still works is never touched, whoever wrote it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs, io};

const TEMPLATE: &str = include_str!("../../../assets/yeelight-studio.desktop");
const ICON: &[u8] = include_bytes!("../../../assets/yeelight-studio.svg");

/// Make sure the menu entry and its icon exist. Problems are logged and
/// otherwise ignored: the app works without either.
pub fn ensure() {
    let Some(data_dir) = data_dir() else {
        log::warn!("no menu entry: neither XDG_DATA_HOME nor HOME is usable");
        return;
    };
    match env::current_exe() {
        Ok(exe) => ensure_in(&data_dir, &exe),
        Err(e) => log::warn!("no menu entry: cannot tell where this program is: {e}"),
    }
}

/// `$XDG_DATA_HOME` when it is an absolute path (the spec says to ignore
/// relative ones), else `~/.local/share`.
fn data_dir() -> Option<PathBuf> {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
}

fn ensure_in(data_dir: &Path, exe: &Path) {
    // Icon first, so it is there by the time the desktop notices the entry.
    match ensure_icon(data_dir) {
        Ok(true) => refresh_icon_cache(data_dir),
        Ok(false) => {}
        Err(e) => log::warn!("could not install the app icon: {e}"),
    }
    match ensure_entry(data_dir, exe) {
        Ok(true) => log::info!("added Yeelight Studio to the applications menu"),
        Ok(false) => {}
        Err(e) => log::warn!("could not add the app to the applications menu: {e}"),
    }
}

fn entry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("applications/yeelight-studio.desktop")
}

fn icon_path(data_dir: &Path) -> PathBuf {
    data_dir.join("icons/hicolor/scalable/apps/yeelight-studio.svg")
}

/// Returns whether the icon was written.
fn ensure_icon(data_dir: &Path) -> io::Result<bool> {
    let path = icon_path(data_dir);
    if read_if_present(&path)?.is_some_and(|bytes| bytes == ICON) {
        return Ok(false);
    }
    write_atomic(&path, ICON)?;
    Ok(true)
}

/// Returns whether the entry was written.
fn ensure_entry(data_dir: &Path, exe: &Path) -> io::Result<bool> {
    let path = entry_path(data_dir);
    if let Some(bytes) = read_if_present(&path)? {
        // Only a program given by absolute path can be known to be gone.
        // Anything else (a bare command, no Exec at all) is someone's choice.
        let gone = match exec_program(&String::from_utf8_lossy(&bytes)) {
            Some(program) if program.is_absolute() => !program.try_exists()?,
            _ => false,
        };
        if !gone {
            return Ok(false);
        }
    }
    write_atomic(&path, render(exe)?.as_bytes())?;
    Ok(true)
}

fn read_if_present(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Fill in the template for the program at `exe`.
fn render(exe: &Path) -> io::Result<String> {
    let exe = exe
        .to_str()
        .filter(|s| !s.contains(char::is_control))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the program's path has characters a menu entry cannot hold",
            )
        })?;
    Ok(TEMPLATE
        .replace("@TRY_EXEC@", &exe.replace('\\', r"\\"))
        .replace("@EXEC@", &exec_quote(exe)))
}

/// Quote a path for an Exec key: Exec quoting, then the string-level
/// backslash escaping on top. Same rules as `exec_quote` in `install.sh`.
fn exec_quote(path: &str) -> String {
    let mut out = String::from('"');
    for c in path.chars() {
        match c {
            '\\' => out.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                out.push_str(r"\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The program the entry's main Exec key starts; undoes [`exec_quote`].
fn exec_program(entry: &str) -> Option<PathBuf> {
    let value = entry
        .lines()
        .skip_while(|line| line.trim_end() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim_end() == "Exec").then_some(value.trim())
        })?;

    // String-level escapes.
    let mut command = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                's' => command.push(' '),
                'n' => command.push('\n'),
                't' => command.push('\t'),
                'r' => command.push('\r'),
                other => command.push(other),
            },
            _ => command.push(c),
        }
    }

    // The first argument, quoted or not.
    let mut program = String::new();
    let mut quoted = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => program.push(chars.next()?),
            '%' => match chars.next()? {
                '%' => program.push('%'),
                _ => return None, // a field code is not part of a program name
            },
            c if c.is_whitespace() && !quoted => break,
            c => program.push(c),
        }
    }
    (!program.is_empty()).then(|| PathBuf::from(program))
}

/// Write through a temporary file in the same directory, so nobody ever sees
/// half a file. Creates the parent directories.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// A stale icon cache hides new icons. Refresh one that exists, but never
/// create one: that would hide icons other apps install later.
fn refresh_icon_cache(data_dir: &Path) {
    let theme = data_dir.join("icons/hicolor");
    if !theme.join("icon-theme.cache").exists() {
        return;
    }
    let result = Command::new("gtk-update-icon-cache")
        .args(["--force", "--ignore-theme-index", "--quiet"])
        .arg(&theme)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(e) = result {
        log::debug!("could not refresh the icon cache: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data dir under the system temp dir, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = env::temp_dir().join(format!(
                "yeelight-desktop-entry-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn program(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, "").unwrap();
            path
        }

        fn data(&self) -> PathBuf {
            self.0.join("data")
        }

        fn write_entry(&self, text: &str) {
            write_atomic(&entry_path(&self.data()), text.as_bytes()).unwrap();
        }

        fn entry(&self) -> String {
            fs::read_to_string(entry_path(&self.data())).unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn first_launch_writes_the_entry_and_icon() {
        let tmp = TempDir::new("first");
        let exe = tmp.program("yeelight-studio");
        ensure_in(&tmp.data(), &exe);

        assert_eq!(tmp.entry(), render(&exe).unwrap());
        assert_eq!(fs::read(icon_path(&tmp.data())).unwrap(), ICON);
        for file in [entry_path(&tmp.data()), icon_path(&tmp.data())] {
            let dir = file.parent().unwrap();
            assert_eq!(
                fs::read_dir(dir).unwrap().count(),
                1,
                "leftovers in {dir:?}"
            );
        }
        // Nothing left to do the second time.
        assert!(!ensure_icon(&tmp.data()).unwrap());
        assert!(!ensure_entry(&tmp.data(), &exe).unwrap());
    }

    #[test]
    fn a_working_entry_is_left_alone() {
        let tmp = TempDir::new("working");
        let installed = render(&tmp.program("installed")).unwrap() + "# mine\n";
        tmp.write_entry(&installed);
        assert!(!ensure_entry(&tmp.data(), &tmp.program("other")).unwrap());
        assert_eq!(tmp.entry(), installed);
    }

    #[test]
    fn an_entry_for_a_missing_program_is_replaced() {
        let tmp = TempDir::new("missing");
        tmp.write_entry(&render(&tmp.0.join("deleted")).unwrap());
        let exe = tmp.program("yeelight-studio");
        assert!(ensure_entry(&tmp.data(), &exe).unwrap());
        assert_eq!(tmp.entry(), render(&exe).unwrap());
    }

    #[test]
    fn hand_written_entries_are_left_alone() {
        let tmp = TempDir::new("custom");
        let exe = tmp.program("yeelight-studio");
        for text in [
            "[Desktop Entry]\nExec=yeelight-studio\n",
            "[Desktop Entry]\nExec=env A=1 /gone/yeelight-studio\n",
            "[Desktop Entry]\nHidden=true\n",
            "",
        ] {
            tmp.write_entry(text);
            assert!(!ensure_entry(&tmp.data(), &exe).unwrap(), "{text:?}");
            assert_eq!(tmp.entry(), text);
        }
    }

    #[test]
    fn a_different_icon_is_replaced() {
        let tmp = TempDir::new("icon");
        write_atomic(&icon_path(&tmp.data()), b"<svg/>").unwrap();
        assert!(ensure_icon(&tmp.data()).unwrap());
        assert_eq!(fs::read(icon_path(&tmp.data())).unwrap(), ICON);
    }

    #[test]
    fn an_unusable_data_dir_is_an_error_not_a_panic() {
        let tmp = TempDir::new("unusable");
        let exe = tmp.program("yeelight-studio");
        fs::write(tmp.data(), "a file, not a directory").unwrap();
        assert!(ensure_entry(&tmp.data(), &exe).is_err());
        assert!(ensure_icon(&tmp.data()).is_err());
        ensure_in(&tmp.data(), &exe);
    }

    #[test]
    fn every_placeholder_is_filled_in() {
        let entry = render(Path::new("/opt/my apps/yeelight-studio")).unwrap();
        assert!(!entry.contains("EXEC@"), "{entry}");
        for line in [
            "TryExec=/opt/my apps/yeelight-studio",
            "Exec=\"/opt/my apps/yeelight-studio\"",
            "Actions=toggle;quit;",
            "Exec=\"/opt/my apps/yeelight-studio\" --toggle",
            "Exec=\"/opt/my apps/yeelight-studio\" --quit",
        ] {
            assert!(entry.lines().any(|l| l == line), "no {line:?} in {entry}");
        }
        assert!(render(Path::new("/opt/new\nline")).is_err());
    }

    #[test]
    fn awkward_paths_are_quoted_and_read_back() {
        assert_eq!(exec_quote(r#"/a\b"c`d$e%f"#), r#""/a\\\\b\\"c\\`d\\$e%%f""#);
        for path in [
            "/usr/bin/yeelight-studio",
            "/with space/x",
            r#"/a\b"c`d$e%f"#,
        ] {
            let entry = render(Path::new(path)).unwrap();
            assert_eq!(exec_program(&entry).as_deref(), Some(Path::new(path)));
        }
    }

    #[test]
    fn exec_is_read_from_the_main_group_only() {
        let entry =
            "[Desktop Action x]\nExec=/action\n[Desktop Entry]\nName=N\nExec = /main --flag %U\n";
        assert_eq!(exec_program(entry), Some(PathBuf::from("/main")));
        let entry = "[Desktop Entry]\nName=N\n[Desktop Action x]\nExec=/action\n";
        assert_eq!(exec_program(entry), None);
    }
}
