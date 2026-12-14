//! Desktop notifications for exports that finish while the window is in the background.
//!
//! On Linux: `org.freedesktop.Notifications` over the session bus (zbus's blocking API, as the
//! file dialogs use), with an "Open folder" action, on a thread of its own that waits for the
//! click or for the notification to close. On macOS: `osascript`'s `display notification`.
//! Pass the text as arguments. macOS notifications have no "Open folder" button.
//! Headless runs only report what they would send.

use std::path::PathBuf;

/// What to say, and the files "Open folder" shows.
#[derive(Clone, Debug)]
pub struct Note {
    pub title: String,
    pub body: String,
    /// Not on macOS: `display notification` has no buttons.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub files: Vec<PathBuf>,
}

pub fn send(note: Note) {
    if rune::is_headless() {
        if !cfg!(test) {
            println!("hasami: notification: {} · {}", note.title, note.body.replace('\n', " · "));
        }
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let spawned = std::thread::Builder::new().name("hasami-notify".into()).spawn(move || {
            let shown = zbus::blocking::Connection::session().and_then(|c| linux::deliver(&c, &note));
            match shown {
                Ok(Some(token)) => {
                    if let Err(e) = crate::export::show_files(&note.files, &token) {
                        hasami_core::log::warn(format!("notification: open folder: {e}"));
                    }
                }
                Ok(None) => {}
                Err(e) => hasami_core::log::info(format!("no desktop notification: {e}")),
            }
        });
        if let Err(e) = spawned {
            hasami_core::log::warn(format!("notification thread: {e}"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let spawned = std::thread::Builder::new().name("hasami-notify".into()).spawn(move || {
            let shown = std::process::Command::new("/usr/bin/osascript")
                .args(mac_args(&note))
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match shown {
                Ok(st) if st.success() => {}
                Ok(st) => hasami_core::log::info(format!("no desktop notification: osascript {st}")),
                Err(e) => hasami_core::log::info(format!("no desktop notification: {e}")),
            }
        });
        if let Err(e) = spawned {
            hasami_core::log::warn(format!("notification thread: {e}"));
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    hasami_core::log::debug(format!("no desktop notifications on this system yet: {} ({} file(s))", note.title, note.files.len()));
}

/// `osascript` arguments that show `note`: a fixed script; "Hasami", the title and the body as
/// `argv` (shown as title, subtitle and text).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn mac_args(note: &Note) -> Vec<String> {
    let script = ["on run argv", "display notification (item 3 of argv) with title (item 1 of argv) subtitle (item 2 of argv)", "end run"];
    let mut a: Vec<String> = script.iter().flat_map(|l| ["-e".to_string(), l.to_string()]).collect();
    a.extend(["Hasami".to_string(), note.title.clone(), note.body.clone()]);
    a
}

/// Notification bodies may be read as markup: file names must not be.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;

    use zbus::blocking::{Connection, MessageIterator, Proxy};
    use zbus::zvariant::Value;
    use zbus::{MatchRule, message::Type};

    use super::{Note, escape};

    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    const APP_ID: &str = "io.github.hanami117.hasami";

    /// Shows the notification and blocks until it is answered or closed. `Ok(Some(token))` when
    /// "Open folder" (or the notification itself) was clicked; the token lets the file manager
    /// come to the front on Wayland (empty when the server gives none).
    pub fn deliver(conn: &Connection, note: &Note) -> zbus::Result<Option<String>> {
        // Listen before asking: the answer may come before the call returns.
        let rule = MatchRule::builder().msg_type(Type::Signal).interface(NAME)?.path(PATH)?.build();
        let signals = MessageIterator::for_match_rule(rule, conn, None)?;
        let server = Proxy::new(conn, NAME, PATH, NAME)?;
        let actions: [&str; 4] = ["default", "Open folder", "open", "Open folder"];
        let mut hints: HashMap<&str, Value> = HashMap::new();
        hints.insert("desktop-entry", Value::from(APP_ID));
        let body = escape(&note.body);
        let id: u32 = server.call("Notify", &("Hasami", 0u32, APP_ID, note.title.as_str(), body.as_str(), &actions[..], hints, -1i32))?;
        let mut token = String::new();
        for message in signals {
            let message = message?;
            let header = message.header();
            match header.member().map(|m| m.as_str()) {
                Some("ActivationToken") => {
                    let (n, t): (u32, String) = message.body().deserialize()?;
                    if n == id {
                        token = t;
                    }
                }
                Some("ActionInvoked") => {
                    let (n, _): (u32, String) = message.body().deserialize()?;
                    if n == id {
                        return Ok(Some(token));
                    }
                }
                Some("NotificationClosed") => {
                    let (n, _): (u32, u32) = message.body().deserialize()?;
                    if n == id {
                        return Ok(None);
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    mod tests {
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Command, Stdio};
        use std::sync::mpsc;

        use zbus::blocking::connection::Builder;
        use zbus::object_server::SignalEmitter;

        use super::*;

        /// A notification server for the test: it says what it was sent, then clicks or closes.
        struct Fake {
            got: mpsc::Sender<(String, String, Vec<String>)>,
        }

        #[zbus::interface(name = "org.freedesktop.Notifications")]
        impl Fake {
            #[allow(clippy::too_many_arguments)]
            async fn notify(&self, _app: &str, _replaces: u32, _icon: &str, summary: &str, body: &str, actions: Vec<String>, _hints: HashMap<String, zbus::zvariant::OwnedValue>, _timeout: i32, #[zbus(signal_emitter)] e: SignalEmitter<'_>) -> zbus::fdo::Result<u32> {
                let _ = self.got.send((summary.into(), body.into(), actions));
                // Someone else's notification first: it must be ignored.
                Self::action_invoked(&e, 6, "open").await?;
                if summary == "click" {
                    Self::activation_token(&e, 7, "tok-1").await?;
                    Self::action_invoked(&e, 7, "open").await?;
                }
                Self::notification_closed(&e, 7, 2).await?;
                Ok(7)
            }

            #[zbus(signal)]
            async fn action_invoked(e: &SignalEmitter<'_>, id: u32, key: &str) -> zbus::Result<()>;
            #[zbus(signal)]
            async fn activation_token(e: &SignalEmitter<'_>, id: u32, token: &str) -> zbus::Result<()>;
            #[zbus(signal)]
            async fn notification_closed(e: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
        }

        /// A bus of the test's own: the desktop's is never touched.
        struct Bus(Child, String);

        impl Drop for Bus {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        fn bus() -> Option<Bus> {
            let mut child = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
            let mut line = String::new();
            BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
            // A dbus-daemon without a session configuration (a container) prints nothing and quits.
            let address = line.trim().to_string();
            let bus = Bus(child, address);
            (!bus.1.is_empty()).then_some(bus)
        }

        #[test]
        fn a_click_opens_and_a_close_does_not() {
            let Some(bus) = bus() else {
                eprintln!("note: no dbus-daemon, skipping the notification test");
                return;
            };
            let (tx, rx) = mpsc::channel();
            let _server = Builder::address(bus.1.as_str()).unwrap().serve_at(PATH, Fake { got: tx }).unwrap().name(NAME).unwrap().build().unwrap();
            let client = Builder::address(bus.1.as_str()).unwrap().build().unwrap();
            let note = |t: &str| Note { title: t.into(), body: "a <b> & c.mp4".into(), files: vec![] };
            assert_eq!(deliver(&client, &note("click")).unwrap(), Some("tok-1".to_string()));
            let (_, body, actions) = rx.recv().unwrap();
            assert_eq!(body, "a &lt;b&gt; &amp; c.mp4");
            assert!(actions.contains(&"Open folder".to_string()), "{actions:?}");
            assert_eq!(deliver(&client, &note("close")).unwrap(), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text never becomes script: it goes in as arguments, whatever quotes it holds.
    #[test]
    fn mac_text_is_arguments() {
        let note = Note { title: "Exported \"a\"".into(), body: "x\" & do shell script \"y".into(), files: vec![] };
        let a = mac_args(&note);
        assert_eq!(a[..6].iter().filter(|x| *x == "-e").count(), 3);
        assert!(a[..6].iter().all(|x| !x.contains("Exported")));
        assert_eq!(&a[6..], ["Hasami", "Exported \"a\"", "x\" & do shell script \"y"]);
    }
}
