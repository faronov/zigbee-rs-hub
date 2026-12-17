//! A trusted in-process session of the app's API, for the platforms' own
//! jobs (the NCP updaters' network backup, restore and reboot) and the
//! boards' consoles (`api <json>`, [`Local::stream`]): requests go in as
//! text frames, their results come back through a queue, a list result in
//! pieces.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::{App, Pieces, SessionSink};
use serde_json::Value as J;

/// The session's frames and pieces, each with whether it ends a message,
/// the bytes they hold (a queue and its signal: less code than a channel).
#[derive(Default)]
struct Inbox {
    frames: Mutex<(VecDeque<(String, bool)>, usize)>,
    ready: Condvar,
}

impl Inbox {
    fn push(&self, text: String, end: bool) -> bool {
        let mut q = self.frames.lock().unwrap_or_else(|e| e.into_inner());
        q.1 += text.len();
        q.0.push_back((text, end));
        self.ready.notify_one();
        true
    }
}

struct Sink(Arc<Inbox>);

impl SessionSink for Sink {
    fn send(&mut self, text: &str) -> bool {
        self.send_owned(text.to_string())
    }
    fn send_owned(&mut self, text: String) -> bool {
        self.0.push(text, true)
    }
    // A list result in pieces, a few KiB queued at most: never whole in
    // RAM for a console that prints it.
    fn pieces(&self) -> Option<Pieces> {
        Some(Pieces { size: 1024, backlog: 2048, held: 8192 })
    }
    fn backlog(&self) -> usize {
        self.0.frames.lock().unwrap_or_else(|e| e.into_inner()).1
    }
    fn send_piece(&mut self, text: String, _first: bool, last: bool) -> bool {
        self.0.push(text, last)
    }
}

/// The session (closed when dropped).
pub struct Local {
    app: App,
    sid: u64,
    inbox: Arc<Inbox>,
    next: u64,
}

impl Local {
    /// A session of `app`.
    pub fn open(app: &App) -> Result<Local, String> {
        let inbox = Arc::new(Inbox::default());
        let sid = app.connect_trusted(Box::new(Sink(inbox.clone()))).ok_or("the hub refused a session")?;
        Ok(Local { app: app.clone(), sid, inbox, next: 1 })
    }

    /// The next frame or piece and whether it ends a message, waiting
    /// until `until`.
    fn recv(&self, until: Instant) -> Option<(String, bool)> {
        let mut q = self.inbox.frames.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((t, end)) = q.0.pop_front() {
                q.1 -= t.len();
                return Some((t, end));
            }
            let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            q = self.inbox.ready.wait_timeout(q, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// The next whole message, waiting until `until`.
    fn recv_whole(&self, until: Instant) -> Option<String> {
        let mut text = String::new();
        loop {
            let (t, end) = self.recv(until)?;
            if text.is_empty() {
                text = t;
            } else {
                text.push_str(&t);
            }
            if end {
                return Some(text);
            }
        }
    }

    /// `line`, one request frame as a client sends it (`{"type": …}`): its
    /// result frame goes to `out` as the hub renders it, a list piece by
    /// piece, waiting at most `timeout` for each (a console's `api <json>`).
    pub fn stream(&mut self, line: &str, timeout: Duration, out: &mut dyn FnMut(&str)) -> Result<(), String> {
        use hub_devices::api::{MAX_JSON_DEPTH, json_nests_within};
        // Parsed on the caller's stack (a console thread's): as deep as a
        // client's request may nest.
        if !json_nests_within(line.as_bytes(), MAX_JSON_DEPTH) {
            return Err("nested too deep".into());
        }
        let mut body: J = serde_json::from_slice(line.as_bytes()).map_err(|e| format!("not JSON: {e}"))?;
        if !body.is_object() || !body["type"].is_string() {
            return Err("usage: api {\"type\": \"<request>\", ...}".into());
        }
        body["id"] = 1.into();
        if !self.app.text(self.sid, body.to_string()) {
            return Err("busy: the hub has no room for another request now".into());
        }
        let mut answer = false;
        loop {
            let (t, end) = self.recv(Instant::now() + timeout).ok_or_else(|| format!("no answer within {} s", timeout.as_secs()))?;
            // A whole frame other than the result (the session subscribes
            // to nothing: none yet) is skipped; pieces are the result's.
            answer |= !end || t.contains("\"type\":\"result\"");
            if answer {
                out(&t);
            }
            if answer && end {
                return Ok(());
            }
        }
    }

    /// `ty` with `body`: its result, or `code: message`.
    pub fn call(&mut self, ty: &str, mut body: J, timeout: Duration) -> Result<J, String> {
        let id = 0x4E43_0000 + self.next;
        self.next += 1;
        body["id"] = id.into();
        body["type"] = ty.into();
        if !self.app.text(self.sid, body.to_string()) {
            return Err(format!("{ty}: busy: the hub has no room for another request now"));
        }
        let until = Instant::now() + timeout;
        loop {
            let text = self.recv_whole(until).ok_or_else(|| format!("{ty}: no answer within {} s", timeout.as_secs()))?;
            if !text.contains("\"result\"") {
                continue;
            }
            let Ok(mut v) = serde_json::from_slice::<J>(text.as_bytes()) else { continue };
            if v["type"] != "result" || v["id"] != id {
                continue;
            }
            if v["success"] == true {
                return Ok(v["result"].take());
            }
            return Err(format!("{}: {}", v["error"]["code"].as_str().unwrap_or("error"), v["error"]["message"].as_str().unwrap_or("")));
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.app.disconnect(self.sid);
    }
}
