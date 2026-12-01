//! HTTPS GET for the hub's own downloads (`esp_http_client`, server
//! certificates verified against ESP-IDF's certificate bundle): GitHub's
//! API and release assets, redirects followed (a release asset goes to
//! `release-assets`/`objects.githubusercontent.com`), the body streamed to
//! the caller in pieces (never held whole unless the caller keeps it).
//! [`Https`] is the hubs' and the updater's [`hub_update::fetch::Fetch`]:
//! the online update check, the updater's install, later the catalog's own
//! fetch stream through `hub_update::fetch::download` (size cap, SHA-256 on
//! the fly) into their staging. Servers are checked against ESP-IDF's
//! certificate bundle (`CONFIG_MBEDTLS_CERTIFICATE_BUNDLE`), or against the
//! roots a firmware gives [`set_roots`] (the updater: GitHub's and its
//! asset hosts' roots only, no bundle in the image).

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

use esp_idf_svc::sys;

/// The HTTPS client (`User-Agent`: `user_agent`, e.g.
/// `zigbee-rs-hub/0.4.5`).
#[derive(Debug, Clone, Copy)]
pub struct Https {
    pub user_agent: &'static str,
}

impl hub_update::fetch::Fetch for Https {
    fn get(&self, url: &str, accept: &str, max: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
        get(url, accept, self.user_agent, max, sink)
    }
}

/// The trusted roots of [`set_roots`]: an mbedTLS chain parsed in place.
struct Roots(*mut sys::mbedtls_x509_crt);

// Written once, then only read by mbedTLS.
unsafe impl Send for Roots {}
unsafe impl Sync for Roots {}

static ROOTS: OnceLock<Roots> = OnceLock::new();

/// Trust only these root certificates (DER, kept in flash: parsed without
/// copies) for every later connection, instead of ESP-IDF's bundle.
pub fn set_roots(der: &[&'static [u8]]) -> Result<(), String> {
    let chain = Box::leak(Box::new(unsafe { core::mem::zeroed::<sys::mbedtls_x509_crt>() }));
    unsafe { sys::mbedtls_x509_crt_init(chain) };
    for (i, d) in der.iter().enumerate() {
        let r = unsafe { sys::mbedtls_x509_crt_parse_der_nocopy(chain, d.as_ptr(), d.len()) };
        if r != 0 {
            return Err(format!("root certificate {i}: mbedTLS error -0x{:04X}", -r));
        }
    }
    ROOTS.set(Roots(chain)).map_err(|_| "roots already set".into())
}

/// `crt_bundle_attach` with [`set_roots`]' chain.
unsafe extern "C" fn attach_roots(conf: *mut c_void) -> sys::esp_err_t {
    match ROOTS.get() {
        Some(r) => {
            unsafe { sys::mbedtls_ssl_conf_ca_chain(conf.cast(), r.0, core::ptr::null_mut()) };
            sys::ESP_OK
        }
        None => sys::ESP_FAIL,
    }
}

/// The trust anchors of a connection: [`set_roots`]' or ESP-IDF's bundle.
fn attach() -> Result<unsafe extern "C" fn(*mut c_void) -> sys::esp_err_t, String> {
    if ROOTS.get().is_some() {
        return Ok(attach_roots);
    }
    #[cfg(esp_idf_mbedtls_certificate_bundle)]
    return Ok(sys::esp_crt_bundle_attach);
    #[cfg(not(esp_idf_mbedtls_certificate_bundle))]
    Err("no trusted roots (set_roots) and no certificate bundle".into())
}

/// Redirects followed (GitHub: the asset URL → `release-assets.githubusercontent.com`).
const MAX_REDIRECTS: u32 = 5;

fn esp(what: &str, e: sys::esp_err_t) -> Result<(), String> {
    if e == sys::ESP_OK { Ok(()) } else { Err(format!("{what}: error {e}")) }
}

struct Client(sys::esp_http_client_handle_t);

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            sys::esp_http_client_close(self.0);
            sys::esp_http_client_cleanup(self.0);
        }
    }
}

/// GETs `url` with `accept` and `user_agent`, following redirects; the body
/// goes to `sink` (an error from it ends the transfer), at most `max`
/// bytes. The body's length.
pub fn get(
    url: &str,
    accept: &str,
    user_agent: &str,
    max: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<u64, String> {
    let c_url = CString::new(url).map_err(|_| "URL with a NUL")?;
    let c_ua = CString::new(user_agent).map_err(|_| "user agent with a NUL")?;
    let c_accept = CString::new(accept).map_err(|_| "accept with a NUL")?;
    let mut cfg: sys::esp_http_client_config_t = unsafe { core::mem::zeroed() };
    cfg.url = c_url.as_ptr();
    cfg.user_agent = c_ua.as_ptr();
    cfg.method = sys::esp_http_client_method_t_HTTP_METHOD_GET;
    cfg.timeout_ms = 20_000;
    // GitHub's headers and its redirect locations (signed URLs of ~800 B).
    cfg.buffer_size = 4096;
    cfg.buffer_size_tx = 2048;
    cfg.crt_bundle_attach = Some(attach()?);
    cfg.disable_auto_redirect = true;
    let handle = unsafe { sys::esp_http_client_init(&cfg) };
    if handle.is_null() {
        return Err("esp_http_client_init failed".into());
    }
    let client = Client(handle);
    esp("set_header", unsafe { sys::esp_http_client_set_header(client.0, c"Accept".as_ptr(), c_accept.as_ptr()) })?;
    let mut redirects = 0;
    loop {
        esp("connect", unsafe { sys::esp_http_client_open(client.0, 0) })?;
        let length = unsafe { sys::esp_http_client_fetch_headers(client.0) };
        if length < 0 {
            return Err(format!("{url}: no response headers ({length})"));
        }
        let status = unsafe { sys::esp_http_client_get_status_code(client.0) };
        match status {
            200 => {}
            301 | 302 | 303 | 307 | 308 if redirects < MAX_REDIRECTS => {
                redirects += 1;
                esp("redirect", unsafe { sys::esp_http_client_set_redirection(client.0) })?;
                unsafe { sys::esp_http_client_close(client.0) };
                continue;
            }
            s => return Err(format!("{url}: HTTP {s}")),
        }
        if length as u64 > max {
            return Err(format!("{url}: {length} B, more than {max}"));
        }
        let mut buf = vec![0u8; 4096];
        let mut total = 0u64;
        loop {
            let n = unsafe { sys::esp_http_client_read(client.0, buf.as_mut_ptr().cast(), buf.len() as i32) };
            if n < 0 {
                return Err(format!("{url}: read failed ({n}) after {total} B"));
            }
            if n == 0 {
                if length > 0 && total < length as u64 {
                    return Err(format!("{url}: the connection closed after {total} of {length} B"));
                }
                return Ok(total);
            }
            total += n as u64;
            if total > max {
                return Err(format!("{url}: more than {max} B"));
            }
            sink(&buf[..n as usize])?;
        }
    }
}
