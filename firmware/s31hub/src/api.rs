//! The console's owner/lab path to the hub's API (docs/esp32-s31.md, "The
//! API on the console"): `api <json>` runs one request and prints its
//! result, `api-listen <secs> [topics…]` prints the events of a
//! subscription for a while. Both go through the hub's own request handler
//! (`hub_app::App`) in a trusted session, the one the firmware's own jobs
//! use (`App::connect_trusted`, as `zrh_espapp::local`): the console's
//! owner trust, which it has already (`token` prints the API token). For a
//! board that is not on a network yet. Nothing here is logged: requests,
//! results and events go to the console only.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hub_app::{App, SessionSink};
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::console;

/// How long `api` waits for a result (formation and removals take seconds).
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long `api` waits for the result of a job it started (scans and the
/// topology take up to minutes).
const JOB_TIMEOUT: Duration = Duration::from_secs(300);
/// The longest `api-listen`.
const MAX_LISTEN_S: u64 = 3600;
/// What `api-listen` subscribes to without topics (all but the raw frames).
const TOPICS: &[&str] = &["devices", "entities", "events", "gp", "network", "catalog", "automations", "groups", "ota"];

/// A session's frames and their signal.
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

/// A trusted session of the hub's API (closed when dropped).
struct Session {
    app: App,
    sid: u64,
    inbox: Arc<Inbox>,
}

impl Session {
    fn open() -> Result<Session, String> {
        let app = crate::APP.get().cloned().ok_or("the hub application is not running")?;
        let inbox = Arc::new(Inbox::default());
        let sid = app.connect_trusted(Box::new(Sink(inbox.clone()))).ok_or("the hub refused a session")?;
        Ok(Session { app, sid, inbox })
    }

    /// The next frame, waiting until `until` (`None`: none by then).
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

    fn send(&self, body: &J) -> Result<(), String> {
        if self.app.text(self.sid, body.to_string()) {
            Ok(())
        } else {
            Err("busy: the hub has no room for another request now".into())
        }
    }

    /// Sends `body` (with `id`) and returns its `result` frame.
    fn call(&self, mut body: J, id: u64) -> Result<J, String> {
        body["id"] = id.into();
        self.send(&body)?;
        let until = Instant::now() + TIMEOUT;
        loop {
            let text = self.recv(until).ok_or_else(|| format!("no answer within {} s", TIMEOUT.as_secs()))?;
            let Ok(frame) = serde_json::from_str::<J>(&text) else { continue };
            if frame["type"] == "result" && frame["id"] == id {
                return Ok(frame);
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.app.disconnect(self.sid);
    }
}

/// Console text: CRLF line ends.
fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n") + "\r\n"
}

/// `api <json>`: the words joined again with single spaces (the console
/// splits at whitespace), parsed, sent, its result frame printed. A
/// request answered with a job (`{"job": …}`: the scans, the topology)
/// then waits for the job's `job_result` frames on the same session and
/// prints each as it comes, partial ones included, until the last one or
/// [`JOB_TIMEOUT`].
pub fn api(words: &[&str]) -> String {
    let text = words.join(" ");
    let body: J = match serde_json::from_str(&text) {
        Ok(v @ J::Object(_)) => v,
        Ok(_) => return "usage: api {\"type\": \"<request>\", ...}\r\n".into(),
        Err(e) => return format!("api: not JSON: {e}\r\n"),
    };
    if !body["type"].is_string() {
        return "api: the request needs a \"type\" (docs/esp32-s31.md, \"The API on the console\")\r\n".into();
    }
    let session = match Session::open() {
        Ok(s) => s,
        Err(e) => return format!("api: {e}\r\n"),
    };
    let frame = match session.call(body, 1) {
        Ok(f) => f,
        Err(e) => return format!("api: {e}\r\n"),
    };
    let pretty = |f: &J| crlf(&serde_json::to_string_pretty(f).unwrap_or_default());
    let Some(job) = frame["result"]["job"].as_u64().filter(|_| frame["success"] == true) else {
        return pretty(&frame);
    };
    console::reply(&pretty(&frame));
    console::reply(&format!("api: waiting up to {} s for job {job}\r\n", JOB_TIMEOUT.as_secs()));
    let until = Instant::now() + JOB_TIMEOUT;
    while let Some(text) = session.recv(until) {
        let Ok(f) = serde_json::from_str::<J>(&text) else { continue };
        if f["type"] != "job_result" || f["job"] != job {
            continue;
        }
        if f["partial"] == true {
            console::reply(&pretty(&f));
            continue;
        }
        return pretty(&f);
    }
    format!(
        "api: job {job}: no result within {} s (`api {{\"type\": \"network/job/result\", \"job\": {job}}}` asks again)\r\n",
        JOB_TIMEOUT.as_secs()
    )
}

/// `api-listen <secs> [topics…]`: subscribes (all topics but the raw
/// frames without any) and prints every event for `secs` seconds, each as
/// it comes, with the ms since the start.
pub fn listen(secs: &str, topics: &[&str]) -> String {
    let Some(secs) = secs.parse::<u64>().ok().filter(|s| (1..=MAX_LISTEN_S).contains(s)) else {
        return format!("usage: api-listen <secs 1..={MAX_LISTEN_S}> [topics...]\r\n");
    };
    let topics: Vec<&str> = if topics.is_empty() { TOPICS.to_vec() } else { topics.to_vec() };
    let session = match Session::open() {
        Ok(s) => s,
        Err(e) => return format!("api-listen: {e}\r\n"),
    };
    let subscribed = session.call(json!({"type": "subscribe", "topics": topics}), 1);
    match subscribed {
        Ok(frame) if frame["success"] == true => {}
        Ok(frame) => return format!("api-listen: subscribe refused:\r\n{}", crlf(&frame.to_string())),
        Err(e) => return format!("api-listen: subscribe: {e}\r\n"),
    }
    console::reply(&format!("listening {secs} s to {}:\r\n", topics.join(", ")));
    let start = Instant::now();
    let until = start + Duration::from_secs(secs);
    let mut count = 0u32;
    while let Some(text) = session.recv(until) {
        count += 1;
        console::reply(&format!("[{:>7} ms] {}\r\n", start.elapsed().as_millis(), text));
    }
    format!("api-listen: {count} frames in {secs} s\r\n")
}
