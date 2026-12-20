//! The coordinator's manufacturer code while devices join
//! (`docs/coordinator-boundary.md` §2.8): data-driven join workarounds.
//!
//! Some devices read their coordinator's node descriptor (`Node_Desc_req`)
//! while they join and expect their vendor's manufacturer code; answered
//! another, they leave again or never report (LUMI/Aqara: `0x115F`). The
//! request comes before the hub knows the model, so the trigger is the
//! joiner's IEEE address: [`Rule`]s map IEEE prefixes (an OUI, a longer
//! prefix or one address) to codes. Sources, merged per prefix with the
//! later one winning: built-in ([`builtin`]) < catalog (the record
//! `hub/join-workarounds`, `zdef::joinrule`) < the operator's (the host
//! store, at most [`MAX_USER_RULES`]). A joiner takes the rule of its
//! longest matching prefix (a disabled one: none); without a rule, the code
//! its resolved definition declares (`x-join-mfr-code`: a known device
//! that rejoins).
//!
//! As zigbee-herdsman's ember adapter: while joining is open each join sets
//! the joiner's code, or the normal one when it has none; when joining
//! closes the normal code goes back, except while a device that took a
//! code is still interviewed (one hold per device: [`MARGIN_MS`] after its
//! interview completed, at most [`MAX_HOLD_MS`] after its join). `fixed`
//! keeps one code always; `enabled: false` keeps the normal one.
//!
//! The NCP keeps the code in RAM: every new NCP session (an NCP reset, a
//! hub restart) gets the code the hub wants then.

use hub_coord::{BackendKind, Capabilities, CoordError, RequestId, Terminal};
use hub_devices::device::Millis;
use serde_json::Value as J;

use crate::jw::Jw;
pub use zdef::joinrule::IeeePrefix;
use zdef::joinrule::JoinRule;

/// LUMI United Technology's manufacturer code.
pub const LUMI: u16 = 0x115F;

/// Host store key of the operator's settings ([`Settings::record`]),
/// hub-scoped.
pub const KEY: &str = "cfg/mfr_code";

/// The operator's rules at most (a few hundred bytes in the store).
pub const MAX_USER_RULES: usize = 16;
/// The catalog's rules at most.
pub const MAX_CATALOG_RULES: usize = zdef::joinrule::MAX_RULES;

/// The code stays this long after a held device's interview completed.
pub const MARGIN_MS: Millis = 30_000;
/// The longest a device holds a code.
pub const MAX_HOLD_MS: Millis = 300_000;
/// A request that failed (no session, a link error) is sent again after.
pub const RETRY_MS: Millis = 5_000;
/// A held device whose interview is complete this long after its join (a
/// known device that rejoined: not interviewed again) is taken as
/// interviewed ([`MfrCode::settling`]).
pub const SETTLE_MS: Millis = 10_000;

/// Where a rule comes from (lowest first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// This firmware's ([`builtin`]).
    Builtin,
    /// The installed catalog's record.
    Catalog,
    /// The operator's (`network/manufacturer_code/set` `rules`).
    User,
    /// The joiner's resolved definition (`x-join-mfr-code`).
    Definition,
}

impl Source {
    /// The API's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Builtin => "builtin",
            Source::Catalog => "catalog",
            Source::User => "user",
            Source::Definition => "definition",
        }
    }
}

/// An IEEE prefix and the code a joiner with it gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// The prefix.
    pub prefix: IeeePrefix,
    /// The code.
    pub code: u16,
    /// A disabled rule matches, and gives no code.
    pub enabled: bool,
    /// Its source.
    pub source: Source,
}

impl Rule {
    fn write(&self, w: &mut Jw) {
        w.obj().key("match").str(&self.prefix.text()).key("code").str(&hex(self.code));
        w.key("enabled").num(self.enabled).key("source").str(self.source.as_str()).end_obj();
    }
}

fn hex(c: u16) -> String {
    let mut s = String::from("0x");
    for i in (0..4).rev() {
        s.push(char::from(b"0123456789ABCDEF"[usize::from(c >> (i * 4)) & 15]));
    }
    s
}

