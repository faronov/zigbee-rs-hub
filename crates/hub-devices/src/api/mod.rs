//! WebSocket JSON API (spec 14): message model ([`messages`]) and a
//! transport-free server ([`ApiServer`]): sessions, authentication,
//! request handlers over the [`Hub`], subscriptions with snapshot and
//! `seq`, and deferred command results. The network server (later) only
//! moves text frames between sockets and [`ApiServer::handle_text`] /
//! [`ApiServer::pump`].

pub mod messages;
mod snapshot;

use std::collections::VecDeque;

use crate::json;
use base64::Engine as _;
use serde_json::Value as J;

#[cfg(feature = "green-power")]
use crate::device::DeviceKind;
use crate::device::{Device, Millis};
use crate::hub::{ApiError, Hub, HubEvent};
use crate::model::{Binding, Definition, LayerSource};
use crate::resolve::{Catalog, MemoryCatalog, ResolveInput, resolve};
use crate::transport::ZigbeeTransport;
use crate::vecmap::{VecMap, VecSet};
pub use messages::*;
pub use snapshot::SnapshotStream;
pub(crate) use snapshot::{Each, text_of};

/// A frame for a session: text, or a message the sink takes whole
/// ([`SnapshotStream::render`]) or piece by piece (a subscription's
/// snapshot, a device, entity or state list).
#[derive(Debug)]
pub enum Frame {
    /// A whole message.
    Text(String),
    /// The `snapshot` event of a subscription, or a list result.
    Snapshot(SnapshotStream),
}

/// What a request asks for that is rendered piece by piece
/// ([`SnapshotStream`]); a device there is not is refused as usual.
fn list_of<T: ZigbeeTransport>(hub: &Hub<T>, r: &Request) -> Option<snapshot::List> {
    use snapshot::List;
    Some(match r {
        Request::DevicesList => List::Devices,
        Request::EntitiesList { device } => List::Entities(device.clone()),
        Request::EntitiesStates { uids } => List::States(uids.clone()),
        Request::NetworkEvents => List::NetworkEvents,
        Request::ReportingDefaultsGet => List::ReportingDefaults,
        Request::GpBindingsList { gpd, target } => {
            List::GpBindings(Box::new((gpd.clone(), target.clone())))
        }
        Request::DevicesGet { id } if hub.device(id).is_some() => List::Get(id.clone()),
        Request::DevicesDiagnostics { id } if hub.device(id).is_some() => {
            List::Diagnostics(id.clone())
        }
        _ => return None,
    })
}

/// Member `n` of what `devices/get` adds to a device's record, and its
/// name: the endpoints, how it was resolved. `None`: there are no more.
fn device_member(d: &Device, n: usize) -> Option<(&'static str, J)> {
    let k = d.k();
    Some(match n {
        0 => ("endpoints", json!(k.fp.endpoints)),
        1 => (
            "resolution",
            json!({
                "layers": d.resolution.layers,
                "fingerprint_hash": d.fp_hash,
                "configure_hash": k.configure_hash,
                "entities": d.entities.iter().filter(|e| !e.orphaned).count(),
                "orphaned": d.entities.iter().filter(|e| e.orphaned).map(|e| e.uid(&d.id)).collect::<Vec<_>>(),
                "pinned": d.cold.pinned,
                // Where each entity's value comes from (converters view).
                "mappings": d.entities.iter().filter(|e| !e.orphaned).map(|e| {
                    let mut m = serde_json::Map::new();
                    m.insert("uid".into(), e.uid(&d.id).into());
                    m.insert("source".into(), serde_json::to_value(e.r.source).unwrap_or_default());
                    m.insert("binding".into(), binding_text(&e.r.def.value.binding, e.r.ep).into());
                    J::Object(m)
                }).collect::<Vec<_>>(),
            }),
        ),
        _ => return None,
    })
}

fn one(m: ServerMessage) -> Vec<Frame> {
    vec![Frame::Text(m.into_text())]
}

impl Frame {
    /// The whole text.
    pub fn render<T: ZigbeeTransport>(self, hub: &mut Hub<T>, now: Millis) -> String {
        match self {
            Self::Text(t) => t,
            Self::Snapshot(s) => s.render(hub, now),
        }
    }
}

/// A connection.
pub type SessionId = u64;

/// The deepest a client's JSON nests (objects and arrays): deeper is
/// refused before it is parsed. The parser takes a frame of the app
/// thread's stack per level (~0.4 KB on the ESP32), in a request of any
/// authenticated client (and an MQTT command); the requests and the
/// hub's own data nest 7 deep at most. `tools/stack-recursion.txt`
/// counts the stack for this depth.
pub const MAX_JSON_DEPTH: usize = 16;

/// Whether the objects and arrays of `text` nest at most `max` deep: its
/// bytes outside strings, escapes honoured. Not a validation: what is not
/// JSON is left to the parser.
pub fn json_nests_within(text: &[u8], max: usize) -> bool {
    let (mut depth, mut string, mut escaped) = (0usize, false, false);
    for &b in text {
        if string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > max {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// A client's JSON parsed, refused when it nests deeper than
/// [`MAX_JSON_DEPTH`] ([`json_nests_within`]).
pub fn parse_client_json(text: &[u8]) -> Result<J, String> {
    if !json_nests_within(text, MAX_JSON_DEPTH) {
        return Err(format!(
            "objects and arrays nest more than {MAX_JSON_DEPTH} deep"
        ));
    }
    serde_json::from_slice(text).map_err(|e| e.to_string())
}

/// A request frame's top level, read once: its `id`, its `type` and the
/// object itself (handlers read their parameters from it). Requests are
/// routed by `ty`, never by the frame's text: a method name inside a value
/// routes nothing, and any JSON encoding of a request (spacing, key order,
/// escapes) is the same request. No serde derive: an internally tagged
/// one cost ~66 KB of flash (`messages.rs`).
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    /// Request ID.
    pub id: u64,
    /// Request type.
    pub ty: String,
    /// The whole object, `id` and `type` included.
    pub v: J,
}

impl Head {
    /// Parses a request frame; a frame that is not one gets its
    /// `invalid_format` answer, with its `id` when it has one (0
    /// otherwise).
    pub fn parse(text: &str) -> Result<Head, ServerMessage> {
        let bad = |id, m: String| ServerMessage::err(id, ApiError::new("invalid_format", m));
        let v: J = parse_client_json(text.as_bytes()).map_err(|e| bad(0, e))?;
        Self::of(v).map_err(|(id, m)| bad(id, m))
    }

    /// The head of a parsed object; `Err` with the `id` (0 without one)
    /// and why it is not a request.
    pub fn of(v: J) -> Result<Head, (u64, String)> {
        if !v.is_object() {
            return Err((0, "a request is a JSON object".into()));
        }
        let id = match &v["id"] {
            J::Null => return Err((0, "missing field `id`".into())),
            n => n
                .as_u64()
                .ok_or((0, format!("id: {n} is not a request ID")))?,
        };
        let ty = match &v["type"] {
            J::Null => return Err((id, "missing field `type`".into())),
            t => t
                .as_str()
                .ok_or_else(|| (id, format!("type: {t} is not a string")))?
                .to_string(),
        };
        Ok(Head { id, ty, v })
    }

    /// A bulk upload of type `ty` whose base64 field `key` stays in the
    /// frame: its head, parsed without the payload, and the payload.
    /// `None` (the parsed path) for another request, by its top-level
    /// `type`, and for any frame where the payload is not certainly the
    /// top level's `key`: a frame with an escape anywhere (a key such as
    /// `"d\u0061ta"` decodes to `key`), with `key` more than once (nested,
    /// or a duplicate), or without it at the top level.
    pub fn bulk<'a>(text: &'a str, ty: &str, key: &str) -> Option<(Head, &'a str)> {
        if !text.contains(ty) || text.contains('\\') {
            return None;
        }
        // Without escapes every `"key":` is that key (a quote inside a
        // string would be escaped).
        let pat = format!("\"{key}\"");
        let mut keys = text
            .match_indices(&pat)
            .map(|(at, _)| at + pat.len())
            .filter(|&end| text[end..].trim_start().starts_with(':'));
        let (end, None) = (keys.next()?, keys.next()) else {
            return None;
        };
        let rest = text[end..].trim_start()[1..]
            .trim_start()
            .strip_prefix('"')?;
        let a = text.len() - rest.len();
        let b = a + rest.find('"')?;
        let data = &text[a..b];
        let mut meta = String::with_capacity(text.len() - data.len());
        meta.push_str(&text[..a]);
        meta.push_str(&text[b..]);
        let v: J = parse_client_json(meta.as_bytes()).ok()?;
        // The one `key` is the top level's (a nested one leaves it absent).
        if v[key] != "" || v["type"] != ty {
            return None;
        }
        Some((Self::of(v).ok()?, data))
    }
}

/// Subscriptions one session holds at most (API 1.11): each has its own
/// snapshot and copy of every event. Another one answers `no_space`; a
/// `subscribe` with the ID of one it holds replaces that one.
pub const MAX_SUBSCRIPTIONS: usize = 8;

#[derive(Debug, Default)]
struct Session {
    authed: bool,
    /// Subscription ID → topics.
    subs: VecMap<u64, VecSet<String>>,
    /// Those whose snapshot has not begun ([`ApiServer::postpone`]).
    waiting: VecSet<u64>,
    /// Command ticket → request ID.
    tickets: VecMap<u64, u64>,
    /// While it is slow ([`ApiServer::hold`]): what it is told once it has
    /// caught up.
    owed: Option<Box<Owed>>,
}

/// The entities whose state changed and the devices, groups and bindings
/// whose record did, each once: the event is made when its turn comes, of
/// how it is then.
#[derive(Debug, Default)]
struct Owed {
    states: VecDeque<String>,
    devices: VecDeque<String>,
    groups: VecDeque<u16>,
    /// Of these devices.
    bindings: VecDeque<String>,
}

/// The sessions an event goes to.
#[derive(Clone, Copy, PartialEq)]
enum To {
    All,
    /// Those that are not slow.
    Prompt,
    One(SessionId),
}

/// The API state of the hub.
pub struct ApiServer {
    hub_name: String,
    token: String,
    sessions: VecMap<SessionId, Session>,
    next_session: SessionId,
    seq: u64,
    /// Fields the application adds to `hub/info` (coordinator IEEE, NCP).
    info: serde_json::Map<String, J>,
    /// `auth_required`'s `link` (the hub's link button), if it has one.
    link: Option<J>,
}

fn b64(s: &str) -> Result<Vec<u8>, ApiError> {
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| ApiError::new("invalid_format", format!("base64: {e}")))
}

