//! Who may unlock: the password through PAM, and a finger through fprintd, at the same time.
//!
//! PAM runs in a process of its own for each try. Its modules are code of others with the password
//! in their memory, and both go away with the process. Only the word [`YES`] together with a good
//! exit opens the lock; whatever else happens there counts as a wrong password or an error.

use super::secret::Secret;
use anyhow::{Context as _, Result, bail};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io::{Read, Write},
    path::Path,
    pin::Pin,
    process::{Child, Command, Stdio},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};
use zbus::{
    Connection, MessageStream, OwnedObjectPath,
    export::{
        futures_core::Stream,
        serde::{Serialize, de::DeserializeOwned},
    },
    message::{Message, Type},
};

const YES: &str = "yes";
/// Of the hidden command that runs PAM.
pub const HELPER: &str = "authenticate";

// Password

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// Wrong, with what PAM has to say about it, such as how long an account is closed.
    No(Option<String>),
    /// It could not be checked.
    Broken(String),
}

/// The PAM service to ask. Without a file of its own PAM refuses everybody, so this has to be known
/// before the screen is locked.
pub fn service() -> Result<&'static str> {
    #[cfg(feature = "lock-test")]
    if std::env::var_os(TEST_PAM).is_some() {
        return Ok("linux-island");
    }
    ["linux-island", "login"]
        .into_iter()
        .find(|name| {
            ["/etc/pam.d", "/usr/lib/pam.d"]
                .iter()
                .any(|folder| Path::new(folder).join(name).exists())
        })
        .context(
            "PAM has no service linux-island, so nobody could unlock: add /etc/pam.d/linux-island",
        )
}

/// A try that is under way.
pub struct Try(Arc<Mutex<Child>>);

impl Try {
    /// Ends it. Its answer may still come.
    pub fn cancel(&self) {
        if let Ok(mut child) = self.0.lock() {
            let _ = child.kill();
        }
    }
}

/// Asks PAM and calls `answer` in a thread. The secret is wiped as soon as it is handed over.
pub fn check(
    service: &str,
    mut secret: Secret,
    answer: impl FnOnce(Answer) + Send + 'static,
) -> Result<Try> {
    // This file even if the package was replaced while the screen is locked.
    let mut child = Command::new("/proc/self/exe")
        .args(["lock", HELPER, service])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start the check of the password")?;
    let mut input = child.stdin.take().context("no input")?;
    let mut output = child.stdout.take().context("no output")?;
    // It fits into the pipe, so this never waits.
    let written = input.write_all(secret.bytes());
    secret.clear();
    drop(input);
    let child = Arc::new(Mutex::new(child));
    let waits = child.clone();
    thread::Builder::new()
        .name("password".into())
        .spawn(move || {
            let mut said = String::new();
            let read = written.and_then(|()| {
                // Not more than one could want to read.
                output.by_ref().take(4096).read_to_string(&mut said)
            });
            drop(output);
            let status = waits
                .lock()
                .map_err(|_| std::io::Error::other("poisoned"))
                .and_then(|mut c| c.wait());
            answer(match (read, status) {
                (Ok(_), Ok(status)) => judge(&said, status.success()),
                (Err(e), _) | (_, Err(e)) => Answer::Broken(e.to_string()),
            });
        })?;
    Ok(Try(child))
}

/// The last line is the answer, and those before it are messages.
fn judge(said: &str, good_exit: bool) -> Answer {
    let mut lines: Vec<_> = said.lines().collect();
    match (lines.pop(), good_exit) {
        (Some(YES), true) => Answer::Yes,
        (Some("no"), false) => {
            let message = lines.join(" ");
            let message: String = message.chars().filter(|c| !c.is_control()).collect();
            Answer::No(Some(message.trim().to_owned()).filter(|m| !m.is_empty()))
        }
        (Some(line), false) if line.starts_with("error ") => Answer::Broken(line[6..].to_owned()),
        _ => Answer::Broken("no answer".into()),
    }
}

