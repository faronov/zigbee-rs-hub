//! Self-description (12.3): a device's schema blob read in chunks,
//! inflated, checked and decoded, and the cache of decoded fragments.

use super::*;

/// The schema endpoint of a device (0xFC6B server).
pub(super) fn schema_endpoint(d: &Device) -> Option<u8> {
    d.ident().ep_with(Ep::SCHEMA)
}

/// Most bytes an inflated self-description may take (12.3 step 5).
const SCHEMA_MAX_CBOR: usize = 12 * 1024;

/// A self-description blob read from a device, inflated (`deflated`),
/// checked against the first bytes of its SHA-256 (`hash`) and decoded.
/// The blob is consumed: the compressed one is freed once inflated, the
/// plain one is the CBOR decoded.
pub(crate) fn decode_schema(
    blob: Vec<u8>,
    deflated: bool,
    hash: &[u8],
    dec: Option<&dyn SchemaDecoder>,
) -> Result<Definition, String> {
    let cbor = if deflated {
        let cbor = miniz_oxide::inflate::decompress_to_vec_with_limit(&blob, SCHEMA_MAX_CBOR);
        drop(blob);
        cbor.map_err(|e| format!("inflate: {e:?}"))?
    } else {
        blob
    };
    use sha2::Digest;
    let h = sha2::Sha256::digest(&cbor);
    if h[..8] != *hash {
        return Err("schema hash mismatch".into());
    }
    let dec = dec.ok_or("no zdef schema decoder installed")?;
    let mut frag = dec.decode(&cbor)?;
    frag.source = LayerSource::SelfDescription;
    frag.content_hash = Some(crate::expr::hex(&h));
    Ok(frag)
}

impl<T: ZigbeeTransport> Hub<T> {
    pub(super) fn schema_header(&mut self, id: &str, recs: &[zf::ReadRecord], now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let get = |a: u16| {
            recs.iter()
                .find(|r| r.attr == a)
                .and_then(|r| r.value.as_ref())
                .map(|v| v.value.clone())
        };
        let format = get(0).and_then(|v| v.as_i64()).map(|v| v as u8);
        let hash = match get(1) {
            Some(ZclValue::Octets(b)) => Some(b),
            _ => None,
        };
        let length = get(2).and_then(|v| v.as_i64()).map(|v| v as u16);
        let chunk = get(3).and_then(|v| v.as_i64()).map(|v| v as u8);
        let was_configuring = matches!(d.interview, InterviewStep::Done | InterviewStep::Configure);
        let valid = format.is_some_and(|f| f & 0x0F == 1 && (f >> 4) & 0x03 <= 1)
            && hash.as_ref().is_some_and(|h| h.len() == 8);
        if !valid {
            d.cold.schema.error = Some(format!(
                "unsupported schema format {:?}",
                crate::zcl::types::DebugOpt(format)
            ));
            if !was_configuring {
                self.start_configure(id, now);
            }
            return;
        }
        let hash = hash.unwrap_or_default();
        d.k_mut().fp.self_description = Some(crate::expr::hex(&hash));
        if d.cold.schema.hash.as_ref() == Some(&hash) && d.cold.schema.fragment.is_some() {
            if !was_configuring {
                self.resolve_device(id, now);
                self.start_configure(id, now);
            }
            return;
        }
        let cached = self.schema_cache.iter().find(|(h, _)| *h == hash);
        if let Some(frag) = cached.and_then(|(_, w)| w.upgrade()) {
            d.cold.schema.hash = Some(hash);
            d.cold.schema.fragment = Some(frag);
            d.cold.schema.drop_blob();
            self.purge_schemas();
            self.resolve_device(id, now);
            if !was_configuring {
                self.start_configure(id, now);
            } else {
                self.redo_configure(id, now);
            }
            return;
        }
        d.cold.schema = SchemaState {
            format,
            hash: Some(hash),
            length,
            chunk_size: chunk,
            ..Default::default()
        };
        let begun = d.cold.schema.begin();
        self.purge_schemas();
        if let Err(e) = begun {
            let d = self.devices.get_mut(id).unwrap();
            d.cold.schema.error = Some(e);
            if !was_configuring {
                self.start_configure(id, now);
            }
            return;
        }
        self.interview_step(id, InterviewStep::SchemaChunk(0), now);
    }