/// The built-in rules: zigbee-herdsman's
/// `WORKAROUND_JOIN_MANUF_IEEE_PREFIX_TO_CODE` (`54:EF:44`, LUMI United
/// Technology's OUI, and `04:CF:8C`, Xiaomi's, which Aqara devices use) and,
/// as a precaution, LUMI's newer OUI `18:C2:3C` (herdsman notes it; no
/// report yet). Not `00:15:8D` (Jennic's, the older Xiaomi devices'): they
/// do not check the coordinator's code.
pub fn builtin() -> [Rule; 3] {
    let r = |oui: u64| Rule {
        prefix: IeeePrefix { value: oui << 40, len: 3 },
        code: LUMI,
        enabled: true,
        source: Source::Builtin,
    };
    [r(0x54EF44), r(0x04CF8C), r(0x18C23C)]
}

/// The rules in force: built-in, then `catalog`, then `user`, one per
/// prefix (a later source replaces an earlier one's).
pub fn merge(catalog: &[Rule], user: &[Rule]) -> Vec<Rule> {
    let mut out: Vec<Rule> = builtin().to_vec();
    for r in catalog.iter().chain(user) {
        match out.iter_mut().find(|x| x.prefix == r.prefix) {
            Some(x) => *x = *r,
            None => out.push(*r),
        }
    }
    out
}

/// The rule of `rules` with the longest prefix of `ieee`.
pub fn lookup(rules: &[Rule], ieee: u64) -> Option<&Rule> {
    rules.iter().filter(|r| r.prefix.matches(ieee)).max_by_key(|r| r.prefix.len)
}

/// A code in the API: a number, or hex text (`"0x115F"`, `"115f"`).
pub fn parse_code(v: &J) -> Option<u16> {
    match v {
        J::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        J::String(s) => {
            let s = s.trim();
            let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
            (!h.is_empty() && h.len() <= 4).then(|| u16::from_str_radix(h, 16).ok()).flatten()
        }
        _ => None,
    }
}

/// The operator's settings ([`KEY`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The workarounds are on (the default).
    pub enabled: bool,
    /// One code always (null: the rules decide).
    pub fixed: Option<u16>,
    /// The operator's rules ([`Source::User`]).
    pub rules: Vec<Rule>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            fixed: None,
            rules: Vec::new(),
        }
    }
}

impl Settings {
    /// The stored record (defaults where unreadable; at most
    /// [`MAX_USER_RULES`] rules): `[1, enabled, fixed?, fixed (u16 LE),
    /// n, n × {prefix length, prefix (8 bytes, big-endian), code (u16 LE),
    /// enabled}]`.
    #[inline(never)]
    pub fn from_record(v: &[u8]) -> Settings {
        let mut s = Settings::default();
        let Some(&[1, enabled, has_fixed, lo, hi, n]) = v.get(..6) else { return s };
        s.enabled = enabled != 0;
        s.fixed = (has_fixed != 0).then_some(u16::from_le_bytes([lo, hi]));
        for r in v[6..].chunks_exact(12).take(usize::from(n).min(MAX_USER_RULES)) {
            let len = r[0];
            let value = u64::from_be_bytes(r[1..9].try_into().unwrap_or_default());
            if (3..=8).contains(&len) {
                s.rules.push(Rule {
                    prefix: IeeePrefix { value, len },
                    code: u16::from_le_bytes([r[9], r[10]]),
                    enabled: r[11] != 0,
                    source: Source::User,
                });
            }
        }
        s
    }

    /// The record ([`Self::from_record`]).
    pub fn record(&self) -> Vec<u8> {
        let f = self.fixed.unwrap_or(0).to_le_bytes();
        let mut v = vec![1, self.enabled.into(), self.fixed.is_some().into(), f[0], f[1], self.rules.len() as u8];
        for r in &self.rules {
            v.push(r.prefix.len);
            v.extend_from_slice(&r.prefix.value.to_be_bytes());
            v.extend_from_slice(&r.code.to_le_bytes());
            v.push(r.enabled.into());
        }
        v
    }
}

/// A device that holds its code while it is interviewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
    ieee: u64,
    rule: Rule,
    /// Its join or announcement.
    since: Millis,
    /// The hold ends then.
    until: Millis,
    /// Its interview completed.
    interviewed: bool,
}

/// What [`MfrCode::outcome`] made of a request's terminal, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The NCP answers with the code now.
    Set(u16),
    /// The NCP cannot set it.
    Unsupported(String),
    /// Sent again after [`RETRY_MS`].
    Failed(String),
}

