//! HTTPS GET for the hub's own downloads (`esp_http_client`, server
//! certificates verified against ESP-IDF's certificate bundle): GitHub's
//! API and release assets, redirects followed (a release asset goes to
//! `release-assets`/`objects.githubusercontent.com`), the body streamed to
//! the caller in pieces (never held whole unless the caller keeps it).
//! [`Https`] is the hubs' and the updater's [`hub_update::fetch::Fetch`]:
//! the online update check, the updater's install and the catalog's own
//! download (`hub_app::catalog::sync`, which continues a bank with a
//! `Range` request: [`get_from`]) stream through it into their staging. Servers are checked against the roots a
//! firmware gives [`set_roots`] (esp-tls's global CA store: the updater has
//! GitHub's and its asset hosts' roots only, no bundle in the image), else
//! against ESP-IDF's certificate bundle (`CONFIG_MBEDTLS_CERTIFICATE_BUNDLE`).

use std::ffi::CString;
use std::sync::{Mutex, MutexGuard};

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

    fn get_from(
        &self,
        url: &str,
        accept: &str,
        from: u64,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        get_from(url, accept, self.user_agent, from, max, sink)
    }
}

/// The roots [`set_roots`] loaded into esp-tls's global CA store (0:
/// none, the store freed).
static ROOTS: Mutex<usize> = Mutex::new(0);

fn roots() -> MutexGuard<'static, usize> {
    ROOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Trust only these root certificates (DER) for every later connection,
/// through esp-tls's global CA store (`use_global_ca_store`): the updater
/// has no ESP-IDF certificate bundle (`crt_bundle_attach` is ignored
/// without `CONFIG_MBEDTLS_CERTIFICATE_BUNDLE`). The number of roots
/// loaded; an error when none could be: the caller then has no HTTPS.
/// Loaded again after [`free_roots`].
pub fn set_roots(der: &[&'static [u8]]) -> Result<usize, String> {
    let mut held = roots();
    if *held > 0 {
        return Ok(*held);
    }
    esp("esp_tls_init_global_ca_store", unsafe { sys::esp_tls_init_global_ca_store() })?;
    let store = unsafe { sys::esp_tls_get_global_ca_store() };
    if store.is_null() {
        return Err("esp-tls has no global CA store".into());
    }
    let mut loaded = 0;
    let mut errors = Vec::new();
    for (i, d) in der.iter().enumerate() {
        // The DER stays in flash: parsed in place.
        match unsafe { sys::mbedtls_x509_crt_parse_der_nocopy(store, d.as_ptr(), d.len()) } {
            0 => loaded += 1,
            r => errors.push(format!("root {i}: mbedTLS error -0x{:04X}", -r)),
        }
    }
    if loaded == 0 {
        unsafe { sys::esp_tls_free_global_ca_store() };
        return Err(format!("no root certificate loaded ({})", errors.join(", ")));
    }
    *held = loaded;
    if errors.is_empty() { Ok(loaded) } else { Err(format!("{loaded} roots loaded; {}", errors.join(", "))) }
}

/// Frees the global CA store [`set_roots`] filled (the parsed roots take
/// some KiB: the hub keeps them only while it downloads). No connection
/// may be open.
pub fn free_roots() {
    let mut held = roots();
    if *held > 0 {
        unsafe { sys::esp_tls_free_global_ca_store() };
        *held = 0;
    }
}

/// Whether a connection can check a server: [`set_roots`]' store or
/// ESP-IDF's bundle.
pub fn trust_available() -> bool {
    *roots() > 0 || cfg!(esp_idf_mbedtls_certificate_bundle)
}

/// A connection's trust anchors: [`set_roots`]' global CA store, else
/// ESP-IDF's bundle.
fn trust(cfg: &mut sys::esp_http_client_config_t) -> Result<(), String> {
    if *roots() > 0 {
        cfg.use_global_ca_store = true;
        return Ok(());
    }
    #[cfg(esp_idf_mbedtls_certificate_bundle)]
    {
        cfg.crt_bundle_attach = Some(sys::esp_crt_bundle_attach);
        return Ok(());
    }
    #[cfg(not(esp_idf_mbedtls_certificate_bundle))]
    Err("no trusted roots (set_roots) and no certificate bundle in this firmware".into())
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
    get_from(url, accept, user_agent, 0, max, sink)
}

/// [`get`] of the body from byte `from` on (`Range: bytes=from-`; a
/// server that answers the whole file, 200, has its first `from` bytes
/// dropped here): at most `max` bytes of it go to `sink`. Their length.
pub fn get_from(
    url: &str,
    accept: &str,
    user_agent: &str,
    from: u64,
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
    trust(&mut cfg)?;
    cfg.disable_auto_redirect = true;
    let handle = unsafe { sys::esp_http_client_init(&cfg) };
    if handle.is_null() {
        return Err("esp_http_client_init failed".into());
    }
    let client = Client(handle);
    esp("set_header", unsafe { sys::esp_http_client_set_header(client.0, c"Accept".as_ptr(), c_accept.as_ptr()) })?;
    // Kept through the redirects (the client reuses its headers).
    let range = CString::new(format!("bytes={from}-")).map_err(|_| "range")?;
    if from > 0 {
        esp("set_header", unsafe { sys::esp_http_client_set_header(client.0, c"Range".as_ptr(), range.as_ptr()) })?;
    }
    let mut redirects = 0;
    loop {
        esp("connect", unsafe { sys::esp_http_client_open(client.0, 0) })?;
        let length = unsafe { sys::esp_http_client_fetch_headers(client.0) };
        if length < 0 {
            return Err(format!("{url}: no response headers ({length})"));
        }
        let status = unsafe { sys::esp_http_client_get_status_code(client.0) };
        // The whole file (no range asked, or the server ignored it): the
        // first `from` bytes are dropped.
        let mut skip = 0u64;
        match status {
            200 => skip = from,
            206 if from > 0 => {}
            301 | 302 | 303 | 307 | 308 if redirects < MAX_REDIRECTS => {
                redirects += 1;
                esp("redirect", unsafe { sys::esp_http_client_set_redirection(client.0) })?;
                unsafe { sys::esp_http_client_close(client.0) };
                continue;
            }
            s => return Err(format!("{url}: HTTP {s}")),
        }
        if (length as u64).saturating_sub(skip) > max {
            return Err(format!("{url}: {length} B, more than {max}"));
        }
        let mut buf = vec![0u8; 4096];
        let (mut total, mut seen) = (0u64, 0u64);
        loop {
            let n = unsafe { sys::esp_http_client_read(client.0, buf.as_mut_ptr().cast(), buf.len() as i32) };
            if n < 0 {
                return Err(format!("{url}: read failed ({n}) after {seen} B"));
            }
            if n == 0 {
                if length > 0 && seen < length as u64 {
                    return Err(format!("{url}: the connection closed after {seen} of {length} B"));
                }
                return Ok(total);
            }
            seen += n as u64;
            let drop = skip.min(n as u64) as usize;
            skip -= drop as u64;
            if drop == n as usize {
                continue;
            }
            total += (n as usize - drop) as u64;
            if total > max {
                return Err(format!("{url}: more than {max} B"));
            }
            sink(&buf[drop..n as usize])?;
        }
    }
}