/// The process that asks PAM: the password comes in, lines go out. For the user who runs it only.
pub fn helper(service: &str) -> Result<()> {
    // SAFETY: plain calls. It ends together with the locker.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
    let mut secret = Secret::new();
    secret.read(std::io::stdin().lock())?;
    let (code, messages) = ask_pam(service, &secret);
    drop(secret);
    let mut out = String::new();
    for m in messages {
        out += &m.replace('\n', " ");
        out.push('\n');
    }
    out += &match &code {
        Ok(()) => YES.to_owned(),
        // These mean that somebody was wrong, and all others that something is.
        Err((AUTH_ERR | MAXTRIES | USER_UNKNOWN | PERM_DENIED | ACCT_EXPIRED, _)) => "no".into(),
        Err((code, text)) => format!("error {text} ({code})"),
    };
    std::io::stdout().write_all(out.as_bytes())?;
    if code.is_err() {
        // Not through main: it is no error to report.
        std::process::exit(1);
    }
    Ok(())
}

#[repr(C)]
struct PamMessage {
    style: c_int,
    text: *const c_char,
}

#[repr(C)]
struct PamResponse {
    text: *mut c_char,
    code: c_int,
}

type Converse =
    extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int;

#[repr(C)]
struct PamConversation {
    converse: Converse,
    data: *mut c_void,
}

enum PamHandle {}

