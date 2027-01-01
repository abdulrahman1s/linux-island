//! Brings the window of a program to the front, with niri.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    thread,
    time::Duration,
};

/// The window with one of these app ids or, without one, of the nearest of these processes. Of several it is
/// the one that had the focus last.
pub fn window(app_ids: Vec<String>, pids: Vec<u32>) {
    let Some(socket) = std::env::var_os("NIRI_SOCKET") else {
        return;
    };
    thread::spawn(move || {
        let ask = |request: Value| -> Result<Value> {
            let mut stream = UnixStream::connect(&socket)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            writeln!(stream, "{request}")?;
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line)?;
            Ok(serde_json::from_str(&line)?)
        };
        let raise = || -> Result<()> {
            let answer = ask(json!("Windows"))?;
            let windows = answer["Ok"]["Windows"]
                .as_array()
                .context("niri has no windows")?;
            if let Some(id) = find(windows, &app_ids, &pids) {
                ask(json!({"Action": {"FocusWindow": {"id": id}}}))?;
            }
            Ok(())
        };
        if let Err(e) = raise() {
            eprintln!("{e:#}");
        }
    });
}

fn find(windows: &[Value], app_ids: &[String], pids: &[u32]) -> Option<u64> {
    let last = |wanted: &dyn Fn(&Value) -> bool| {
        let time = |w: &Value| {
            let t = &w["focus_timestamp"];
            (t["secs"].as_u64(), t["nanos"].as_u64())
        };
        let found = windows.iter().filter(|w| wanted(w)).max_by_key(|w| time(w));
        found?["id"].as_u64()
    };
    let named = last(&|w| {
        let own = w["app_id"].as_str().filter(|id| !id.is_empty());
        own.is_some_and(|own| app_ids.iter().any(|id| id.eq_ignore_ascii_case(own)))
    });
    named.or_else(|| {
        pids.iter()
            .find_map(|pid| last(&|w| w["pid"].as_u64() == Some(u64::from(*pid))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_window_of_a_notification() {
        let windows = json!([
            {"id": 1, "app_id": "Alacritty", "pid": 10, "focus_timestamp": {"secs": 5, "nanos": 1}},
            {"id": 2, "app_id": "org.signal.Signal", "pid": 20, "focus_timestamp": null},
            {"id": 3, "app_id": "alacritty", "pid": 30, "focus_timestamp": {"secs": 5, "nanos": 2}},
        ]);
        let windows = windows.as_array().unwrap();
        assert_eq!(find(windows, &["alacritty".into()], &[]), Some(3));
        assert_eq!(find(windows, &["org.signal.signal".into()], &[10]), Some(2));
        assert_eq!(find(windows, &[], &[99, 10, 20]), Some(1), "the nearest");
        assert_eq!(find(windows, &["".into()], &[]), None);
    }
}