    pub(super) fn schema_chunk(&mut self, id: &str, i: u16, recs: &[zf::ReadRecord], now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        // An answer of a read the device's interview no longer waits for.
        if d.interview != InterviewStep::SchemaChunk(i) {
            return;
        }
        let data = recs
            .iter()
            .find(|r| r.attr == 0x0100 + i)
            .and_then(|r| r.value.as_ref())
            .and_then(|v| match &v.value {
                ZclValue::Octets(b) => Some(b.as_slice()),
                _ => None,
            });
        let Some(data) = data else {
            d.cold.schema.retries += 1;
            if d.cold.schema.retries > 3 {
                d.cold.schema.error = Some(format!("chunk {i} failed"));
                d.cold.schema.drop_blob();
                self.start_configure(id, now);
            } else {
                self.interview_step(id, InterviewStep::SchemaChunk(i), now);
            }
            return;
        };
        d.cold.schema.retries = 0;
        let result = match d.cold.schema.push_chunk(i, data) {
            Ok(false) => {
                self.interview_step(id, InterviewStep::SchemaChunk(i + 1), now);
                return;
            }
            Ok(true) => {
                let blob = std::mem::take(&mut d.cold.schema.blob);
                let deflated = d.cold.schema.format.is_some_and(|f| (f >> 4) & 0x03 == 1);
                let hash = d.cold.schema.hash.as_deref().unwrap_or_default();
                // Another device read the same schema meanwhile: its
                // fragment, not a second decode.
                let live = self.schema_cache.iter().find(|(h, _)| h == hash);
                match live.and_then(|(_, w)| w.upgrade()) {
                    Some(frag) => Ok(frag),
                    None => decode_schema(blob, deflated, hash, self.schema_decoder.as_deref())
                        .map(Arc::new),
                }
            }
            Err(e) => Err(e),
        };
        let d = self.devices.get_mut(id).unwrap();
        d.cold.schema.drop_blob();
        match result {
            Ok(frag) => {
                let frag = match d.cold.schema.hash.clone() {
                    Some(h) => self.cache_schema(h, frag),
                    None => frag,
                };
                self.devices.get_mut(id).unwrap().cold.schema.fragment = Some(frag);
                self.resolve_device(id, now);
            }
            Err(e) => d.cold.schema.error = Some(e),
        }
        let configuring = matches!(self.devices[id].interview, InterviewStep::Done);
        if configuring {
            self.redo_configure(id, now);
        } else {
            self.start_configure(id, now);
        }
    }

    /// The decoded fragment with this schema hash a device holds.
    pub(crate) fn live_schema(&self, hash: &[u8]) -> Option<Arc<Definition>> {
        self.schema_cache
            .iter()
            .find(|(h, _)| h == hash)
            .and_then(|(_, w)| w.upgrade())
    }

    /// Lets devices announcing `hash` share `frag` while one holds it. The
    /// fragment the devices hold for `hash` already, if any, stays the
    /// shared one: returned (the device's to keep), `frag` dropped.
    pub(crate) fn cache_schema(&mut self, hash: Vec<u8>, frag: Arc<Definition>) -> Arc<Definition> {
        self.purge_schemas();
        if let Some(live) = self.live_schema(&hash) {
            return live;
        }
        self.schema_cache.push((hash, Arc::downgrade(&frag)));
        frag
    }

    /// Forgets the fragments no device holds any more (replaced by a new
    /// schema, their devices removed).
    #[inline(never)]
    pub(crate) fn purge_schemas(&mut self) {
        self.schema_cache.retain(|(_, w)| w.strong_count() > 0);
    }
}