#[link(name = "pam")]
unsafe extern "C" {
    #[cfg(not(feature = "lock-test"))]
    fn pam_start(
        service: *const c_char,
        user: *const c_char,
        conversation: *const PamConversation,
        handle: *mut *mut PamHandle,
    ) -> c_int;
    #[cfg(feature = "lock-test")]
    fn pam_start_confdir(
        service: *const c_char,
        user: *const c_char,
        conversation: *const PamConversation,
        folder: *const c_char,
        handle: *mut *mut PamHandle,
    ) -> c_int;
    fn pam_authenticate(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_setcred(handle: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_strerror(handle: *mut PamHandle, code: c_int) -> *const c_char;
    fn pam_end(handle: *mut PamHandle, code: c_int) -> c_int;
}

// From security/_pam_types.h of Linux-PAM.
const SUCCESS: c_int = 0;
const BUF_ERR: c_int = 5;
const PERM_DENIED: c_int = 6;
const AUTH_ERR: c_int = 7;
const CRED_INSUFFICIENT: c_int = 8;
const AUTHINFO_UNAVAIL: c_int = 9;
const USER_UNKNOWN: c_int = 10;
const MAXTRIES: c_int = 11;
const ACCT_EXPIRED: c_int = 13;
const CONV_ERR: c_int = 19;
const PROMPT_ECHO_OFF: c_int = 1;
const PROMPT_ECHO_ON: c_int = 2;
const ERROR_MSG: c_int = 3;
const TEXT_INFO: c_int = 4;
const REFRESH_CRED: c_int = 0x10;

#[cfg(feature = "lock-test")]
const TEST_PAM: &str = "LINUX_ISLAND_TEST_PAM";

struct Talk<'a> {
    secret: &'a Secret,
    /// A module that asks again after a wrong password would ask for ever.
    told: bool,
    messages: Vec<String>,
}

/// Answers the questions of PAM's modules.
extern "C" fn converse(
    count: c_int,
    messages: *mut *const PamMessage,
    replies: *mut *mut PamResponse,
    data: *mut c_void,
) -> c_int {
    let Ok(n) = usize::try_from(count) else {
        return CONV_ERR;
    };
    if n == 0 || n > 32 || messages.is_null() || replies.is_null() || data.is_null() {
        return CONV_ERR;
    }
    // SAFETY: PAM gives back what `ask_pam` gave it, which lives until after the last call, and as
    // many messages as it says. The replies are allocated with the C library since PAM frees them.
    unsafe {
        let talk = &mut *data.cast::<Talk>();
        let all = libc::calloc(n, size_of::<PamResponse>()).cast::<PamResponse>();
        if all.is_null() {
            return BUF_ERR;
        }
        for i in 0..n {
            let message = *messages.add(i);
            let style = if message.is_null() {
                0
            } else {
                (*message).style
            };
            let problem = match style {
                PROMPT_ECHO_OFF if !talk.told => {
                    talk.told = true;
                    let bytes = talk.secret.bytes();
                    // One longer, and zeroed: it ends the string.
                    let copy = libc::calloc(bytes.len() + 1, 1).cast::<u8>();
                    if !copy.is_null() {
                        ptr::copy_nonoverlapping(bytes.as_ptr(), copy, bytes.len());
                    }
                    (*all.add(i)).text = copy.cast();
                    if copy.is_null() { BUF_ERR } else { SUCCESS }
                }
                PROMPT_ECHO_ON => {
                    (*all.add(i)).text = libc::calloc(1, 1).cast();
                    SUCCESS
                }
                ERROR_MSG | TEXT_INFO => {
                    if !(*message).text.is_null() {
                        let text = CStr::from_ptr((*message).text).to_string_lossy();
                        talk.messages.push(text.into_owned());
                    }
                    SUCCESS
                }
                _ => CONV_ERR,
            };
            if problem != SUCCESS {
                for j in 0..n {
                    let text = (*all.add(j)).text;
                    if !text.is_null() {
                        libc::explicit_bzero(text.cast(), libc::strlen(text));
                        libc::free(text.cast());
                    }
                }
                libc::free(all.cast());
                return problem;
            }
        }
        *replies = all;
    }
    SUCCESS
}

type Refused = (c_int, String);

fn ask_pam(service: &str, secret: &Secret) -> (Result<(), Refused>, Vec<String>) {
    let broken = |text: &str| (Err((-1, text.to_owned())), Vec::new());
    if secret.bytes().contains(&0) {
        return broken("a password with a zero");
    }
    // SAFETY: this process has one thread.
    let user = unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() {
            return broken("who are you?");
        }
        CStr::from_ptr((*entry).pw_name).to_owned()
    };
    let Ok(service) = CString::new(service) else {
        return broken("no such service");
    };
    let mut talk = Talk {
        secret,
        told: false,
        messages: Vec::new(),
    };
    let conversation = PamConversation {
        converse,
        data: (&raw mut talk).cast(),
    };
    let mut handle = ptr::null_mut();
    // SAFETY: all pointers live until pam_end.
    let result = unsafe {
        #[cfg(not(feature = "lock-test"))]
        let mut code = pam_start(
            service.as_ptr(),
            user.as_ptr(),
            &raw const conversation,
            &raw mut handle,
        );
        #[cfg(feature = "lock-test")]
        let mut code = {
            let folder = std::env::var(TEST_PAM).unwrap_or_else(|_| "/nowhere".into());
            let folder = CString::new(folder).unwrap_or_default();
            pam_start_confdir(
                service.as_ptr(),
                user.as_ptr(),
                &raw const conversation,
                folder.as_ptr(),
                &raw mut handle,
            )
        };
        if code != SUCCESS || handle.is_null() {
            return broken("PAM does not start");
        }
        code = pam_authenticate(handle, 0);
        if code == SUCCESS {
            // Without privileges the account cannot be looked up everywhere, and who it is was
            // proved above.
            code = match pam_acct_mgmt(handle, 0) {
                AUTHINFO_UNAVAIL | CRED_INSUFFICIENT => SUCCESS,
                other => other,
            };
        }
        let result = if code == SUCCESS {
            // Renews tickets such as those of Kerberos. The password was right, whatever it says.
            pam_setcred(handle, REFRESH_CRED);
            Ok(())
        } else {
            let text = pam_strerror(handle, code);
            let text = if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            };
            Err((code, text))
        };
        pam_end(handle, code);
        result
    };
    (result, talk.messages)
}

// Finger

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finger {
    /// The reader waits for one.
    Ready,
    /// One that is enrolled.
    Yes,
    No,
    /// It could not be read well.
    Again,
    /// It takes none until the password was used.
    NeedsPassword,
    /// Somebody else uses it, or it is gone. Worth another try later.
    Busy,
    /// There is none, or no finger is enrolled.
    Nothing,
}

const FPRINT: &str = "net.reactivated.Fprint";
const DEVICE: &str = "net.reactivated.Fprint.Device";
const LOGIN: &str = "org.freedesktop.login1";
const BUS: &str = "org.freedesktop.DBus";
/// As many as macOS takes before it wants the password.
const MOST_FINGERS: u32 = 5;
const REST: Duration = Duration::from_millis(250);