fn missing(id: &str) -> ApiError {
    ApiError::new("not_found", format!("no device {id}"))
}

fn def_summary(d: &Definition) -> J {
    json!({
        "id": d.id,
        "revision": d.revision,
        "vendor": d.vendor,
        "model": d.model,
        "source": d.source,
        "content_hash": d.content_hash,
        "size": d.zdef.as_ref().and_then(|z| z.encode().ok()).map(|b| b.len()),
        "requires": d.used_features(),
    })
}

/// A binding as one line: `zcl ep 2 0x0402/0x0000`, `tuya dp 2`, ….
fn binding_text(b: &Binding, ep: u8) -> String {
    let mfr = |m: &Option<u16>| m.map(|m| format!(" mfr 0x{m:04X}")).unwrap_or_default();
    match b {
        Binding::None => "none".into(),
        Binding::Zcl(z) => format!(
            "zcl ep {ep} 0x{:04X}/0x{:04X}{}",
            z.cluster,
            z.attr,
            mfr(&z.mfr)
        ),
        Binding::Tuya { dp, .. } => format!("tuya dp {dp}"),
        Binding::Struct {
            cluster,
            attr,
            mfr: m,
            tag,
            ..
        } => format!(
            "struct ep {ep} 0x{cluster:04X}/0x{attr:04X}{} tag {tag}",
            mfr(m)
        ),
        Binding::Gp(crate::model::GpBinding::Report { cluster, attr, .. }) => {
            format!("gp report 0x{cluster:04X}/0x{attr:04X}")
        }
        Binding::Gp(crate::model::GpBinding::Cmd(c)) => format!("gp command 0x{c:02X}"),
        Binding::Hub { .. } => "hub option".into(),
        Binding::IasWarning => format!("ias warning ep {ep}"),
        Binding::DeviceField(f) => format!(
            "device {}",
            serde_json::to_value(f)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
        ),
    }
}

fn uids_of<T: ZigbeeTransport>(hub: &Hub<T>, dev: &str) -> Vec<String> {
    hub.device(dev)
        .map(|x| {
            x.entities
                .iter()
                .filter(|e| !e.orphaned)
                .map(|e| e.uid(&x.id))
                .collect()
        })
        .unwrap_or_default()
}

