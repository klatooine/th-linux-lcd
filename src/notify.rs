//! Desktop notifications (org.freedesktop.Notifications over D-Bus).

use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::Value;

/// Show a notification. `actions` are (key, label) pairs; the key `default`
/// is what most desktops trigger when the notification itself is clicked.
///
/// With actions this blocks until the notification is closed and returns the
/// key the user picked, so call it from its own thread. Without actions it
/// returns `Ok(None)` right away.
pub fn send(summary: &str, body: &str, actions: &[(&str, &str)]) -> Result<Option<String>, String> {
    show(summary, body, actions).map_err(|e| format!("cannot show a notification: {e}"))
}

fn show(summary: &str, body: &str, actions: &[(&str, &str)]) -> zbus::Result<Option<String>> {
    const NAME: &str = "org.freedesktop.Notifications";
    let conn = Connection::session()?;
    let proxy = Proxy::new(&conn, NAME, "/org/freedesktop/Notifications", NAME)?;
    // Subscribe first so a fast click is not missed.
    let signals = if actions.is_empty() { None } else { Some(proxy.receive_all_signals()?) };
    let flat: Vec<&str> = actions.iter().flat_map(|&(key, label)| [key, label]).collect();
    let hints = HashMap::from([("desktop-entry", Value::from("th-linux-lcd"))]);
    let id: u32 = proxy.call("Notify", &("TH Linux LCD", 0u32, "th-linux-lcd", summary, body, flat, hints, -1i32))?;

    for msg in signals.into_iter().flatten() {
        let header = msg.header();
        match header.member().map(|m| m.as_str()) {
            Some("ActionInvoked") => {
                let (for_id, key): (u32, String) = msg.body().deserialize()?;
                if for_id == id {
                    return Ok(Some(key));
                }
            }
            Some("NotificationClosed") => {
                let (for_id, _reason): (u32, u32) = msg.body().deserialize()?;
                if for_id == id {
                    return Ok(None);
                }
            }
            _ => {}
        }
    }
    Ok(None)
}