/// What one watch leaves to the next.
#[derive(Default)]
pub struct Past {
    /// Wrong fingers since the lock. A reader that goes and comes back gives no new tries.
    wrong: AtomicU32,
    /// So that the same is not written down each second.
    error: Mutex<String>,
}

/// Waits for a finger in a thread, until one is right or the reader cannot be used.
pub fn watch_finger(past: Arc<Past>, say: impl Fn(Finger) -> bool + Send + 'static) -> Result<()> {
    thread::Builder::new()
        .name("finger".into())
        .spawn(move || {
            let end = zbus::block_on(fingers(&past.wrong, &say)).unwrap_or_else(|e| {
                let text = e.to_string();
                if let Ok(mut last) = past.error.lock()
                    && *last != text
                {
                    eprintln!("fingerprint: {text}");
                    *last = text;
                }
                match &e {
                    zbus::Error::MethodError(name, ..) => refusal(name.as_str()),
                    _ => Finger::Nothing,
                }
            });
            say(end);
        })?;
    Ok(())
}

/// What an error of fprintd means for now.
fn refusal(name: &str) -> Finger {
    match name.rsplit('.').next() {
        // One under the lid is hidden while that is closed, and has another path afterwards.
        Some(
            "NoSuchDevice" | "UnknownObject" | "UnknownMethod" | "UnknownInterface"
            | "NameHasNoOwner" | "AlreadyInUse" | "ClaimDevice" | "Internal" | "NoReply"
            | "Timeout" | "TimedOut",
        ) => Finger::Busy,
        // Also if there is no fprintd at all.
        _ => Finger::Nothing,
    }
}

struct Reader {
    bus: Connection,
    messages: MessageStream,
    /// The unique name of fprintd. Everybody on the bus can send a signal that looks like its own.
    owner: String,
    device: OwnedObjectPath,
}

async fn fingers(wrong: &AtomicU32, say: &impl Fn(Finger) -> bool) -> zbus::Result<Finger> {
    let mut r = Reader::new().await?;
    loop {
        r.device_call("VerifyStart", &"any").await?;
        say(Finger::Ready);
        let end = loop {
            match r.next().await {
                Some(Event::Result(result, done)) => match verdict(&result) {
                    Finger::Again if !done => {
                        say(Finger::Again);
                    }
                    other => break other,
                },
                // fprintd switches the reader off by itself. Calls would not be answered now.
                Some(Event::Sleep(true)) => {}
                Some(Event::Sleep(false)) => {
                    thread::sleep(REST);
                    let _ = r.device_call("Release", &()).await;
                    r.device_call("Claim", &"").await?;
                    break Finger::Ready;
                }
                None => return Ok(Finger::Busy),
            }
        };
        let _ = r.device_call("VerifyStop", &()).await;
        match end {
            Finger::Ready => continue,
            Finger::No => drop(wrong.fetch_add(1, Ordering::Relaxed)),
            Finger::Again => {}
            end => return Ok(end),
        }
        if wrong.load(Ordering::Relaxed) >= MOST_FINGERS {
            return Ok(Finger::NeedsPassword);
        }
        if !say(end) {
            return Ok(Finger::Nothing);
        }
        thread::sleep(REST);
    }
}

/// Of a `VerifyStatus`. Whatever is not known is not a match.
fn verdict(result: &str) -> Finger {
    match result {
        "verify-match" => Finger::Yes,
        "verify-no-match" => Finger::No,
        "verify-retry-scan"
        | "verify-swipe-too-short"
        | "verify-finger-not-centered"
        | "verify-remove-and-retry" => Finger::Again,
        // The second one is from Aurora, for Touch ID.
        "verify-lockout" => Finger::NeedsPassword,
        r if r.starts_with("verify-password-required") => Finger::NeedsPassword,
        _ => Finger::Busy,
    }
}

enum Event {
    Result(String, bool),
    Sleep(bool),
}