/// Why the hub wants the code it wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The workarounds are off: the normal code.
    Disabled,
    /// [`Settings::fixed`].
    Fixed,
    /// The last join of the open window had this rule.
    Join(u64, Rule),
    /// The last join of the open window had none: the normal code.
    JoinUnmatched(u64),
    /// Joining closed, a device that took a code is still interviewed.
    Interview(u64, Rule),
    /// The normal code.
    Default,
}

impl Reason {
    /// The API's name.
    pub fn name(&self) -> &'static str {
        match self {
            Reason::Disabled => "disabled",
            Reason::Fixed => "fixed",
            Reason::Join(..) => "join",
            Reason::JoinUnmatched(_) => "join_unmatched",
            Reason::Interview(..) => "interview",
            Reason::Default => "default",
        }
    }

    fn write(&self, w: &mut Jw) {
        let (dev, rule) = match self {
            Reason::Join(d, r) | Reason::Interview(d, r) => (Some(*d), Some(r)),
            Reason::JoinUnmatched(d) => (Some(*d), None),
            _ => (None, None),
        };
        w.obj().key("reason").str(self.name());
        w.opt_str("device", dev.map(hub_devices::hub::zigbee_id).as_deref()).key("rule");
        match rule {
            Some(r) => r.write(w),
            None => {
                w.null();
            }
        }
        w.end_obj();
    }
}

/// The policy's state (the app thread's).
#[derive(Debug, Clone, Default)]
pub struct MfrCode {
    settings: Settings,
    catalog: Vec<Rule>,
    /// [`merge`] of the sources.
    rules: Vec<Rule>,
    backend: Option<BackendKind>,
    /// The session's NCP can set it (`None`: not known yet).
    supported: Option<bool>,
    /// The session the state below is of.
    epoch: Option<u32>,
    /// The code the NCP answers with, once the hub set it in this session.
    applied: Option<u16>,
    /// The request in flight and its code.
    inflight: Option<(RequestId, u16)>,
    retry_at: Millis,
    /// The last join while joining is open, and its rule.
    last: Option<(u64, Option<Rule>)>,
    holds: Vec<Hold>,
    last_error: Option<String>,
    /// Codes set since the start.
    switches: u32,
    /// The catalog's rules are read again from then on.
    catalog_next: Millis,
}

impl MfrCode {
    /// The operator's settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Replaces the operator's settings; holds go when the workarounds are
    /// turned off.
    pub fn set_settings(&mut self, s: Settings) {
        if !s.enabled {
            self.holds.clear();
            self.last = None;
        }
        self.settings = s;
        self.rules = merge(&self.catalog, &self.settings.rules);
        self.retry_at = 0;
    }

    /// `enabled`, `fixed` (`Some(None)`: none) and the operator's rules
    /// (replacing them), where given.
    pub fn configure(&mut self, enabled: Option<bool>, fixed: Option<Option<u16>>, rules: Option<Vec<Rule>>) {
        let mut s = std::mem::take(&mut self.settings);
        s.enabled = enabled.unwrap_or(s.enabled);
        s.fixed = fixed.unwrap_or(s.fixed);
        s.rules = rules.unwrap_or(s.rules);
        self.set_settings(s);
    }

    /// The installed catalog's rules (at most [`MAX_CATALOG_RULES`]);
    /// `true` when they changed.
    pub fn set_catalog(&mut self, rules: &[JoinRule]) -> bool {
        let c: Vec<Rule> = rules
            .iter()
            .take(MAX_CATALOG_RULES)
            .map(|r| Rule {
                prefix: r.prefix,
                code: r.code,
                enabled: true,
                source: Source::Catalog,
            })
            .collect();
        if c == self.catalog {
            return false;
        }
        self.catalog = c;
        self.rules = merge(&self.catalog, &self.settings.rules);
        true
    }

    /// Whether the catalog's rules are to be read again (every `every_ms`).
    pub fn catalog_due(&mut self, now: Millis, every_ms: Millis) -> bool {
        let due = now >= self.catalog_next;
        if due {
            self.catalog_next = now + every_ms;
        }
        due
    }

