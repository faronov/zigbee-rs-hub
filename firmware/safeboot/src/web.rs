//! The updater's HTTP server (port 80, as the hub's): its page, `GET
//! /status`, `POST /upload`, `POST /install`, `POST /boot`
//! (`hub_update::handoff::http`). Requests that change something need the
//! hub's API token (`Authorization: Bearer <token>` or `X-Token`), when the
//! hub has one.

use embedded_svc::http::Method;
use embedded_svc::io::Write;
use esp_idf_svc::http::server::{Configuration, EspHttpConnection, EspHttpServer, Request};
use hub_update::handoff::http;
use log::{info, warn};

use crate::slot::Writer;
use crate::state::{Phase, ST};

const PAGE: &str = include_str!("page.html");

type Req<'a, 'b> = Request<&'a mut EspHttpConnection<'b>>;
type Res = Result<(), esp_idf_svc::io::EspIOError>;

fn reply(req: Req<'_, '_>, status: u16, body: &str) -> Res {
    req.into_response(status, None, &[("Content-Type", "application/json"), ("Cache-Control", "no-store")])?.write_all(body.as_bytes())
}

fn error(req: Req<'_, '_>, status: u16, code: &str, msg: &str) -> Res {
    let q = hub_update::json::quote;
    reply(req, status, &format!("{{\"error\":{},\"message\":{}}}", q(code), q(msg)))
}

fn authorized(req: &Req<'_, '_>, token: Option<&str>) -> bool {
    let Some(t) = token else { return true };
    let given = req.header("Authorization").and_then(|h| h.strip_prefix("Bearer ")).or_else(|| req.header("X-Token"));
    given.map(str::trim) == Some(t)
}

/// `POST /upload`: the body is the image (`Content-Length` needed).
fn upload(mut req: Req<'_, '_>) -> Res {
    let size = req.header("Content-Length").and_then(|v| v.parse::<u32>().ok());
    let sha = req.header("X-Image-Sha256").and_then(hub_update::unhex32);
    let Some(size) = size.filter(|n| *n >= 1024) else {
        return error(req, 411, "invalid_value", "Content-Length of the image needed");
    };
    {
        let mut s = ST.lock().unwrap();
        if s.busy() {
            let m = format!("busy: {}", s.message);
            drop(s);
            return error(req, 409, "busy", &m);
        }
        s.total = size;
        s.done = 0;
        s.release = None;
        // A local upload: the API token authorized it, no release statement vouches for it.
        s.signature = Some("unauthenticated");
        s.set(Phase::Writing, "receiving an upload (unauthenticated: not a signed release)");
    }
    info!("upload of {size} B");
    let mut w = Writer::new(Some(size), sha);
    let mut buf = vec![0u8; 4096];
    let mut failed = None;
    while w.written() < size && failed.is_none() {
        // Whole pieces: the first one holds the image's start.
        let want = ((size - w.written()) as usize).min(buf.len());
        let mut fill = 0;
        while fill < want {
            match req.read(&mut buf[fill..want]) {
                Ok(0) => break,
                Ok(n) => fill += n,
                Err(e) => {
                    failed = Some(format!("receiving: {e:?}"));
                    break;
                }
            }
        }
        if failed.is_some() {
            break;
        }
        if fill < want {
            failed = Some(format!("the upload ended after {} of {size} B", w.written() as usize + fill));
            break;
        }
        if let Err(r) = w.write(&buf[..fill]) {
            failed = Some(r.message);
            break;
        }
        ST.lock().unwrap().done = w.written();
    }
    let result = match failed {
        Some(e) => Err(e),
        None => w.finish().map_err(|r| r.message),
    };
    match result {
        Ok(version) => {
            info!("upload: {version} written");
            match crate::boot_app(&format!("{version} uploaded")) {
                Ok(()) => reply(req, 200, &format!("{{\"version\":{},\"rebooting\":true}}", hub_update::json::quote(&version))),
                Err(e) => error(req, 500, "failed", &format!("{version} written, not selected: {e}")),
            }
        }
        Err(e) => {
            warn!("upload: {e}");
            ST.lock().unwrap().set(Phase::Failed, &e);
            error(req, 400, "refused", &e)
        }
    }
}

/// Starts the server; it runs as long as the handle lives.
pub fn start(token: Option<String>) -> Option<EspHttpServer<'static>> {
    let conf = Configuration { stack_size: 8192, max_open_sockets: 4, max_uri_handlers: 8, ..Default::default() };
    let mut server = match EspHttpServer::new(&conf) {
        Ok(s) => s,
        Err(e) => {
            warn!("HTTP server: {e}");
            return None;
        }
    };
    let token: &'static Option<String> = Box::leak(Box::new(token));
    let r = (|| -> Result<(), esp_idf_svc::sys::EspError> {
        server.fn_handler("/", Method::Get, |req| {
            ST.lock().unwrap().client(false);
            req.into_response(200, None, &[("Content-Type", "text/html"), ("Cache-Control", "no-store")])?.write_all(PAGE.as_bytes())
        })?;
        server.fn_handler(http::STATUS, Method::Get, |req| {
            let body = {
                let mut s = ST.lock().unwrap();
                s.client(false);
                s.json()
            };
            reply(req, 200, &body)
        })?;
        server.fn_handler(http::UPLOAD, Method::Post, move |req| {
            ST.lock().unwrap().client(true);
            if !authorized(&req, token.as_deref()) {
                return error(req, 401, "unauthorized", "the hub's API token is needed (Authorization: Bearer <token>)");
            }
            upload(req)
        })?;
        server.fn_handler(http::BOOT, Method::Post, move |req| {
            ST.lock().unwrap().client(true);
            if !authorized(&req, token.as_deref()) {
                return error(req, 401, "unauthorized", "the hub's API token is needed");
            }
            let s = ST.lock().unwrap();
            let bootable = !s.busy() && !s.slot_written && !s.select_failed && s.app.state != hub_update::handoff::AppState::Empty;
            drop(s);
            if !bootable {
                return error(req, 409, "unavailable", "the app slot holds no valid hub firmware: upload or install one");
            }
            let r = reply(req, 200, "{\"rebooting\":true}");
            let _ = crate::boot_app("asked by a client");
            r
        })?;
        #[cfg(feature = "https")]
        server.fn_handler(http::INSTALL, Method::Post, move |req| {
            ST.lock().unwrap().client(true);
            if !authorized(&req, token.as_deref()) {
                return error(req, 401, "unauthorized", "the hub's API token is needed");
            }
            let tag = req.uri().split_once("tag=").map(|(_, t)| t.split('&').next().unwrap_or("").to_string()).filter(|t| !t.is_empty());
            if ST.lock().unwrap().busy() {
                return error(req, 409, "busy", "an install or upload is running");
            }
            if !ST.lock().unwrap().trust {
                return error(req, 503, "unavailable", crate::install::NO_TRUST);
            }
            let board = ST.lock().unwrap().board.clone();
            crate::install::start(crate::install::Job { tag, board, expect: None, from: None }, "asked by a client");
            reply(req, 202, "{\"started\":true}")
        })?;
        Ok(())
    })();
    if let Err(e) = r {
        warn!("HTTP handlers: {e}");
    }
    Some(server)
}