impl Reader {
    async fn new() -> zbus::Result<Self> {
        let bus = Connection::system().await?;
        // Before the first question, so that no answer is missed.
        let messages = MessageStream::from(&bus);
        for rule in [
            format!("type='signal',sender='{FPRINT}',interface='{DEVICE}',member='VerifyStatus'"),
            format!("type='signal',sender='{LOGIN}',member='PrepareForSleep'"),
            format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg0='{FPRINT}'"),
        ] {
            bus.call_method(
                Some(BUS),
                "/org/freedesktop/DBus",
                Some(BUS),
                "AddMatch",
                &rule,
            )
            .await?;
        }
        let manager = "/net/reactivated/Fprint/Manager";
        let interface = "net.reactivated.Fprint.Manager";
        let device = bus
            .call_method(
                Some(FPRINT),
                manager,
                Some(interface),
                "GetDefaultDevice",
                &(),
            )
            .await?
            .body()
            .deserialize()?;
        let owner = ask_bus(&bus, "GetNameOwner", FPRINT).await?;
        let r = Self {
            bus,
            messages,
            owner,
            device,
        };
        r.device_call("Claim", &"").await?;
        Ok(r)
    }

    async fn device_call(
        &self,
        method: &str,
        body: &(impl Serialize + zbus::DynamicType),
    ) -> zbus::Result<Message> {
        // To the owner that is known, not to whoever has the name by now.
        self.bus
            .call_method(
                Some(self.owner.as_str()),
                &self.device,
                Some(DEVICE),
                method,
                body,
            )
            .await
    }

    /// `None` when fprintd or the bus is gone.
    async fn next(&mut self) -> Option<Event> {
        loop {
            let stream = &mut self.messages;
            let m = std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx))
                .await?
                .ok()?;
            if m.message_type() != Type::Signal {
                continue;
            }
            let header = m.header();
            let sender = header.sender().map(|s| s.as_str()).unwrap_or_default();
            match header.member().map(|m| m.as_str()) {
                Some("VerifyStatus")
                    if sender == self.owner && header.path() == Some(&*self.device) =>
                {
                    if let Ok((result, done)) = m.body().deserialize::<(String, bool)>() {
                        return Some(Event::Result(result, done));
                    }
                }
                // A wrong one can only make the reader start over.
                Some("PrepareForSleep") => {
                    if let Ok(sleeps) = m.body().deserialize::<bool>() {
                        return Some(Event::Sleep(sleeps));
                    }
                }
                Some("NameOwnerChanged") if sender == BUS => return None,
                _ => {}
            }
        }
    }
}

async fn ask_bus<T: DeserializeOwned + zbus::Type>(
    bus: &Connection,
    method: &str,
    about: &str,
) -> zbus::Result<T> {
    bus.call_method(
        Some(BUS),
        "/org/freedesktop/DBus",
        Some(BUS),
        method,
        &about,
    )
    .await?
    .body()
    .deserialize()
}

/// Before anything else in every process of the locker.
pub fn harden() -> Result<()> {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: plain calls. Neither a core dump nor another program of the user gets the memory.
    let failed = unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &raw const none) != 0
            || libc::prctl(libc::PR_SET_DUMPABLE, 0) != 0
    };
    if failed {
        bail!("the memory cannot be protected");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_opens() {
        assert_eq!(judge("yes", true), Answer::Yes);
        assert_eq!(judge("a message\nyes", true), Answer::Yes);
        for (said, good) in [
            ("yes", false),
            ("", true),
            ("", false),
            ("no", true),
            ("yes\nno", false),
            ("yes ", true),
            ("yes\n\n", true),
        ] {
            assert_ne!(judge(said, good), Answer::Yes, "{said:?} {good}");
        }
        assert_eq!(judge("no", false), Answer::No(None));
        assert_eq!(
            judge("(9 minutes left)\nno", false),
            Answer::No(Some("(9 minutes left)".into()))
        );
    }

    #[test]
    fn only_a_match_is_a_match() {
        for result in [
            "",
            "verify-",
            "match",
            "verify-match ",
            "verify-unknown-error",
            "new",
        ] {
            assert_ne!(verdict(result), Finger::Yes, "{result}");
        }
        assert_eq!(verdict("verify-match"), Finger::Yes);
        assert_eq!(
            verdict("verify-password-required-after-boot"),
            Finger::NeedsPassword
        );
    }
}
