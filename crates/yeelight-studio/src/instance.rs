//! One running studio per user.
//!
//! The first instance (the *primary*) listens on a Unix domain socket. A
//! later launch finds it there, hands over what it was asked to do and
//! exits, so there is only ever one tray icon and one set of connections to
//! the bulb.
//!
//! The socket is `$XDG_RUNTIME_DIR/yeelight-studio.sock`, or
//! `yeelight-studio-demo.sock` for `--demo` so that a demo and the real app
//! never meet. Without `XDG_RUNTIME_DIR` it lives in a private per-user
//! directory under the temporary directory.
//!
//! # Protocol
//!
//! One request per connection. The client sends one line, the primary
//! answers with one line and closes:
//!
//! ```text
//! show    show the window, opening it again if it was closed
//! toggle  turn the light on or off
//! quit    quit the whole application
//! ```
//!
//! The answer is `ok` once the request is queued for the app, or `err` for
//! a line that is none of the above (which is otherwise ignored).
//!
//! # Start-up races and crashes
//!
//! Looking for a primary, removing a stale socket and binding a new one
//! happen under an exclusive lock on a `.lock` file beside the socket, so
//! two launches at the same moment cannot both win or remove each other's
//! socket. The kernel drops the lock if its holder dies. The empty lock file
//! is left in place: removing it would reopen the race.

use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::tray::TrayEvent;

/// How long a client waits for the primary's answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the primary waits for a client's line.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// Pause before asking again when a primary closed without answering
/// (it was on its way out).
const RETRY_AFTER: Duration = Duration::from_millis(100);
/// Longest line either side reads.
const LINE_MAX: u64 = 64;

/// What a launch asks of the running instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Show,
    Toggle,
    Quit,
}

impl Command {
    fn word(self) -> &'static str {
        match self {
            Command::Show => "show",
            Command::Toggle => "toggle",
            Command::Quit => "quit",
        }
    }

    fn parse(line: &str) -> Option<Self> {
        [Command::Show, Command::Toggle, Command::Quit]
            .into_iter()
            .find(|c| c.word() == line.trim())
    }

    /// What to tell the user once a running instance has accepted it.
    pub fn accepted(self) -> &'static str {
        match self {
            Command::Show => "Yeelight Studio is already running; brought its window forward.",
            Command::Toggle => "Yeelight Studio is running; asked it to switch the light.",
            Command::Quit => "Asked Yeelight Studio to quit.",
        }
    }
}

/// Commands take the same path through the app as tray clicks.
impl From<Command> for TrayEvent {
    fn from(command: Command) -> Self {
        match command {
            Command::Show => TrayEvent::ShowWindow,
            Command::Toggle => TrayEvent::TogglePower,
            Command::Quit => TrayEvent::Quit,
        }
    }
}

/// How [`claim`] turned out.
#[derive(Debug)]
pub enum Claim {
    /// No other instance: this process is the primary now.
    Primary(Primary),
    /// A running instance accepted the command.
    Accepted,
    /// A running instance is there but did not accept the command.
    Unanswered(io::Error),
    /// `quit` was asked for and nothing is running.
    NothingToQuit,
}

/// Where the socket lives, creating the fallback directory if needed.
pub fn socket_path(demo: bool) -> io::Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let dir = match runtime {
        Some(dir) if dir.is_absolute() => dir,
        _ => private_dir(&std::env::temp_dir())?,
    };
    Ok(dir.join(if demo {
        "yeelight-studio-demo.sock"
    } else {
        "yeelight-studio.sock"
    }))
}

/// A directory under `base` that only this user can enter.
fn private_dir(base: &Path) -> io::Result<PathBuf> {
    // /proc/self belongs to the user running this process.
    let uid = fs::metadata("/proc/self")?.uid();
    let dir = base.join(format!("yeelight-studio-{uid}"));
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    // Anyone can create names in the temporary directory, so trust an
    // existing one only if it is really ours.
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("{} is not a private directory", dir.display()),
        ));
    }
    Ok(dir)
}

