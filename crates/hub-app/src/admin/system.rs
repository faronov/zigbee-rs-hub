//! Hub facts and records: `hub/identify`, `hub/system`, the crash
//! records and core dump, and the log tail.

use super::*;

struct LogsReq {
    lines: Option<usize>,
}

impl LogsReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { lines: num(v, "lines")? })
    }
}

/// `hub/system` `store.state` as the `store` events last announced it
/// (`was`): `almost_full` stays until the fill is below 75 %, so a client
/// that connects sees the state the others were told.
pub(super) fn remembered_state(store: &mut J, j: &hub_store::JournalStats, was: Option<&'static str>) {
    if let Some(o) = store.as_object_mut() {
        o.insert("state".into(), crate::backend::store_state(j, was).into());
    }
}

impl Admin {
    /// `hub/identify` {`duration_s`: 1–30, default 5}: "find my hub"
    /// ([`Platform::identify`]); `unsupported` on a hub without a buzzer.
    pub(super) fn identify(&self, v: &J) -> Result<J, ApiError> {
        let s = match v.get("duration_s") {
            None | Some(J::Null) => 5,
            Some(d) => d.as_u64().filter(|d| (1..=30).contains(d)).ok_or_else(|| ApiError::new("invalid_value", "duration_s: 1-30"))?,
        };
        match self.platform()?.identify(s as u32 * 1000) {
            None => Err(ApiError::new("unsupported", "this hub has nothing to identify itself with (no buzzer)")),
            Some(Err(e)) => Err(ApiError::new("failed", e)),
            Some(Ok(())) => Ok(json!({"identifying": true, "duration_s": s})),
        }
    }

    pub(super) fn platform(&self) -> Result<&Arc<dyn Platform>, ApiError> {
        self.platform.as_ref().ok_or_else(|| ApiError::new("unsupported", "no platform settings here"))
    }

    /// `hub/system`, written member by member: a tree of it all took 20 KB
    /// of an ESP32's heap, and clients ask for it every few seconds.
    #[inline(never)]
    pub(super) fn system(&self, ctx: &Ctx<'_>, id: u64) -> Result<String, ApiError> {
        let mut w = Jw::result(id, 3 * 1024)?;
        w.obj();
        #[cfg(feature = "remote-radio")]
        let mut radio = self.remote.as_ref().map(|l| crate::radio::status_json(&l.status()));
        let mut put = |k: &str, mut v: J| {
            if k == "crash"
                && let Some(c) = v.as_object_mut()
            {
                let (records, unacked) = crash::counts(&**ctx.records);
                c.insert("records".into(), records.into());
                c.insert("unacked".into(), unacked.into());
            }
            // The platform's own facts of the radio (the Linux daemon's
            // setting and detection) keep theirs.
            #[cfg(feature = "remote-radio")]
            if k == "radio"
                && let (J::Object(r), Some(J::Object(link))) = (&mut v, &mut radio)
            {
                r.extend(std::mem::take(link));
                radio = None;
            }
            w.key(k).raw(&v.to_string());
        };
        if let Some(p) = &self.platform {
            p.system_parts(&mut put);
        }
        put("app", (ctx.app_facts)());
        let (mut store, ncp) = ctx.records.system(ctx.status);
        remembered_state(&mut store, &ctx.records.stats(), ctx.store_state);
        put("store", store);
        put("ncp", ncp);
        if let Some(m) = super::restoring::get(&**ctx.records) {
            put("restore_pending", m.json());
        }
        put("time", ctx.now_s.into());
        put("time_synced", hub_devices::device::time_synced().into());
        put("boot_id", format!("{:08x}", self.boot_id).into());
        #[cfg(feature = "remote-radio")]
        if let Some(link) = radio {
            w.key("radio").raw(&link.to_string());
        }
        w.end_obj();
        w.finish()
    }

    /// The previous boot's crash from the platform into the host store
    /// (at the app's start).
    pub fn load_crash(&mut self, kv: &dyn KvStore) {
        match crash::tidy(kv) {
            Ok(0) => {}
            Ok(n) => warn!("crash reports: {n} kept record(s) of an earlier format removed"),
            Err(e) => warn!("crash reports: old records not removed: {e}"),
        }
        let Some(r) = self.platform.as_ref().and_then(|p| p.take_crash()) else { return };
        let now = Some(wall_s()).filter(|t| *t >= clock::VALID_AFTER_UNIX);
        match crash::store(kv, &r, now) {
            Ok(id) => {
                warn!("crash report {id}: the previous boot crashed ({}, {}: {})", r.firmware.version, r.reset, r.reason);
                if let Some(p) = &self.platform {
                    p.crash_stored();
                }
            }
            Err(e) => warn!("crash report not stored: {e}"),
        }
    }

