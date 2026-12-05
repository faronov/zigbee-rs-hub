//! A trusted in-process session of the app's API, for the firmware's own
//! jobs (the NCP updaters' network backup, restore and reboot): requests
//! go in as text frames, their results come back through a queue.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hub_app::{App, SessionSink};
use serde_json::Value as J;

/// The session's frames (a queue and its signal: less code than a channel).
#[derive(Default)]
struct Inbox {
    frames: Mutex<VecDeque<String>>,
    ready: Condvar,
}

struct Sink(Arc<Inbox>);

impl SessionSink for Sink {
    fn send(&mut self, text: &str) -> bool {
        self.send_owned(text.to_string())
    }
    fn send_owned(&mut self, text: String) -> bool {
        self.0.frames.lock().unwrap_or_else(|e| e.into_inner()).push_back(text);
        self.0.ready.notify_one();
        true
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

    /// The next frame, waiting until `until`.
    fn recv(&self, until: Instant) -> Option<String> {
        let mut q = self.inbox.frames.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(t) = q.pop_front() {
                return Some(t);
            }
            let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            q = self.inbox.ready.wait_timeout(q, left).unwrap_or_else(|e| e.into_inner()).0;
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
            let text = self.recv(until).ok_or_else(|| format!("{ty}: no answer within {} s", timeout.as_secs()))?;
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