/// Hand `command` to the instance listening at `path`, or become it.
///
/// `Err` means the socket could not be used at all.
pub fn claim(path: &Path, command: Command) -> io::Result<Claim> {
    let mut retried = false;
    loop {
        let lock = lock_beside(path)?;
        match UnixStream::connect(path) {
            Ok(stream) => {
                drop(lock);
                match ask(stream, command) {
                    Ok(()) => return Ok(Claim::Accepted),
                    Err(e) if !retried && hung_up(&e) => {
                        retried = true;
                        thread::sleep(RETRY_AFTER);
                    }
                    Err(e) => return Ok(Claim::Unanswered(e)),
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                // Refused: the file outlived its owner.
                if e.kind() == ErrorKind::ConnectionRefused {
                    log::info!("removing the socket of an instance that is gone");
                    fs::remove_file(path)?;
                }
                if command == Command::Quit {
                    return Ok(Claim::NothingToQuit);
                }
                return Primary::bind(path).map(Claim::Primary);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Held until the returned file is dropped.
fn lock_beside(path: &Path) -> io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    file.lock()?;
    Ok(file)
}

/// The primary closed the connection instead of answering.
fn hung_up(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
    )
}

fn ask(mut stream: UnixStream, command: Command) -> io::Result<()> {
    stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
    stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
    writeln!(stream, "{}", command.word())?;
    match read_line(&stream) {
        Ok(reply) if reply == "ok" => Ok(()),
        Ok(reply) if reply.is_empty() => Err(ErrorKind::UnexpectedEof.into()),
        Ok(_) => Err(io::Error::other("it does not know this request")),
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Err(io::Error::new(ErrorKind::TimedOut, "no reply in time"))
        }
        Err(e) => Err(e),
    }
}

/// One line without its line end; empty if the other side just hung up.
fn read_line(stream: &UnixStream) -> io::Result<String> {
    let mut line = String::new();
    BufReader::new(stream.take(LINE_MAX)).read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

/// The listening end. Dropping it stops listening and removes the socket.
#[derive(Debug)]
pub struct Primary {
    path: PathBuf,
    /// Device and inode of our socket, to never remove someone else's.
    id: (u64, u64),
    listener: Arc<UnixListener>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Primary {
    fn bind(path: &Path) -> io::Result<Self> {
        let listener = Arc::new(UnixListener::bind(path)?);
        Ok(Self {
            path: path.to_owned(),
            id: file_id(path)?,
            listener,
            stop: Arc::default(),
            thread: None,
        })
    }

    /// Start answering. `on_command` runs on the listener's thread, before
    /// the client gets its `ok`. Clients that connected since [`claim`] have
    /// been waiting and are answered now.
    pub fn listen(&mut self, on_command: impl Fn(Command) + Send + 'static) -> io::Result<()> {
        let listener = Arc::clone(&self.listener);
        let stop = Arc::clone(&self.stop);
        let thread = thread::Builder::new()
            .name("instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    match stream.and_then(|s| answer(s, &on_command)) {
                        Ok(()) => {}
                        Err(e) => {
                            log::debug!("instance: {e}");
                            // Do not spin if accepting itself keeps failing.
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                }
            })?;
        self.thread = Some(thread);
        Ok(())
    }
}

fn answer(mut stream: UnixStream, on_command: &impl Fn(Command)) -> io::Result<()> {
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    let line = read_line(&stream)?;
    if let Some(command) = Command::parse(&line) {
        log::info!("another launch asked to {}", command.word());
        on_command(command);
        writeln!(stream, "ok")
    } else {
        writeln!(stream, "err")
    }
}

fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::symlink_metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

impl Drop for Primary {
    fn drop(&mut self) {
        // Under the lock, so no launch sees the socket half gone.
        let _lock = lock_beside(&self.path);
        self.stop.store(true, Ordering::SeqCst);
        if !file_id(&self.path).is_ok_and(|id| id == self.id) {
            return;
        }
        // Connecting to ourselves gets the thread out of `accept`.
        if let (Ok(_), Some(thread)) = (UnixStream::connect(&self.path), self.thread.take()) {
            let _ = thread.join();
        }
        if let Err(e) = fs::remove_file(&self.path) {
            log::warn!("could not remove {}: {e}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Barrier;

    /// A fresh directory, removed at the end of the test.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ys-test-{}-{n}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("app.sock")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn primary(path: &Path) -> (Primary, Receiver<Command>) {
        let Claim::Primary(mut primary) = claim(path, Command::Show).unwrap() else {
            panic!("expected to become the primary");
        };
        let (tx, rx) = mpsc::channel();
        primary
            .listen(move |c| {
                let _ = tx.send(c);
            })
            .unwrap();
        (primary, rx)
    }

    fn raw(path: &Path, line: &str) -> String {
        let mut stream = UnixStream::connect(path).unwrap();
        stream.set_read_timeout(Some(REPLY_TIMEOUT)).unwrap();
        stream.write_all(line.as_bytes()).unwrap();
        read_line(&stream).unwrap()
    }

    #[test]
    fn each_command_reaches_the_primary() {
        let dir = Dir::new();
        let (_primary, rx) = primary(&dir.socket());
        for command in [Command::Show, Command::Toggle, Command::Quit] {
            let outcome = claim(&dir.socket(), command).unwrap();
            assert!(matches!(outcome, Claim::Accepted), "{outcome:?}");
            // Queued before the `ok`, so it is there already.
            assert_eq!(rx.try_recv(), Ok(command));
        }
    }

    #[test]
    fn unknown_lines_are_refused_and_ignored() {
        let dir = Dir::new();
        let (_primary, rx) = primary(&dir.socket());
        assert_eq!(raw(&dir.socket(), "explode\n"), "err");
        // An endless line is cut off at the limit, not waited for.
        let endless = "x".repeat(LINE_MAX as usize);
        assert_eq!(raw(&dir.socket(), &endless), "err");
        assert!(rx.try_recv().is_err());
        assert_eq!(raw(&dir.socket(), "show\n"), "ok");
        assert_eq!(rx.try_recv(), Ok(Command::Show));
    }

    #[test]
    fn a_clean_exit_removes_the_socket() {
        let dir = Dir::new();
        let (first, _rx) = primary(&dir.socket());
        assert!(dir.socket().exists());
        drop(first);
        assert!(!dir.socket().exists());
        let _second = primary(&dir.socket());
    }

    #[test]
    fn a_stale_socket_is_replaced() {
        let dir = Dir::new();
        // Dropping a std listener closes it but leaves the file, as a crash does.
        drop(UnixListener::bind(dir.socket()).unwrap());
        assert!(dir.socket().exists());
        let (_primary, rx) = primary(&dir.socket());
        claim(&dir.socket(), Command::Toggle).unwrap();
        assert_eq!(rx.try_recv(), Ok(Command::Toggle));
    }

    #[test]
    fn quit_with_nothing_running_does_not_start_anything() {
        let dir = Dir::new();
        for stale in [false, true] {
            if stale {
                drop(UnixListener::bind(dir.socket()).unwrap());
            }
            let outcome = claim(&dir.socket(), Command::Quit).unwrap();
            assert!(matches!(outcome, Claim::NothingToQuit), "{outcome:?}");
            assert!(!dir.socket().exists());
        }
    }

    #[test]
    fn a_silent_instance_is_not_replaced() {
        let dir = Dir::new();
        let _wedged = UnixListener::bind(dir.socket()).unwrap();
        let outcome = claim(&dir.socket(), Command::Show).unwrap();
        assert!(matches!(outcome, Claim::Unanswered(_)), "{outcome:?}");
        assert!(dir.socket().exists());
    }

    #[test]
    fn simultaneous_launches_leave_one_primary() {
        const LAUNCHES: usize = 8;
        for stale in [false, true] {
            let dir = Dir::new();
            if stale {
                drop(UnixListener::bind(dir.socket()).unwrap());
            }
            let path = dir.socket();
            let start = Arc::new(Barrier::new(LAUNCHES));
            let launches: Vec<_> = (0..LAUNCHES)
                .map(|_| {
                    let (path, start) = (path.clone(), Arc::clone(&start));
                    thread::spawn(move || {
                        start.wait();
                        match claim(&path, Command::Show).unwrap() {
                            Claim::Primary(mut primary) => {
                                primary.listen(|_| {}).unwrap();
                                Some(primary)
                            }
                            Claim::Accepted => None,
                            other => panic!("{other:?}"),
                        }
                    })
                })
                .collect();
            // Collect first: dropping a primary early would let another in.
            let primaries: Vec<_> = launches
                .into_iter()
                .filter_map(|launch| launch.join().unwrap())
                .collect();
            assert_eq!(primaries.len(), 1);
        }
    }

    #[test]
    fn the_fallback_directory_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = Dir::new();
        let dir = private_dir(&base.0).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(private_dir(&base.0).unwrap(), dir);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&base.0).is_err());
    }
}
