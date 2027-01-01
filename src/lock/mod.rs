//! `linux-island lock`: the lock screen, in processes of their own.
//!
//! - `lock` starts the next one and ends as soon as the screen is locked, so that
//!   `linux-island lock && systemctl suspend` is safe.
//! - `lock --foreground` watches over the locker. niri keeps the screen locked if the locker dies,
//!   whatever the reason, and only another locker can open it again: this starts one.
//! - `lock worker` is the locker. Its exit code says how it ended.
//! - `lock authenticate` asks PAM about one password, see `auth.rs`.
//!
//! They tell each other [`LOCKED`] on the standard output, and systemd too if it wants to know.

mod auth;
mod background;
mod events;
pub mod feed;
mod keyboard;
mod pictures;
mod power;
mod prompt;
mod secret;
mod session;
pub mod view;

use crate::config::{self, Config, LockStyle};
use crate::sound::{self, Sound};
pub use events::{tell, tell_focus};
pub use pictures::draw as pictures;

use crate::tr;
use anyhow::{Context, Result, bail};
use std::{
    io::{BufRead, BufReader, Write},
    os::{
        fd::AsRawFd,
        unix::{
            net::{UnixDatagram, UnixStream},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const LOCKED: &str = "locked";
const WORKER: &str = "worker";
/// Somebody else holds the lock.
const DENIED: u8 = 2;

#[derive(Clone, Debug)]
pub struct Options {
    pub font: String,
    pub notch: (f64, f64),
    pub wallpaper: Option<PathBuf>,
    pub style: view::Style,
    pub config: Config,
    /// Without the GPU and without pictures, after something of that has failed.
    safe: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            font: "Inter".into(),
            notch: crate::island::Options::default().notch,
            wallpaper: None,
            style: view::Style::default(),
            config: Config::default(),
            safe: false,
        }
    }
}

/// The command `lock` with what comes after it. Returns the exit code.
pub fn main(args: &[String]) -> Result<u8> {
    auth::harden()?;
    if let [command, service] = args
        && command == auth::HELPER
    {
        auth::helper(service)?;
        return Ok(0);
    }
    let config = config::path()
        .map(|path| config::load(&path).config)
        .unwrap_or_default();
    let mut options = Options {
        style: match config.now_playing_style {
            LockStyle::Glass => view::Style::Glass,
            LockStyle::Clear => view::Style::Clear,
            LockStyle::Frosted => view::Style::Frosted,
        },
        config,
        ..Options::default()
    };
    let (mut foreground, mut worker) = (false, false);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        let mut value = || {
            rest.next()
                .with_context(|| tr!("cli-needs-value", option = a.as_str()))
        };
        match a.as_str() {
            "--help" | "-h" => {
                println!("{}", tr!("lock-help"));
                return Ok(0);
            }
            "--foreground" => foreground = true,
            WORKER => worker = true,
            "--safe" => options.safe = true,
            "--font" => options.font.clone_from(value()?),
            "--language" => drop(value()?),
            "--wallpaper" => options.wallpaper = Some(value()?.into()),
            "--style" => {
                let v = value()?;
                options.style =
                    view::Style::find(v).with_context(|| tr!("cli-unknown", word = v.as_str()))?;
            }
            "--notch" => {
                let v = value()?;
                options.notch = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .with_context(|| tr!("cli-no-size", value = v.as_str()))?;
            }
            _ => bail!(tr!("cli-unknown", word = a.as_str())),
        }
    }
    // A screen that nobody can unlock helps nobody.
    let service = auth::service()?;
    if worker {
        return session::run(options, service).map(|end| match end {
            session::End::Unlocked => 0,
            session::End::Denied => DENIED,
        });
    }
    let sounds = (
        options.config.play_sound_on_lock,
        options.config.play_sound_on_unlock,
    );
    let pass: Vec<_> = args.iter().filter(|a| *a != "--foreground").collect();
    if foreground {
        watch(&pass, sounds)
    } else {
        launch(&pass)
    }
}

fn again(first: &str, pass: &[&String]) -> Command {
    let mut c = Command::new("/proc/self/exe");
    c.arg("lock").arg(first).args(pass);
    // It would write every key into a log.
    c.env_remove("WAYLAND_DEBUG");
    c.stdin(Stdio::null()).stdout(Stdio::piped());
    c
}