    /// The core dump in flash and the kept record whose crash wrote it.
    fn coredump_owner(&self, kept: &[crash::Kept]) -> Option<(crash::Coredump, Option<u32>)> {
        let d = self.platform.as_ref()?.coredump()?;
        Some((d, kept.iter().find(|r| r.wrote(&d)).map(|r| r.id)))
    }

    /// `hub/crash*` (written as text: no JSON tree of the records).
    #[inline(never)]
    pub(super) fn crash(&self, kv: &dyn KvStore, out: &Out, id: u64, ty: &str, v: &J) -> Result<String, ApiError> {
        let record = num::<u32>(v, "record")?;
        let mut kept = crash::list(kv);
        if let Some(r) = record
            && !kept.iter().any(|k| k.id == r)
        {
            return Err(ApiError::new("not_found", format!("no crash record {r}")));
        }
        let dump = self.coredump_owner(&kept);
        let failed = |e: String| ApiError::new("failed", e);
        match ty {
            "hub/crash" => {
                let running = self.platform.as_ref().and_then(|p| p.firmware());
                let log = record.map(|r| crash::log(kv, r));
                kept.retain(|k| record.is_none_or(|r| k.id == r));
                let size = kept.iter().map(|k| k.json.len() + 80).sum::<usize>() + log.as_ref().map_or(0, String::len) + 400;
                let mut w = Jw::result(id, size)?;
                w.obj().key("records").arr();
                for k in &kept {
                    // Only a record this version wrote is spliced (`list` skips others).
                    let Some(members) = k.members() else { continue };
                    w.obj().key("acked").num(k.seen).key("running");
                    match &running {
                        Some(f) => w.num(k.same_build(&f.elf_sha256)),
                        None => w.null(),
                    };
                    w.key("coredump_available").num(dump.as_ref().is_some_and(|d| d.1 == Some(k.id)));
                    // The stored object's members after these.
                    w.raw(members);
                    if let Some(l) = &log {
                        w.key("log").raw(l);
                    }
                    w.end_obj();
                }
                w.end_arr().key("coredump");
                match &dump {
                    Some((d, owner)) => {
                        w.obj().key("size").num(d.size).key("checksum").str(&format!("{:08x}", d.checksum)).key("record");
                        match owner {
                            Some(o) => w.num(o),
                            None => w.null(),
                        };
                        w.key("mismatch").num(owner.is_none()).end_obj()
                    }
                    None => w.null(),
                };
                w.key("coredump_kept").num(self.platform.as_ref().is_none_or(|p| p.coredump_kept()));
                w.key("firmware");
                match &running {
                    Some(f) => f.write(&mut w),
                    None => {
                        w.null();
                    }
                }
                w.end_obj();
                w.finish()
            }
            "hub/crash/coredump" => {
                let p = self.platform()?;
                let (d, owner) = dump.ok_or_else(|| ApiError::new("not_found", "no core dump in flash"))?;
                let offset = num::<usize>(v, "offset")?.unwrap_or(0);
                let length = num::<usize>(v, "length")?.unwrap_or(crash::CHUNK_DEFAULT).clamp(1, crash::CHUNK_MAX);
                if offset > d.size {
                    return Err(bad(format!("offset: at most {}", d.size)));
                }
                let mut buf = vec![0u8; length.min(d.size - offset)];
                let n = p.coredump_read(offset, &mut buf).map_err(failed)?;
                buf.truncate(n);
                let data = crash::base64(&buf);
                drop(buf);
                let mut w = Jw::result(id, data.len() + 160)?;
                w.obj().key("offset").num(offset).key("size").num(d.size).key("done").num(offset + n >= d.size).key("record");
                match owner {
                    Some(o) => w.num(o),
                    None => w.null(),
                };
                w.key("mismatch").num(owner.is_none()).key("data").str(&data).end_obj();
                w.finish()
            }
            _ => {
                let mut w = Jw::result(id, 120)?;
                if ty == "hub/crash/clear" {
                    // With the record that owns the core dump (or all, or
                    // `coredump: true`) the dump goes too.
                    let owner = dump.map(|d| d.1);
                    let erase = flag(v, "coredump", false)? || (record.is_none() && owner.is_some()) || owner.flatten().is_some_and(|o| Some(o) == record);
                    let n = crash::clear(kv, record).map_err(failed)?;
                    if erase {
                        self.platform()?.coredump_erase().map_err(failed)?;
                    }
                    w.obj().key("cleared").num(n).key("coredump_erased").num(erase).end_obj();
                } else {
                    w.obj().key("acked").num(crash::ack(kv, record).map_err(failed)?).end_obj();
                }
                let (records, unacked) = crash::counts(kv);
                out(JobOut::Event(json!({"topic": "crash_updated", "records": records, "unacked": unacked})));
                w.finish()
            }
        }
    }

    pub(super) fn logs(&self, v: &J) -> Result<J, ApiError> {
        let q = LogsReq::from(v)?;
        let p = self.platform()?;
        Ok(json!({"lines": p.logs(q.lines.unwrap_or(100).min(500))}))
    }
}