impl ApiServer {
    /// A server for hub `hub_name` accepting `token`.
    pub fn new(hub_name: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            hub_name: hub_name.into(),
            token: token.into(),
            sessions: VecMap::new(),
            next_session: 1,
            seq: 0,
            info: serde_json::Map::new(),
            link: None,
        }
    }

    /// The hub's link button as `auth_required` announces it (API 1.12:
    /// `press`, `window_s`; `hub/link/start`, which the application
    /// answers), or none.
    pub fn set_link(&mut self, link: Option<J>) {
        self.link = link;
    }

    /// A new connection; returns its ID and the `auth_required` frame.
    pub fn connect(&mut self) -> (SessionId, String) {
        let id = self.next_session;
        (id, self.connect_as(id))
    }

    /// A new connection under an ID the caller allocated (unique, e.g. from
    /// a counter shared with the transport thread, so that thread never
    /// waits for the API's); returns the `auth_required` frame.
    pub fn connect_as(&mut self, id: SessionId) -> String {
        self.next_session = self.next_session.max(id + 1);
        self.sessions.insert(id, Session::default());
        ServerMessage::AuthRequired {
            hub: self.hub_name.clone(),
            api_version: API_VERSION.into(),
            link: self.link.clone(),
        }
        .to_text()
    }

    /// A closed connection.
    pub fn disconnect(&mut self, s: SessionId) {
        self.sessions.remove(&s);
    }

    /// Sets a field of the `hub/info` result (`null` removes it); whether
    /// it changed.
    pub fn set_info(&mut self, key: &str, value: J) -> bool {
        if self.info.get(key).unwrap_or(&J::Null) == &value {
            return false;
        }
        if value.is_null() {
            self.info.remove(key);
        } else {
            self.info.insert(key.into(), value);
        }
        true
    }

    /// The current event sequence number.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Whether session `s` has authenticated (requests the application
    /// answers itself, e.g. network maintenance, need it too).
    pub fn is_authed(&self, s: SessionId) -> bool {
        self.sessions.get(&s).is_some_and(|x| x.authed)
    }

    /// The API token new connections must present.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Replaces the token (rotation); sessions already authenticated stay.
    pub fn set_token(&mut self, token: impl Into<String>) {
        self.token = token.into();
    }

    /// Handles one text frame; returns the frames to send back.
    pub fn handle_text<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        text: &str,
        now: Millis,
    ) -> Vec<String> {
        self.handle_text_ext(hub, s, text, now, None)
    }

    /// [`handle_text`](Self::handle_text) with requests an
    /// [`ApiExtension`] serves.
    pub fn handle_text_ext<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        text: &str,
        now: Millis,
        ext: Option<&mut dyn ApiExtension<T>>,
    ) -> Vec<String> {
        self.handle_text_frames(hub, s, text, now, ext)
            .into_iter()
            .map(|f| f.render(hub, now))
            .collect()
    }

    /// [`handle_text_ext`](Self::handle_text_ext) with a subscription
    /// snapshot left to the caller to render ([`Frame::Snapshot`]).
    pub fn handle_text_frames<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        text: &str,
        now: Millis,
        ext: Option<&mut dyn ApiExtension<T>>,
    ) -> Vec<Frame> {
        let Some(sess) = self.sessions.get_mut(&s) else {
            return Vec::new();
        };
        if !sess.authed {
            return match serde_json::from_slice::<Auth>(text.as_bytes()) {
                Ok(a) if a.token == self.token => {
                    sess.authed = true;
                    one(ServerMessage::AuthOk {
                        hub: self.hub_name.clone(),
                        api_version: API_VERSION.into(),
                        zdef_versions: vec![1],
                        features: hub.features.iter().map(|f| f.to_string()).collect(),
                    })
                }
                _ => one(ServerMessage::AuthInvalid {
                    message: "unauthorized".into(),
                }),
            };
        }
        // An extension may take a request from its text (uploads: no copy
        // of the payload in a `Value`).
        let mut ext = ext;
        if let Some(ext) = ext.as_deref_mut()
            && let Some((id, r)) = ext.request_text(hub, text, now)
        {
            return one(match r {
                Ok(v) => ServerMessage::ok(id, v),
                Err(e) => ServerMessage::err(id, e),
            });
        }
        match Head::parse(text) {
            Ok(head) => self.handle_head(hub, s, head, now, ext),
            Err(m) => one(m),
        }
    }

    /// A request of an authenticated session, parsed once ([`Head`]):
    /// groups, scenes and bindings (14.9) from its object, an
    /// [`ApiExtension`]'s (`catalog/*`, `definitions/fetch`), the others
    /// typed from its fields ([`Request::from_fields`]). A subscription
    /// snapshot is left to the caller to render ([`Frame::Snapshot`]).
    pub fn handle_head<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        head: Head,
        now: Millis,
        ext: Option<&mut dyn ApiExtension<T>>,
    ) -> Vec<Frame> {
        if !self.is_authed(s) {
            return Vec::new();
        }
        let Head { id, ty, v } = head;
        if ty.starts_with("groups/") || ty.starts_with("scenes/") || ty.starts_with("bindings/") {
            let list = match ty.as_str() {
                "groups/list" => Some(snapshot::List::Groups),
                "groups/endpoints" => Some(snapshot::List::Endpoints),
                "bindings/list" => Some(snapshot::List::Bindings(
                    v["device"].as_str().map(String::from),
                )),
                _ => None,
            };
            if let Some(list) = list {
                return vec![Frame::Snapshot(SnapshotStream::result(hub, id, list))];
            }
            hub.deferred = None;
            let r = hub.zg_request(&ty, &v, now);
            return self
                .answer(hub, s, id, r)
                .map(|m| Frame::Text(m.into_text()))
                .into_iter()
                .collect();
        }
        if let Some(ext) = ext
            && (ty.starts_with("catalog/") || ty == "definitions/fetch")
            && let Some(r) = ext.request(hub, &ty, &v, now)
        {
            return one(match r {
                Ok(v) => ServerMessage::ok(id, v),
                Err(e) => ServerMessage::err(id, e),
            });
        }
        let J::Object(m) = v else {
            unreachable!("a Head is an object")
        };
        match Request::from_fields(m) {
            Ok(request) => self.handle_frames(hub, s, Envelope { id, request }, now),
            Err(e) => one(ServerMessage::err(id, ApiError::new("invalid_format", e))),
        }
    }

    /// Handles one typed request.
    pub fn handle<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        env: Envelope,
        now: Millis,
    ) -> Vec<ServerMessage> {
        if let Request::Subscribe { topics } = &env.request {
            return match self.subscribe(hub, s, env.id, topics) {
                Ok((ok, snap)) => vec![ok, ServerMessage::Text(snap.render(hub, now))],
                Err(e) => vec![e],
            };
        }
        if let Some(list) = list_of(hub, &env.request) {
            let text = SnapshotStream::result(hub, env.id, list).render(hub, now);
            return vec![ServerMessage::Text(text)];
        }
        self.request(hub, s, env, now)
    }

    fn handle_frames<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        env: Envelope,
        now: Millis,
    ) -> Vec<Frame> {
        if let Request::Subscribe { topics } = &env.request {
            return match self.subscribe(hub, s, env.id, topics) {
                Ok((ok, snap)) => vec![Frame::Text(ok.into_text()), Frame::Snapshot(snap)],
                Err(e) => one(e),
            };
        }
        // The lists go piece by piece too: no list of every record in RAM.
        if let Some(list) = list_of(hub, &env.request) {
            return vec![Frame::Snapshot(SnapshotStream::result(hub, env.id, list))];
        }
        self.request(hub, s, env, now)
            .into_iter()
            .map(|m| Frame::Text(m.into_text()))
            .collect()
    }

    /// A subscription: its result and snapshot, then deltas with increasing
    /// seq (14.1).
    fn subscribe<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        id: u64,
        topics: &[String],
    ) -> Result<(ServerMessage, SnapshotStream), ServerMessage> {
        #[cfg(not(feature = "advanced"))]
        if topics.iter().any(|topic| topic == "frames") {
            return Err(ServerMessage::err(
                id,
                ApiError::new("unsupported", "frame tracing requires an advanced image"),
            ));
        }
        let bad: Vec<&String> = topics
            .iter()
            .filter(|t| !TOPICS.contains(&t.as_str()))
            .collect();
        if !bad.is_empty() {
            return Err(ServerMessage::err(
                id,
                ApiError::new("invalid_value", format!("unknown topics {bad:?}")),
            ));
        }
        if let Some(sess) = self.sessions.get_mut(&s) {
            if sess.subs.len() >= MAX_SUBSCRIPTIONS && !sess.subs.contains_key(&id) {
                return Err(ServerMessage::err(
                    id,
                    ApiError::new(
                        "no_space",
                        format!(
                            "at most {MAX_SUBSCRIPTIONS} subscriptions a connection: unsubscribe one, or subscribe with its id"
                        ),
                    ),
                ));
            }
            sess.subs.insert(id, topics.iter().cloned().collect());
            sess.waiting.remove(&id);
        }
        #[cfg(feature = "advanced")]
        {
            // A read can follow the subscription before the next event pump.
            hub.frame_tap = self.heard("frames", To::All);
        }
        Ok((
            ServerMessage::ok(id, json!({"seq": self.seq})),
            SnapshotStream::new(hub, topics, id, self.seq),
        ))
    }

    /// The snapshot of subscription `id` of session `s` begins later
    /// ([`Self::begin`]): it gets no events until then, the snapshot will
    /// have them.
    pub fn postpone(&mut self, s: SessionId, id: u64) {
        if let Some(sess) = self.sessions.get_mut(&s)
            && sess.subs.contains_key(&id)
        {
            sess.waiting.insert(id);
        }
    }

    /// The snapshot of a [`postpone`](Self::postpone)d subscription, as of
    /// now; `None` when it was ended or replaced meanwhile.
    pub fn begin<T: ZigbeeTransport>(
        &mut self,
        hub: &Hub<T>,
        s: SessionId,
        id: u64,
    ) -> Option<SnapshotStream> {
        let sess = self.sessions.get_mut(&s)?;
        if !sess.waiting.remove(&id) {
            return None;
        }
        let topics: Vec<String> = sess.subs.get(&id)?.iter().cloned().collect();
        Some(SnapshotStream::new(hub, &topics, id, self.seq))
    }

    /// Session `s` does not take what it is sent as fast as it comes: from
    /// now on it gets no `entity_state`, `device_updated`, `group_updated`
    /// and `bindings_updated` but those of [`Self::owed`], at its own pace.
    /// A message for each would pile up (a member that wakes changes every
    /// group it is in);
    /// other events (a button press, a new device) still go to it.
    pub fn hold(&mut self, s: SessionId) {
        if let Some(sess) = self.sessions.get_mut(&s) {
            sess.owed.get_or_insert_default();
        }
    }

    /// Whether session `s` is [held](Self::hold).
    pub fn is_held(&self, s: SessionId) -> bool {
        self.sessions.get(&s).is_some_and(|x| x.owed.is_some())
    }

    /// The next event held for session `s`: a frame for each of its
    /// subscriptions, none when what it was about is gone. `None`: it has
    /// caught up and gets events as they come again.
    pub fn owed<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
    ) -> Option<Vec<String>> {
        let mut frames = Vec::new();
        self.owed_to(hub, s, &mut |_, frame| {
            frames.push(frame);
            true
        })?
        .then_some(frames)
    }

    /// [`Self::owed`] one frame at a time. `Some(false)` means that a
    /// frame could not be allocated or sent: reconnect for a fresh snapshot.
    pub fn owed_to<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        send: &mut dyn FnMut(SessionId, String) -> bool,
    ) -> Option<bool> {
        let sess = self.sessions.get_mut(&s)?;
        let owed = sess.owed.as_mut()?;
        // A device's record before its entities' states.
        let next = if let Some(id) = owed.devices.pop_front() {
            Some(HubEvent::DeviceUpdated(id))
        } else if let Some(uid) = owed.states.pop_front() {
            hub.state_now(&uid)
        } else if let Some(id) = owed.groups.pop_front() {
            Some(HubEvent::GroupUpdated(id))
        } else if let Some(device) = owed.bindings.pop_front() {
            Some(HubEvent::BindingsUpdated(device))
        } else {
            sess.owed = None;
            return None;
        };
        let mut out = Outlet {
            send,
            refused: Vec::new(),
        };
        if let Some(ev) = next {
            self.tell(hub, ev, To::One(s), &mut out);
        }
        Some(out.refused.is_empty())
    }

    /// Notes what `ev` changes for the held sessions. Whether the others
    /// are all it goes to.
    fn note_owed(&mut self, ev: &HubEvent) -> bool {
        let slow = |topic: &'static str| {
            move |s: &&mut Session| s.subs.values().any(|t| t.contains(topic))
        };
        let held = self.sessions.values_mut();
        fn once(list: &mut VecDeque<String>, id: &str) {
            if !list.iter().any(|x| x == id) {
                list.push_back(id.to_string());
            }
        }
        let group;
        match ev {
            HubEvent::EntityState(_) | HubEvent::GroupState(_) => {
                let uid = match ev {
                    HubEvent::EntityState(s) => s.get("uid").and_then(J::as_str),
                    HubEvent::GroupState(g) => {
                        group = g.uid();
                        Some(group.as_str())
                    }
                    _ => None,
                };
                let Some(uid) = uid else {
                    return false;
                };
                for o in held
                    .filter(slow("entities"))
                    .filter_map(|s| s.owed.as_mut())
                {
                    once(&mut o.states, uid);
                }
                true
            }
            HubEvent::DeviceUpdated(id) => {
                for o in held.filter(slow("devices")).filter_map(|s| s.owed.as_mut()) {
                    once(&mut o.devices, id);
                }
                true
            }
            HubEvent::GroupUpdated(id) => {
                for o in held.filter(slow("groups")).filter_map(|s| s.owed.as_mut()) {
                    if !o.groups.contains(id) {
                        o.groups.push_back(*id);
                    }
                }
                true
            }
            HubEvent::BindingsUpdated(id) => {
                for o in held.filter(slow("groups")).filter_map(|s| s.owed.as_mut()) {
                    once(&mut o.bindings, id);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether anyone of `to` listens to `topic`.
    fn heard(&self, topic: &str, to: To) -> bool {
        self.sessions
            .iter()
            .any(|(sid, s)| to.has(*sid, s) && s.subs.values().any(|t| t.contains(topic)))
    }

    fn request<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        env: Envelope,
        now: Millis,
    ) -> Vec<ServerMessage> {
        let id = env.id;
        if let Request::Unsubscribe { subscription } = env.request {
            let found = self.sessions.get_mut(&s).is_some_and(|x| {
                x.waiting.remove(&subscription);
                x.subs.remove(&subscription).is_some()
            });
            #[cfg(feature = "advanced")]
            {
                hub.frame_tap = self.heard("frames", To::All);
            }
            return vec![if found {
                ServerMessage::ok(id, J::Null)
            } else {
                ServerMessage::err(id, ApiError::new("not_found", "no subscription"))
            }];
        }
        let console = match &env.request {
            Request::EntitiesCommand {
                uid,
                command,
                params,
            } => Some(hub.entity_command(uid, command, params, now)),
            #[cfg(feature = "advanced")]
            Request::TuyaSend(a) => Some(crate::console::parse_dps(a).and_then(|dps| {
                hub.tuya_send_dps(a["device"].as_str().unwrap_or_default(), &dps, now)
            })),
            #[cfg(feature = "advanced")]
            r => crate::console::request(r).map(|c| c.and_then(|c| hub.console(c, now))),
            #[cfg(not(feature = "advanced"))]
            _ => None,
        };
        if let Some(res) = console {
            return match res {
                Ok(ack) if ack.status == "ok" => {
                    vec![ServerMessage::ok(id, json!({"status": "ok"}))]
                }
                Ok(ack) => {
                    if let Some(sess) = self.sessions.get_mut(&s) {
                        sess.tickets.insert(ack.ticket, id);
                    }
                    if ack.status == "queued" {
                        vec![ServerMessage::ok(
                            id,
                            json!({"status": "queued", "ticket": ack.ticket}),
                        )]
                    } else {
                        Vec::new() // the result follows when the device confirms
                    }
                }
                Err(e) => vec![ServerMessage::err(id, e)],
            };
        }
        hub.deferred = None;
        let r = self.dispatch(hub, env.request, now);
        self.answer(hub, s, id, r).into_iter().collect()
    }

    /// The result of request `id`, or `None` when a control request
    /// decides it: its [`HubEvent::Answer`] follows as the deferred result.
    fn answer<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        id: u64,
        r: Result<J, ApiError>,
    ) -> Option<ServerMessage> {
        if let Some(ticket) = hub.take_deferred() {
            if let Some(sess) = self.sessions.get_mut(&s) {
                sess.tickets.insert(ticket, id);
            }
            return None;
        }
        Some(match r {
            Ok(r) => ServerMessage::ok(id, r),
            Err(e) => ServerMessage::err(id, e),
        })
    }

    /// The deferred result of request `id` of session `s` that a control
    /// request already decided (its [`HubEvent::Answer`] is still among
    /// the hub's events), taken now: for a caller that needs the result
    /// in place (the application's automations).
    pub fn take_result<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        s: SessionId,
        id: u64,
    ) -> Option<Result<J, ApiError>> {
        let tickets = &mut self.sessions.get_mut(&s)?.tickets;
        let i = hub.events.iter().position(
            |e| matches!(e, HubEvent::Answer { ticket, .. } if tickets.get(ticket) == Some(&id)),
        )?;
        let HubEvent::Answer { ticket, result } = hub.events.remove(i) else {
            return None;
        };
        tickets.remove(&ticket);
        Some(result)
    }

    fn dispatch<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        req: Request,
        now: Millis,
    ) -> Result<J, ApiError> {
        use Request as R;
        Ok(match req {
            // Answered before: `handle_frames`, `handle`.
            R::Subscribe { .. }
            | R::Unsubscribe { .. }
            | R::EntitiesCommand { .. }
            | R::DevicesList
            | R::EntitiesList { .. }
            | R::EntitiesStates { .. }
            | R::GpBindingsList { .. }
            | R::NetworkEvents
            | R::ReportingDefaultsGet => J::Null,
            R::ZclRead(_)
            | R::ZclWrite(_)
            | R::ZclConfigureReporting(_)
            | R::ZclReadReporting(_)
            | R::ZclDiscover(_)
            | R::ZclCommand(_)
            | R::TuyaSend(_) => {
                return Err(ApiError::new(
                    "unsupported",
                    "manual ZCL/Tuya commands require an advanced image",
                ));
            }
            R::HubInfo => {
                let mut r = json!({
                    "name": self.hub_name,
                    "api_version": API_VERSION,
                    "advanced": cfg!(feature = "advanced"),
                    "features": hub.features,
                    "seq": self.seq,
                    "devices": hub.devices().count(),
                    "entities": hub.devices().map(|d| d.entities.iter().filter(|e| !e.orphaned).count()).sum::<usize>(),
                });
                if let Some(o) = r.as_object_mut() {
                    o.extend(self.info.clone());
                }
                r
            }
            R::NetworkInfo => network_info(hub, now)
                .ok_or_else(|| ApiError::new("unsupported", "no network information"))?,
            R::PermitJoin {
                duration_s,
                target,
                include_gp,
                install_code_only,
            } => {
                let nwk = match target.as_deref() {
                    None | Some("all") => None,
                    Some(t) => Some(
                        hub.device(t)
                            .and_then(|d| d.nwk())
                            .ok_or_else(|| missing(t))?,
                    ),
                };
                hub.permit_join(duration_s, nwk, include_gp, install_code_only, now)?
            }
            R::DevicesGet { id } if id.starts_with("grp:") => {
                hub.zg_device_record(&id).ok_or_else(|| missing(&id))?
            }
            // Of a device there is: rendered piece by piece ([`list_of`]).
            R::DevicesGet { id } | R::DevicesDiagnostics { id } => return Err(missing(&id)),
            R::DevicesUpdate { id, name, disabled } => {
                let d = hub.device_mut(&id).ok_or_else(|| missing(&id))?;
                if let Some(n) = name {
                    d.user_name = Some(n);
                }
                if let Some(x) = disabled {
                    d.disabled = x;
                }
                let r = hub.device_record(&hub.devices[&id]);
                hub.emit(HubEvent::DeviceUpdated(id));
                r
            }
            R::DevicesRemove {
                id,
                force,
                cancel: false,
                ..
            } if id.starts_with("grp:") => {
                let g = u16::from_str_radix(id.get(4..8).unwrap_or(""), 16)
                    .map_err(|_| missing(&id))?;
                hub.group_delete(g, force, now)?;
                J::Null
            }
            R::DevicesRemove {
                id,
                force,
                wait,
                cancel,
            } => hub.remove_request(&id, force, wait, cancel, now)?,
            R::DevicesReinterview { id } => {
                hub.reinterview(&id, now)?;
                json!({"started": true})
            }
            R::DevicesReconfigure { id } => {
                hub.reconfigure(&id, now)?;
                let d = hub.device(&id).ok_or_else(|| missing(&id))?;
                json!({"configure_hash": d.k().configure_hash, "steps": d.diag.configure})
            }
            R::DevicesPinDefinition { id, definition } => {
                hub.pin_definition(&id, definition, now)?;
                json!({"layers": hub.device(&id).map(|d| d.resolution.layers.clone())})
            }
            R::EntitiesRefresh { uid } => {
                hub.refresh(&uid, now)?;
                J::Null
            }
            R::EntitiesUpdate {
                uid,
                name,
                enabled,
                value,
                report,
                part,
            } => {
                if let Some(r) = &report {
                    hub.set_entity_report(&uid, part.as_deref(), r, now)?;
                }
                hub.update_entity(&uid, name, enabled, value.as_ref(), now)?
            }
            R::EntitiesDelete { uid } => {
                hub.delete_entity(&uid)?;
                J::Null
            }
            R::EntitiesReporting { uid, device, read } => {
                hub.entity_reporting(uid.as_deref(), device.as_deref(), read, now)?
            }
            #[cfg(not(feature = "no-ias-ace"))]
            R::AlarmGet => hub.alarm_panel().record(now),
            #[cfg(not(feature = "no-ias-ace"))]
            R::AlarmSet { state, code } => hub.alarm_set(&state, code.as_deref(), now)?,
            #[cfg(not(feature = "no-ias-ace"))]
            R::AlarmConfig {
                enabled,
                code,
                arm_requires_code,
                exit_delay_s,
                entry_delay_s,
            } => {
                let mut v = serde_json::Map::new();
                if let Some(c) = code {
                    v.insert("code".into(), c);
                }
                for (k, x) in [
                    ("enabled", enabled),
                    ("arm_requires_code", arm_requires_code),
                ] {
                    if let Some(x) = x {
                        v.insert(k.into(), x.into());
                    }
                }
                for (k, x) in [
                    ("exit_delay_s", exit_delay_s),
                    ("entry_delay_s", entry_delay_s),
                ] {
                    if let Some(x) = x {
                        v.insert(k.into(), x.into());
                    }
                }
                hub.alarm_config(&J::Object(v), now)?
            }
            R::ReportingDefaultsSet { defaults } => hub.set_reporting_defaults(&defaults, now)?,
            R::DefinitionsValidate { cbor } => Self::validate(hub, &b64(&cbor)?),
            R::DefinitionsUpload {
                cbor,
                replace,
                source,
                source_format,
            } => {
                // With the compiled definition the request must still fit
                // the hub's 16 KiB WebSocket frame.
                if source.as_ref().is_some_and(|t| t.len() > 8 * 1024) {
                    return Err(ApiError::new("no_space", "source text above 8 KiB"));
                }
                let bytes = b64(&cbor)?;
                let d = crate::zdef_adapter::load_cbor(&bytes, LayerSource::User)
                    .map_err(|e| ApiError::new("verification_failed", e.0))?;
                if d.source == LayerSource::SelfDescription {
                    return Err(ApiError::new(
                        "invalid_value",
                        "fragments are device data, not uploads",
                    ));
                }
                if let Some(r) = replace.filter(|r| *r != d.id) {
                    hub.delete_user_definition(&r, now)?;
                }
                let before: VecMap<String, Vec<String>> = hub
                    .devices()
                    .map(|x| (x.id.clone(), uids_of(hub, &x.id)))
                    .collect();
                let id = d.id.clone();
                let matched = hub.upload_user_definition(d, now)?;
                match source {
                    Some(t) => {
                        let f = source_format.unwrap_or_else(|| "yaml".into());
                        hub.user_sources.insert(id.clone(), (f, t));
                    }
                    None => {
                        hub.user_sources.remove(&id);
                    }
                }
                let diffs: Vec<J> = matched
                    .iter()
                    .map(|dev| {
                        let now_uids = uids_of(hub, dev);
                        let old = before.get(dev).cloned().unwrap_or_default();
                        json!({
                            "device": dev,
                            "added": now_uids.iter().filter(|u| !old.contains(u)).collect::<Vec<_>>(),
                            "removed": old.iter().filter(|u| !now_uids.contains(u)).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                json!({"id": id, "matches": matched, "resolution": diffs})
            }
            R::DefinitionsDelete { id } => {
                hub.delete_user_definition(&id, now)?;
                J::Null
            }
            R::DefinitionsList {
                source,
                device,
                query,
                offset,
                limit,
            } => {
                let want = |src: LayerSource| {
                    source
                        .as_deref()
                        .is_none_or(|s| serde_json::to_value(src).ok().is_some_and(|v| v == s))
                };
                if let Some(dev) = &device {
                    // Candidates by index key, re-checked against the
                    // fingerprint (a bank is never listed whole).
                    let fp = hub
                        .device(dev)
                        .map(|x| x.k().fp.clone())
                        .ok_or_else(|| missing(dev))?;
                    let mut all = hub.catalog().candidates(&fp);
                    all.extend(hub.user_definitions().candidates(&fp));
                    return Ok(all
                        .into_iter()
                        .filter(|d| want(d.source))
                        .filter(|d| crate::resolve::score(d, &fp).is_some())
                        .map(|d| def_summary(&d))
                        .collect());
                }
                // User definitions first, then the catalog (built-in,
                // fetched, bank) page by page.
                let paged = offset.is_some() || limit.is_some() || query.is_some();
                let (offset, limit) = (offset.unwrap_or(0), limit.unwrap_or(200).min(500));
                let user: Vec<_> = hub.user_definitions().all();
                let (un, mut items) = if want(LayerSource::User) {
                    crate::resolve::list_defs(&user, offset, limit, query.as_deref())
                } else {
                    (0, Vec::new())
                };
                let mut total = un;
                let wants_catalog = [LayerSource::Catalog, LayerSource::Fetched]
                    .iter()
                    .any(|s| want(*s));
                if wants_catalog {
                    let (n, more) = hub.catalog().list(
                        offset.saturating_sub(un),
                        limit - items.len(),
                        query.as_deref(),
                    );
                    total += n;
                    items.extend(more.into_iter().filter(|d| want(d.source)));
                }
                let items: Vec<J> = items
                    .iter()
                    .map(|d| json!({"id": d.id, "revision": d.revision, "vendor": d.vendor, "model": d.model, "source": d.source}))
                    .collect();
                if paged {
                    json!({"total": total, "offset": offset, "items": items})
                } else {
                    J::Array(items)
                }
            }
            R::DefinitionsGet {
                id,
                content_hash,
                format,
            } => {
                let is = |d: &Definition| {
                    id.as_ref().is_some_and(|i| *i == d.id)
                        || content_hash.as_ref().is_some_and(|h| {
                            d.content_hash
                                .as_deref()
                                .is_some_and(|x| x.starts_with(h.as_str()))
                        })
                };
                let d = hub
                    .user_definitions()
                    .find(&is)
                    .or_else(|| hub.catalog().find(&is))
                    // A bank is searched by `id` only.
                    .or_else(|| id.as_deref().and_then(|i| hub.catalog().get(i)))
                    .ok_or_else(|| ApiError::new("not_found", "no such definition"))?;
                let mut r = def_summary(&d);
                if let Some((f, t)) = hub
                    .user_sources
                    .get(&d.id)
                    .filter(|_| d.source == LayerSource::User)
                {
                    r["source_format"] = f.clone().into();
                    r["source_text"] = t.clone().into();
                }
                if format.as_deref() == Some("json") {
                    r["entities"] = d
                        .entities
                        .iter()
                        .map(|e| json!({"key": e.key, "platform": e.platform, "device_class": e.device_class, "unit": e.unit, "parts": e.parts.iter().map(|p| p.0.clone()).collect::<Vec<_>>()}))
                        .collect();
                } else {
                    let bytes = d
                        .zdef
                        .as_ref()
                        .and_then(|z| z.encode().ok())
                        .ok_or_else(|| ApiError::new("unsupported", "no CBOR form"))?;
                    r["cbor"] = base64::engine::general_purpose::STANDARD
                        .encode(bytes)
                        .into();
                }
                r
            }
            R::DefinitionsPreview { device, cbor } => {
                let d = crate::zdef_adapter::load_cbor(&b64(&cbor)?, LayerSource::User)
                    .map_err(|e| ApiError::new("verification_failed", e.0))?;
                Self::preview(hub, &device, d)?
            }
            R::DefinitionsScaffold { device } => Self::scaffold(hub, &device)?,
            R::DefinitionsFetch { .. } => {
                return Err(ApiError::new(
                    "unsupported",
                    "on-demand fetch is done by the definition store (spec 9.3)",
                ));
            }
            R::CatalogStatus => json!({
                "definitions": hub.catalog().all().len(),
                "user_definitions": hub.user_definitions().all().len(),
                "features": hub.features,
            }),
            #[cfg(feature = "green-power")]
            R::GpCommissioningOpen {
                duration_s,
                involve_proxies,
                exit_on_first_pairing,
            } => {
                hub.gp_commissioning_open(duration_s, involve_proxies, exit_on_first_pairing, now)?;
                J::Null
            }
            #[cfg(feature = "green-power")]
            R::GpCommissioningClose => {
                hub.gp_commissioning_close(now)?;
                J::Null
            }
            #[cfg(feature = "green-power")]
            R::GpCommissioningStatus => hub.gp_commissioning_status(now),
            #[cfg(feature = "green-power")]
            R::GpDevicesList => hub
                .devices()
                .filter(|d| d.gp.is_some())
                .map(|d| {
                    let mut r = d.record();
                    if let Some(g) = d.ident().gp() {
                        let mut cmds = g.commands.clone();
                        cmds.extend(d.attrs.keys().filter_map(|(ep, c, a, _)| {
                            (ep == crate::gp::GP_ENDPOINT && c == crate::gp::generic::SEEN_COMMANDS)
                                .then_some(a as u8)
                        }));
                        hub_vecmap::sort::sort(&mut cmds);
                        cmds.dedup();
                        r["device_id"] = g.device_id.into();
                        r["commands"] = cmds.into();
                    }
                    if let Some(g) = &d.gp {
                        r["security_level"] = g.security_level.into();
                        r["frame_counter"] = g.frame_counter.into();
                        // The hub keeps no GPD key ([`GpState::sink`]).
                        let mut sink = serde_json::to_value(&g.sink).unwrap_or_default();
                        if let Some(o) = sink.as_object_mut() {
                            o.remove("key");
                        }
                        r["sink"] = sink;
                    }
                    r
                })
                .collect(),
            #[cfg(feature = "green-power")]
            R::GpDevicesRemove { id, send_remove } => {
                let gpd = match hub.device(&id).map(|d| d.kind.clone()) {
                    Some(DeviceKind::Gp { gpd_id }) => gpd_id,
                    _ => return Err(missing(&id)),
                };
                // The record goes once the Sink Table entry is gone.
                hub.gp_remove(gpd, send_remove, id, now)?
            }
            #[cfg(feature = "green-power")]
            R::GpConfig {
                security_level,
                communication_mode,
            } => hub.gp_set_config(security_level, communication_mode)?,
            #[cfg(feature = "green-power")]
            R::GpConfigGet => hub.gp_config(),
            #[cfg(feature = "green-power")]
            R::GpBindingsCreate(c) => hub.create_binding(c, now)?,
            #[cfg(feature = "green-power")]
            R::GpBindingsUpdate {
                binding_id,
                executor,
                action,
                trigger,
            } => hub.update_binding(binding_id, executor, action, trigger, now)?,
            #[cfg(feature = "green-power")]
            R::GpBindingsDelete { binding_id } => {
                hub.delete_binding(binding_id, now)?;
                J::Null
            }
            #[cfg(feature = "green-power")]
            R::GpBindingsVerify { binding_id } => {
                hub.verify_bindings(binding_id, now);
                J::Null
            }
            #[cfg(feature = "green-power")]
            R::GpTargetsCleanup { device } => {
                if hub.device(&device).and_then(|d| d.nwk()).is_none() {
                    return Err(missing(&device));
                }
                hub.cleanup_target(&device, now);
                J::Null
            }
            #[cfg(feature = "green-power")]
            R::GpTargetsProbe { device } => {
                if hub.device(&device).and_then(|d| d.nwk()).is_none() {
                    return Err(missing(&device));
                }
                match hub.gp.caps.get(&device).filter(|c| c.probed).cloned() {
                    Some(c) => serde_json::to_value(c).unwrap_or_default(),
                    None => {
                        hub.probe_target(&device, now);
                        json!({"probing": true})
                    }
                }
            }
        })
    }

    fn validate<T: ZigbeeTransport>(hub: &Hub<T>, bytes: &[u8]) -> J {
        match zdef::load(bytes, &crate::zdef_adapter::hub_features()) {
            Ok(zd) => match crate::zdef_adapter::adapt(
                zd,
                LayerSource::User,
                Some(format!("{}", zdef::ContentHash::of(bytes))),
            ) {
                Ok(d) => json!({
                    "ok": true,
                    "errors": [],
                    "warnings": [],
                    "requires": d.used_features(),
                    "content_hash": d.content_hash,
                    "size": bytes.len(),
                    "matches": hub.devices().filter(|x| crate::resolve::score(&d, &x.k().fp).is_some()).map(|x| x.id.clone()).collect::<Vec<_>>(),
                }),
                Err(e) => {
                    json!({"ok": false, "errors": [{"path": "", "message": e.0}], "warnings": [], "size": bytes.len()})
                }
            },
            Err(zdef::LoadError::Invalid(v)) => json!({
                "ok": false,
                "errors": v.iter().map(|e| {
                    let path = e.path.to_string();
                    let full = e.to_string();
                    let message = full.strip_prefix(&format!("{path}: ")).unwrap_or(&full).to_string();
                    json!({"path": path, "message": message})
                }).collect::<Vec<_>>(),
                "warnings": [],
                "size": bytes.len(),
            }),
            Err(e) => {
                json!({"ok": false, "errors": [{"path": "", "message": e.to_string()}], "warnings": [], "size": bytes.len()})
            }
        }
    }

    fn preview<T: ZigbeeTransport>(
        hub: &Hub<T>,
        device: &str,
        d: Definition,
    ) -> Result<J, ApiError> {
        let dev = hub.device(device).ok_or_else(|| missing(device))?;
        let k = dev.k();
        if crate::resolve::score(&d, &k.fp).is_none() {
            return Ok(json!({"matches": false}));
        }
        let mut user = MemoryCatalog::default();
        user.defs.extend(hub.user_definitions().all());
        user.insert(d);
        let fp = k.fp.clone();
        let view = dev.attrs_with(&k);
        let attrs = &view;
        let gen_zb = |power| {
            crate::generic::generic_entities(&fp, &crate::generic::GenericInput { attrs, power })
        };
        let gen_gp = |_| crate::gp::generic::gp_generic_entities(&fp, &dev.attrs);
        let generic: &dyn Fn(crate::model::PowerKind) -> Vec<crate::model::EntityDef> =
            if dev.gp.is_some() { &gen_gp } else { &gen_zb };
        let res = resolve(&ResolveInput {
            fp: &fp,
            generic,
            catalog: hub.catalog(),
            user: &user,
            self_description: dev.cold.schema.fragment.as_deref(),
            pinned: dev.cold.pinned.as_deref(),
            features: &hub.features,
        });
        let new: Vec<String> = res
            .entities
            .iter()
            .map(|e| format!("{}:{}:{}", dev.id, e.ep, e.def.key))
            .collect();
        let old: Vec<String> = dev
            .entities
            .iter()
            .filter(|e| !e.orphaned)
            .map(|e| e.uid(&dev.id))
            .collect();
        let changed: Vec<String> = res
            .entities
            .iter()
            .filter_map(|r| {
                let uid = format!("{}:{}:{}", dev.id, r.ep, r.def.key);
                let cur = dev
                    .entities
                    .iter()
                    .find(|e| e.is(&dev.id, &uid) && !e.orphaned)?;
                let mut probe = cur.clone();
                probe.r = r.clone();
                (probe.record(&dev.id) != cur.record(&dev.id)).then_some(uid)
            })
            .collect();
        Ok(json!({
            "matches": true,
            "layers": res.layers,
            "added": new.iter().filter(|u| !old.contains(u)).collect::<Vec<_>>(),
            "changed": changed,
            "removed": old.iter().filter(|u| !new.contains(u)).collect::<Vec<_>>(),
        }))
    }

    fn scaffold<T: ZigbeeTransport>(hub: &Hub<T>, device: &str) -> Result<J, ApiError> {
        let d = hub.device(device).ok_or_else(|| missing(device))?;
        let k = d.k();
        let fp = &k.fp;
        let mut clause = json!({});
        if let Some(m) = &fp.model_id {
            clause["model"] = m.clone().into();
        }
        if let Some(m) = &fp.manufacturer_name {
            clause["manufacturer"] = m.clone().into();
        }
        if let Some(g) = &fp.gp {
            clause = json!({"gp": {"device_id": g.device_id, "manufacturer_id": g.manufacturer_id, "model_id": g.model_id}});
        }
        let view = d.attrs_with(&k);
        Ok(json!({
            "identity": {"manufacturer": fp.manufacturer_name, "model": fp.model_id, "mfr_code": fp.mfr_code, "sw_build": fp.sw_build_id},
            "match": [clause],
            "attributes": view.iter().filter(|(_, e)| e.value.is_some()).map(|((ep, c, a, m), e)| json!({
                "ep": ep, "cluster": format!("0x{c:04X}"), "attr": format!("0x{a:04X}"), "mfr": m.map(|m| format!("0x{m:04X}")), "value": format!("{:?}", crate::zcl::types::DebugOpt(e.value)),
            })).collect::<Vec<_>>(),
            "tuya_dps": d.diag.more.tuya_dps.iter().map(|(dp, (t, hex, _))| json!({"dp": dp, "type": t, "data": hex})).collect::<Vec<_>>(),
            "generic_entities": d.entities.iter().filter(|e| e.r.source == LayerSource::Generic && !matches!(e.r.def.value.binding, Binding::DeviceField(_))).map(|e| json!({"key": e.r.def.key, "platform": e.r.def.platform, "ep": e.r.ep})).collect::<Vec<_>>(),
        }))
    }

    /// Drains the hub's events into frames: deltas for subscribers (with
    /// increasing `seq`) and deferred command results.
    pub fn pump<T: ZigbeeTransport>(&mut self, hub: &mut Hub<T>) -> Vec<(SessionId, String)> {
        let events = hub.drain_events();
        self.pump_events(hub, events)
    }

    /// [`pump`](Self::pump) for events the caller drained itself (so that
    /// it can also act on them, e.g. persist changed devices).
    pub fn pump_events<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        events: Vec<HubEvent>,
    ) -> Vec<(SessionId, String)> {
        let mut out = Vec::new();
        self.pump_to(hub, events, &mut |sid, frame| {
            out.push((sid, frame));
            true
        });
        out
    }

    /// [`pump_events`](Self::pump_events), each frame given to `send` as it
    /// is made (no two at once in memory). `false`: the session takes no
    /// more, no further frame is made for it; those sessions.
    pub fn pump_to<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        events: Vec<HubEvent>,
        send: &mut dyn FnMut(SessionId, String) -> bool,
    ) -> Vec<SessionId> {
        #[cfg(feature = "advanced")]
        {
            // A listener may have disconnected.
            hub.frame_tap = self.heard("frames", To::All);
        }
        let mut out = Outlet {
            send,
            refused: Vec::new(),
        };
        for ev in events {
            match ev {
                HubEvent::CommandResult { ticket, result } => {
                    self.deliver(ticket, result.map(|_| json!({"status": "ok"})), &mut out);
                }
                HubEvent::Answer { ticket, result } => self.deliver(ticket, result, &mut out),
                #[cfg(feature = "advanced")]
                HubEvent::ConsoleResult { ticket, result } => {
                    self.deliver(ticket, result, &mut out);
                }
                ev => {
                    let to = if self.note_owed(&ev) {
                        To::Prompt
                    } else {
                        To::All
                    };
                    self.tell(hub, ev, to, &mut out);
                }
            }
        }
        out.refused
    }

    /// Event `ev` to the sessions of `to`.
    fn tell<T: ZigbeeTransport>(
        &mut self,
        hub: &mut Hub<T>,
        ev: HubEvent,
        to: To,
        out: &mut Outlet,
    ) {
        {
            let topic = match &ev {
                HubEvent::EntityState(_) | HubEvent::GroupState(_) => Some("entities"),
                HubEvent::DeviceUpdated(_) => Some("devices"),
                HubEvent::GroupUpdated(_) | HubEvent::BindingsUpdated(_) => Some("groups"),
                HubEvent::GpBinding(_) => Some("gp"),
                _ => None,
            };
            // Nobody to make it for.
            if topic.is_some_and(|t| !self.heard(t, to)) {
                self.seq += u64::from(!matches!(to, To::One(_)));
                return;
            }
            let (topic, body) = match ev {
                HubEvent::DeviceAdded(id) => {
                    let Some(r) = told(hub, &id) else { return };
                    ("devices", record_event("device_added", "device", r))
                }
                HubEvent::DeviceUpdated(id) => {
                    let Some(r) = told(hub, &id) else { return };
                    ("devices", record_event("device_updated", "device", r))
                }
                HubEvent::DeviceRemoved(id, reason) => {
                    let mut body = json!({"topic": "device_removed", "id": id});
                    if let Some(r) = reason {
                        body["reason"] = r.into();
                    }
                    ("devices", body)
                }
                HubEvent::InterviewProgress { device, step } => (
                    "devices",
                    json!({"topic": "interview_progress", "device": device, "step": step}),
                ),
                HubEvent::ResolutionChanged {
                    device,
                    added,
                    orphaned,
                    removed,
                } => (
                    "devices",
                    json!({"topic": "resolution_changed", "device": device, "added": added, "orphaned": orphaned, "removed": removed, "layers": hub.device(&device).map(|d| d.resolution.layers.clone())}),
                ),
                HubEvent::EntityAdded(uid) => {
                    let Some(r) = told_entity(hub, &uid) else {
                        return;
                    };
                    ("entities", record_event("entity_added", "entity", r))
                }
                HubEvent::EntityUpdated(uid) => {
                    let Some(r) = told_entity(hub, &uid) else {
                        return;
                    };
                    ("entities", record_event("entity_updated", "entity", r))
                }
                HubEvent::EntityRemoved(uid) => {
                    ("entities", json!({"topic": "entity_removed", "uid": uid}))
                }
                HubEvent::EntityState(s) => ("entities", state_body(s)),
                HubEvent::GroupState(g) => ("entities", state_body(g.message())),
                HubEvent::EntityReporting(mut b) => {
                    b["topic"] = "entity_reporting".into();
                    ("entities", b)
                }
                HubEvent::EntityEvent {
                    uid,
                    event_type,
                    attributes,
                    time,
                    ..
                } => (
                    "events",
                    json!({"topic": "entity_event", "uid": uid, "event_type": event_type, "attributes": attributes, "time": time}),
                ),
                HubEvent::Network(mut body) => {
                    if !body.is_object() {
                        body = json!({"body": body});
                    }
                    if body.get("topic").is_none() {
                        body["topic"] = "network".into();
                    }
                    ("network", body)
                }
                HubEvent::GroupUpdated(id) => {
                    #[derive(serde::Serialize)]
                    struct Updated<G> {
                        group: G,
                        topic: &'static str,
                    }
                    // Gone since: `group_removed` follows.
                    let text = hub.zg_group_item(id).map(|group| {
                        let topic = "group_updated";
                        text_of(&Updated { group, topic })
                    });
                    if let Some(text) = text.and_then(|t| String::from_utf8(t).ok()) {
                        self.publish_to("groups", &text, to, out);
                    }
                    return;
                }
                HubEvent::BindingsUpdated(device) => {
                    let mut text = match hub.zg_binding_item(&device) {
                        Some(b) => text_of(&b),
                        None => text_of(&json!({"device": device, "table": [], "pending": []})),
                    };
                    text.pop();
                    text.extend_from_slice(b",\"topic\":\"bindings_updated\"}");
                    if let Ok(text) = String::from_utf8(text) {
                        self.publish_to("groups", &text, to, out);
                    }
                    return;
                }
                HubEvent::Groups { kind, mut body } => {
                    body["topic"] = kind.into();
                    ("groups", body)
                }
                HubEvent::App { topic, body } => (topic, body),
                HubEvent::AppText { topic, text } => {
                    self.publish_to(topic, &text, to, out);
                    return;
                }
                HubEvent::GpBinding(id) => {
                    // Gone since: its `removed` follows.
                    let Some(mut body) = hub.gp_binding_item(id) else {
                        return;
                    };
                    body["topic"] = "gp/binding".into();
                    ("gp", body)
                }
                HubEvent::Gp { kind, mut body } => {
                    if let Some(o) = body.as_object_mut() {
                        o.insert("topic".into(), kind.into());
                    } else {
                        body = json!({"topic": kind, "body": body});
                    }
                    ("gp", body)
                }
                HubEvent::CommandResult { .. } | HubEvent::Answer { .. } => return,
                #[cfg(feature = "advanced")]
                HubEvent::ConsoleResult { .. } => return,
                #[cfg(feature = "advanced")]
                HubEvent::Frame(body) => ("frames", body),
            };
            // Keep one record, not a copy of its JSON tree and a growing
            // text buffer. Only the final frame needs a contiguous block.
            let mut frame = ServerMessage::Event {
                id: 0,
                seq: 0,
                event: body,
            };
            self.publish_with(topic, to, out, &mut |sub, sequence| {
                if let ServerMessage::Event { id, seq, .. } = &mut frame {
                    *id = sub;
                    *seq = sequence;
                }
                frame.try_to_text()
            });
        }
    }

    /// The deferred result of a ticket to the request that started it.
    #[inline(never)]
    fn deliver(&mut self, ticket: u64, result: Result<J, ApiError>, out: &mut Outlet) {
        for (sid, sess) in &mut self.sessions {
            if let Some(rid) = sess.tickets.remove(&ticket) {
                let m = match result {
                    Ok(r) => ServerMessage::ok(rid, r),
                    Err(e) => ServerMessage::err(rid, e),
                };
                out.give(*sid, m.to_text());
                return;
            }
        }
    }

    /// An event on `topic` for its subscribers (next `seq`), e.g. from a
    /// service outside the engine (catalog updates).
    pub fn publish(&mut self, topic: &str, body: J) -> Vec<(SessionId, String)> {
        self.publish_text(topic, &body.to_string())
    }

    /// [`Self::publish`] with the body as JSON text: serialized once, not
    /// a `Value` copy per subscriber.
    pub fn publish_text(&mut self, topic: &str, body: &str) -> Vec<(SessionId, String)> {
        let mut out = Vec::new();
        let mut outlet = Outlet {
            send: &mut |sid, frame| {
                out.push((sid, frame));
                true
            },
            refused: Vec::new(),
        };
        self.publish_to(topic, body, To::All, &mut outlet);
        out
    }

    fn publish_to(&mut self, topic: &str, body: &str, to: To, out: &mut Outlet) {
        self.publish_with(topic, to, out, &mut |sub, seq| {
            use std::fmt::Write as _;
            let mut t = String::new();
            // Fixed punctuation and two decimal u64s.
            t.try_reserve_exact(body.len() + 84).ok()?;
            write!(
                t,
                r#"{{"type":"event","id":{sub},"seq":{seq},"event":{body}}}"#
            )
            .ok()?;
            Some(t)
        });
    }

    fn publish_with(
        &mut self,
        topic: &str,
        to: To,
        out: &mut Outlet,
        frame: &mut dyn FnMut(u64, u64) -> Option<String>,
    ) {
        self.seq += 1;
        for (sid, sess) in self.sessions.iter().filter(|(sid, s)| to.has(**sid, s)) {
            for (sub, topics) in &sess.subs {
                if topics.contains(topic)
                    && !sess.waiting.contains(sub)
                    && !out.refused.contains(sid)
                {
                    match frame(*sub, self.seq) {
                        Some(t) => out.give(*sid, t),
                        None => out.refused.push(*sid),
                    }
                }
            }
        }
    }
}

impl To {
    fn has(self, sid: SessionId, s: &Session) -> bool {
        match self {
            To::All => true,
            To::Prompt => s.owed.is_none(),
            To::One(x) => x == sid,
        }
    }
}

// `json!` on an existing Value serializes it into a second map (#558).
fn record_event(topic: &str, key: &str, record: J) -> J {
    let mut body = json!({"topic": topic});
    body[key] = record;
    body
}

/// The body of an `entity_state` event.
fn state_body(mut s: J) -> J {
    if let Some(o) = s.as_object_mut() {
        o.remove("pushed");
        o.remove("seen");
    }
    s["topic"] = "entity_state".into();
    s
}

/// Where [`ApiServer::pump_to`]'s frames go.
struct Outlet<'a> {
    send: &'a mut dyn FnMut(SessionId, String) -> bool,
    refused: Vec<SessionId>,
}

