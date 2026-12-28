//! Keeps the Mac awake while Hasami makes files: an export or the batch queue. The screen may
//! still turn off, and closing the lid still sleeps. Linux and Windows: nothing yet.
//!
//! macOS puts an idle Mac to sleep whatever its programs are doing, and slows down the ones in
//! the background (App Nap). `NSProcessInfo`'s activities stop both for as long as one is held;
//! they end with the process, so a crash can't keep the Mac awake.

/// Held while files are being made: see [`hold`].
#[must_use = "the Mac may sleep again once this is dropped"]
pub struct Awake {
    #[cfg(target_os = "macos")]
    activity: Option<macos::Activity>,
}

/// The Mac doesn't go to sleep by itself until the returned value is dropped, and a few seconds
/// after. `why` is what `pmset -g assertions` shows.
pub fn hold(why: &str) -> Awake {
    #[cfg(not(target_os = "macos"))]
    let _ = why;
    Awake {
        #[cfg(target_os = "macos")]
        activity: Some(macos::Activity::begin(why)),
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        let Some(activity) = self.activity.take() else { return };
        // On a thread of its own: the export that just ended must not wait. If there is none to
        // be had, the activity ends here.
        let _ = std::thread::Builder::new().name("hasami-awake".into()).spawn(move || {
            std::thread::sleep(macos::LINGER);
            drop(activity);
        });
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::Duration;

    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    /// How long an activity outlives the work. A Mac nobody has touched for an hour sleeps the
    /// moment the last one ends, which would be between two exports waiting in line.
    pub const LINGER: Duration = Duration::from_secs(10);

    pub struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    // SAFETY: the token is only ever handed back to `endActivity:`, and `NSProcessInfo` is
    // thread-safe (its documentation: since OS X 10.7).
    unsafe impl Send for Activity {}

    impl Activity {
        pub fn begin(why: &str) -> Self {
            autoreleasepool(|_| {
                // `UserInitiated` includes `IdleSystemSleepDisabled`; the display is left alone.
                Activity(NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiated, &NSString::from_str(why)))
            })
        }
    }

    impl Drop for Activity {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from `beginActivityWithOptions:reason:` and ends once.
            autoreleasepool(|_| unsafe { NSProcessInfo::processInfo().endActivity(&self.0) });
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// What macOS lists as keeping it awake, for this process and `why`.
        fn listed(why: &str) -> Vec<String> {
            let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "assertions"]).output().expect("pmset runs");
            let pid = format!("pid {}(", std::process::id());
            String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(&pid) && l.contains(why)).map(str::to_string).collect()
        }

        #[test]
        fn macos_lists_the_activity_while_it_is_held() {
            let why = "Hasami test: held";
            assert_eq!(listed(why), Vec::<String>::new());
            let one = Activity::begin(why);
            let lines = listed(why);
            assert!(lines.iter().any(|l| l.contains("PreventUserIdleSystemSleep")), "{lines:?}");
            assert!(!lines.iter().any(|l| l.contains("Display")), "the screen may turn off: {lines:?}");
            drop(one);
            assert_eq!(listed(why), Vec::<String>::new());
        }

        #[test]
        fn it_outlives_the_work_so_the_next_export_can_start() {
            let why = "Hasami test: lingers";
            drop(super::super::hold(why));
            assert!(!listed(why).is_empty());
        }
    }
}