    /// The rules in force ([`merge`]).
    pub fn merged(&self) -> std::borrow::Cow<'_, [Rule]> {
        if self.rules.is_empty() {
            std::borrow::Cow::Owned(merge(&self.catalog, &self.settings.rules))
        } else {
            std::borrow::Cow::Borrowed(&self.rules)
        }
    }

    /// The rule for a joiner: its longest prefix's (a disabled one: none),
    /// else `definition`'s code (its resolved definition's
    /// `x-join-mfr-code`).
    #[inline(never)]
    pub fn rule_for(&self, ieee: u64, definition: Option<u16>) -> Option<Rule> {
        match lookup(&self.merged(), ieee) {
            Some(r) => r.enabled.then_some(*r),
            None => definition.map(|code| Rule {
                prefix: IeeePrefix::address(ieee),
                code,
                enabled: true,
                source: Source::Definition,
            }),
        }
    }

    /// The code the hub wants now and why; `None` before a session told
    /// the backend.
    pub fn desired(&self) -> Option<u16> {
        let normal = normal_code(self.backend?);
        Some(match self.reason() {
            Reason::Fixed => self.settings.fixed.unwrap_or(normal),
            Reason::Join(_, r) | Reason::Interview(_, r) => r.code,
            _ => normal,
        })
    }

    /// Why the hub wants [`Self::desired`].
    pub fn reason(&self) -> Reason {
        if !self.settings.enabled {
            return Reason::Disabled;
        }
        if self.settings.fixed.is_some() {
            return Reason::Fixed;
        }
        match self.last {
            Some((d, Some(r))) => return Reason::Join(d, r),
            Some((d, None)) => return Reason::JoinUnmatched(d),
            None => {}
        }
        match self.holds.iter().max_by_key(|h| h.since) {
            Some(h) => Reason::Interview(h.ieee, h.rule),
            None => Reason::Default,
        }
    }

    /// The backend's session now (`epoch`, `caps` of
    /// [`hub_coord::CoordStatus`]): a new one has the image's code again,
    /// set again.
    #[inline(never)]
    pub fn session(&mut self, epoch: Option<u32>, caps: Option<&Capabilities>) {
        let Some(caps) = caps else { return };
        if epoch.is_none() || epoch == self.epoch {
            return;
        }
        self.epoch = epoch;
        self.backend = Some(caps.backend);
        self.supported = (!caps.manufacturer_code).then_some(false);
        self.applied = None;
        self.inflight = None;
        self.retry_at = 0;
    }

    /// Joining is open (`true`) or closed: closed, the last join no longer
    /// decides.
    pub fn window(&mut self, open: bool) {
        if !open {
            self.last = None;
        }
    }

    /// A device joined (`announce`: or announced itself while joining is
    /// open; `open`: joining is open). `definition`: its resolved
    /// definition's `x-join-mfr-code`. Its rule, if it has one: the device
    /// holds the code while it is interviewed. A join decides the code
    /// while joining is open; an announcement only refreshes or adds the
    /// hold of a device with a rule (any device re-announces: another
    /// vendor's must not take the code from a LUMI device joining).
    #[inline(never)]
    pub fn joined(&mut self, ieee: u64, definition: Option<u16>, open: bool, announce: bool, now: Millis) -> Option<Rule> {
        if !self.settings.enabled {
            return None;
        }
        let rule = self.rule_for(ieee, definition);
        if open && !announce {
            self.last = Some((ieee, rule));
        }
        let Some(r) = rule else {
            // No rule (any more): a joiner holds nothing.
            if !announce {
                self.forget(ieee);
            }
            return None;
        };
        let h = Hold {
            ieee,
            rule: r,
            since: now,
            until: now + MAX_HOLD_MS,
            interviewed: false,
        };
        match self.holds.iter_mut().find(|h| h.ieee == ieee) {
            Some(x) => *x = h,
            None => self.holds.push(h),
        }
        Some(r)
    }

    /// A device's interview completed: its hold ends [`MARGIN_MS`] later.
    pub fn interviewed(&mut self, ieee: u64, now: Millis) {
        if let Some(h) = self.holds.iter_mut().find(|h| h.ieee == ieee) {
            h.until = h.until.min(now + MARGIN_MS);
            h.interviewed = true;
        }
    }

    /// Held devices not interviewed [`SETTLE_MS`] after their join: the
    /// caller marks those whose interview is complete (none started).
    pub fn settling(&self, now: Millis) -> Vec<u64> {
        self.holds
            .iter()
            .filter(|h| !h.interviewed && now >= h.since + SETTLE_MS)
            .map(|h| h.ieee)
            .collect()
    }

    /// A device was removed: its hold goes.
    pub fn forget(&mut self, ieee: u64) {
        self.holds.retain(|h| h.ieee != ieee);
    }

    /// Ends the holds that are over; the devices whose hold ended.
    pub fn expire(&mut self, now: Millis) -> Vec<u64> {
        let gone = self.holds.iter().filter(|h| h.until <= now).map(|h| h.ieee).collect();
        self.holds.retain(|h| h.until > now);
        gone
    }

    /// The code to send now, if the NCP's differs from the wanted one and
    /// nothing is in flight; `ready`: the session takes requests.
    #[inline(never)]
    pub fn next(&self, ready: bool, now: Millis) -> Option<u16> {
        if !ready || self.supported == Some(false) || self.inflight.is_some() || now < self.retry_at {
            return None;
        }
        self.desired().filter(|d| self.applied != Some(*d))
    }

    /// The request for `code` went to the backend as `id`.
    pub fn submitted(&mut self, id: RequestId, code: u16) {
        self.inflight = Some((id, code));
    }

    /// The backend refused the request at once.
    pub fn refused(&mut self, e: &CoordError, now: Millis) -> Applied {
        self.failed(e, now)
    }

    /// The terminal of the request in flight; `None`: not its request.
    #[inline(never)]
    pub fn outcome(&mut self, id: RequestId, t: &Terminal, now: Millis) -> Option<Applied> {
        let (_, code) = self.inflight.filter(|(i, _)| *i == id)?;
        self.inflight = None;
        Some(match t {
            Terminal::Done(_) | Terminal::Sent | Terminal::Delivered => {
                self.applied = Some(code);
                self.supported = Some(true);
                self.last_error = None;
                self.switches += 1;
                Applied::Set(code)
            }
            Terminal::Refused(e) | Terminal::NotDelivered(e) | Terminal::Unknown(e) => self.failed(e, now),
            Terminal::Cancelled => self.failed(&CoordError::Other("cancelled".into()), now),
        })
    }

    fn failed(&mut self, e: &CoordError, now: Millis) -> Applied {
        let text = e.to_string();
        if *e.meaning() == CoordError::Unsupported {
            self.last_error = Some(format!("unsupported by the NCP ({text})"));
            self.supported = Some(false);
            Applied::Unsupported(text)
        } else {
            self.last_error = Some(text.clone());
            self.retry_at = now + RETRY_MS;
            Applied::Failed(text)
        }
    }

    /// `network/manufacturer_code` (also `hub/system`
    /// `app.manufacturer_code`), into `w`.
    pub fn write(&self, w: &mut Jw, now: Millis) {
        let h = |c: Option<u16>| c.map(hex);
        w.obj().key("enabled").num(self.settings.enabled);
        w.opt_str("fixed", h(self.settings.fixed).as_deref());
        w.key("supported");
        match self.supported {
            Some(b) => w.num(b),
            None => w.null(),
        };
        w.opt_str("code", h(self.applied).as_deref());
        w.opt_str("desired", h(self.desired()).as_deref());
        w.opt_str("normal", h(self.backend.map(normal_code)).as_deref());
        w.key("active");
        self.reason().write(w);
        w.key("held_by").arr();
        for x in &self.holds {
            w.obj().key("device").str(&hub_devices::hub::zigbee_id(x.ieee)).key("code").str(&hex(x.rule.code));
            w.key("source").str(x.rule.source.as_str()).key("interviewed").num(x.interviewed);
            w.key("remaining_s").num(x.until.saturating_sub(now).div_ceil(1000)).end_obj();
        }
        w.end_arr().key("rules").arr();
        for r in self.merged().iter() {
            r.write(w);
        }
        w.end_arr().key("switches").num(self.switches);
        w.opt_str("last_error", self.last_error.as_deref()).end_obj();
    }

    /// [`Self::write`] as a JSON value (`hub/system`, tests).
    pub fn json(&self, now: Millis) -> J {
        let Ok(mut w) = Jw::value(1024) else { return J::Null };
        self.write(&mut w, now);
        w.finish_value().ok().and_then(|t| serde_json::from_slice(t.as_bytes()).ok()).unwrap_or(J::Null)
    }
}

