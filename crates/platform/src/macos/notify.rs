//! Notifications through Notification Center, posted by `osascript`'s `display notification`.
//! Like the Windows toast: a title and one line of text, no buttons, no sound.
//!
//! The title and text go to the script as arguments, never into its source, so nothing in
//! them is read as AppleScript. The system lists these notifications under Script Editor's
//! name until the app posts its own (a signed bundle with `UNUserNotificationCenter`), and
//! the user can turn them off there.

use std::process::{Command, Stdio};

/// `osascript` is part of every macOS: notifications show.
pub fn available() -> bool {
    true
}

fn script(statement: &str, title: &str, text: &str) -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    command
        .args(["-e", "on run argv", "-e", statement, "-e", "end run", "--"])
        .args([title, text])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    command
}

/// Says `text` in an alert and waits for its OK: for a run that ends without a window.
pub fn alert(title: &str, text: &str) {
    let shown = script(
        "display alert (item 1 of argv) message (item 2 of argv)",
        title,
        text,
    )
    .status();
    if let Err(e) = shown {
        log::warn!("alert: osascript: {e}");
    }
}

/// Shows a notification with `title` and `text`, off the calling thread; a failure is
/// logged.
pub fn notify(title: &str, text: &str) {
    let (title, text) = (title.to_string(), text.to_string());
    let spawned = std::thread::Builder::new()
        .name("featherplay-notify".into())
        .spawn(move || {
            let status = script(
                "display notification (item 2 of argv) with title (item 1 of argv)",
                &title,
                &text,
            )
            .stderr(Stdio::null())
            .status();
            match status {
                Ok(s) if s.success() => {}
                Ok(s) => log::warn!("notification: osascript ended with {s}"),
                Err(e) => log::warn!("notification: osascript: {e}"),
            }
        });
    if let Err(e) = spawned {
        log::warn!("notification: thread: {e}");
    }
}

#[test]
fn dash_titles_and_messages_are_script_arguments() {
    let command = script("return argv", "-40", "--");
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(&args[args.len() - 3..], ["--", "-40", "--"]);
}
