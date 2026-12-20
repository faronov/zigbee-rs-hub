//! `network/install_code/add`, `network/install_code/remove` and
//! `network/install_code/list` (`docs/install-codes.md`): a device's
//! install code, its QR or label text, or the link key derived from it, for
//! the trust center until the device joins or the code expires. The code
//! is read and checked here ([`hub_coord::install_code`]); the backend holds
//! the derived key ([`hub_coord::NetworkAdmin::install_code_add`]). Codes
//! and keys appear in no answer and no log.

use std::time::Duration;

use hub_coord::install_code::{self, IcError, Secret};
use hub_coord::{BackendKind, Capabilities, CoordError, Kind, NetState, NetworkAdmin};
use hub_devices::api::SessionId;
use hub_devices::hub::ApiError;
use hub_devices::json;
use serde_json::Value as J;

use super::{Admin, Ctx, Head, Reply, bad, frame, ncp_error, num, text};

/// How long a code waits for its device unless the request says.
pub const DEFAULT_TTL_S: u32 = 3600;
/// The shortest wait a request may ask for.
const MIN_TTL_S: u32 = 60;

/// `network/install_code/add`, checked.
#[derive(Debug, PartialEq, Eq)]
struct AddReq {
    ieee: u64,
    key: [u8; 16],
    format: &'static str,
    /// The code's length without its CRC (`None`: a key was given).
    code_len: Option<usize>,
    ttl_s: u32,
}

fn invalid(what: &str, e: IcError) -> ApiError {
    bad(format!("{what}: {e}"))
}

fn device_id(ieee: u64) -> String {
    format!("zb:{ieee:016x}")
}

/// The device of `ieee` or `device` (either form), if given.
fn ieee_param(v: &J) -> Result<Option<u64>, ApiError> {
    match text(v, "ieee")?.or(text(v, "device")?) {
        Some(t) => install_code::parse_ieee(t).map(Some).map_err(|e| invalid("ieee", e)),
        None => Ok(None),
    }
}

impl AddReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        let ieee = ieee_param(v)?;
        let ttl_s = num::<u32>(v, "ttl_s")?.unwrap_or(DEFAULT_TTL_S);
        if !(MIN_TTL_S..=install_code::MAX_TTL_S).contains(&ttl_s) {
            return Err(bad(format!("ttl_s: {MIN_TTL_S}–{} s", install_code::MAX_TTL_S)));
        }
        let (found, secret, format) = match (text(v, "code")?, text(v, "key")?) {
            (Some(_), Some(_)) => return Err(bad("code or key, not both")),
            (Some(c), None) => {
                let p = install_code::parse(c).map_err(|e| invalid("code", e))?;
                (p.ieee, p.secret, p.format.as_str())
            }
            (None, Some(k)) => (None, Secret::Key(install_code::parse_key(k).map_err(|e| invalid("key", e))?), "key"),
            (None, None) => return Err(ApiError::new("invalid_format", "missing code (the install code, or its QR or label text) or key")),
        };
        let ieee = match (ieee, found) {
            (Some(a), Some(b)) if a != b => {
                return Err(bad(format!("ieee {} differs from the code's device {}", device_id(a), device_id(b))));
            }
            (a, b) => a.or(b).ok_or_else(|| bad("ieee: the device's IEEE address (the code's text has none)"))?,
        };
        if matches!(ieee, 0 | u64::MAX) {
            return Err(bad("ieee: not a device's address"));
        }
        let code_len = match &secret {
            Secret::Code(c) => Some(c.code_len()),
            Secret::Key(_) => None,
        };
        Ok(Self { ieee, key: secret.link_key(), format, code_len, ttl_s })
    }
}

/// The API error of a backend's refusal.
fn icode_error(e: CoordError) -> ApiError {
    match e.meaning() {
        CoordError::Backend { kind: Kind::TableFull, .. } => ApiError::new("no_space", e.to_string()),
        CoordError::Backend { kind: Kind::InvalidState, .. } if matches!(e, CoordError::Described(_)) => {
            ApiError::new("invalid_value", format!("install code: {e}"))
        }
        _ => ncp_error("install code", e),
    }
}

/// Why this coordinator takes no install codes, if it does not.
fn unsupported(caps: Option<&Capabilities>) -> Option<ApiError> {
    match caps {
        Some(c) if c.install_codes.keys => None,
        Some(c) if c.backend == BackendKind::Zrhp => Some(ApiError::new(
            "unsupported",
            "this zigbee-rs NCP takes no install codes: they need an NCP image with capability bit 27, INSTALL_KEYS (docs/install-codes.md)",
        )),
        Some(c) => Some(ApiError::new(
            "unsupported",
            format!("the {} coordinator takes no install codes (docs/install-codes.md)", c.backend),
        )),
        None => Some(ApiError::new("device_unavailable", "no NCP session")),
    }
}

/// What a request asks of the backend.
enum Op {
    Add(AddReq),
    Remove(u64),
    List,
}