/// The hub's normal code on `backend`: what the NCP answered before the
/// workarounds (the zigbee-rs NCP's `0x0000`), or what other hosts of the
/// radio set at their start (Silicon Labs' `0x1049` on EmberZNet, as
/// zigbee-herdsman and bellows).
pub fn normal_code(backend: BackendKind) -> u16 {
    match backend {
        BackendKind::Ezsp => 0x1049,
        _ => 0x0000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_coord::{OwnershipModel, Reply};
    use hub_devices::json;

    const AQARA: u64 = 0x54EF_4410_0000_0001;
    const XIAOMI: u64 = 0x04CF_8C00_0000_0001;
    const OTHER: u64 = 0xA4C1_3800_0000_0001;

    fn caps(backend: BackendKind, manufacturer_code: bool) -> Capabilities {
        Capabilities {
            backend,
            ownership: OwnershipModel::NcpNv,
            max_in_flight: 1,
            max_asdu: 82,
            fragmentation: false,
            group_membership: true,
            tables: Default::default(),
            gp: Default::default(),
            coex: false,
            radio: Default::default(),
            backup: Default::default(),
            fw_update: None,
            diagnostics: false,
            install_codes: Default::default(),
            route_records: false,
            manufacturer_code,
        }
    }

    fn p(s: &str) -> IeeePrefix {
        IeeePrefix::parse(s).unwrap()
    }

    fn jr(s: &str, code: u16) -> JoinRule {
        JoinRule { prefix: p(s), code }
    }

    /// A policy in session 1 of `backend` with its normal code applied.
    fn applied(backend: BackendKind) -> MfrCode {
        let mut m = MfrCode::default();
        m.set_settings(Settings::default());
        m.session(Some(1), Some(&caps(backend, true)));
        let normal = m.next(true, 0).unwrap();
        m.submitted(RequestId(1), normal);
        m.outcome(RequestId(1), &Terminal::Done(Reply::None), 0);
        m
    }

    fn set(m: &mut MfrCode, id: u32, now: Millis) -> Option<u16> {
        let code = m.next(true, now)?;
        m.submitted(RequestId(id), code);
        assert_eq!(m.outcome(RequestId(id), &Terminal::Done(Reply::None), now), Some(Applied::Set(code)));
        Some(code)
    }

    /// Built-in < catalog < user per prefix; the longest prefix decides; a
    /// disabled rule gives no code (also over a shorter enabled one); the
    /// definition's code only where no rule matches.
    #[test]
    fn rules_merge_by_source_and_the_longest_prefix_wins() {
        let mut m = MfrCode::default();
        m.set_settings(Settings::default());
        assert_eq!(m.rule_for(AQARA, None).map(|r| (r.code, r.source)), Some((LUMI, Source::Builtin)));
        assert_eq!(m.rule_for(OTHER, None), None);
        // The catalog changes Xiaomi's code and adds a vendor.
        assert!(m.set_catalog(&[jr("04:cf:8c", 0x1234), jr("a4:c1:38", 0x1141)]));
        assert!(!m.set_catalog(&[jr("04:cf:8c", 0x1234), jr("a4:c1:38", 0x1141)]), "unchanged");
        assert_eq!(m.rule_for(XIAOMI, None).map(|r| (r.code, r.source)), Some((0x1234, Source::Catalog)));
        assert_eq!(m.rule_for(OTHER, None).map(|r| r.code), Some(0x1141));
        // The operator disables the catalog's, and one Aqara device only.
        let user = |pr: IeeePrefix, code, enabled| Rule { prefix: pr, code, enabled, source: Source::User };
        m.configure(None, None, Some(vec![user(p("a4:c1:38"), 0x1141, false), user(IeeePrefix::address(AQARA), LUMI, false)]));
        assert_eq!(m.rule_for(OTHER, Some(0x1141)), None, "disabled: no code, not the definition's");
        assert_eq!(m.rule_for(AQARA, None), None, "the longer prefix");
        assert_eq!(m.rule_for(0x54EF_4410_0000_0002, None).map(|r| r.source), Some(Source::Builtin));
        // Removing it gives the catalog's back.
        m.configure(None, None, Some(vec![user(IeeePrefix::address(AQARA), LUMI, false)]));
        assert_eq!(m.rule_for(OTHER, None).map(|r| r.source), Some(Source::Catalog));
        // A definition's code where nothing matches.
        let r = m.rule_for(0x0017_8801_0000_0001, Some(0x100B)).unwrap();
        assert_eq!((r.code, r.source, r.prefix.len), (0x100B, Source::Definition, 8));
        let j = m.json(0);
        assert_eq!(j["rules"].as_array().unwrap().len(), 5, "{j}");
    }

    /// A stored record round-trips (at most [`MAX_USER_RULES`] rules).
    #[test]
    fn records_round_trip() {
        let rules = (0..MAX_USER_RULES as u64 + 2)
            .map(|i| Rule { prefix: IeeePrefix::address(0x0011_2233_4455_0000 + i), code: 0x1000, enabled: i % 2 == 0, source: Source::User })
            .collect();
        let s = Settings { enabled: false, fixed: Some(LUMI), rules };
        let back = Settings::from_record(&s.record());
        assert_eq!((back.enabled, back.fixed, back.rules.len()), (false, Some(LUMI), MAX_USER_RULES));
        assert_eq!(back.rules[..], s.rules[..MAX_USER_RULES]);
        assert_eq!(Settings::from_record(b"junk"), Settings::default());
        assert_eq!(parse_code(&json!("0x115F")), Some(LUMI));
        assert_eq!(parse_code(&json!(4447)), Some(LUMI));
        assert_eq!(parse_code(&json!("0x1_0000")), None);
        assert_eq!(parse_code(&json!(70000)), None);
        assert_eq!(hex(LUMI), "0x115F");
    }

    /// An announcement never decides while joining is open: another
    /// vendor's (any device re-announces) leaves a LUMI joiner's code; one
    /// of a device with a rule adds its hold only; one without a rule
    /// keeps the device's hold.
    #[test]
    fn announcements_only_hold() {
        let mut m = applied(BackendKind::Zrhp);
        m.joined(OTHER, None, true, false, 0);
        m.joined(AQARA, None, true, false, 1_000);
        assert_eq!(set(&mut m, 2, 1_000), Some(LUMI));
        assert_eq!(m.joined(OTHER, None, true, true, 2_000), None);
        assert!(matches!(m.reason(), Reason::Join(AQARA, _)));
        assert_eq!(m.next(true, 2_000), None, "0x115F stays");
        assert!(m.joined(XIAOMI, None, true, true, 3_000).is_some());
        assert!(matches!(m.reason(), Reason::Join(AQARA, _)));
        assert_eq!(m.holds.iter().map(|h| h.ieee).collect::<Vec<_>>(), [AQARA, XIAOMI]);
        m.configure(None, None, Some(vec![Rule { prefix: IeeePrefix::address(AQARA), code: LUMI, enabled: false, source: Source::User }]));
        m.joined(AQARA, None, true, true, 4_000);
        assert_eq!(m.holds.len(), 2, "an announcement without a rule drops no hold");
    }

    /// As herdsman: each join while joining is open sets the joiner's code,
    /// or the normal one when it has none; closing gives the normal code
    /// back, except while a device that took one is still interviewed
    /// (concurrent joiners each hold).
    #[test]
    fn each_join_decides_while_open_and_interviews_hold_after_it() {
        let mut m = applied(BackendKind::Zrhp);
        assert_eq!(m.next(true, 0), None, "0x0000 applied");
        m.joined(AQARA, None, true, false, 1_000);
        assert_eq!(set(&mut m, 2, 1_000), Some(LUMI));
        assert!(matches!(m.reason(), Reason::Join(AQARA, _)));
        m.joined(OTHER, None, true, false, 2_000);
        assert_eq!(set(&mut m, 3, 2_000), Some(0x0000), "a joiner without a rule: the normal code");
        assert_eq!(m.reason(), Reason::JoinUnmatched(OTHER));
        m.joined(XIAOMI, None, true, false, 3_000);
        assert_eq!(set(&mut m, 4, 3_000), Some(LUMI));
        // Joining closes while both are interviewed: the code stays.
        m.window(false);
        assert_eq!(m.next(true, 4_000), None);
        assert!(matches!(m.reason(), Reason::Interview(XIAOMI, _)));
        m.interviewed(XIAOMI, 10_000);
        m.expire(10_000 + MARGIN_MS);
        assert!(matches!(m.reason(), Reason::Interview(AQARA, _)), "the other one holds it");
        assert_eq!(m.next(true, 10_000 + MARGIN_MS), None);
        m.interviewed(AQARA, 50_000);
        m.expire(50_000 + MARGIN_MS);
        assert_eq!(set(&mut m, 5, 50_000 + MARGIN_MS), Some(0x0000));
        // Closed: a rejoin with a rule holds, one without changes nothing.
        m.joined(OTHER, None, false, false, 60_000);
        assert_eq!(m.next(true, 60_000), None);
        m.joined(AQARA, None, false, false, 60_000);
        assert_eq!(set(&mut m, 6, 60_000), Some(LUMI));
    }

    /// A device whose interview never ends holds its code at most
    /// [`MAX_HOLD_MS`]; a removed one at once no longer; a known device
    /// that rejoined settles.
    #[test]
    fn holds_end_without_an_interview_or_with_the_device() {
        let mut m = applied(BackendKind::Ezsp);
        m.joined(AQARA, None, false, false, 0);
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        assert!(m.expire(MAX_HOLD_MS - 1).is_empty());
        assert_eq!(m.expire(MAX_HOLD_MS), [AQARA]);
        assert_eq!(set(&mut m, 3, MAX_HOLD_MS), Some(0x1049));
        m.joined(XIAOMI, None, false, false, 0);
        m.forget(XIAOMI);
        assert_eq!(m.next(true, 0), None);
        m.joined(AQARA, None, false, false, 0);
        assert!(m.settling(SETTLE_MS - 1).is_empty());
        assert_eq!(m.settling(SETTLE_MS), [AQARA]);
        m.interviewed(AQARA, SETTLE_MS);
        assert_eq!(m.expire(SETTLE_MS + MARGIN_MS), [AQARA]);
    }

    /// A new session (an NCP reset, a hub restart) sets the code again;
    /// requests wait for a ready session, a failure for [`RETRY_MS`].
    #[test]
    fn a_new_session_sets_the_code_again_and_failures_are_retried() {
        let mut m = applied(BackendKind::Zrhp);
        m.joined(AQARA, None, true, false, 0);
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        m.session(Some(2), Some(&caps(BackendKind::Zrhp, true)));
        assert_eq!(m.next(false, 0), None, "not ready");
        assert_eq!(m.next(true, 0), Some(LUMI));
        m.submitted(RequestId(3), LUMI);
        let t = Terminal::Unknown(CoordError::DeliveryUnknown);
        assert!(matches!(m.outcome(RequestId(3), &t, 100), Some(Applied::Failed(_))));
        assert_eq!(m.next(true, 100 + RETRY_MS - 1), None);
        assert_eq!(set(&mut m, 4, 100 + RETRY_MS), Some(LUMI));
        assert_eq!(m.outcome(RequestId(9), &Terminal::Done(Reply::None), 0), None, "not ours");
    }

    /// An NCP that cannot set the code (ZNP, an older zigbee-rs NCP) is
    /// asked no more in that session.
    #[test]
    fn an_ncp_without_the_request_is_not_asked_again() {
        let mut m = MfrCode::default();
        m.session(Some(1), Some(&caps(BackendKind::Znp, false)));
        assert_eq!(m.next(true, 0), None);
        assert_eq!(m.json(0)["supported"], false);
        let mut m = MfrCode::default();
        m.session(Some(1), Some(&caps(BackendKind::Zrhp, true)));
        m.submitted(RequestId(1), 0);
        let t = Terminal::Refused(CoordError::described(CoordError::Unsupported, "UNSUPPORTED_COMMAND"));
        assert!(matches!(m.outcome(RequestId(1), &t, 0), Some(Applied::Unsupported(_))));
        assert_eq!(m.next(true, RETRY_MS * 10), None);
        m.session(Some(2), Some(&caps(BackendKind::Zrhp, true)));
        assert_eq!(m.next(true, 0), Some(0x0000), "a new NCP image may have it");
    }

    /// `fixed` keeps one code; `enabled: false` the normal one and no holds.
    #[test]
    fn fixed_and_disabled() {
        let mut m = applied(BackendKind::Zrhp);
        m.set_settings(Settings { fixed: Some(LUMI), ..Settings::default() });
        assert_eq!(set(&mut m, 2, 0), Some(LUMI));
        assert_eq!(m.reason(), Reason::Fixed);
        m.set_settings(Settings { enabled: false, ..Settings::default() });
        assert_eq!(set(&mut m, 3, 0), Some(0x0000));
        assert_eq!(m.joined(AQARA, None, true, false, 0), None);
        assert_eq!(m.next(true, 0), None);
        let j = m.json(0);
        assert_eq!((j["enabled"].as_bool(), j["code"].as_str(), j["active"]["reason"].as_str()), (Some(false), Some("0x0000"), Some("disabled")));
    }
}