/// Waits for the word. `false` if the process ended without it.
fn hears_locked(from: impl std::io::Read) -> bool {
    BufReader::new(from)
        .lines()
        .map_while(Result::ok)
        .any(|line| line == LOCKED)
}

fn launch(pass: &[&String]) -> Result<u8> {
    let mut command = again("--foreground", pass);
    // It stays when the terminal or the shell that started this one goes.
    // SAFETY: setsid may be called between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    if hears_locked(child.stdout.take().context("no output")?) {
        return Ok(0);
    }
    let code = child.wait()?.code().and_then(|c| u8::try_from(c).ok());
    Ok(code.filter(|c| *c != 0).unwrap_or(1))
}

fn watch(pass: &[&String], sounds: (bool, bool)) -> Result<u8> {
    let compositor = compositor().context(tr!("lock-no-wayland"))?;
    let mut locked = false;
    let mut crashes = 0u32;
    loop {
        let mut command = again(WORKER, pass);
        if crashes > 0 {
            command.arg("--safe");
        }
        let started = Instant::now();
        let mut child = command.spawn()?;
        if hears_locked(child.stdout.take().context("no output")?) && !locked {
            locked = true;
            say_locked();
            if sounds.0 {
                sound::play(Sound::Lock);
            }
        }
        let status = child.wait()?;
        match status.code() {
            Some(0) => {
                if sounds.1 {
                    sound::play_to_the_end(Sound::Unlock);
                }
                return Ok(0);
            }
            Some(code) if code == i32::from(DENIED) => {
                eprintln!("{}", tr!("lock-denied"));
                return Ok(DENIED);
            }
            _ => {}
        }
        eprintln!("the locker ended: {status}");
        // The session ended, and with it the lock. Another one has a new process, maybe at the same
        // address: that one must not be locked by this.
        if self::compositor() != Some(compositor) {
            bail!("the compositor is gone");
        }
        if started.elapsed() > Duration::from_secs(60) {
            crashes = 0;
        }
        crashes += 1;
        if !locked && crashes >= 3 {
            bail!("the screen could not be locked");
        }
        // At once for the first time, then slower, but it never gives up.
        let wait = [0, 250, 500, 1000, 2000, 5000][crashes.min(6) as usize - 1];
        thread::sleep(Duration::from_millis(wait));
    }
}

/// The process that answers at the address of the compositor.
fn compositor() -> Option<libc::pid_t> {
    let name = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    // `join` takes an absolute path as it is.
    let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join(name);
    peer(&UnixStream::connect(path).ok()?)
}

fn peer(stream: &UnixStream) -> Option<libc::pid_t> {
    let mut who = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: both pointers are to memory of the size that is told.
    let failed = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut who).cast(),
            &raw mut size,
        )
    };
    (failed == 0).then_some(who.pid)
}

/// To the one who waits: `launch`, or systemd for a service of the type `notify`.
fn say_locked() {
    // Nobody may be listening any more.
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{LOCKED}").and_then(|()| out.flush());
    if let Err(e) = notify_systemd() {
        eprintln!("systemd does not know that the screen is locked: {e}");
    }
}

fn notify_systemd() -> std::io::Result<()> {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let socket = UnixDatagram::unbound()?;
    let path = path.as_encoded_bytes();
    let message = b"READY=1\nSTATUS=Locked";
    if let Some(name) = path.strip_prefix(b"@") {
        use std::os::linux::net::SocketAddrExt;
        let address = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
        socket.send_to_addr(message, &address)?;
    } else {
        use std::os::unix::ffi::OsStrExt;
        socket.send_to(message, std::ffi::OsStr::from_bytes(path))?;
    }
    Ok(())
}

#[cfg(all(feature = "lock-test", not(debug_assertions)))]
compile_error!("lock-test takes passwords from a PAM folder of the caller: never in a release");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_who_is_at_the_other_end() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert_eq!(peer(&a), Some(std::process::id() as libc::pid_t));
    }

    #[test]
    fn waits_for_the_word() {
        assert!(hears_locked(&b"something of a driver\nlocked\n"[..]));
        assert!(!hears_locked(&b""[..]));
        assert!(!hears_locked(&b"not locked\nlocked?\n"[..]));
    }
}