impl Outlet<'_> {
    fn give(&mut self, sid: SessionId, frame: String) {
        if !self.refused.contains(&sid) && !(self.send)(sid, frame) {
            self.refused.push(sid);
        }
    }
}

/// The record an event about device (or group device) `id` carries; `None`
/// once it is gone: `device_removed` follows.
fn told<T: ZigbeeTransport>(hub: &Hub<T>, id: &str) -> Option<J> {
    match hub.device(id) {
        Some(d) => Some(hub.device_record(d)),
        None => hub.zg_device_record(id),
    }
}

/// The same for an entity.
fn told_entity<T: ZigbeeTransport>(hub: &Hub<T>, uid: &str) -> Option<J> {
    match hub.entity(uid) {
        Some((d, e)) => Some(e.record(&d.id)),
        None => hub.zg_entity_record(uid),
    }
}

/// Requests served outside the engine (the application's catalog store:
/// `catalog/*`, `definitions/fetch`): asked for those types; `None` = not
/// handled here.
pub trait ApiExtension<T: ZigbeeTransport> {
    /// Handles request `kind`; `req` is the whole request object.
    fn request(
        &mut self,
        hub: &mut Hub<T>,
        kind: &str,
        req: &J,
        now: Millis,
    ) -> Option<Result<J, ApiError>>;

    /// Handles a request from its text before any parsing (a bulk upload,
    /// [`Head::bulk`]; `None`: not this extension's, or not handled this
    /// way); returns the request id and the result.
    fn request_text(
        &mut self,
        _hub: &mut Hub<T>,
        _text: &str,
        _now: Millis,
    ) -> Option<(u64, Result<J, ApiError>)> {
        None
    }
}

/// The host core's facts plus `time`, the hub's clock (s, the time base of
/// `last_seen` and state timestamps), so a client can show relative times
/// even before the hub has synchronised its clock; once it has, `time` is
/// Unix time and `time_utc` repeats it (null before), `time_synced` says
/// which.
pub(crate) fn network_info<T: ZigbeeTransport>(hub: &mut Hub<T>, now: Millis) -> Option<J> {
    let mut v = hub.transport.network_info()?;
    if let Some(o) = v.as_object_mut() {
        let t = crate::device::ts(now);
        let synced = crate::device::time_synced();
        o.insert("time".into(), t.into());
        o.insert("time_utc".into(), if synced { t.into() } else { J::Null });
        o.insert("time_synced".into(), synced.into());
    }
    Some(v)
}

#[cfg(all(test, feature = "green-power"))]
mod tests;