impl Op {
    fn run(self, net: &dyn NetworkAdmin) -> Result<J, ApiError> {
        Ok(match self {
            Op::Add(q) => {
                net.install_code_add(q.ieee, q.key, Duration::from_secs(u64::from(q.ttl_s))).map_err(icode_error)?;
                json!({"device": device_id(q.ieee), "expires_in_s": q.ttl_s, "format": q.format, "code_bytes": q.code_len})
            }
            Op::Remove(ieee) => {
                let removed = net.install_code_remove(ieee).map_err(icode_error)?;
                json!({"device": device_id(ieee), "removed": removed})
            }
            Op::List => {
                let codes: Vec<J> =
                    net.install_codes().map_err(icode_error)?.iter().map(|c| json!({"device": device_id(c.ieee), "expires_in_s": c.expires_in_s, "admitted": c.admitted})).collect();
                json!({"codes": codes, "max": install_code::MAX_PENDING})
            }
        })
    }
}

impl Admin {
    /// `network/install_code/*`: checked here, the backend's part on the
    /// light job lane.
    #[inline(never)]
    pub(super) fn install_code(&mut self, ctx: Ctx<'_>, sid: SessionId, head: &Head) -> Vec<String> {
        let id = head.id;
        let v = &head.v;
        let op = unsupported(ctx.status.caps.as_deref()).map_or_else(
            || match head.ty.as_str() {
                "network/install_code/add" => {
                    let q = AddReq::from(v)?;
                    if ctx.status.network_state == NetState::None {
                        return Err(bad("no network: form or restore one first"));
                    }
                    Ok(Op::Add(q))
                }
                "network/install_code/remove" => {
                    ieee_param(v)?.map(Op::Remove).ok_or_else(|| ApiError::new("invalid_format", "missing ieee"))
                }
                _ => Ok(Op::List),
            },
            Err,
        );
        let op = match op {
            Ok(op) => op,
            Err(e) => return vec![frame(id, Err(e))],
        };
        let net = ctx.net.clone();
        self.spawn("install code", ctx.out.clone(), sid, id, move |_| op.run(&*net).map(Reply::Json))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "83FED3407A939723A5C639B26916D505C3B5";
    const KEY: [u8; 16] = [0x66, 0xB6, 0x90, 0x09, 0x81, 0xE1, 0xEE, 0x3C, 0xA4, 0x20, 0x6B, 0x6B, 0x86, 0x1C, 0x02, 0xBB];

    fn add(v: J) -> Result<AddReq, String> {
        AddReq::from(&v).map_err(|e| format!("{}: {}", e.code, e.message))
    }

    #[test]
    fn add_requests_read_codes_qr_texts_and_keys() {
        let q = add(json!({"ieee": "00:17:88:01:08:a1:b2:c3", "code": CODE})).unwrap();
        assert_eq!(q, AddReq { ieee: 0x0017_8801_08A1_B2C3, key: KEY, format: "hex", code_len: Some(16), ttl_s: DEFAULT_TTL_S });
        let q = add(json!({"code": format!("Z:0017880108A1B2C3$I:{CODE}%G$M:1"), "ttl_s": 600})).unwrap();
        assert_eq!((q.ieee, q.format, q.ttl_s), (0x0017_8801_08A1_B2C3, "csa_qr", 600));
        let q = add(json!({"device": "zb:0017880108a1b2c3", "key": "66b6900981e1ee3ca4206b6b861c02bb"})).unwrap();
        assert_eq!((q.key, q.format, q.code_len), (KEY, "key", None));
    }

    #[test]
    fn add_requests_say_what_is_wrong() {
        let e = add(json!({"code": CODE})).unwrap_err();
        assert!(e.starts_with("invalid_value: ieee: the device's IEEE"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C3", "code": "83FED3407A939723A5C639B26916D505C3B4"})).unwrap_err();
        assert!(e.contains("the CRC does not match"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C3", "code": "83FED3407A939723A5C639B26916D505"})).unwrap_err();
        assert!(e.contains("16 bytes: an install code is 6, 8, 12 or 16 bytes"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C4", "code": format!("Z:0017880108A1B2C3$I:{CODE}")})).unwrap_err();
        assert!(e.contains("differs from the code's device"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C3"})).unwrap_err();
        assert!(e.starts_with("invalid_format: missing code"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C3", "code": CODE, "key": "00"})).unwrap_err();
        assert!(e.contains("not both"), "{e}");
        let e = add(json!({"ieee": "0017880108A1B2C3", "code": CODE, "ttl_s": 10})).unwrap_err();
        assert!(e.contains("ttl_s"), "{e}");
        let e = add(json!({"ieee": "12", "code": CODE})).unwrap_err();
        assert!(e.contains("not an IEEE address"), "{e}");
    }

    #[test]
    fn backend_refusals_keep_their_meaning() {
        let full = install_code::table_full(hub_coord::BackendKind::Ezsp);
        assert_eq!(icode_error(full).code, "no_space");
        assert_eq!(icode_error(CoordError::Unsupported).code, "unsupported");
        assert_eq!(icode_error(CoordError::LinkDown).code, "device_unavailable");
        assert!(unsupported(None).is_some());
    }
}
