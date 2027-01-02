//! The hub's embedded web UI (`web/index.html`): a static page (HTML, CSS
//! and JS, no framework, no CDN) that talks only to the WebSocket JSON API
//! on `/api` (device-support 14), and the rarely used tabs it loads when
//! they are first opened (`web/ui/<name>.html`, [`MODULES`]). Served at `/`
//! and `/ui/<build>/<name>.js` by the firmware's esp_http_server and by
//! `hubctl serve`, pre-compressed.
#![no_std]

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod bundle;
#[cfg(test)]
mod minify;
#[cfg(test)]
mod variant;

/// The page, gzip-compressed at build time (`Content-Encoding: gzip`).
pub const INDEX_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.html.gz"));

/// The setup access point's page (`web/setup.html`, gzip-compressed): Wi-Fi
/// credentials and Ethernet only, each after a confirmation on the hub,
/// through the `/setup/*` requests only (never the API, never the token).
pub const SETUP_HTML_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/setup.html.gz"));

/// How deep the setup page's POST bodies nest (`{"s": …, "wifi": {"ssid":
/// …, "pass": …}}`): the firmware refuses a deeper body unparsed, on the
/// HTTP server's small stack, from any host of the LAN.
pub const SETUP_BODY_DEPTH: usize = 2;

/// Budget of [`SETUP_HTML_GZ`] (it counts in every image's flash; served
/// from flash as it is, no RAM): the hold's countdown and the hub's new
/// address after a Wi-Fi change took it from 2.3 to 3.1 KiB.
pub const SETUP_BUDGET: usize = 3584;

// Headroom policy: every budget stays a margin above the largest variant
// (gateway + advanced + OTA), so an ordinary UI change fits without a
// budget change: when raised to 46 and 62 KiB (with the automation
// editor's rows), about 6 KiB on the page, 7 KiB in all, 1 KiB per module.
// A smaller compression keeps the margins it found: Zopfli (`bundle::gzip`,
// some 1.7 KB less on the page and 2 KB in all) lowered the page and total
// budgets by 2 KiB, so the bytes it saved stay saved. The total was raised
// again for the updates through the S3's updater.
// The budgets only make growth deliberate; the firmware image's slot
// (`tools/make-app-image.sh` `MAX_APP_BYTES`; 186 144 B, about 182 KiB,
// free in the 8 MB S3 image at 0.4.4) is the hard limit. A change that
// eats into the headroom says so with its size delta; once a variant is
// within about 1 KiB of a budget, raise the budgets by the same margins
// again. Two changes that raise them at once keep the larger value.

/// Budget of the compressed page in every image variant (raised from
/// 32 KiB for the 8 MB image's OTA and reporting UI, from 34 KiB for the
/// device page's event entities and the catalog update before shards;
/// since then the rare tabs are [`MODULES`]; from 36 KiB for the entity
/// icons, some 5.3 KiB; from 40 KiB for the automation editor's rows, some
/// 1.3 KiB; from 42 KiB to restore the headroom above; lowered from 46 KiB
/// with Zopfli; from 44 KiB, where the largest variant, 44 826 B, went to
/// 45 078 B with the NCP's update over its own link (`FW_*`), +252 B, to
/// restore the headroom; from 46 KiB, where the largest variant, 47 029 B,
/// went to 47 233 B with the Green Power warnings, +204 B; from 47 KiB,
/// where the largest variant, 47 703 B, had 425 B left, for the recovery of
/// a radio that does not answer: the Linux hub's went from 46 980 B to
/// 48 130 B, the 4 MB S3's from 46 002 B to 47 266 B); it counts in the
/// firmware image.
pub const PAGE_BUDGET: usize = 48 * 1024;

/// Budgets of the compressed modules (in any variant): the device
/// definitions (`defs`, in the Catalog tab), Catalog, the ZCL console, Updates, the migration wizard, the device
/// page's diagnostics (each raised by 1 KiB for the headroom above; the
/// diagnostics again from 3 KiB for the crash reports' text, some 1 KiB),
/// the Zigbee radio card, the install codes (Network), the Health tab, the
/// TI radio's streamed update (feature `ti-update`), the join workarounds
/// (Settings), the problem reports (`rep`: Diagnostics, a device page), the
/// Linux hub's update settings and own update (`upd`, feature `linux`).
// Sorted, one entry per line: additions from parallel pull requests merge
// without conflicts (CONTRIBUTING.md, "Registries and lists").
pub const MODULE_BUDGETS: &[(&str, usize)] = &[
    ("catalog", 5 * 1024),
    ("defs", 4 * 1024),
    ("diag", 4 * 1024),
    ("health", 7 * 1024),
    ("held", 1024),
    ("icode", 3 * 1024),
    ("mfr", 1024),
    ("mig", 5 * 1024),
    ("ota", 4 * 1024),
    ("radio", 3 * 1024),
    ("rep", 4 * 1024),
    ("tiup", 2 * 1024),
    ("upd", 2 * 1024),
    ("zcl", 6 * 1024),
];

/// Budget of the page and all its modules, compressed, in every variant
/// but the developer edition: what the web UI takes of the firmware image
/// (each file compressed alone costs some 3 KiB more than one page; raised
/// from 44 KiB for the migration wizard's module, from 48 KiB for the
/// entity icons, from 54 KiB for the automation editor's rows, from 56
/// KiB, where the largest variant had under 1 KiB left, to restore the
/// headroom above; lowered from 62 KiB with Zopfli; from 60 KiB, where the
/// largest variant, 60 631 B, went to 62 074 B with the updates through the
/// S3's updater (+1 443 B), to restore it again; from 68 KiB, where the
/// largest variant, 68 676 B, went to 69 973 B with the TI radio's
/// streamed update in the gateway's, +1 297 B; from 72 KiB, where the
/// largest variant, 73 548 B after the zigbee-rs radios' updates over their
/// own link, went to 74 319 B with the join workarounds' card, +771 B;
/// from 73 KiB, where 7 B were left, for the Green Power warnings; from
/// 74 KiB, where 51 B were left, for the definition editor's line numbers,
/// the pending commands and lux/raw: 75 725 B went to 76 476 B, +751 B).
/// From 75 KiB for Network Doctor and recent incidents.
/// Variants without the problem reports (feature `report`: the lite
/// edition, the 4 MB S3s, whose flash is tight) keep it; the others have
/// [`REPORT_TOTAL_BUDGET`] ([`total_budget`]).
pub const TOTAL_BUDGET: usize = 77 * 1024;

/// [`TOTAL_BUDGET`] of the developer edition ("devtools": feature `dev`,
/// the `tbr-hub-<ver>-8mb-devtools` and Dongle-M devtools images), with
/// room for its developer tools (raised from 64 and 68 KiB, lowered from
/// 76 KiB, with [`TOTAL_BUDGET`]); now includes Device Lab.
pub const DEV_TOTAL_BUDGET: usize = 79 * 1024;

/// [`TOTAL_BUDGET`] of the variants with the problem reports (feature
/// `report`: the full images, 8 MB and up): the largest variant, 74 631 B,
/// went to 77 466 B with their module `rep`, +2 835 B; 4 KiB more keeps
/// about 1.4 KiB of headroom. Raised from 77 KiB, where 52 B were left, for
/// a restore's link keys: 78 796 B went to 79 070 B, +274 B; from 78 KiB,
/// where 184 B were left, with [`TOTAL_BUDGET`]: 79 688 B to 80 453 B.
pub const REPORT_TOTAL_BUDGET: usize = 81 * 1024;

/// [`DEV_TOTAL_BUDGET`] with the problem reports: the largest devtools
/// variant, 74 533 B, went to 77 381 B with their module; from 78 KiB with
/// [`TOTAL_BUDGET`]: 79 137 B to 79 916 B.
pub const REPORT_DEV_TOTAL_BUDGET: usize = 83 * 1024;

/// The budget of the page and all its modules of a variant: the developer
/// edition's (`dev`) or not, with the problem reports (`report`) or not.
pub const fn total_budget(dev: bool, report: bool) -> usize {
    match (dev, report) {
        (false, false) => TOTAL_BUDGET,
        (true, false) => DEV_TOTAL_BUDGET,
        (false, true) => REPORT_TOTAL_BUDGET,
        (true, true) => REPORT_DEV_TOTAL_BUDGET,
    }
}

/// Strong ETag of [`INDEX_HTML_GZ`], with its quotes.
pub const ETAG: &str = include_str!(concat!(env!("OUT_DIR"), "/etag"));

/// Response headers of the page (besides the status line).
pub const HEADERS: [(&str, &str); 4] = [
    ("Content-Type", "text/html; charset=utf-8"),
    ("Content-Encoding", "gzip"),
    ("Cache-Control", "no-cache"),
    ("ETag", ETAG),
];

/// Whether an `If-None-Match` header value matches the page (answer 304).
pub fn not_modified(if_none_match: &str) -> bool {
    matches(if_none_match, ETAG)
}

/// Whether an `If-None-Match` header value matches `etag` (quoted).
pub fn matches(if_none_match: &str, etag: &str) -> bool {
    if_none_match.trim() == "*" || if_none_match.split(',').any(|t| t.trim().trim_start_matches("W/") == etag)
}

/// Who may load a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Every page of this build (its tab is there).
    Always,
    /// Only while the hub's developer mode is on (`hub/developer/set`):
    /// the developer tools of the normal images (the developer edition
    /// has them [`Gate::Always`]).
    DeveloperMode,
}

/// A tab loaded on demand: a classic script for the page's scope, its
/// first line the build hash and the tab's markup.
#[derive(Debug)]
pub struct Module {
    /// The `data-mod` of its tab: `catalog` (with `defs`, the device
    /// definitions, inside), `zcl`, `ota`, `mig`
    /// (the migration wizard in Settings), `diag` (the device page's
    /// diagnostics; its markup is empty, the panel is built per device).
    pub name: &'static str,
    /// `/ui/<BUILD>/<name>.js`: of this build only, so a browser's cache
    /// never mixes builds; another build's path is not found (404) and the
    /// page reloads.
    pub path: &'static str,
    /// gzip-compressed (`Content-Encoding: gzip`).
    pub gz: &'static [u8],
    /// Strong ETag, with its quotes.
    pub etag: &'static str,
    pub gate: Gate,
}

impl Module {
    /// Whether to serve it now (else 403), with the hub's developer mode.
    pub fn served(&self, developer_mode: bool) -> bool {
        self.gate == Gate::Always || developer_mode
    }

    /// Its `Cache-Control`: kept for good (the path changes with every
    /// build); a gated one is asked again at every load (304 while the
    /// gate is open), so a browser's cache does not outlive the gate.
    pub fn cache_control(&self) -> &'static str {
        match self.gate {
            Gate::Always => "public, max-age=31536000, immutable",
            Gate::DeveloperMode => "no-cache",
        }
    }

    /// Response headers of a 200 (besides the status line).
    pub fn headers(&self) -> [(&'static str, &'static str); 4] {
        [
            ("Content-Type", "text/javascript; charset=utf-8"),
            ("Content-Encoding", "gzip"),
            ("Cache-Control", self.cache_control()),
            ("ETag", self.etag),
        ]
    }
}

include!(concat!(env!("OUT_DIR"), "/ui.rs"));

/// The module at a request path, of this build only.
pub fn module(path: &str) -> Option<&'static Module> {
    MODULES.iter().find(|m| m.path == path)
}

#[cfg(test)]
mod tests {
    use super::bundle::{self, Bundle};
    use super::variant::{Features, select};
    use super::*;
    use std::format;
    use std::string::{String, ToString};
    use std::vec::Vec;

    fn src(name: &str) -> String {
        match name {
            "index.html" => include_str!("../web/index.html"),
            "ui/defs.html" => include_str!("../web/ui/defs.html"),
            "ui/catalog.html" => include_str!("../web/ui/catalog.html"),
            "ui/zcl.html" => include_str!("../web/ui/zcl.html"),
            "ui/ota.html" => include_str!("../web/ui/ota.html"),
            "ui/mig.html" => include_str!("../web/ui/mig.html"),
            "ui/diag.html" => include_str!("../web/ui/diag.html"),
            "ui/radio.html" => include_str!("../web/ui/radio.html"),
            "ui/icode.html" => include_str!("../web/ui/icode.html"),
            "ui/health.html" => include_str!("../web/ui/health.html"),
            "ui/tiup.html" => include_str!("../web/ui/tiup.html"),
            "ui/held.html" => include_str!("../web/ui/held.html"),
            "ui/mfr.html" => include_str!("../web/ui/mfr.html"),
            "ui/rep.html" => include_str!("../web/ui/rep.html"),
            "ui/upd.html" => include_str!("../web/ui/upd.html"),
            _ => panic!("no web/{name}"),
        }
        .to_string()
    }

    fn build(f: Features) -> Bundle {
        bundle::bundle(f, &src).unwrap_or_else(|e| panic!("{f:?}: {e}"))
    }

    /// The page and the modules of a variant as selected, not minified
    /// (for what a variant contains).
    fn text(f: Features) -> String {
        let mut t = select(&src("index.html"), &f.sections()).unwrap();
        for (name, _) in bundle::modules(f) {
            t.push_str(&select(&src(&format!("ui/{name}.html")), &f.sections()).unwrap());
        }
        t
    }

    const BUILT: Features = Features {
        advanced: cfg!(feature = "advanced"),
        ota: cfg!(feature = "ota"),
        ota_store: cfg!(feature = "ota-store"),
        gateway: cfg!(feature = "gateway"),
        dev: cfg!(feature = "dev"),
        health_extras: cfg!(feature = "health-extras"),
        ti_update: cfg!(feature = "ti-update"),
        report: cfg!(feature = "report"),
        matter: cfg!(feature = "matter"),
        linux: cfg!(feature = "linux"),
        iram: cfg!(feature = "iram"),
    };

    const PLAIN: Features = Features {
        advanced: false,
        ota: false,
        ota_store: false,
        gateway: false,
        dev: false,
        health_extras: false,
        ti_update: false,
        report: false,
        matter: false,
        linux: false,
        iram: false,
    };

    fn gunzip(gz: &[u8]) -> String {
        assert_eq!(&gz[..4], &[0x1f, 0x8b, 8, 0], "gzip, deflate, no optional fields");
        let body = &gz[10..gz.len() - 8];
        let data = miniz_oxide::inflate::decompress_to_vec(body).expect("deflate stream");
        let isize = u32::from_le_bytes(gz[gz.len() - 4..].try_into().unwrap());
        assert_eq!(isize as usize, data.len());
        String::from_utf8(data).unwrap()
    }

    /// The page's script.
    fn script(html: &str) -> String {
        let a = html.find("<script>").unwrap() + "<script>".len();
        html[a..a + html[a..].find("</script>").unwrap()].to_string()
    }

    /// Runs `js` in Node (`stdin` its input); true when Node is not installed.
    fn node(js: &str, stdin: &str) -> bool {
        use std::io::Write;
        let Ok(mut node) = std::process::Command::new("node")
            .args(["-e", js])
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            return true;
        };
        node.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = node.wait_with_output().unwrap();
        let _ = std::io::stderr().write_all(&out.stderr);
        out.status.success()
    }

    #[test]
    fn embedded_page_and_modules_are_the_build() {
        let b = build(BUILT);
        assert_eq!(gunzip(INDEX_HTML_GZ), b.page);
        assert_eq!(BUILD, b.build);
        assert_eq!(MODULES.len(), b.modules.len());
        for (m, want) in MODULES.iter().zip(&b.modules) {
            assert_eq!((m.name, gunzip(m.gz)), (want.name, want.js.clone()));
            assert_eq!(m.path, format!("/ui/{BUILD}/{}.js", m.name));
            assert_eq!(m.gate, if want.developer { Gate::DeveloperMode } else { Gate::Always });
            assert_eq!(m.etag, bundle::etag(m.gz));
        }
    }

    /// Every variant's Settings tab loads the Zigbee radio card: its
    /// loader is outside the sections a variant strips.
    #[test]
    fn every_variant_loads_the_radio_card() {
        for f in Features::all() {
            let b = build(f);
            assert!(b.page.contains(r#"ui("radio",1).then(()=>rdLoad())"#), "{f:?}: no loader of the radio card");
            assert!(b.modules.iter().any(|m| m.name == "radio"), "{f:?}: no radio module");
        }
    }

    /// This build's page and modules within their budgets, as `build.rs`
    /// compressed them (nothing compressed again: every feature selection
    /// checks its own; [`every_variant_fits_its_budgets`] all of them).
    #[test]
    fn the_built_page_and_modules_fit_their_budgets() {
        assert!(INDEX_HTML_GZ.len() <= PAGE_BUDGET, "page {} B compressed", INDEX_HTML_GZ.len());
        let mut total = INDEX_HTML_GZ.len();
        for m in MODULES {
            let budget = MODULE_BUDGETS.iter().find(|(n, _)| *n == m.name).expect("a module budget").1;
            assert!(m.gz.len() <= budget, "module {} {} B compressed, budget {budget}", m.name, m.gz.len());
            total += m.gz.len();
        }
        let limit = total_budget(BUILT.dev, BUILT.report);
        assert!(total <= limit, "{total} B compressed in all, budget {limit}");
    }

    /// The page (the core) within [`PAGE_BUDGET`], each module within its
    /// budget and all of them within the total budget, in every variant
    /// (compressed as `build.rs` does, each variant on its own thread:
    /// Zopfli takes about a second a variant); `--nocapture` prints the
    /// sizes. The same for every feature selection: CI runs it once
    /// (`cargo test -p hub-web -- --ignored`), not in each selection's run.
    #[test]
    #[ignore = "all 164 variants compressed again: once per CI run, `cargo test -p hub-web -- --ignored`"]
    fn every_variant_fits_its_budgets() {
        let sizes: Vec<(Features, usize, Vec<(&str, usize)>)> = std::thread::scope(|s| {
            let jobs: Vec<_> = Features::all()
                .into_iter()
                .map(|f| {
                    s.spawn(move || {
                        let b = build(f);
                        let modules = b.modules.iter().map(|m| (m.name, bundle::gzip(m.js.as_bytes()).len())).collect();
                        (f, bundle::gzip(b.page.as_bytes()).len(), modules)
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        std::eprintln!("variant: page + modules = total of its budget (gzip, B)");
        for (f, page, modules) in sizes {
            let mut total = page;
            let mut row = format!("page {page}");
            for (name, gz) in modules {
                let budget = MODULE_BUDGETS.iter().find(|(n, _)| *n == name).expect("a module budget").1;
                assert!(gz <= budget, "{f:?}: module {name} {gz} B compressed, budget {budget}");
                total += gz;
                row.push_str(&format!(" + {name} {gz}"));
            }
            assert!(page <= PAGE_BUDGET, "{f:?}: page {page} B compressed");
            assert_total(f, total);
            std::eprintln!("{f:?}: {row} = {total} of {}", total_budget(f.dev, f.report));
            if f == BUILT {
                assert_eq!(page, INDEX_HTML_GZ.len());
            }
        }
    }

    /// The problem reports' larger budget is only theirs: a variant
    /// without `report` over its budget fails, the same total
    /// with `report` fits.
    #[test]
    fn only_report_variants_have_the_larger_total_budget() {
        for f in Features::all() {
            let over = if f.dev { DEV_TOTAL_BUDGET } else { TOTAL_BUDGET } + 1;
            let fails = std::panic::catch_unwind(|| assert_total(f, over)).is_err();
            assert_eq!(fails, !f.report, "{f:?}: {over} B");
            assert!(std::panic::catch_unwind(|| assert_total(f, over - 1)).is_ok(), "{f:?}");
        }
    }

    /// A variant's page and modules within its total budget.
    fn assert_total(f: Features, total: usize) {
        let limit = total_budget(f.dev, f.report);
        assert!(total <= limit, "{f:?}: {total} B compressed in all, budget {limit}");
    }

    /// From `s[i]` (an opening parenthesis) to its closing one, strings
    /// skipped: the end's index.
    fn closing(s: &[u8], mut i: usize) -> usize {
        let mut depth = 0;
        while i < s.len() {
            match s[i] {
                q @ (b'"' | b'\'' | b'`') => {
                    i += 1;
                    while s[i] != q {
                        i += if s[i] == b'\\' { 2 } else { 1 };
                    }
                }
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        panic!("unbalanced");
    }

    /// Issue #374: a tab's first visit runs `ui(<module>).then(<callback>)`
    /// before the module is loaded. Each such call in the page and the
    /// modules runs in Node with only the calling file loaded: the callback
    /// must not name a function of the module that is still loading (as
    /// `.then(dfTab)` did: "dfTab is not defined", the Catalog's device
    /// selector empty until the second visit), and once the module is
    /// loaded the callback runs.
    #[test]
    fn a_tabs_first_visit_waits_for_its_module() {
        let fun = |js: &str| -> Vec<String> {
            js.split("function ").skip(1).filter_map(|t| t.split('(').next()).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')).map(String::from).collect()
        };
        let page = script(&src("index.html"));
        let global = fun(&page);
        let mut defs = Vec::new();
        let mut files = std::vec![("index".to_string(), page)];
        for m in bundle::SOURCES {
            let js = script(&src(&format!("ui/{m}.html")));
            for n in fun(&js).into_iter().filter(|n| !global.contains(n)) {
                defs.push(format!("{n:?}:{m:?}"));
            }
            files.push((m.to_string(), js));
        }
        let mut calls = Vec::new();
        for (file, js) in &files {
            let b = js.as_bytes();
            for (at, _) in js.match_indices("ui(\"") {
                if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_') {
                    continue;
                }
                let end = closing(b, at + 2) + 1;
                if !js[end..].starts_with(".then(") {
                    continue;
                }
                let expr = &js[at..closing(b, end + 5) + 1];
                calls.push(format!("{{\"file\":{file:?},\"expr\":{expr:?}}}"));
            }
        }
        assert!(calls.len() >= 4, "{calls:?}");
        let input = format!("{{\"calls\":[{}],\"defs\":{{{}}}}}", calls.join(","), defs.join(","));
        let js = r#"
const {calls,defs}=JSON.parse(require("fs").readFileSync(0,"utf8")),vm=require("vm"),bad=[];
(async()=>{for(const c of calls){
 const loaded=new Set([c.file]),called=[];let load;
 const scope=new Proxy({},{has:()=>true,get(_,k){
  if(k===Symbol.unscopables)return;
  if(k=="ui")return n=>new Promise(r=>load=()=>{loaded.add(n);r()});
  if(k in globalThis)return globalThis[k];
  if(defs[k]&&!loaded.has(defs[k]))throw new ReferenceError(k+" is not defined");
  return stub(k)}}),stub=k=>new Proxy(function(){},{get:(_,p)=>p=="then"?undefined:stub(k),apply:()=>{called.push(k);return Promise.resolve()}});
 try{const p=vm.runInNewContext("with(scope){"+c.expr+"}",{scope});load();await p}
 catch(e){bad.push(c.file+": "+c.expr+": "+e.message);continue}
 if(!called.length)bad.push(c.file+": "+c.expr+": nothing ran once the module was loaded")}
 if(bad.length){console.error(bad.join("\n"));process.exit(1)}})();
"#;
        assert!(node(js, &input), "a module's function named before the module is loaded");
    }

    /// Every build has its own hash: the page's `UIB`, the path and the
    /// first line of every module (which the page checks before running
    /// it). A change to one module changes them all, so a browser's cache
    /// never mixes a firmware update's modules with older ones.
    #[test]
    fn modules_carry_the_build_hash() {
        let mut seen = std::collections::BTreeSet::new();
        for f in Features::all() {
            let b = build(f);
            assert!(seen.insert(b.build.clone()), "{f:?}: the same build hash as another variant");
            assert_eq!(b.build.len(), 16);
            assert_eq!(b.page.matches(&format!("UIB=\"{}\"", b.build)).count(), 1);
            assert!(!b.page.contains(bundle::BUILD_PLACEHOLDER));
            for m in &b.modules {
                assert!(m.js.starts_with(&bundle::header(&b.build, m.name)), "{}", m.name);
                // Its place: in the page, or in another module (defs in the Catalog's).
                let place = format!("data-mod=\"{}\"", m.name);
                let host = b.modules.iter().any(|o| o.name != m.name && o.js.contains(&format!("data-mod=\\\"{}\\\"", m.name)) || o.js.contains(&place));
                assert!(b.page.contains(&place) || host, "{f:?}: no place for {}", m.name);
            }
        }
        let changed = |name: &str| {
            let alt = |n: &str| if n == name { src(n).replacen("<script>\n", "<script>\nlet zzChanged=1;\n", 1) } else { src(n) };
            bundle::bundle(BUILT, &alt).unwrap()
        };
        let b = build(BUILT);
        for name in ["index.html", "ui/defs.html", "ui/catalog.html"] {
            let c = changed(name);
            assert_ne!(c.build, b.build, "{name}");
            assert!(c.modules.iter().all(|m| !m.js.starts_with(&bundle::header(&b.build, m.name))));
        }
        for m in MODULES {
            assert!(module(m.path).is_some_and(|x| x.name == m.name));
            assert!(module(&m.path.replace(BUILD, "0000000000000000")).is_none(), "another build's module");
            assert!(m.etag.starts_with('"') && m.etag.ends_with('"') && m.etag.len() == 18 && matches(m.etag, m.etag));
        }
        assert!(module("/ui/x.js").is_none() && module("/").is_none());
    }

    /// The ZCL console: a module of the advanced images behind the hub's
    /// developer mode (the page shows its tab when hub/info says so and has
    /// the switch), always in the developer edition (no switch); none in
    /// the basic images.
    #[test]
    fn console_module_follows_developer_mode() {
        for f in Features::all() {
            let b = build(f);
            let zcl = b.modules.iter().find(|m| m.name == "zcl");
            let page = &b.page;
            match (f.advanced, f.dev) {
                (false, _) => assert!(zcl.is_none() && !page.contains("data-tab=\"zcl\"")),
                (true, false) => {
                    assert!(zcl.unwrap().developer);
                    assert!(page.contains("data-tab=\"zcl\" data-title=\"ZCL\" data-need=\"developer_mode\" data-mod=\"zcl\""));
                    assert!(page.contains("\"hub/developer/set\"") && page.contains("id=\"dvm\""));
                    assert!(!page.contains("Developer edition"));
                }
                (true, true) => {
                    assert!(!zcl.unwrap().developer);
                    assert!(page.contains("data-tab=\"zcl\" data-title=\"ZCL\" data-mod=\"zcl\""));
                    assert!(!page.contains("data-need=\"developer_mode\"") && !page.contains("id=\"dvm\""));
                    assert!(page.contains("Developer edition (devtools)"));
                }
            }
            assert!(b.modules.iter().filter(|m| m.name != "zcl").all(|m| !m.developer));
        }
        let m = |gate| Module { name: "x", path: "/ui/x/x.js", gz: &[], etag: "\"\"", gate };
        assert!(m(Gate::Always).served(false) && m(Gate::Always).served(true));
        assert!(!m(Gate::DeveloperMode).served(false) && m(Gate::DeveloperMode).served(true));
        // A gated module is not kept by the browser past the gate.
        assert!(m(Gate::Always).cache_control().contains("immutable"));
        assert_eq!(m(Gate::DeveloperMode).cache_control(), "no-cache");
    }

    /// Every variant shows only what the hub has (API 1.11): the MQTT card,
    /// the Green Power tab and the beacon scan behind their `maintenance`
    /// features (gated again when `hub_updated` brings them); one Catalog tab
    /// with the device definitions in it, no "Converters"; a Firmware card
    /// in Settings in every image, its upload behind `firmware`; other
    /// products named only where the feature is about them (the migration,
    /// the MQTT bridge's topics, the pictures' site).
    #[test]
    fn every_variant_shows_only_what_the_hub_has() {
        let allowed = ["Migrate from Zigbee2MQTT or ZHA", "pictures from zigbee2mqtt.io", "Zigbee2MQTT's topics and payloads", "www.zigbee2mqtt.io/images"];
        for f in Features::all() {
            let b = build(f);
            for item in [
                r#"<section class="card f-mqtt" id="mqcard"><h2>MQTT</h2>"#,
                r#"data-tab="gp" data-title="Green Power" data-feat="green_power""#,
                r#"<section class="card f-active_scan"><h2>Zigbee networks nearby</h2>"#,
                r#"<section class="card"><h2>Firmware</h2>"#,
                r#"<div class="row acts f-firmware"><label>Upload firmware file"#,
                "&&(!t.dataset.feat||has(t.dataset.feat))",
                "if(e.maintenance)gate();",
            ] {
                assert!(b.page.contains(item), "{f:?}: {item}");
            }
            assert!(b.page.matches("data-tab=\"catalog\"").count() == 1 && !b.page.contains("data-tab=\"conv\""), "{f:?}");
            let defs = b.modules.iter().find(|m| m.name == "defs").expect("defs module");
            assert!(defs.js.contains("<h2>Device definitions</h2>"), "{f:?}");
            assert!(b.modules.iter().any(|m| m.name == "catalog" && m.js.contains("ui(\"defs\",1).then(()=>{dfTab();ctOff()})")), "{f:?}");
            for js in std::iter::once(&b.page).chain(b.modules.iter().filter(|m| m.name != "mig").map(|m| &m.js)) {
                assert!(!js.contains("Converter") && !js.contains("zhc "), "{f:?}");
                for (i, _) in ["Zigbee2MQTT", "zigbee2mqtt", "ZHA"].iter().flat_map(|n| js.match_indices(n)) {
                    let lo = (0..=i.saturating_sub(40)).rev().find(|&k| js.is_char_boundary(k)).unwrap_or(0);
                    let hi = ((i + 50).min(js.len())..=js.len()).find(|&k| js.is_char_boundary(k)).unwrap_or(js.len());
                    let around = &js[lo..hi];
                    assert!(allowed.iter().any(|a| around.contains(a)), "{f:?}: another product named: {around}");
                }
            }
        }
    }

    /// A release's whole-flash (merged) image taken apart in the page (run
    /// in Node when it is installed): the H2's (bootloader at 0) gives its
    /// app (ota_0), bootloader and table, each as long as its image header
    /// says; the classic ESP32's (bootloader at 0x1000; the lite table's
    /// factory is the updater) its ota_0 app and no bootloader; an app file
    /// stays as it is; a table without an app is refused. The NCP firmware
    /// line names its protocol by backend (none for Z-Stack, whose MT
    /// version is in its text). The pinned radio image's version is matched
    /// in the running firmware's text (that version or a newer one: nothing
    /// to offer); the image offered is the first the radio's bootloader
    /// takes.
    #[test]
    fn merged_images_and_ncp_protocols() {
        let page = include_str!("../web/index.html");
        let a = page.find("function unmerge(u){").expect("unmerge()");
        let unmerge = &page[a..a + page[a..].find("\nasync function gnUp").expect("its end")];
        let ncp = page.lines().find(|l| l.starts_with("const ncpFw=")).expect("ncpFw");
        let same = page.lines().find(|l| l.starts_with("const gnAhead=")).expect("gnAhead");
        let pick = page.lines().find(|l| l.starts_with("const gnPick=")).expect("gnPick");
        let js = format!(
            "{unmerge}\n{ncp}\n{same}\n{pick}\n{}",
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
// An ESP image at o: n segments of the given lengths, the hash appended or not; its length.
function img(u,o,segs,hash){u[o]=0xE9;u[o+1]=segs.length;u[o+23]=hash?1:0;let p=o+24;for(const l of segs){new DataView(u.buffer).setUint32(p+4,l,true);p+=8+l}return((p+16)&~15)-o+(hash?32:0)}
function table(u,rows){let o=0x8000;u.fill(0xFF,o,0x8C00);for(const[t,s,off,sz]of rows){u[o]=0xAA;u[o+1]=0x50;u[o+2]=t;u[o+3]=s;const d=new DataView(u.buffer);d.setUint32(o+4,off,true);if(sz)d.setUint32(o+8,sz,true);o+=32}}
let u=new Uint8Array(0x40000).fill(0xFF);const bl=img(u,0,[100,30],false);table(u,[[1,2,0x9000],[1,0,0xD000],[0,0x10,0x10000]]);const ap=img(u,0x10000,[5000,7,333],true);
let m=unmerge(u);eq([m.app.length,m.app.byteOffset,m.bootloader.length,m.table.length,m.h2],[ap,0x10000,bl,0xC00,false]);
// The H2 NCP's layout: otadata at 0x9000, an ota_0 at 0x10000 that holds the app; else refused before any upload.
table(u,[[1,0,0x9000,0x2000],[0,0x10,0x10000,0x1E0000]]);eq(unmerge(u).h2,true);
table(u,[[1,0,0x9000,0x2000],[0,0x10,0x10000,0x1000]]);eq(unmerge(u).h2,false);
table(u,[[1,0,0xA000,0x2000],[0,0x10,0x10000,0x1E0000]]);eq(unmerge(u).h2,false);
// A plain app with AA 50 at 0x8000 by chance (its description at 0x20): not taken apart.
const p=new Uint8Array(0x10000).fill(7);img(p,0,[0x9000],true);new DataView(p.buffer).setUint32(32,0xABCD5432,true);p[0x8000]=0xAA;p[0x8001]=0x50;eq(unmerge(p),null);
u=new Uint8Array(0x40000).fill(0xFF);img(u,0x1000,[64],false);table(u,[[1,2,0x9000],[0,0,0x10000],[0,0x10,0x20000]]);const hub=img(u,0x20000,[1000],true);img(u,0x10000,[50],true);
m=unmerge(u);eq([m.app.byteOffset,m.app.length,m.bootloader],[0x20000,hub,null]);
eq(unmerge(u.subarray(0x20000,0x20000+hub)),null);
u=new Uint8Array(0x10000).fill(0xFF);img(u,0,[10],false);table(u,[[1,2,0x9000]]);
let t="";try{unmerge(u)}catch(e){t=e.message}if(!t.includes("-app.bin"))throw Error("no hint: "+t);
eq(ncpFw({fw:"zigbee-rs NCP 0.1.7",protocol:"2.7",backend:"zrhp"}),"zigbee-rs NCP 0.1.7 · ZRHP 2.7");
eq(ncpFw({fw:"EmberZNet 7.4.4",protocol:"13.0",backend:"ezsp"}),"EmberZNet 7.4.4 · EZSP 13");
eq(ncpFw({fw:"Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)",protocol:"2.7",backend:"znp"}),"Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)");
eq(ncpFw({fw:"x",protocol:"2.7"}),"x");
// The pinned radio image's version against the running firmware's text (network/info ncp.fw): the same or newer.
eq([gnAhead("EmberZNet 7.4.5.0 build 397","7.4.5.0"),gnAhead("EmberZNet 7.4.5.0 build 397","7.4.5"),gnAhead("EmberZNet 7.4.3.0 build 1","7.4.5.0"),
 gnAhead("EmberZNet 7.4.50.0 build 1","7.4.5"),gnAhead("","7.4.5"),gnAhead("zigbee-rs NCP 0.1.7","7.4.5"),
 gnAhead("EmberZNet 9.0.2.0 build 1","8.2.2.0"),gnAhead("EmberZNet 8.2.1.0 build 1","8.2.2.0")],[true,true,false,true,false,false,true,false]);
// The entry the radio's bootloader takes (ZB-GW03: CoolKit's for V1.4, Tasmota's for V1.2, CoolKit's while unknown).
const a={id:"coolkit"},b={id:"tasmota"},pick=(fa,fb)=>gnPick([{...a,fits:fa},{...b,fits:fb}]).map(e=>e&&e.id);
eq([pick(null,null),pick(true,false),pick(false,true),pick(false,false),gnPick([])],[["coolkit",false],["coolkit",false],["tasmota","coolkit"],[null,"coolkit"],[null,void 0]]);
"#
        );
        assert!(node(&js, ""), "merged images and the NCP firmware line");
    }

    /// "Check for update" (run in Node when it is installed): GitHub's
    /// newest release counts for a board with an updater, only when it is a
    /// full hub release higher than the mirror's; without an answer the
    /// mirror's stays.
    #[test]
    fn the_newest_hub_release_is_the_mirrors_or_githubs() {
        let page = include_str!("../web/index.html");
        let part = |from: &str, to: &str| {
            let a = page.find(from).unwrap_or_else(|| panic!("{from}"));
            &page[a..a + page[a..].find(to).unwrap_or_else(|| panic!("{to}"))]
        };
        let js = format!(
            "{}\n{}\n{}",
            part("const REL=", "\nlet rel="),
            part("const relLast=", "\n// gstore:start"),
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const h={tag:"hub-v0.7.7",v:"0.7.7",url:"u"},g=(tag_name,prerelease=false)=>({tag_name,prerelease});
eq(relLast(h,g("hub-v0.7.8")),{tag:"hub-v0.7.8",v:"0.7.8"});eq(relLast(h,g("hub-v0.10.0")).v,"0.10.0");
for(const x of [g("hub-v0.7.7"),g("hub-v0.7.6"),g("hub-v0.7.8",true),g("hub-v0.8.0-rc.1"),g("ncp-v0.9.0"),{message:"API rate limit exceeded"},0,undefined,false])eq(relLast(h,x),h);
// A board that no release of the mirror has: nothing is offered.
eq(relLast(undefined,g("hub-v0.7.8")),undefined);
let gfw={method:"safeboot"},net=0,answer;const sleep=()=>new Promise(r=>setTimeout(r,5));
globalThis.fetch=()=>(net++,answer());
(async()=>{
 answer=async()=>({json:async()=>g("hub-v0.7.8")});eq((await ghLast()).tag_name,"hub-v0.7.8");
 answer=async()=>{throw new TypeError("offline")};eq(relLast(h,await ghLast()),h);
 answer=()=>new Promise(()=>{});eq(relLast(h,await ghLast()),h);
 // The others take the file from the mirror: GitHub is not asked.
 eq(net,3);gfw.method="self";eq(relLast(h,await ghLast()),h);eq(net,3);process.exit(0)})().catch(e=>{console.error(e);process.exit(1)});
"#
        );
        assert!(node(&js, ""), "the newest hub release");
    }

    /// The whole H2 image set from the release mirror (run in Node when it
    /// is installed): app, bootloader and partition table each need their
    /// site file (and keep their signed statements); otadata, which the
    /// mirror does not publish, is left out (the hub writes a blank one).
    #[test]
    fn the_h2_set_from_the_mirror_needs_no_otadata() {
        let page = include_str!("../web/index.html");
        let a = page.find("function relParts(d,board){").expect("relParts()");
        let parts = &page[a..a + page[a..].find("\nasync function gnSet").expect("its end")];
        let js = format!(
            "const REL=\"https://m/\";\n{parts}\n{}",
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const f=(role,site)=>({role,name:role+".bin",sha256:"00",site,statement:"st-"+role,statement_signature:"sig-"+role});
const rel=(files,pre)=>({tag:"ncp-v0.1.11",prerelease:!!pre,boards:[{id:"thread-br-h2-ncp-2mb",files}]});
const d=rs=>({products:[{product:"zrhp-ncp",releases:rs}]}),B="thread-br-h2-ncp-2mb";
const set=[f("app","a/app.bin"),f("bootloader","a/bl.bin"),f("partition_table","a/pt.bin")];
let ps=relParts(d([rel([...set,f("otadata")])]),B);
eq(ps.map(p=>[p.role,p.url,p.release]),[["app","https://m/a/app.bin",{statement:"st-app",signature:"sig-app"}],
 ["bootloader","https://m/a/bl.bin",{statement:"st-bootloader",signature:"sig-bootloader"}],
 ["partition_table","https://m/a/pt.bin",{statement:"st-partition_table",signature:"sig-partition_table"}]]);
eq(relParts(d([rel(set)]),B).length,3);
eq(relParts(d([rel([...set,f("otadata","a/od.bin")])]),B).map(p=>p.role),["app","bootloader","partition_table","otadata"]);
for(const gone of["app","bootloader","partition_table"])eq(relParts(d([rel(set.map(x=>x.role==gone?f(gone):x))]),B),null);
eq(relParts(d([rel(set,true)]),B),null);
eq(relParts(d([rel(set)]),"thread-br-h2-ncp"),null);
"#
        );
        assert!(node(&js, ""), "the H2 set from the mirror");
    }

    /// A radio that does not answer (run in Node when it is installed): the
    /// page shows what the hub says and brings the files it names; it asks
    /// for the hub's own decision (`recover`, never `force`) with the outage
    /// its owner saw, stops when the radio has answered meanwhile, asks once
    /// more when the network may be lost, and drops a set that did not
    /// arrive whole. By hand: the state asked again, `force`, plain words.
    #[test]
    fn a_silent_radio_gets_one_button() {
        let page = include_str!("../web/index.html");
        let part = |from: &str, to: &str| {
            let a = page.find(from).unwrap_or_else(|| panic!("{from}"));
            &page[a..a + page[a..].find(to).unwrap_or_else(|| panic!("{to}"))]
        };
        let js = [
            r##"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw Error(m+": "+a+" != "+b)},has=(t,w)=>{if(!t.includes(w))throw Error(JSON.stringify(w)+" not in: "+t)},not=(t,w)=>{if(t.includes(w))throw Error(JSON.stringify(w)+" in: "+t)};
const els={},node=()=>{const n={text:"",hidden:false,classList:{toggle:(c,h)=>n.hidden=!!h},append(...x){n.text+=x.join("")}};Object.defineProperty(n,"textContent",{get:()=>n.text,set:v=>n.text=v});return n};
const $=s=>els[s]||(els[s]=node()),el=(t,a,...c)=>"["+c.join("")+"]",sleep=()=>Promise.resolve(),toast=t=>log.push("toast "+t),busy=(b,p)=>p,loadNcp=()=>gnSil(),gnZ=()=>false,gnChip=()=>"H2",net={},hub={};
let gnc,log,asks,mirror,says;const confirm=t=>{asks.push(t);return typeof says=="function"?says(t):says};
const f=(role,b)=>({role,name:b+"-"+role,size:4,sha256:"00",site:b+"/"+role,statement:"st-"+b+"-"+role,statement_signature:"sig"});
const board=id=>({id,files:["app","bootloader","partition_table"].map(r=>f(r,id))});
const releases={products:[{product:"zrhp-ncp",releases:[{tag:"ncp-v0.1.17",version:"0.1.17",boards:[board("br4"),board("br2")]}]}]};
globalThis.fetch=async(u,o)=>{if(!o.signal)throw Error("no deadline: "+u);if(mirror&&u.includes(mirror))throw Error("offline");return u.endsWith("releases.json")?{json:async()=>releases}:{arrayBuffer:async()=>new ArrayBuffer(4)}};
// The hub: H2 is what the radio's flash turns out to be, S its state.
let H2,S;
const gnUp=async(u,sha,role,release)=>{log.push("up "+role+" "+release.statement);if(role=="partition_table")S.silent.ready=true};
const call=async(t,p)=>{log.push(p?t+" "+JSON.stringify(p):t);
 if(t=="ncp/update/probe"){S.job=H2.fails?{phase:"failed",message:H2.fails}:{phase:"done"};if(H2.board)S.release_board=H2.board;if(H2.answers)S.silent=null;else Object.assign(S.silent,H2.says)}
 if(t=="ncp/update/start"&&H2.refuses)throw Error(H2.refuses);
 return t=="ncp/update/status"?structuredClone(S):{}},act=call;
const start=(h2={},s={},r={})=>{H2=h2;gnAsk=gnGo=undefined;rel={};log=[];asks=[];says=true;mirror="";S={silent:{outage:7,busy:false,network:null,ready:false},release_board:"br4",job:{},image:null,...s};Object.assign(S.silent||{},r);gnc=structuredClone(S);gnSil()},tick=()=>new Promise(r=>setTimeout(r));
const ups=()=>log.filter(l=>l.startsWith("up ")),started=()=>log.filter(l=>l.startsWith("ncp/update/start"));
"##,
            part("const REL=", "\nlet rel="),
            "\nlet rel={};\n",
            part("function relFind(", "\n"),
            "\n",
            part("function relParts(d,board){", "// hub:end"),
            part("const relBytes=", "\n"),
            "\n",
            part("const relGet=", "\n"),
            "\n",
            part("const gnStart=", "\nasync function gnUp"),
            "\n",
            part("$(\"#gnb\").onclick=", "\n// Install the pinned image"),
            "\n",
            r##"
const GO='ncp/update/start {"confirm":true,"method":"recover","outage":7,"lose_network":false}';
(async()=>{
 // It answers: no card, nothing asked.
 start({},{silent:null});await tick();eq([$("#gns").hidden,log],[true,[]],"it answers");
 // An empty H2 with 2 MB on a new hub.
 start({board:"br2"});await tick();eq([$("#gns").hidden,$("#gnz").text,$("#gnst").text,log],[false,"Install the zigbee-rs radio firmware (0.1.17)","There is no zigbee-rs firmware on the radio, or it does not answer.",[]],"new hub");
 await $("#gnz").onclick();
 for(const w of ["Install the zigbee-rs radio firmware (0.1.17)?","OpenThread","cannot back it up"])has(asks[0],w);
 eq(ups(),["up app st-br2-app","up bootloader st-br2-bootloader","up partition_table st-br2-partition_table"],"the radio's image");
 eq([log.indexOf("ncp/update/probe")<log.indexOf(ups()[0]),started(),asks.length,$("#gnb").disabled],[true,[GO],1,false],"looked at first");
 not(log.join(),"force");
 // The owner says no; the loader does not answer; the radio answers after the look; no release for it.
 start();says=false;await $("#gnz").onclick();eq(log,[],"no");
 start({fails:"no answer from the ROM loader (SYNC)"});await $("#gnz").onclick();has($("#gnp").text,"Not installed: no answer from the ROM loader");eq([ups(),started()],[[],[]],"no loader");
 start({answers:true});await $("#gnz").onclick();has($("#gnp").text,"the radio has answered");eq([ups(),started()],[[],[]],"it answers now");
 start({says:{outage:8}});await $("#gnz").onclick();has($("#gnp").text,"the radio has answered");eq(ups(),[],"another outage");
 start({board:"br8"});await $("#gnz").onclick();has($("#gnp").text,"no release for br8");
 // A file that does not arrive: the set is dropped, nothing started.
 start({board:"br2"});await tick();mirror="partition_table";await $("#gnz").onclick();has($("#gnp").text,"Not installed: offline");eq([log.slice(-1),started()],[["ncp/update/abort"],[]],"half a set");
 // The hub refuses: its words; then the same way again from its RAM, without another look.
 start({board:"br2",refuses:"a restore is under way"});await $("#gnz").onclick();has($("#gnp").text,"Not installed: a restore is under way");
 gnc=structuredClone(S);gnSil();eq($("#gnz").text,"Try again","again");H2.refuses="";log=[];await $("#gnz").onclick();eq(log,[GO,"toast Flashing…"],"again");
 // Busy, or a job at work: no button.
 start({},{},{busy:true});eq([$("#gnz").disabled],[true],"busy");has($("#gnst").text,"something else uses it");
 gnAsk=1;gnc={silent:null,job:{running:true}};gnSil();eq([$("#gns").hidden,$("#gnz").disabled],[false,true],"running");
 // Records of a network: what is known, and no more. No backup is fetched without a click.
 start({},{},{network:"unknown"});has($("#gnst").text,"looks where the radio keeps it");not($("#gnst").text,"not gone");has($("#gnst").text,"[Save the hub's last backup]");
 start({},{},{network:"kept"});has($("#gnst").text,"does not touch the place");await tick();eq(log,[],"no backup fetched");
 // The place is not known after the look: asked once more.
 start({board:"br2"},{},{network:"unknown"});await $("#gnz").onclick();eq(asks.length,2,"asked twice");has(asks[1],"may not find it");eq(started(),[GO.replace("false","true")],"agreed");
 start({board:"br2"},{},{network:"unknown"});says=t=>!t.includes("may not find it");await $("#gnz").onclick();eq([ups(),started()],[[],[]],"not agreed");
 // By hand: the state asked again, force and the outage; an answering radio: neither.
 const by=async s=>{start({},s);gnc={silent:null,image:null};log=[];await $("#gnb").onclick({});return[started()[0],asks[0]]},img={kind:"zrhp",fw:"0.1.17",parts:{app:{},bootloader:{}}};
 let[g,w]=await by({image:img});eq(g,'ncp/update/start {"confirm":true,"reinstall":false,"foreign":false,"method":"auto","force":true,"outage":7}',"by hand");for(const x of ["cannot back it up","does not check","merged.bin"])has(w,x);
 [g,w]=await by({silent:null,image:img});eq(g,'ncp/update/start {"confirm":true,"reinstall":false,"foreign":false,"method":"auto"}',"an answering radio");has(w,"backed up first");not(w,"does not check");
 process.exit(0)})().catch(e=>{console.error(e);process.exit(1)});
"##,
        ]
        .concat();
        assert!(node(&js, ""), "a radio that does not answer");
        // The Check for update line, and a refusal that came before anything was written.
        let line = part("$(\"#gno\").textContent=!rb?", ";$(\"#gni\")");
        let row = part("[\"Flashing\",", ",[\"Last update\"");
        let state = part("const netSt=", "\n");
        let js = format!(
            r##"
{state}
const $=()=>o,o={{}},rb=1,net={{}},gnc={{}},n={{tag:"ncp-v0.1.17"}},say=(nv,nn)=>{{{line};return o.textContent}},row=(j,u,zj)=>{row}[1];
const eq=(a,b)=>{{if(a!==b)throw Error(a+" != "+b)}};
if(say("",false).includes("up to date"))throw Error(say("",false));eq(say("0.1.17",false),"up to date (ncp-v0.1.17)");
eq(netSt({{state:"none",ownership:"unknown",session:"down"}}),"the radio does not answer");eq(netSt({{state:"up",ownership:"owned",session:"ready"}}),"up");eq(netSt({{state:"none",ownership:"lost",session:"ready"}}),"none (lost)");eq(netSt({{}}),undefined);
eq(row({{phase:"failed",message:"refused"}},{{}},{{}}),"failed: refused");eq(row({{phase:"failed",message:"x"}},{{message:"x"}},{{}}),false);
eq(row({{running:true,phase:"writing",sent:1,total:2}},{{}},{{}}),"writing, 50 %");
"##
        );
        assert!(node(&js, ""), "the radio card's lines");
    }

    /// The radio card's choices for the Dongle Max's MG24 (`gkPlan`, run in
    /// Node when it is installed; issue #373): the zigbee-rs NCP is known by
    /// the ZRHP backend or its product (its `fw` is the bare version), and
    /// from it the way back offers the NV clear first, EmberZNet only once
    /// the kept network is held for it.
    #[test]
    fn the_way_back_from_the_zigbee_rs_ncp_starts_with_the_nv_clear() {
        let page = include_str!("../web/index.html");
        let line = |start: &str| {
            let a = page.find(start).unwrap_or_else(|| panic!("{start}"));
            &page[a..a + page[a..].find("\n").unwrap()]
        };
        let a = page.find("function gkPlan(").expect("gkPlan()");
        let plan = &page[a..a + page[a..].find("}}\n").expect("its end") + 2];
        let rel = page.find("const REL=").expect("verOf, newer");
        let helpers = &page[rel..rel + page[rel..].find("\nlet rel=").expect("their end")];
        let js = format!(
            "{}\n{}\n{helpers}\n{plan}\n{}",
            line("const gnAhead="),
            line("const gnZr="),
            r#"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(m+": "+a+" != "+b)};
const pick=p=>[p.z,p.back,p.ember,p.install,p.same];
const zr={backend:"zrhp",fw:"0.1.9",product:"zigbee-rs-ncp"},ez={backend:"ezsp",fw:"EmberZNet 9.1.0.0 build 0"};
const o={version:"9.1.0"},g={v:"0.1.11"},nv={v:"0.1.11"};
// The zigbee-rs NCP runs: the NV clear first, no EmberZNet; a newer NCP installs.
eq(pick(gkPlan(zr,false,o,g,nv)),[true,true,false,true,false],"zrhp");
eq(pick(gkPlan({fw:"0.1.9",product:"zigbee-rs-ncp"},false,o,g,nv)),[true,true,false,true,false],"product only (hub/info)");
eq(pick(gkPlan({...zr,fw:"0.1.11"},false,o,g,nv)),[true,true,false,false,false],"up to date");
// After the NV clear (the network held): EmberZNet, no NV clear again.
eq(pick(gkPlan(zr,true,o,g,nv)),[true,false,true,true,false],"held");
// Before Check for update: no EmberZNet over the zigbee-rs NCP either.
eq(pick(gkPlan(zr,false,o)),[true,false,false,false,false],"no mirror yet");
// EmberZNet runs: the zigbee-rs NCP replaces it; EmberZNet up to date, or offered when older.
eq(pick(gkPlan(ez,false,o,g,nv)),[false,false,false,true,true],"ezsp 9.1.0");
eq(pick(gkPlan({backend:"ezsp",fw:"EmberZNet 7.4.5.0 build 0"},false,o,g,nv)),[false,false,true,true,false],"ezsp 7.4.5");
// Nothing answers: EmberZNet offered (a radio left without firmware).
eq(pick(gkPlan(undefined,false,o)),[false,false,true,false,false],"no NCP");
"#
        );
        assert!(node(&js, ""), "the radio card's choices");
    }

    /// `ncp/update/status` of a ZRHP hub (TBR, PR2) sends `online` as a
    /// bool, of an EZSP hub as the pinned images: the radio card's pick
    /// takes both (a throw leaves the card and the flash progress unrendered).
    #[test]
    fn the_radio_card_takes_online_as_a_flag_or_a_list() {
        let page = include_str!("../web/index.html");
        let a = page.find("const gnPick=").expect("gnPick");
        let pick = &page[a..a + page[a..].find('\n').unwrap()];
        let l = page.find("function loadNcp(){").expect("loadNcp()");
        let s = l + page[l..].find("const[o,x]=gnPick(").expect("its pick");
        let call = &page[s..s + page[s..].find("),").unwrap() + 1];
        let js = format!(
            "{pick}\nconst t=n=>{{{call};return[o&&o.version,x&&x.version]}};\n{}",
            r#"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(m+": "+a+" != "+b)};
for(const online of [true,false,undefined])eq(t({online}),[undefined,undefined],"online: "+online);
eq(t({online:[{version:"9.1.0",fits:false},{version:"8.0.2"}]}),["8.0.2","9.1.0"],"list");
"#
        );
        assert!(node(&js, ""), "online as a flag or a list");
    }

    /// The TI radio's image as the page streams it (run in Node when it is
    /// installed): an Intel HEX file's records (extended linear and segment
    /// addresses) at their addresses, 0xFF between them, up to the last
    /// 8 KiB sector; a CC2674P10's CCFG records (0x50000000) apart, its
    /// image to the last 2 KiB sector; a bad checksum or a file without its
    /// end record refused; the CRC-32 the hub checks (zlib's).
    #[test]
    fn ti_hex_files_become_the_flash_image() {
        let m = src("ui/tiup.html");
        let a = m.find("function tiHex(t){").expect("tiHex()");
        let code = &m[a..m.find("\n// begin (its plan").expect("its end")];
        let js = format!(
            "{code}\n{}",
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const rec=(y,a,d)=>{const b=[d.length,a>>8,a&255,y,...d];return":"+[...b,-b.reduce((s,x)=>s+x)&255].map(x=>x.toString(16).padStart(2,"0")).join("").toUpperCase()};
let t=[rec(4,0,[0,0]),rec(0,0,[0x00,0x40,0x01,0x20,0xC1,0x00,0x00,0x00]),rec(4,0,[0,5]),rec(0,0x7FFE,[0xAA,0xBB]),rec(1,0,[])].join("\r\n");
let u=tiHex(t);eq([u.length,u[0],u[1],u[8],u[0x57FFE],u[0x57FFF],u[0x57FFD]],[0x58000,0,0x40,255,0xAA,0xBB,255]);
eq(tiHex([rec(2,0,[0x10,0]),rec(0,0x10,[1]),rec(1,0,[])].join("\n")).length,0x12000);
const bad=t.replace(":027FFE00AABB",":027FFE00AABC"),err=s=>{try{tiHex(s)}catch(e){return e.message}return""};
if(!err(bad).includes("bad record"))throw Error("a bad checksum taken: "+err(bad));
if(!err(t.split("\r\n").slice(0,4).join("\n")).includes("no end record"))throw Error("a file cut short taken");
if(!err("hello").includes("not an Intel HEX"))throw Error("text taken");
eq(tiCrc(new TextEncoder().encode("123456789")),0xCBF43926);
// A CC2674P10's file: its CCFG records at 0x50000000 apart (124 bytes, 0xFF between), the main image to its 2 KiB sector.
let x=tiHex([rec(4,0,[0,0]),rec(0,0,[0x00,0xE0,0x03,0x20]),rec(0,0x0FFE,[1,2]),rec(4,0,[0x50,0]),rec(0,0,[0xFD,0xFF,0x7C,0]),rec(0,0x28,[0xC5,0x0F,0xFE,0xC5]),rec(1,0,[])].join("\n"));
eq([x.length,x[0x0FFF],x.ccfg.length,x.ccfg[2],x.ccfg[4],x.ccfg[0x28],x.ccfg[0x2B]],[0x1000,2,124,0x7C,255,0xC5,0xC5]);
eq(tiHex(t).ccfg,undefined);
if(!err([rec(4,0,[0x50,0]),rec(0,0x7C,[1]),rec(1,0,[])].join("\n")).includes("past its 124"))throw Error("CCFG data past the CCFG taken");
"#
        );
        assert!(node(&js, ""), "TI HEX images");
    }

    /// The Firmware card's note on a hub without `firmware/*` (run in Node
    /// when it is installed): the hub's own (`firmware.note`: the lite
    /// edition's 0.5.0 interim table, `hub_core::layout::lite::INTERIM_NOTE`);
    /// else a Linux hub its package; any other the web flasher.
    #[test]
    fn firmware_note_explains_how_to_update() {
        let page = include_str!("../web/index.html");
        let line = page.lines().find(|l| l.starts_with("const gfNote=")).expect("gfNote");
        let js = format!(
            "{line}\n{}",
            r#"
const has=(t,w)=>{if(!t.includes(w))throw new Error(JSON.stringify(w)+" not in: "+t)};
has(gfNote({method:"usb",layout:"lite-interim",reserved_kib:896,note:"One USB install"},{}),"One USB install");
has(gfNote({},{mode:"linux"}),"package or container");
has(gfNote({method:"usb"},{}),"web flasher");
"#
        );
        assert!(node(&js, ""), "firmware note");
    }

    /// The NCP diagnostics (`diag`, run in Node when it is installed): no
    /// row for what the radio does not tell (`null`), a row for a real 0;
    /// no age of a watchdog reset at an unknown time.
    #[test]
    fn the_diagnostics_show_no_unknown_uptime() {
        let page = include_str!("../web/index.html");
        let dur = page.lines().find(|l| l.starts_with("const dur=")).expect("dur");
        let a = page.find("function diag(reset,b){").expect("diag()");
        let diag = &page[a..a + page[a..].find("\n$(\"#dgb\")").expect("after diag()")];
        let js = format!(
            "{dur}\n{diag}\n{}",
            r##"
let rows,reply,stack;const $=()=>({append(){}}),busy=(b,p)=>p,act=()=>Promise.resolve(reply);
const el=(t,a,...c)=>t==="tr"?c:t==="table"?{append(r){rows[r[0]]=r[1]}}:c[0];
const show=async(ncp,watchdog)=>{rows={};reply={ncp,watchdog,stack,pta:{},counters:[],host_link:[],unsupported:[],errors:[]};diag();await new Promise(r=>setTimeout(r));return JSON.stringify([rows["NCP uptime"],rows["Free APS slots"]])};
const eq=(a,b)=>{if(a!==b)throw Error(a+" != "+b)};
(async()=>{
 eq(await show({uptime_s:null,free_aps_slots:64}),'[null,"64"]');
 eq(await show({uptime_s:null,free_aps_slots:null}),"[null,null]");
 eq(await show({uptime_s:0,free_aps_slots:0}),JSON.stringify([dur(0),"0"]));
 const reset=async s=>{await show({},{resets:2,last_reason:"not_ready",last_reset_s:s});return rows["NCP watchdog"]};
 eq(await reset(null),"2 resets, last: not ready");
 eq(await reset(7200),"2 resets, last: not ready (2.0 h ago)");
 eq(rows["Radio stack"],undefined);
 const radio=async s=>{stack=s;await show({});return rows["Radio stack"]};
 eq(await radio({restarts:0,last_restart_s:null,failing:{message:"it fails"}}),"0 restarts as it kept failing; it fails");
 eq(await radio({restarts:2,last_restart_s:7200}),"2 restarts as it kept failing, last 2.0 h ago");
})().catch(e=>{console.error(e.message);process.exit(1)});
"##
        );
        assert!(node(&js, ""), "NCP diagnostics");
    }

    /// The Hub card (`loadSys`, run in Node when it is installed) with what
    /// each radio's backend sends in `hub/system` `ncp`: resumes, restarts
    /// and the last error only from a ZRHP NCP. No row, on any platform,
    /// shows a value the hub did not send.
    #[test]
    fn the_hub_card_shows_only_what_the_hub_sends() {
        let page = include_str!("../web/index.html");
        let line = |p: &str| page.lines().find(|l| l.starts_with(p)).unwrap_or_else(|| panic!("{p}"));
        let a = page.find("function loadSys(){").expect("loadSys()");
        let load = &page[a..a + page[a..].find("\n// MQTT bridge settings").expect("after loadSys()")];
        let js = format!(
            "{}\n{}\n{load}\n{}",
            line("const kv="),
            line("const dur="),
            r##"
let rows,sys;const hub={api_version:"1.0"},tm={},$=()=>({value:"x"}),el=(t,a,x)=>x,call=()=>Promise.resolve(sys);
const box={set textContent(v){rows={}},append(k,v){rows[k]=v}};
const G=JSON.parse(require("fs").readFileSync(0,"utf8")).result;
const eq=(a,b,m)=>{if(a!==b)throw Error(m+": "+a+" != "+b)};
const card=async(m,s)=>{sys=s;await loadSys();
 if(!rows.Version)throw Error(m+": no card");
 for(const k in rows)if(/undefined|null|NaN|\[object/.test(k+rows[k]))throw Error(m+": "+k+": "+rows[k]);
 return rows};
(async()=>{
 let r=await card("ZRHP",G);
 eq(r.NCP,"sim-ncp 0.1.0 · 2 resumes, 1 restarts","ZRHP");eq(r["NCP error"],undefined,"ZRHP");
 r=await card("ZRHP, first start",{...G,ncp:{fw:"zigbee-rs 0.1.11",resumes:0,restarts:0,last_error:"link lost"}});
 eq(r.NCP,"zigbee-rs 0.1.11 · 0 resumes, 0 restarts","ZRHP, first start");eq(r["NCP error"],"link lost","ZRHP");
 for(const[backend,fw]of[["ezsp","EmberZNet 9.0.2.0 build 0"],["znp","Z-Stack 3.x.0 20250321"],["zigate","ZiGate 3.23"]]){
  r=await card(backend,{...G,ncp:{backend,fw}});eq(r.NCP,fw,backend);eq(r["NCP error"],undefined,backend);
  // Before the radio answered; with its network held.
  r=await card(backend+", no answer yet",{...G,ncp:{backend,fw:null}});eq(r.NCP,undefined,backend);
  await card(backend+", held",{...G,ncp:{backend,fw,network_held:"another network",held_network:{reason:"another network"}}});
 }
 // A gateway on Wi-Fi without a link, a Linux hub (no heap, no Wi-Fi), a hub without the platform's facts.
 const{heap,uptime_s,...bare}=G;
 await card("gateway",{...G,board:"b",wifi:{ssid:null,state:"off",ip:null,rssi:null,channel:null},ethernet:{state:"no link",ip:null},reset_reason:1,crash:{crashed:false,reset:null,records:0,unacked:0}});
 await card("Linux",{...bare,uptime_s,mode:"linux",crash:{crashed:false,records:2,unacked:1}});
 await card("bare",bare);
})().catch(e=>{console.error(e.message);process.exit(1)});
"##
        )
        .replace("$(\"#ssys\")", "box");
        let system = include_str!("../../hub-app/tests/golden/baseline/api/hub_system.json");
        assert!(node(&js, &format!("{{\"result\":{system}}}")), "the Hub card");
    }

    /// The firmware upload (`gfUp`, run in Node when it is installed): an
    /// app goes up once and the hub reboots; the updater's own install
    /// (`firmware/updater/`) twice, each chunk and `end` naming begin's
    /// install, until `end` no longer asks for a `pass`, and no reboot.
    #[test]
    fn the_updater_goes_up_twice_under_its_install() {
        let page = include_str!("../web/index.html");
        let from = page.find("async function gfUp(").expect("gfUp");
        let to = from + page[from..].find("\n$(\"#gfb\")").expect("after gfUp");
        let js = format!(
            "{}\n{}",
            r#"
let log=[];const el={textContent:""},$=()=>el,gfB=n=>({size:n}),b64=u=>u.length,loadFw=()=>log.push("loadFw"),toast=()=>{},
 act=t=>log.push(t),call=async(t,p={})=>{log.push(t+" "+(p.install||"")+" "+(p.data||""));
  return t.endsWith("begin")?{install:t.includes("updater")?7:void 0}:t.endsWith("end")&&t.includes("updater")&&log.filter(l=>l.includes("end")).length==1?{pass:"write"}:{version:"v"}};
"#,
            &page[from..to]
        ) + r#"
const eq=(a,b)=>{if(JSON.stringify(a)!=JSON.stringify(b))throw new Error(JSON.stringify(a))};
(async()=>{const u=new Uint8Array(5000);
 await gfUp(u);eq(log,["firmware/begin  ","firmware/chunk  4096","firmware/chunk  904","firmware/end  ","hub/reboot"]);log=[];
 await gfUp(u,"00","r","firmware/updater/");
 eq(log,["firmware/updater/begin  ","firmware/updater/chunk 7 4096","firmware/updater/chunk 7 904","firmware/updater/end 7 ","firmware/updater/chunk 7 4096","firmware/updater/chunk 7 904","firmware/updater/end 7 ","loadFw"]);
})().catch(e=>{console.error(e);process.exit(1)});
"#;
        assert!(node(&js, ""), "gfUp");
    }

    /// The setup access point's page: within its budget, its script parses,
    /// and it talks only to `/setup/*` with its session (never the API, never
    /// a token, stored or the hub's: the access point is open).
    #[test]
    fn setup_page_talks_only_to_setup() {
        let page = include_str!("../web/setup.html");
        assert_eq!(gunzip(SETUP_HTML_GZ), page);
        assert!(SETUP_HTML_GZ.len() <= SETUP_BUDGET, "setup page {} B compressed", SETUP_HTML_GZ.len());
        std::eprintln!("setup page: {} B compressed", SETUP_HTML_GZ.len());
        let js = script(page);
        assert!(!js.contains("/api") && !js.contains("localStorage") && !js.contains("WebSocket"));
        // The paths among its strings (not the `/` that ends an address).
        let urls: Vec<&str> = js.split('"').filter(|t| t.starts_with('/') && t.len() > 1 && !t.contains(' ')).collect();
        assert!(!urls.is_empty() && urls.iter().all(|u| u.starts_with("/setup/")), "{urls:?}");
        for u in ["/setup/confirm", "/setup/scan", "/setup/state?s="] {
            assert!(urls.contains(&u), "{u}");
        }
        // The change goes with the request for the confirmation, which
        // applies exactly it: no request follows the hold.
        assert!(urls.len() == 3 && !js.contains("/setup/wifi") && !js.contains("/setup/ethernet"), "{urls:?}");
        assert!(js.contains(r#"post("/setup/confirm",change)"#) && js.contains("ask({wifi:{ssid,pass:") && js.contains("ask({ethernet:true}"));
        assert!(js.contains(r#"p=="other""#), "the page warns of another station's change waiting");
        // The token never crosses the open access point: no request for it,
        // and the page says so, and that the network is open.
        assert!(!urls.iter().any(|u| u.contains("token")) && !js.contains(".token"));
        assert!(page.contains("This setup network is open (no password)") && page.contains("The API token never crosses this network"));
        assert!(page.contains("hold its button for 3–10 s") && js.contains("for 3 seconds (up to 10), then release it"));
        // Every POST carries the page's session.
        assert!(js.contains("JSON.stringify(Object.assign({s:S},b||{}))"));
        assert!(node("new Function(require('fs').readFileSync(0,'utf8'))", &js), "the setup page's script does not parse");
    }

    /// The setup page's states, run in Node against a stand-in DOM (when
    /// Node is installed): a change waiting for the hold says what to do
    /// with the board's button and LED and counts the window down; once the
    /// station has an address the page shows it (and the `.local` name, and
    /// when the setup network closes), and keeps it when the setup network
    /// is gone; a Wi-Fi change that does not come up says so.
    #[test]
    fn setup_page_guides_the_hold_and_shows_the_new_address() {
        let js = script(include_str!("../web/setup.html"));
        let harness = r##"
let now=0,T=[],I=[],R=[],posts=[],state={};
const E={},el=s=>E[s]||(E[s]={hidden:true,textContent:"",value:"",length:1,add(){},select(){this.selected=1}});
const document={querySelector:el,execCommand:c=>{if(c=="copy")E.copied=el("#u").value}};
const crypto={getRandomValues:a=>a};
Date.now=()=>now;
const setTimeout=(f,d)=>T.push({t:now+d,f}),setInterval=f=>I.push(f);
const run=ms=>{const e=now+ms;for(;;){const x=T.filter(x=>x.f&&x.t<=e).sort((a,b)=>a.t-b.t)[0];if(!x)break;now=x.t;const f=x.f;x.f=null;f()}now=e};
const tick=n=>{for(let i=0;i<n;i++){now+=1000;I.forEach(f=>f())}};
let online=true;
const fetch=(u,o)=>{R.push(u);if(!online)return Promise.reject(Error("gone"));if(o&&o.method=="POST")posts.push([u,JSON.parse(o.body)]);
 const j=u=="/setup/confirm"?{proof:"waiting"}:state;return Promise.resolve({ok:true,json:()=>Promise.resolve(j)})};
const settle=()=>new Promise(r=>setImmediate(r));
const next=async()=>{await settle();run(2000);await settle();await settle()};
"##;
        let checks = r##"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(m+": "+a+" != "+b)};
(async()=>{
state={board:"AVATTO GW90-TI",press:"the hub's button",led:"its LED blinks fast once you have held it long enough",host:"zrh-avatto-gw90-ab0c.local",wifi:{state:"not configured",setup_ap:{ssid:"zrh-avatto-gw90-AB0C",ip:"192.168.71.1"}},proof:"none"};
await next();eq([el("#hold").hidden,el("#t").textContent],[true,"AVATTO GW90-TI setup"],"nothing waits");
el("#i").value="home";el("#p").value="secret12";el("#sv").onclick();await settle();await settle();
eq(posts[0],["/setup/confirm",{s:"0000000000000000",wifi:{ssid:"home",pass:"secret12"}}],"the change goes with the request");
const depth=v=>v!==null&&typeof v=="object"?1+Math.max(0,...Object.values(v).map(depth)):0;
eq(posts.map(p=>depth(p[1])),[__BODY_DEPTH__],"the body nests as deep as the hub reads it");
eq(el("#hold").hidden,false,"the hold box");
if(!/hold the hub's button for 3 seconds \(up to 10\), then release it: its LED blinks fast/.test(el("#ht").textContent))throw Error(el("#ht").textContent);
eq(el("#cd").textContent,"2:00 left","the window");
state=Object.assign({},state,{proof:"waiting",left_s:100});await next();eq(el("#cd").textContent,"1:40 left","the hub's time left");
tick(3);eq(el("#cd").textContent,"1:37 left","counted down");
// Confirmed: the page waits for the address.
state=Object.assign({},state,{proof:"done",left_s:undefined,wifi:{state:"connecting to \"home\"",ssid:"home",setup_ap:state.wifi.setup_ap}});await next();
eq(el("#hold").hidden,true,"the hold box goes");
if(!/Saved: the hub connects to home.*http:\/\/zrh-avatto-gw90-ab0c.local\/.*join zrh-avatto-gw90-AB0C again/.test(el("#msg").textContent))throw Error(el("#msg").textContent);
// Up: the address, the name, when the setup network closes.
state=Object.assign({},state,{proof:"none",closes_s:118,wifi:{state:"up 192.168.1.50",ssid:"home",ip:"192.168.1.50"}});await next();
eq([el("#ok").hidden,el("#u").value],[false,"http://192.168.1.50/"],"the address");
if(!/zrh-avatto-gw90-ab0c\.local.*Join home again.*closes in 1:58/.test(el("#okm").textContent))throw Error(el("#okm").textContent);
el("#cp").onclick();eq(E.copied,"http://192.168.1.50/","copied from the field");
// The setup network closes: the address stays.
online=false;await next();
eq([el("#ok").hidden,el("#u").value],[false,"http://192.168.1.50/"],"kept");
if(!/has closed/.test(el("#okm").textContent))throw Error(el("#okm").textContent);
// A change that does not come up: said after 45 s.
online=true;now=0;T=[];I=[];posts=[];
})().catch(e=>{console.error(e.message);process.exit(1)});
"##;
        let checks = checks.replace("__BODY_DEPTH__", &SETUP_BODY_DEPTH.to_string());
        assert!(node(&format!("{harness}
{js}
{checks}"), ""), "setup page states");
    }

    /// A Wi-Fi change that does not come up: the page says so after 45 s.
    #[test]
    fn setup_page_says_when_the_wifi_does_not_come_up() {
        let js = script(include_str!("../web/setup.html"));
        let harness = r##"
let now=0,T=[],I=[],state={};
const E={},el=s=>E[s]||(E[s]={hidden:true,textContent:"",value:"",length:1,add(){},select(){}});
const document={querySelector:el};
const crypto={getRandomValues:a=>a};
Date.now=()=>now;
const setTimeout=(f,d)=>T.push({t:now+d,f}),setInterval=f=>I.push(f);
const run=ms=>{const e=now+ms;for(;;){const x=T.filter(x=>x.f&&x.t<=e).sort((a,b)=>a.t-b.t)[0];if(!x)break;now=x.t;const f=x.f;x.f=null;f()}now=e};
const fetch=(u,o)=>Promise.resolve({ok:true,json:()=>Promise.resolve(u=="/setup/confirm"?{proof:"waiting"}:state)});
const settle=()=>new Promise(r=>setImmediate(r));
const next=async()=>{await settle();run(2000);await settle();await settle()};
"##;
        let checks = r##"
(async()=>{
state={press:"the hub's button",wifi:{state:"not configured"},proof:"none"};await next();
el("#i").value="home";el("#sv").onclick();await settle();await settle();
state={press:"the hub's button",wifi:{state:"connecting to \"home\"",ssid:"home"},proof:"done"};await next();
for(let i=0;i<25;i++)await next();
if(!/not on home yet \(connecting to "home"\): check the name and the password/.test(el("#msg").textContent))throw Error(el("#msg").textContent);
})().catch(e=>{console.error(e.message);process.exit(1)});
"##;
        assert!(node(&format!("{harness}
{js}
{checks}"), ""), "a Wi-Fi change that does not come up");
    }

    /// The page's and the modules' scripts, minified and not, parse (when
    /// Node is installed).
    #[test]
    fn scripts_parse() {
        let mut scripts = Vec::new();
        for f in Features::all() {
            let b = build(f);
            scripts.push(script(&b.page));
            scripts.push(script(&select(&src("index.html"), &f.sections()).unwrap()));
            for m in b.modules {
                scripts.push(script(&select(&src(&format!("ui/{}.html", m.name)), &f.sections()).unwrap()));
                scripts.push(m.js);
            }
        }
        // One Node for all, the scripts separated by NUL.
        let check = "require('fs').readFileSync(0,'utf8').split('\\0').forEach((s,i)=>{try{new Function(s)}catch(e){throw Error('script '+i+': '+e.message)}})";
        assert!(scripts.iter().all(|s| !s.contains('\0')));
        assert!(node(check, &scripts.join("\0")), "a script does not parse");
    }

    /// The page and its modules share one scope: run in Node against a
    /// stand-in DOM, every variant's page and then its modules (in both
    /// orders) declare nothing twice, run their first statement (`uiMod` of
    /// the page's build) and define what the page calls into (when Node is
    /// installed).
    #[test]
    fn modules_join_the_page_scope() {
        let harness = r#"
const vm=require("vm"),S=JSON.parse(require("fs").readFileSync(0,"utf8")),NURL=URL;
const any=()=>new Proxy(function(){},{get:(t,k)=>k===Symbol.toPrimitive?()=>"":k=="then"?undefined:any(),set:()=>true,apply:()=>any(),construct:()=>any()});
for(const order of [S.modules,S.modules.slice().reverse()]){
 const g={console,setTimeout:()=>0,clearTimeout(){},setInterval:()=>0,document:any(),navigator:{},localStorage:{getItem:()=>null,setItem(){},removeItem(){}},sessionStorage:{},
  location:{hash:"",protocol:"http:",host:"hub",pathname:"/",href:"http://hub/",reload(){throw Error("reload")}},history:{replaceState(){}},addEventListener(){},WebSocket:function(){return any()},Option:function(){},
  fetch:()=>new Promise(()=>{}),Blob:function(){},URL:Object.assign(function(u,b){return new NURL(u,b)},{createObjectURL:()=>""}),btoa:s=>s,atob:s=>s,onbeforeunload:null,confirm:()=>false,prompt:()=>null};
 vm.createContext(g);vm.runInContext(S.page,g,{filename:"index.html"});
 for(const[n,js]of order)vm.runInContext(js,g,{filename:n+".js"});
 for(const n of S.need)if(vm.runInContext("typeof "+n,g)!="function")throw Error(S.variant+": "+n+" is not a function after the modules");
}"#;
        let json = |s: &str| {
            let mut o = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => o.push_str("\\\""),
                    '\\' => o.push_str("\\\\"),
                    c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                    c => o.push(c),
                }
            }
            o.push('"');
            o
        };
        for f in Features::all() {
            let b = build(f);
            let mut need = std::vec!["ctEv", "ctFind", "ctSerial"];
            if b.modules.iter().any(|m| m.name == "diag") {
                need.push("dgPanel");
            }
            for m in &b.modules {
                need.push(match m.name {
                    "defs" => "dfTab",
                    "catalog" => "onTab.catalog",
                    "zcl" => "zFrame",
                    "mig" => "mgRead",
                    "diag" => "crShow",
                    "radio" => "rdLoad",
                    "icode" => "iqOpen",
                    "health" => "hhEv",
                    "tiup" => "tiUp",
                    "held" => "hdShow",
                    "mfr" => "mfLoad",
                    "rep" => "rqHub",
                    _ => "otEv",
                });
            }
            if f.advanced || f.dev {
                need.push("onTab.zcl");
            }
            if f.ota || f.ota_store {
                need.extend(["onTab.ota", "otRe", "otNeed"]);
            }
            let modules: Vec<String> = b.modules.iter().map(|m| format!("[{},{}]", json(m.name), json(&m.js))).collect();
            let need: Vec<String> = need.iter().map(|n| json(n)).collect();
            let input = format!(
                "{{\"variant\":{},\"page\":{},\"modules\":[{}],\"need\":[{}]}}",
                json(&format!("{f:?}")),
                json(&script(&b.page)),
                modules.join(","),
                need.join(",")
            );
            assert!(node(harness, &input), "{f:?}: page and modules do not share their scope");
        }
    }

    /// A crash record's Markdown report (`crText`, the diagnostics module),
    /// run in Node when it is installed: the build, the backtrace with the
    /// abort's caller first, the release's ELF archive only for release
    /// builds, the core dump command only with a dump, the log; a record
    /// without registers or backtrace (the Linux daemon's) without them.
    #[test]
    fn a_crash_record_becomes_its_report() {
        let src = include_str!("../web/ui/diag.html");
        let (a, b) = (src.find("function crText(").unwrap(), src.find("function crShow(").unwrap());
        let checks = r#"
const has=(t,w)=>{if(!t.includes(w))throw new Error(JSON.stringify(w)+" not in:\n"+t)},not=(t,w)=>{if(t.includes(w))throw new Error(JSON.stringify(w)+" in:\n"+t)};
const c={id:3,reset:"panic",kind:"abort",reason:"abort() was called at PC 0x421bd48c on core 0",panic:null,
 firmware:{version:"tbr-hub-0.4.5",commit:"6fdd8a347586",elf_sha256:"bc".repeat(32),release:true},boot_id:"33977575",uptime_s:3725,time:1764536400,core:0,task:"zrhp-link",
 registers:{pc:"0x4037c318",a0:"0x8037c2e0",sp:"0x3fcb1960",excvaddr:"0x00000000",exccause:0},backtrace:["0x4037c315","0x421bd48c"],backtrace_corrupted:false,
 alloc_failures:{count:2,last_size:4096,last_caps:6144,last_ms:5000},coredump:{size:25548,checksum:"1234abcd"},coredump_available:true,log:["+3.250 WARN app: retry"]};
let t=crText(c);
for(const w of ["crash report #3","`tbr-hub-0.4.5`, commit `6fdd8a347586`","2025-11-30 21:00:00 UTC, 1 h 2 min after boot (boot `33977575`)","panic, abort",
 "PC 0x4037c318 A0 0x8037c2e0 SP 0x3fcb1960","Failed allocations:** 2, the last 4096 B (caps 0x1800) 5 s after boot","`0x421bd48c`",
 "`zigbee-rs-hub-0.4.5-elf.tar.zst` of https://github.com/faronov/zigbee-rs-hub/releases/tag/hub-v0.4.5",
 "xtensa-esp32s3-elf-addr2line -pfiaC -e app.elf 0x421bd48c 0x4037c315\n","espcoredump.py info_corefile -c dump.elf app.elf","+3.250 WARN app: retry"])has(t,w);
t=crText({...c,firmware:{version:"zrh-donglem-0.4.5",commit:"abc-dirty",elf_sha256:"12".repeat(32),release:false},coredump:null,time:null,reason:"LoadProhibited",log:undefined});
for(const w of ["xtensa-esp32-elf-addr2line","the ELF of this build","clock not set"])has(t,w);
for(const w of ["espcoredump","abort's caller","tar.zst","<details>"])not(t,w);
// The Linux daemon's panic: no registers or backtrace to decode.
t=crText({...c,firmware:{version:"zigbee-rs-hub-0.5.0",commit:"",elf_sha256:"34".repeat(32),release:false},reason:"Rust panic",core:null,task:"hub-app",
 panic:"thread 'hub-app' panicked at src/app.rs:1:1: x",registers:{pc:"0x00000000",a0:"0x00000000",sp:"0x00000000",excvaddr:"0x00000000",exccause:0},
 backtrace:[],alloc_failures:null,coredump:null});
for(const w of ["`zigbee-rs-hub-0.5.0`","**Rust panic:** `thread 'hub-app' panicked at src/app.rs:1:1: x`","**Task:** `hub-app`","+3.250 WARN app: retry"])has(t,w);
for(const w of ["Registers","Backtrace","addr2line","Decode"])not(t,w);
"#;
        assert!(node(&format!("{}\n{checks}", &src[a..b]), ""), "crash report checks failed");
    }

    #[test]
    fn the_definition_editor_selects_the_reported_line() {
        let src = include_str!("../web/ui/defs.html");
        let editor = &src[src.find("const cvT=").unwrap()..src.find("async function zdefc").unwrap()];
        let checks = r#"
const nodes={},$=s=>nodes[s]??={focus(){},clientHeight:120,setSelectionRange(a,b){this.sel=this.value.slice(a,b)}};
const getComputedStyle=()=>({lineHeight:"16px"});
"#;
        let run = r#"
cvText("a\n".repeat(86)+"x-configure: bad");
cvLine(87);cvT.onscroll();
if(cvT.sel!="x-configure: bad"||cvN.textContent.split("\n")[86]!="87"||cvN.scrollTop!=cvT.scrollTop)throw Error("last line");
cvT.value="first\nsecond\n";cvT.oninput();cvLine(1);
if(cvT.sel!="first"||cvN.textContent!="1\n2\n3")throw Error("after edit");
"#;
        assert!(node(&format!("{checks}\n{editor}\n{run}"), ""));
    }

    /// The reporting panel's change conversion, raw ⇄ entity units (the
    /// record's `scale`), run in Node when it is installed.
    #[test]
    fn reporting_change_converts_between_raw_and_entity_units() {
        let src = include_str!("../web/index.html");
        let helpers = src
            .lines()
            .find(|l| l.starts_with("const chU="))
            .expect("chU/chR line");
        let checks = r#"
const eq=(a,b)=>{if(!Object.is(a,b))throw new Error(a+" != "+b)};
// raw → entity: divisor, multiplier, fractional factors, float noise cleaned
eq(chU(50,0.01),0.5);eq(chU(100,0.01),1);eq(chU(3,0.1),0.3);eq(chU(2,0.5),1);
eq(chU(7,2.5),17.5);eq(chU(3,10),30);eq(chU(1,0.125),0.125);eq(chU(4294967295,1),4294967295);
// entity → raw, integer types: rounded to a whole raw unit
eq(chR("0.5",0.01,false),50);eq(chR("0,5",0.01,false),50);eq(chR("0.333",0.01,false),33);
eq(chR("0.337",0.01,false),34);eq(chR("0.004",0.01,false),0);eq(chR("1",0.5,false),2);
eq(chR("0.7",0.5,false),1);eq(chR("25",10,false),3);eq(chR("24",10,false),2);eq(chR("2",2.5,false),1);
// float types keep the fraction (to 9 decimals)
eq(chR("0.05",0.1,true),0.5);eq(chR("0.3",0.1,true),3);eq(chR("1",3,true),0.333333333);
// round trip through the display
for(const k of [0.01,0.1,0.5,2.5,10])for(const c of [0,1,7,50,999])eq(chR(String(chU(c,k)),k,false),c);
// not a number: NaN (the page then sends the text, which the hub refuses)
eq(Number.isNaN(chR("x",1,false)),true);
"#;
        assert!(node(&format!("{helpers}\n{checks}"), ""), "conversion checks failed");
    }

    /// The time zone picker's IANA → POSIX conversion (`tzPosix`) with this
    /// Node's Intl data (when Node is installed): rules the hub's parser
    /// takes (`clock.rs`), checked hour by hour against Intl, and today's
    /// offset, fixed, for changes on no yearly rule.
    #[test]
    fn time_zones_become_posix_rules() {
        let src = include_str!("../web/index.html");
        let (a, b) = (src.find("const tzF=").unwrap(), src.find("// The zone picked here").unwrap());
        let checks = r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const t=z=>tzPosix(z,2026);
// Intl's short names where they are letters, else <+hh[mm]>; times other than 02:00 written out.
eq(t("Europe/Tallinn"),{tz:"EET-2EEST,M3.5.0/3,M10.5.0/4"});
eq(t("Europe/Kyiv"),{tz:"EET-2EEST,M3.5.0/3,M10.5.0/4"});
eq(t("Europe/London"),{tz:"GMT0BST,M3.5.0/1,M10.5.0"});
eq(t("America/New_York"),{tz:"EST5EDT,M3.2.0,M11.1.0"});
// A 30 min shift; offsets and times with minutes.
eq(t("Australia/Lord_Howe"),{tz:"<+1030>-10:30<+11>-11,M10.1.0,M4.1.0"});
eq(t("Pacific/Chatham"),{tz:"<+1245>-12:45<+1345>,M9.5.0/2:45,M4.1.0/3:45"});
// Changes a day off the rule's weekday: the Friday before the last Sunday
// (not the last Friday, which differs in 2028), midnight after the first Saturday.
eq(t("Asia/Jerusalem"),{tz:"<+02>-2<+03>,M3.4.4/26,M10.5.0"});
eq(t("America/Santiago"),{tz:"<-04>4<-03>,M9.1.6/24,M4.1.6/24"});
// No daylight saving time.
eq(t("America/Sao_Paulo"),{tz:"<-03>3",fixed:false});
eq(t("Asia/Kolkata"),{tz:"<+0530>-5:30",fixed:false});
eq(t("UTC"),{tz:"UTC0",fixed:false});
// 2026 in Morocco: Ramadan changes (and with tzdata 2026c a move to
// permanent +00 in September) follow no yearly rule: today's offset,
// fixed; its value and name depend on this Node's data (<+01>-1, WET0).
const c=t("Africa/Casablanca");eq(c.fixed,true);if(!/^(<[+-]\d\d>|[A-Z]{3,})-?\d$/i.test(c.tz))throw new Error(c.tz);
"#;
        use std::io::Write;
        let Ok(node) = std::process::Command::new("node")
            .args(["-e", &std::format!("{}\n{checks}", &src[a..b])])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        let out = node.wait_with_output().unwrap();
        let _ = std::io::stderr().write_all(&out.stderr);
        assert!(out.status.success(), "time zone conversion checks failed");
    }

    /// The migration wizard's Zigbee2MQTT reader (when Node is installed):
    /// `database.db` lines (a corrupt one, the coordinator, a group),
    /// friendly names of `configuration.yaml` and of a `devices.yaml`, the
    /// backup, into the import document the hub takes.
    #[test]
    fn migration_reads_zigbee2mqtt_files() {
        let src = include_str!("../web/ui/mig.html");
        let js = &src[src.find("<script>").unwrap() + 8..src.find("</script>").unwrap()];
        let checks = r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const file=(name,t)=>({name,text:async()=>t});
const db=[
 {id:1,type:"Coordinator",ieeeAddr:"0x00124b00c0ffee01",nwkAddr:0,endpoints:{}},
 {id:2,type:"Router",ieeeAddr:"0x0017880100F1E2D3",nwkAddr:31248,manufId:4107,manufName:"Signify",powerSource:"Mains (single phase)",modelId:"LCT015",
  endpoints:{"11":{profId:260,epId:11,devId:269,inClusterList:[0,6,768],outClusterList:[25],clusters:{lightingColorCtrl:{attributes:{colorCapabilities:31,currentX:9}}}},
             "2":{profId:260,epId:2,devId:1,inClusterList:[],outClusterList:[]}},swBuildId:"1.50",interviewCompleted:true,interviewState:"SUCCESSFUL"},
 {id:3,type:"EndDevice",ieeeAddr:"0x00158d0003c4d5e6",nwkAddr:1202,powerSource:"Battery",endpoints:{},interviewCompleted:false},
 {id:5,type:"Router",ieeeAddr:"0x00124b00aabbcc01",nwkAddr:4369,endpoints:{"1":{profId:260,epId:1,devId:0,inClusterList:[0,6],outClusterList:[]}},interviewState:"FAILED"},
 {id:6,type:"Router",ieeeAddr:"0x00124b00aabbcc02",nwkAddr:4370,endpoints:{}},
 {id:4,type:"Group",groupID:4097,members:[{deviceIeeeAddr:"0x0017880100f1e2d3",endpointID:11}]}
].map(e=>JSON.stringify(e)).join("\n")+"\nnot json\n";
const conf="homeassistant: true\ndevices:\n  '0x0017880100f1e2d3':\n    friendly_name: Hall light\n    retain: false\ngroups:\n  '4097':\n    friendly_name: Hall\nmqtt:\n  server: mqtt://x\n";
const devs="'0x00158d0003c4d5e6':\n  friendly_name: 'Kitchen/temperature'\n";
const ocb={metadata:{format:"zigpy/open-coordinator-backup",version:1,source:"zigbee-herdsman@3.2.0"},extended_pan_id:"a1b2c3d4e5f60718",devices:[]};
(async()=>{
 const d=await mgRead([file("database.db",db),file("configuration.yaml",conf),file("devices.yaml",devs),file("coordinator_backup.json",JSON.stringify(ocb))]);
 eq([d.format,d.version,d.source.kind,d.network.extended_pan_id],["zigbee-rs-hub/import",1,"z2m","a1b2c3d4e5f60718"]);
 eq(d.devices.length,4);
 // The source's interview state: herdsman ≥ 3's interviewState, older interviewCompleted, else unsaid.
 eq(d.devices.map(x=>x.interviewed),[true,false,false,void 0]);
 const l=d.devices[0];
 eq([l.ieee,l.nwk,l.name,l.type,l.power_source,l.sw_build_id],["0017880100f1e2d3",31248,"Hall light","router",1,"1.50"]);
 eq(l.endpoints.map(e=>e.id),[2,11]);
 eq(l.endpoints[1],{id:11,profile:260,device_id:269,in:[0,6,768],out:[25]});
 eq(l.attributes,[{ep:11,cluster:768,attr:16394,value:31}]);
 eq([d.devices[1].name,d.devices[1].type,d.devices[1].power_source],["Kitchen/temperature","end_device",3]);
 eq(d.groups,[{id:4097,name:"Hall",members:[{ieee:"0017880100f1e2d3",ep:11}]}]);
 // An import document passes through.
 eq((await mgRead([file("doc.json",JSON.stringify({format:"zigbee-rs-hub/import",version:1,devices:[]}))])).devices,[]);
})().catch(e=>{console.error(e);process.exit(1)});
"#;
        use std::io::Write;
        let Ok(node) = std::process::Command::new("node")
            .args(["-e", &std::format!("let toast=()=>{{}},onTab={{}},$=()=>({{}});\n{js}\n{checks}")])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        let out = node.wait_with_output().unwrap();
        let _ = std::io::stderr().write_all(&out.stderr);
        assert!(out.status.success(), "migration reader checks failed");
    }

    /// The Hub card with a `tz_name` this Intl does not know (the hub took
    /// it from newer tzdata): the hub facts still load, the hub's own time
    /// is shown, and Save keeps the name (the page's time code runs in Node
    /// with stubs of the DOM and the API, when Node is installed).
    #[test]
    fn unknown_time_zone_names_are_kept() {
        let src = include_str!("../web/index.html");
        let a = src.find("const tzF=").unwrap();
        let b = a + src[a..].find("$(\"#tzb\").onclick=").unwrap();
        let b = b + src[b..].find('\n').unwrap();
        let mock = r##"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const E={},$=s=>E[s]||(E[s]={value:"",textContent:"",classList:{add(){}},append(){}}),document={activeElement:null};
globalThis.Option=function(v){this.value=v};
let sys=0,sent,toasts=[];const loadSys=()=>sys++,toast=m=>toasts.push(m),busy=(_,p)=>p;
const HUB={tz:"EET-2EEST,M3.5.0/3,M10.5.0/4",local:"2026-11-25 10:00:00",time_synced:true,servers:["pool.ntp.org"]};
let rec;const call=async()=>rec,act=async(t,p)=>{sent=p;return rec};
"##;
        let checks = r##"
(async()=>{
 for(const [name,shown] of [["Mars/Olympus_Mons","Hub time 2026-11-25 10:00:00"],["Europe/Tallinn","Hub time with Europe/Tallinn: 20"]]){
  rec=Object.assign({tz_name:name},HUB);sys=0;toasts=[];
  loadTime();await new Promise(r=>setTimeout(r));
  eq([sys,$("#tzn").value,$("#tzm").textContent.startsWith(shown)],[1,name,true]);
  await $("#tzb").onclick({target:{}});
  eq([sent.tz,sent.tz_name,toasts,sys,$("#tzm").textContent.startsWith(shown)],[HUB.tz,name,["Time zone saved"],2,true]);
 }
})().catch(e=>{console.error(e);process.exit(1)});
"##;
        let js = std::format!("{mock}\n{}\n{checks}", &src[a..b]);
        use std::io::Write;
        let Ok(node) = std::process::Command::new("node")
            .args(["-e", &js])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        let out = node.wait_with_output().unwrap();
        let _ = std::io::stderr().write_all(&out.stderr);
        assert!(out.status.success(), "unknown time zone name checks failed");
    }

    /// Shard fetches against an older installed manifest (the mirror moved
    /// on): the page reads the signed manifest's version, installs a newer
    /// one first or after a refused shard and retries once; an older or the
    /// same one is never sent and nothing loops. Interrupted bank uploads of
    /// the installed release continue where they stopped, a newer release
    /// replaces them, a busy hub gets one retry 30 s later, and Find
    /// definition reports what the device resolves to; a bank that failed
    /// waits for a manual update (automatic runs of the page skip it). The
    /// Catalog module's code (uploads included) runs in Node against a mock
    /// of the hub's upload rules and a mirror (when Node is installed).
    /// Device pictures from the device record (`model`: white label first,
    /// then `definition_model`), Zigbee2MQTT's file names: the Tuya TS011F
    /// `_TZ3000_gjnozsaz` that hub 0.3.0 kept generic (no definition: the
    /// generic icon, no request), resolved from the catalog (NEO
    /// NAS-WR01B.png, then TS011F_plug_1.png), and as the user definition
    /// of the 0.3.0 workaround (vendor NEO, model NAS-WR01B: one URL).
    #[test]
    fn device_pictures_follow_the_resolved_definition() {
        let page = include_str!("../web/index.html");
        let line = |p: &str| page.lines().find(|l| l.starts_with(p)).unwrap_or_else(|| panic!("{p}"));
        let js = format!(
            "const localStorage={{getItem:()=>null}};\n{}\n{}\n{}\n{}",
            line("const PICI="),
            line("const Z2MI="),
            line("const picL="),
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const I="https://www.zigbee2mqtt.io/images/devices/";
eq(picL({model:"TS011F",definition_model:null}),[]);
eq(picL({manufacturer:"NEO",model:"NAS-WR01B",definition_model:"TS011F_plug_1"}),[I+"NAS-WR01B.png",I+"TS011F_plug_1.png"]);
eq(picL({manufacturer:"NEO",model:"NAS-WR01B",definition_model:"NAS-WR01B"}),[I+"NAS-WR01B.png"]);
eq(picL({model:"EIGHTREE Socket",definition_model:"TS011F_plug_1"})[0],I+"EIGHTREE-Socket.png");
"#
        );
        assert!(node(&js, ""), "device picture URLs");
    }

    /// The "approx." badge's text: a TS011F strip on TS011F_plug_1 while
    /// Zigbee2MQTT's TS011F_3_gang needs template `tuya`; none otherwise.
    #[test]
    fn approximate_definition_is_explained() {
        let page = include_str!("../web/index.html");
        let apx = page.lines().find(|l| l.starts_with(" apx=")).expect("apx").trim().trim_end_matches(',');
        let js = format!(
            "const {apx};\n{}",
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
eq(apx({definition_model:"TS011F_plug_1",definition_approximate:{better:"tuya/ts011f_3_gang (Tuya TS011F_3_gang)",needs:["template.tuya"]}}),
 "The best match, tuya/ts011f_3_gang (Tuya TS011F_3_gang), needs template.tuya; this hub uses TS011F_plug_1 until it is supported");
eq(apx({definition_model:"TS011F_plug_1"}),"");
"#
        );
        assert!(node(&js, ""), "approximate definition text");
    }

    /// The generic badge's list of what generic support lacks (API 1.13
    /// `support_gaps`): clusters and attributes in hex, unknown kinds as
    /// they are.
    #[test]
    fn support_gaps_are_listed() {
        let page = include_str!("../web/index.html");
        let gaps = page.lines().find(|l| l.starts_with(" gaps=")).expect("gaps").trim().trim_end_matches(',');
        let js = format!(
            "const {gaps};\n{}",
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
eq(gaps({support:"generic_complete"}),"");
eq(gaps({support_gaps:[{kind:"mfr_cluster",endpoint:1,cluster:64704},{kind:"mfr_attribute",endpoint:1,cluster:0,attribute:65281},{kind:"tuya_ef00",endpoint:1},{kind:"new_kind"}]}),
 "cluster 0xFCC0, attribute 0x0000/0xFF01, Tuya datapoints, new_kind");
"#
        );
        assert!(node(&js, ""), "support gaps text");
    }

    /// A problem report's sanitizer, crash line and link (`rqSan`, `rqCr`,
    /// `rqUrl`, module `rep`), run in Node when it is installed:
    /// addresses, network identifiers, keys, tokens, users, passwords
    /// (also in a URL), Wi-Fi, broker and host names become placeholders,
    /// in text and in JSON, with labels as a name's last part
    /// (`wifi_password`), and the values the page knows wherever they are;
    /// versions, models and cluster lists stay. A crash's panic text is
    /// sanitized and cut. A link over GitHub's limit keeps the short
    /// fields and asks for a paste.
    #[test]
    fn problem_reports_are_sanitized_in_the_browser() {
        let src = include_str!("../web/ui/rep.html");
        let (a, b) = (src.find("const RQ=").unwrap(), src.find("function rqShow(").unwrap());
        let checks = r#"
const has=(t,w)=>{if(!t.includes(w))throw new Error(JSON.stringify(w)+" not in:\n"+t)},not=(t,w)=>{if(t.includes(w))throw new Error(JSON.stringify(w)+" in:\n"+t)};
const raw=["Hub at 192.168.1.23:80 and fd00::1a2b:3c4d, fe80::1, 10.0.4.7","Ethernet MAC 24:0A:C4:12:34:56, Wi-Fi a4-cf-12-ab-cd-ef",
 "device 0x00124b0012345678 (00:12:4b:00:12:34:56:78) NWK 0x1a2b, nwk_addr: 4711","PAN ID 0x1A2B, pan_id: 6699, ext PAN 0xdddddddddddddddd, \"ext_pan_id\":\"00:11:22:33:44:55:66:77\", channel 15, \"channel\":25",
 "network key 01:03:05:07:09:0b:0d:0f:00:02:04:06:08:0a:0c:0d","key=000102030405060708090a0b0c0d0e0f token: 0123456789abcdef01234567 Authorization: Bearer eyJhbGciOi.x.y",
 "{\"ssid\":\"Anna's Wi-Fi\",\"password\":\"hunter22\",\"hostname\":\"zrh-gw\"} SSID: Home 5G","mqtt broker.lan, hub zrh-1234.local, mail me@example.org, HA abcdefghijklmnopqrstuvwxyzABCDEFGHIJ0123456789",
 "known MyHomeNet and zrh-lab-7"].join("\n");
const t=rqSan(raw,[["MyHomeNet","<ssid>"],["zrh-lab-7","<host>"],[null,"<x>"],["ab","<short>"]]);
for(const w of ["192.168","1a2b:3c4d","fe80::1","10.0.4.7","24:0A","a4-cf","00124b","00:12:4b","0x1a2b","4711","0x1A2B","6699","dddd","00:11:22","01:03:05","0001020304","0123456789abcdef","eyJ","Anna","hunter22","zrh-gw","Home 5G","broker.lan","zrh-1234","me@example","abcdefghijklmnop","MyHomeNet","zrh-lab-7","channel 15","\"channel\":25"])not(t,w);
for(const w of ["<ip>:80","<mac>","<ieee> (<ieee>)","NWK <nwk>","nwk_addr: <nwk>","PAN ID <pan>","pan_id: <pan>","ext PAN <pan>","\"ext_pan_id\":\"<ieee>\"","channel <channel>","\"channel\":<channel>",
 "network key <key>","key=<key>","token: <key>","Bearer <secret>","\"ssid\":\"<name>\"","\"password\":\"<secret>\"","\"hostname\":\"<name>\"","SSID: <name>","<host>","<email>","HA <token>","known <ssid> and <host>"])has(t,w);
// What a report is for stays.
const keep="zrh-gw90-0.7.1 (API 1.13) · EmberZNet 7.4.5.0 · Z-Stack 20240710 · TRADFRI bulb E27 WS opal 980lm · _TZE200_bjawzodf · lumi.sensor_magnet.aq2 · profile 0x0104, device 0x0302, in 0x0000 0x0001 0xEF00, out 0x0019 · Free heap: 120 KiB now · Uptime: 3.2 d · Reset reason: panic · src/app.rs:1:1 · hub_app::crash::run";
const k=rqSan(keep);if(k!==keep)throw new Error("changed:\n"+keep+"\n"+k);
// Labels as a name's last part, user and broker labels, a URL's user and
// password, a 0x key, a spaced key after a label, a PAN without 0x.
const h=rqSan(["api_token=abc123def wifi_password: \"s3cret!\" mqtt_password=hunter2 \"wifi_ssid\":\"Flat 12\" broker_host: mqtt.example.org",
 "user: alice, username=bob, mqtt_user=carol, broker: 10.1.2.3","mqtt://hubuser:hubpass@broker.example.org:1883/zigbee https://tok@ex.org/x",
 "tc_key 0x5a6967426565416c6c69616e63653039 network_key: 01 03 05 07 09 0b 0d 0f 00 02 04 06 08 0a 0c 0d","PAN 1A2B, pan_id=1a2b, pan: beef"].join("\n"));
for(const w of ["abc123def","s3cret","hunter2","Flat 12","mqtt.example.org","alice","bob","carol","10.1.2.3","hubuser","hubpass","tok@","5a6967","0a 0c 0d","1A2B","1a2b","beef"])not(h,w);
for(const w of ["api_token=<secret>","wifi_password: \"<secret>\"","mqtt_password=<secret>","\"wifi_ssid\":\"<name>\"","broker_host: <name>","user: <user>","username=<user>","mqtt_user=<user>","broker: <name>",
 "mqtt://<secret>@","https://<secret>@","tc_key <key>","network_key: <key>","PAN <pan>","pan_id=<pan>","pan: <pan>"])has(h,w);
// The Hub card's crash line: the panic's text sanitized and cut; counts without records.
const cr=rqCr([{reset:"panic",task:"hub-app",firmware:{version:"zrh-pr2-0.7.2"},panic:"connect to 192.168.1.9 failed, token=0123456789abcdef0123 "+"x".repeat(300),acked:false},{acked:true}],{});
for(const w of ["2 kept, 1 new","panic · hub-app · zrh-pr2-0.7.2 · connect to <ip> failed, token=<key>"])has(cr,w);
for(const w of ["192.168","0123456789abcdef"])not(cr,w);if(cr.length>320)throw new Error("panic text not cut: "+cr.length);
if(rqCr([],{records:3,unacked:1})!="3 kept, 1 new"||rqCr([],{})!="none"||!rqCr([{reset:"sw",reason:"abort() was called"}],{}).endsWith("sw · abort() was called"))throw new Error("crash line");
// The link: the template, title and fields by id; too long, the long field asks for a paste.
let[u,c]=rqUrl("bug-report","[bug] x",[["hub-version","Hub version","zrh-gw90-0.7.1"],["board","Board",""],["hub-card","Hub card","Free heap: 1 KiB"]]);
if(c)throw new Error("short link pasted");const q=new URL(u);
if(q.origin+q.pathname!="https://github.com/faronov/zigbee-rs-hub/issues/new"||q.searchParams.get("template")!="bug-report.yml"||q.searchParams.get("title")!="[bug] x"||q.searchParams.get("hub-version")!="zrh-gw90-0.7.1"||q.searchParams.get("hub-card")!="Free heap: 1 KiB"||q.searchParams.has("board"))throw new Error(u);
[u,c]=rqUrl("device-support","t",[["model","Model","TS0601"],["summary","Device summary","x".repeat(9000)]]);const p=new URL(u).searchParams;
if(!c||u.length>=8e3||p.get("model")!="TS0601"||!p.get("summary").includes("clipboard"))throw new Error(u.slice(0,300));
"#;
        assert!(node(&format!("{}\n{checks}", &src[a..b]), ""), "problem report checks failed");
    }

    /// Routes and links (the page's own `route`, `tabOf`, `hr`, `dA` and
    /// `tabs`, run in Node against a stand-in DOM with the page's tabs,
    /// when Node is installed): a route shows its page (aliases, a device's
    /// and a group's page, 0.4.3's `#device/<id>`), an unknown one or a tab
    /// this hub does not have shows Devices; every tab round-trips through
    /// its link; the sidebar is links, one of them the current page; a
    /// plain click on the current one reloads the tab in the page, others
    /// (and modified clicks) are left to the browser; a known device's name
    /// links to its page.
    #[test]
    fn routes_show_their_page_and_every_page_has_a_link() {
        let page = include_str!("../web/index.html");
        let line = |p: &str| page.lines().find(|l| l.starts_with(p)).unwrap_or_else(|| panic!("{p}"));
        let a = page.find("function tabs(u){").expect("tabs()");
        let tabs = &page[a..a + page[a..].find("\n}\n").expect("end of tabs()") + 2];
        let js = format!(
            "{}\n{}\n{}\n{}\n{tabs}\n{}",
            r##"
const E=t=>{const e={tag:t,a:{},k:[],c:new Set,dataset:{},on:{},setAttribute(k,v){this.a[k]=String(v)},append(...x){this.k.push(...x)},
 addEventListener(k,f){this.on[k]=f},set className(v){this.c=new Set(v.split(" "))},contains:()=>false,focus(){},
 get children(){return this.k.filter(x=>typeof x!="string")},set textContent(v){this.k=v?[v]:[]},get textContent(){return this.k.map(x=>typeof x=="string"?x:x.textContent).join("")}};
 e.classList={add:c=>e.c.add(c),toggle:(c,o)=>o?e.c.add(c):e.c.delete(c),contains:c=>e.c.has(c)};return e};
const P=require("fs").readFileSync(0,"utf8"),TABS=[];
for(const m of P.matchAll(/<div data-tab="(\w+)" data-title="([^"]+)"([^>]*)>/g)){if(TABS.some(t=>t.dataset.tab==m[1]))continue;
 const t=E("div"),n=/data-need="(\w+)"/.exec(m[3]),d=/data-mod="(\w+)"/.exec(m[3]),f=/data-feat="(\w+)"/.exec(m[3]);Object.assign(t.dataset,{tab:m[1],title:m[2]},n?{need:n[1]}:{},d?{mod:d[1]}:{},f?{feat:f[1]}:{});TABS.push(t)}
const document={createElement:E,activeElement:null,querySelectorAll:()=>TABS},NAV=E("nav"),mnb=E("button"),$=s=>s=="#tabs"?NAV:null;
let location={hash:""},hub={},devs={"zb:00158d0001000001":{name:"Kitchen plug"}},shown=[];
const onTab={},ui=()=>Promise.resolve(),mn=()=>{},gpNm=id=>devs[id]&&devs[id].name||id,has=f=>(hub.maintenance||[]).includes(f);
for(const t of TABS)onTab[t.dataset.tab]=()=>shown.push(t.dataset.tab);
"##,
            line("const el="),
            line("const RA="),
            line("const dA="),
            r##"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const D="zb:00158d0001000001",ids=TABS.map(t=>t.dataset.tab);
eq(ids,["devices","groups","gp","zcl","catalog","map","health","auto","ota","settings"]);
// Route → page.
eq(route("#/devices"),{t:"devices",d:null,g:null});
eq(route("#/device/"+D),{t:"devices",d:D,g:null});
eq(route("#device/"+D),{t:"devices",d:D,g:null});
eq(route("#/group/4097"),{t:"groups",d:null,g:"4097"});
eq(["#/converters","#/automations","#/conv","#/definitions","#/auto","#/settings/mqtt","#/map"].map(h=>route(h).t),["catalog","auto","catalog","catalog","auto","settings","map"]);
if(route("#/device/").d||route("#/devices").d||route("#/group/").g)throw Error("no id, no page");
// Unknown routes, and tabs this hub does not have, show Devices.
for(const h of["","#","#/","#/nope","#/nope/1","#token","#/zcl"])eq(tabOf(h,ids.filter(t=>t!="zcl")),"devices");
eq(tabOf("#/device/"+D,ids),"devices");eq(tabOf("#/group/1",ids),"groups");eq(tabOf("#/automations",ids),"auto");
// Links: every tab, a device's and a group's page round-trip.
for(const t of ids){eq(hr(t),"#/"+t);eq(tabOf(hr(t),ids),t)}
eq(hr("device",D),"#/device/"+D);eq(route(hr("device",D)).d,D);eq(route(hr("group",4097)).g,"4097");
// The sidebar: links to every tab this hub has, one the current page.
const go=h=>{location.hash=h;shown=[];tabs(1);const l=NAV.children,on=l.filter(x=>x.a["aria-current"]=="page");
 if(l.some(x=>x.tag!="a")||on.length!=1||!on[0].c.has("on")||l.filter(x=>x.c.has("on")).length!=1)throw Error(h+": one current link");
 return[on[0].textContent,TABS.filter(t=>!t.c.has("hide")).map(t=>t.dataset.tab).join(),shown.join()]};
eq(go("#/map"),["Map","map","map"]);
eq(NAV.children.map(x=>x.a.href),["#/devices","#/groups","#/catalog","#/map","#/health","#/auto","#/settings"]);
eq(go("#/device/"+D),["Devices","devices","devices"]);
eq(go("#device/"+D),["Devices","devices","devices"]);
eq(go("#/group/4097"),["Groups","groups","groups"]);
eq(go("#/automations"),["Automations","auto","auto"]);
eq(go("#/nope"),["Devices","devices","devices"]);
eq(go("#/ota"),["Devices","devices","devices"]);
eq(go("#/gp"),["Devices","devices","devices"]);
hub={ota:true,developer_mode:true,maintenance:["green_power"]};
eq(go("#/ota"),["Updates","ota",""]);
eq(go("#/gp"),["Green Power","gp","gp"]);
eq(NAV.children.map(x=>x.a.href).join(" "),"#/devices #/groups #/gp #/zcl #/catalog #/map #/health #/auto #/ota #/settings");
// Clicks: the current link again reloads its tab in the page; another
// link, or a modified click, is the browser's (no preventDefault).
const click=(h,x)=>{const ev=Object.assign({button:0,preventDefault(){ev.p=1}},x);shown=[];NAV.children.find(l=>l.a.href==h).on.click(ev);return[!!ev.p,shown.join()]};
location.hash="#/map";tabs(1);
eq(click("#/map"),[true,"map"]);
eq(click("#/groups"),[false,""]);
for(const x of[{ctrlKey:true},{metaKey:true},{shiftKey:true},{button:1}])eq(click("#/map",x),[false,""]);
// A known device's name links to its page; another is text.
const a=dA(D);eq([a.tag,a.a.href,a.c.has("l"),a.textContent],["a","#/device/"+D,true,"Kitchen plug"]);
eq(dA("zb:00158d00010000ff"),"zb:00158d00010000ff");eq(dA(D,"Plug").textContent,"Plug");
"##
        );
        assert!(node(&js, page), "routes and links");
    }

    /// The health tab (`health` module, run in Node with a fake DOM) draws
    /// the synthetic network of hub-app's health goldens: the score and
    /// its reasons, a row per device sorted weak links first and by any
    /// column (names, availability and last seen from the device list),
    /// with the extras a device's hours, the counters and the energy scans;
    /// without them (the 4 MB image) none of those.
    #[test]
    fn the_health_tab_draws_the_goldens() {
        let m = src("ui/health.html");
        for extras in [true, false] {
            let m = select(&m, &Features { health_extras: extras, ..PLAIN }.sections()).unwrap();
            let js = format!(
                "{}\n{}\n{}",
                r##"
const E=t=>({tag:t,a:{},k:[],style:{},offsetParent:1,setAttribute(k,v){this.a[k]=String(v)},append(...x){this.k.push(...x.filter(y=>y!=null&&y!==""))},
 set innerHTML(v){this.h=v},set textContent(v){this.k=v||v===0?[String(v)]:[]},get textContent(){return this.k.map(x=>typeof x=="object"?x.textContent:String(x)).join("")}});
const box={},$=s=>box[s]||(box[s]=E(s)),document={createElementNS:(ns,t)=>E(t)},mkSvg=()=>Object.assign(E("svg"),{namespaceURI:"svg"});
const el=(t,a,...k)=>{const e=E(t);for(const x in a||{})if(x=="onclick")e.onclick=a[x];else e.a[x]=a[x];e.append(...k);return e};
const kv=(b,rows)=>{b.textContent="";for(const[k,v]of rows)if(v!=null&&v!==""&&v!==false)b.append(el("dt",{},k),el("dd",{},String(v)))};
const hex=(n,w)=>"0x"+n.toString(16).toUpperCase().padStart(w,"0"),ago=t=>t?"ago":"never",dur=s=>s+" s",dA=(id,t)=>t,toast=m=>{throw Error(m)},busy=(b,p)=>p,act=()=>Promise.resolve({}),onTab={};
let jobEnd=()=>{},jobStart=()=>Promise.resolve();
const G0=JSON.parse(require("fs").readFileSync(0,"utf8")),G={net:G0.net.result,dev:G0.dev.result},calls=[],devs={};
for(const d of G0.devs)devs[d.id]=d;
const call=(t,p)=>{calls.push([t,p]);return Promise.resolve(t=="network/health"?Object.assign({},G.net,{devices:p.offset?G.net.devices.slice(5):G.net.devices.slice(0,5),offset:p.offset||0,next:p.offset?null:5}):G.dev)};
"##,
                script(&m),
                r##"
const rows=()=>$("#hhd").k.slice(1).filter(r=>r.k.length==8),name=r=>r.k[0].k[0];
(async()=>{
 await onTab.health();
 const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw Error(a+" != "+b)};
 eq(calls.map(c=>c[1].offset),[0,5]);
 eq(calls.map(c=>c[1].incidents),[true,false]);
 eq($("#hhs").textContent,"58fair");
 eq($("#hhw").k.map(l=>l.k[0].textContent),["weak links","requests not delivered"]);
 // Weak links first (the most reasons, then the lowest LQI), then the
 // others, the lowest LQI first; the names are the device list's.
 eq(rows().map(name),["Garage door","Bedroom thermostat","Garden light","Office lamp","Hallway motion","Kitchen plug","Living room plug","Balcony sensor"]);
 eq($("#hhc").textContent,"8, 4 weak");
 eq(rows()[7].k[0].textContent,"Balcony sensor unavailable");
 // The route through the kitchen plug, by its name.
 eq(rows().find(r=>name(r)=="Hallway motion").k[5].k[0],"via Kitchen plug");
 const advice=()=>$("#hhadvice").textContent;
 eq(advice().includes("Weak signal"),true);
 eq(advice().includes("Garage door"),true);
 const link={path:[1,G0.devs[1].nwk,0],hops:2,age_s:5,exact:false};
 const first=hhD.find(d=>hhM(d)=="Garden light"),second=hhD.find(d=>hhM(d)=="Office lamp");
 first.route=link;second.route={...link,age_s:901};
 hhDoctor();eq(advice().includes("Last hop:"),false);
 second.route=link;
 hhR.incidents=[{kind:"not_delivered",count:2,device:first.device,age_s:1},{kind:"ncp_reset",age_s:3}];
 hhDoctor();eq(advice().includes("Last hop: Kitchen plug"),true);
 eq($("#hhlog").k.map(e=>e.textContent),["Garden light · Not delivered ×2ago","Coordinator · Radio resetago"]);
 // By LQI, highest first; again: lowest first.
 const th=k=>$("#hhd").k[0].k.find(h=>h.textContent.startsWith(k));
 th("LQI").onclick();eq(name(rows()[0]),"Living room plug");
 th("LQI").onclick();eq(name(rows()[0]),"Balcony sensor");
 if(EXTRAS){
  // A device's hours under its row.
  rows()[1].onclick();await new Promise(r=>setTimeout(r,0));
  if(!box["#hhx"]||!$("#hhx").k.length)throw Error("no hours");
  eq($("#hhk").k.length,1+G.net.counters.items.length);
  if(!$("#hhg").k.length)throw Error("no energy chart");
 }else{
  if(rows()[1].onclick||box["#hhk"]||box["#hhg"]||calls.some(c=>c[0]!="network/health"))throw Error("extras in the 4 MB page");
 }
})().catch(e=>{console.error(e);process.exit(1)});
"##
            )
            .replace("EXTRAS", if extras { "true" } else { "false" });
            let net = include_str!("../../hub-app/tests/golden/baseline/health/network_health.json");
            let dev = include_str!("../../hub-app/tests/golden/baseline/health/device_health.json");
            let devs = include_str!("../../hub-app/tests/golden/baseline/health/devices.json");
            // The goldens are result frames (the device list a plain list).
            let input = format!("{{\"net\":{net},\"dev\":{dev},\"devs\":{devs}}}");
            assert!(node(&js, &input), "the health tab, extras {extras}");
        }
    }

    #[test]
    fn device_lab_records_one_device_and_scrubs_locally() {
        let src = src("ui/zcl.html");
        let standard = select(&src, &Features { advanced: true, ..PLAIN }.sections()).unwrap();
        assert!(!standard.contains("Device Lab") && !standard.contains("zTape"));
        let dev = select(&src, &Features { dev: true, ..PLAIN }.sections()).unwrap();
        let js = format!(
            "{}\n{}\n{}",
            r##"
const assert=require("node:assert/strict"),nodes={},$=s=>nodes[s]||(nodes[s]={value:"",append(...a){this.textContent+=a.join("")}});
const el=(t,a,...x)=>x.join(""),devs={sensor:{name:"Test device"}},onTab={},pend={},sent=[];
let rid=0,close,file;
const ws={readyState:1,addEventListener:(n,f)=>close=f,removeEventListener:()=>close=null,send:s=>sent.push(JSON.parse(s).type)};
const call=t=>{sent.push(t);return Promise.resolve()},save=(n,x)=>file=x,confirm=()=>true;
"##,
            script(&dev),
            r##"
zDev="sensor";
const button=()=>$("#zlrec").onclick(),f={device:zDev,dir:"rx",cluster:1026,endpoint:1,zcl:{frame:"global",command:10},hex:"18010a000029feff"};
button();zFrame({...f,device:"other"});zFrame(f);zFrame({...f,endpoint:2,hex:"18020a0000290500"});
zFrame({...f,hex:"18030a0000290100"});button();
assert.equal(zTape.length,3);
assert.match($("#zlchanges").textContent,/-2 → 1/);
zPos.value=1;zPos.oninput();assert.equal($("#zlhex").textContent,f.hex);
assert.deepEqual(zFields({...f,hex:"18010a000029ff"}),[]);
assert.deepEqual(zFields({...f,tuya:{dps:[{dp:7,value:false}]}}),[["DP 7",false]]);
$("#zlsave").onclick();assert.equal(JSON.parse(file).frames.length,3);
assert.ok(!file.includes("sensor"));assert.deepEqual(sent,["subscribe","unsubscribe"]);
$("#zl").checked=true;zListen();button();
for(let i=0;i<260;i++)zFrame(f);
assert.equal(zTape.length,256);assert.equal(zRecording,null);
assert.deepEqual(sent,["subscribe","unsubscribe","subscribe"]);
button();zFrame(f);close();assert.equal(zRecording,null);assert.equal(zTape.length,1);
assert.equal($("#zl").checked,false);assert.equal($("#zd").disabled,false);
"##
        );
        assert!(node(&js, ""), "Device Lab");
    }

    /// The network map's "Actual routes" overlay (`drawMap`, run in Node
    /// with a fake DOM): off, the scan's own nodes and links (the passive
    /// ones it merged left out); on, the passive map (`network/paths`) is
    /// added and every device's route drawn over it, faint when old, dotted
    /// where hops are unknown; a tap redraws the same map; without a scan,
    /// the passive map alone.
    #[test]
    fn the_map_overlays_actual_routes() {
        let page = include_str!("../web/index.html");
        let a = page.find("function drawMap(r){").expect("drawMap()");
        let draw = &page[a..a + page[a..].find("\n}\n").expect("end of drawMap()") + 2];
        let js = format!(
            "{}\n{draw}\n{}",
            r##"
const E=t=>({tag:t,a:{},k:[],style:{},setAttribute(k,v){this.a[k]=String(v)},append(...x){this.k.push(...x)},
 set textContent(v){this.k=v?[v]:[]},get textContent(){return this.k.map(x=>typeof x=="string"?x:x.textContent).join("")}});
const document={createElementNS:(ns,t)=>E(t)},mkSvg=()=>Object.assign(E("svg"),{namespaceURI:"svg"});
const el=(t,a,...k)=>{const e=E(t);Object.assign(e.a,a);e.append(...k.filter(x=>x!=null));return e};
const box={},$=s=>box[s]||(box[s]=s=="#mprt"?{checked:false}:E(s)),rtOn=()=>$("#mprt").checked;
let devs={},mpSel=null,mapData=null,mapPas=null,skew=0;
const hex=(n,w)=>"0x"+n.toString(16).toUpperCase().padStart(w,"0"),ago=()=>"just now",pic=()=>null,dA=(d,l)=>l;
const all=(e,t,o=[])=>{if(e&&typeof e=="object"){if(e.tag==t)o.push(e);for(const k of e.k)all(k,t,o)}return o};
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
"##,
            r##"
const now=Date.now()/1000;
const scan={time:now,duration_ms:1500,notes:[],routes:[],nodes:[{nwk:0,type:"coordinator",origin:"both"},{nwk:0x1111,type:"router",scanned:true,origin:"both"},
 {nwk:0x5555,type:"unknown",scanned:false,origin:"passive"}],links:[{source:0,target:0x1111,lqi:200,origin:"both"},{source:0x1111,target:0x5555,lqi:null,origin:"passive"}]};
const paths={time:now,notes:["from the traffic"],nodes:[{nwk:0,type:"coordinator"},{nwk:0x1111,type:"router"},{nwk:0x2222,type:"end_device"},{nwk:0x3333,type:"unknown"}],
 links:[{source:0,target:0x1111,lqi:190,origin:"passive"},{source:0x1111,target:0x2222,lqi:null,origin:"passive"},{source:0x1111,target:0x3333,lqi:null,origin:"passive"}],
 paths:[{nwk:0x1111,path:[0x1111,0],exact:true,path_age_s:10,lqi:190,rssi:-50},{nwk:0x2222,path:[0x2222,0x1111,0],exact:true,path_age_s:4000,lqi:150,rssi:null},
  {nwk:0x3333,path:[0x3333,0x1111,0],exact:false,path_age_s:5,lqi:null,rssi:null},{nwk:0x4444,path:null,exact:false,path_age_s:null}]};
const svg=()=>box["#mp"].k[0],count=()=>[all(svg(),"circle").length,all(svg(),"line").length,all(svg(),"polyline").length];
// Off: the scan's own map.
drawMap(scan);eq(count(),[2,1,0]);
// On: the passive map over it; a route per device with a path.
$("#mprt").checked=true;mapPas=paths;drawMap();eq(count(),[4,3,3]);
const r=()=>all(svg(),"polyline");
eq(r().map(x=>[x.a.points.split(" ").length,x.a["stroke-dasharray"],+x.a.opacity]),[[2,"",0.4],[3,"",0.15],[3,"1 9",0.4]]);
if(!/from traffic/.test(box["#mpl"].textContent)||!/3 routes/.test(box["#mpt"].textContent))throw Error(box["#mpl"].textContent+" | "+box["#mpt"].textContent);
// A tap on the router: its route and the ones through it on top, its details; the map stays the scan.
all(svg(),"g")[1].onclick({stopPropagation(){}});
eq([mapData===scan,mpSel,r().map(x=>x.a["stroke-width"])],[true,0x1111,["9","9","9"]]);
eq(all(box["#mpd"],"p").map(p=>p.textContent).find(t=>t.startsWith("Actual")),"Actual route: 0x1111 → coordinator · just now · last hop LQI 190, -50 dBm");
// No scan yet: the passive map alone.
mapData=null;mpSel=null;drawMap(null);eq(count(),[4,3,3]);
if(!/no scan/.test(box["#mpt"].textContent))throw Error(box["#mpt"].textContent);
// Off again, still no scan: nothing drawn.
$("#mprt").checked=false;drawMap();eq([box["#mp"].k.length,box["#mpt"].textContent],[0,""]);
"##
        );
        assert!(node(&js, ""), "map overlay");
    }

    /// Reconnection (the page's own `connect()` and Reconnect, run in Node
    /// with a fake clock and WebSocket, when Node is installed): a dropped
    /// session reconnects at once; one dropped again within a minute (the
    /// least recently used socket purged for another tab, or a client too
    /// slow for the hub's queues) shows the banner and retries once a
    /// minute, never for good; a session up 30 s clears it; a hub that
    /// restarted (the first retries fail) backs off and shows none;
    /// Reconnect tries now, once.
    #[test]
    fn dropped_sessions_retry_and_the_banner_clears() {
        let page = include_str!("../web/index.html");
        let a = page.find("function connect(){").expect("connect()");
        let b = a + page[a..].find("\n$(\"#rc\").onclick=").expect("#rc");
        let rc = page[b + 1..].lines().next().unwrap();
        let js = format!(
            "{}\n{}\n{rc}\n{}",
            r##"
let now,T,W,ws,pend={},authed,retry,drop,st;
const Date={now:()=>now},setTimeout=(f,d)=>T.push({t:now+d,f}),clearTimeout=i=>{if(T[i-1])T[i-1].f=null};
const run=ms=>{const e=now+ms;for(;;){const x=T.filter(x=>x.f&&x.t<=e).sort((a,b)=>a.t-b.t)[0];if(!x)break;now=x.t;const f=x.f;x.f=null;f()}now=e};
const C=new Set,full={classList:{add:c=>C.add(c),remove:c=>C.delete(c),contains:c=>C.has(c)}},rcb={};
const $=s=>s=="#full"?full:rcb,localStorage={getItem:()=>"t"},location={protocol:"http:",host:"hub",href:"http://hub/"},status=s=>st=s,showLogin=()=>{throw Error("login")},onMsg=()=>{};
function WebSocket(){this.readyState=0;W.push(this)}
"##,
            &page[a..b],
            r##"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error((m||"")+": "+a+" != "+b)};
// A page loaded and connecting; up: auth_ok, down: the hub closes the socket.
const fresh=()=>{now=1.8e12;T=[];W=[];authed=false;retry=1000;drop=0;C.clear();C.add("hide");connect()},
 up=()=>{ws.readyState=1;authed=true;retry=1000;st="connected"},down=()=>{ws.readyState=3;ws.onclose()};
// [banner, status, WebSockets made so far].
const at=m=>eq([!C.has("hide"),st,W.length],m.slice(1),m[0]);
// Another tab purges this one, the retry purges it in turn.
fresh();up();run(100e3);down();at(["a long session dropped: at once",false,"disconnected, retrying…",1]);
run(1000);eq(W.length,2,"retried at once");up();run(2000);down();at(["dropped again within a minute",true,"closed by the hub",2]);
run(59e3);at(["no retry before a minute",true,"closed by the hub",2]);
run(1000);eq(W.length,3,"retried after a minute");up();run(5000);down();at(["dropped again: a minute again, never for good",true,"closed by the hub",3]);
run(60e3);eq(W.length,4,"and again");down();at(["the hub unreachable: a minute again",true,"closed by the hub",4]);
// Reconnect: now, and once (the minute's retry is cancelled); not while connected.
rcb.onclick();eq(W.length,5,"Reconnect");up();rcb.onclick();eq(W.length,5,"Reconnect while connected");
run(29e3);at(["the banner until a session is up 30 s",true,"connected",5]);
run(1e3);at(["up 30 s: the banner goes",false,"connected",5]);
run(60e3);eq(W.length,5,"no retry left over");
down();at(["dropped after 30 s up: at once again",false,"disconnected, retrying…",5]);
// A weak link: dropped twice during the snapshot (too slow for the hub's queues), then it stays.
fresh();up();run(1500);down();at(["the first drop: at once",false,"disconnected, retrying…",1]);
run(1000);up();run(1500);down();at(["the second",true,"closed by the hub",2]);
run(60e3);up();run(30e3);at(["it recovers by itself",false,"connected",3]);
// A hub that restarted: the first retries fail and back off, no banner, even when dropped then.
fresh();up();run(100e3);down();for(const d of[1000,2000,4000,8000]){run(d);down()}at(["restart: backing off",false,"disconnected, retrying…",5]);
run(15e3);eq(W.length,6,"backed off to 15 s");up();run(1000);down();at(["dropped after the restart: at once",false,"disconnected, retrying…",6]);
"##
        );
        assert!(node(&js, ""), "reconnection");
    }

    /// The automation editor (the page's own code, run in Node against a
    /// stand-in DOM, when Node is installed): Edit loads a rule into the form
    /// and the form saves it unchanged — every trigger, condition and action
    /// type the form has, several of each, a format 1 and format 2 rule, a
    /// missing and an offline device —, what the form cannot hold stays as
    /// it is (JSON only, told), a change in the form changes its item only,
    /// device then entity, rows added and removed, the JSON typed below
    /// loaded into the form.
    #[test]
    fn automation_editor_saves_the_rule_it_loads() {
        let page = include_str!("../web/index.html");
        let line = |p: &str| page.lines().find(|l| l.starts_with(p)).unwrap_or_else(|| panic!("{p}"));
        let a = page.find("// ---- automations tab").expect("automations tab");
        let b = a + page[a..].find("\nconnect();").expect("connect()");
        let js = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            r##"
const P=require("fs").readFileSync(0,"utf8"),byId={};
// A stand-in DOM: a select's value is its selected option's (none when set to a value it lacks; the first when one is added then).
const E=t=>{const e={tagName:t.toUpperCase(),_a:{},_k:[],_c:new Set,_L:[],style:{},placeholder:"",open:false,_v:"",_s:-1,parentElement:null,
 setAttribute(k,v){this._a[k]=String(v)},addEventListener(k,f){if(k=="change")this._L.push(f);else this["on"+k]=f},click(){this.onclick()},
 append(...x){for(const c of x){if(c&&typeof c=="object"){if(c.parentElement)c.remove();c.parentElement=this}this._k.push(typeof c=="object"?c:String(c))}if(this._s<0&&this.options.length)this._s=0},
 remove(){const p=this.parentElement;if(p)p._k=p._k.filter(x=>x!==this);this.parentElement=null},
 get children(){return this._k.filter(x=>typeof x=="object")},get options(){return this.children.filter(x=>x.tagName=="OPTION")},
 get textContent(){return this._k.map(x=>typeof x=="string"?x:x.textContent).join("")},set textContent(v){for(const c of this.children)c.parentElement=null;this._k=v?[String(v)]:[];this._s=-1},
 set className(v){this._c=new Set(v.split(" "))},
 get value(){return this.tagName=="SELECT"?(this.options[this._s]||{value:""}).value:this.tagName=="OPTION"?("value"in this._a?this._a.value:this.textContent):this._v},
 set value(v){if(this.tagName=="SELECT")this._s=this.options.findIndex(o=>o.value===String(v));else this._v=v==null?"":String(v)}};
 e.classList={add:c=>e._c.add(c),remove:c=>e._c.delete(c),toggle:(c,o)=>{o=o===undefined?!e._c.has(c):!!o;o?e._c.add(c):e._c.delete(c);return o},contains:c=>e._c.has(c)};return e};
// The page's elements by ID, from its markup (a select with its options; a parent label when there is one).
const $=s=>{const id=s.slice(1);if(byId[id])return byId[id];const m=new RegExp('<(\\w+)[^>]* id="'+id+'"[^>]*>').exec(P);if(!m)throw Error("no element "+s);
 const e=byId[id]=E(m[1]),l=P.slice(P.lastIndexOf("\n",m.index),m.index),ph=/placeholder="([^"]*)"/.exec(m[0]);if(ph)e.placeholder=ph[1];
 E(l.lastIndexOf("<label")>l.lastIndexOf("</label>")?"label":"div").append(e);
 if(m[1]=="select")for(const o of P.slice(m.index,P.indexOf("</select>",m.index)).matchAll(/<option(?: value="([^"]*)")?>([^<]*)<\/option>/g)){const x=E("option");if(o[1]!=null)x._a.value=o[1];x.append(o[2]);e.append(x)}
 return e};
// The hub: automations/list answers LIST, once set; nothing else answers.
let LIST=null;
const document={createElement:E,activeElement:null},onTab={},toasts=[],toast=m=>toasts.push(m),call=t=>t=="automations/list"&&LIST?Promise.resolve(LIST):new Promise(()=>{}),act=call,ago=()=>"",confirm=()=>false;
const D=n=>"zb:00158d000100000"+n,U=(n,k,ep)=>D(n)+":"+(ep||1)+":"+k;
let hub={automations:{format:2}},authed=true,devs={},states={},ents={};
for(const[n,name,av]of[[1,"Hall sensor",true],[2,"Plug",false],[3,"Remote",true],[4,"Bulb",true],[5,"Blind",true],[6,"Thermostat",true]])devs[D(n)]={id:D(n),name,ieee:"00158d000100000"+n,available:av};
for(const[n,key,platform,x]of[[1,"occupancy","binary_sensor"],[1,"temperature","sensor"],[1,"old","sensor",{orphaned:true}],[2,"switch","switch"],[3,"action","event"],[3,"action","sensor",{ep:2}],
 [4,"light","light"],[4,"identify","button",{category:"config"}],[5,"cover","cover"],[5,"tilt","number"],[5,"mode","select"],[6,"thermostat","climate"]]){const e=Object.assign({device:D(n),key,platform,ep:1},x);e.uid=U(n,key,e.ep);ents[e.uid]=e}
states[U(1,"occupancy")]={state:false};states[U(1,"temperature")]={state:21.5};
"##,
            line("const el="),
            line("const V="),
            line("function gpOpts("),
            &page[a..b],
            r##"
const cj=x=>JSON.stringify(x,(k,v)=>v&&typeof v=="object"&&!Array.isArray(v)?Object.fromEntries(Object.keys(v).sort().map(k=>[k,v[k]])):v);
const eq=(a,b,m)=>{a=cj(a);b=cj(b);if(a!==b)throw Error(m+":\n "+a+"\n != "+b)};
const fire=e=>{if(e.onchange)e.onchange();for(const f of e._L)f()},json=()=>JSON.parse(V("auj"));
const rows=k=>$("#a"+k).children,raw=()=>[..."TCA"].reduce((n,k)=>n+rows(k).filter(r=>r.j).length,0);
const ed=r=>{const x={};for(const k of["id","name","enabled","mode","max_per_min","triggers","conditions","actions"])x[k]=r[k];return x};
// Load (Edit) a rule as the hub lists it, then save the form: after a change of the form (here the name) the rule is the same.
const rt=(r,want,nraw)=>{au.rules[r.id]=Object.assign({running:false,runs:2,last_run:1.8e9,last_result:"done",suspended:null},r);auEdit(r.id);
 const w=ed(want||r);V("anm","Renamed");fire($("#anm"));eq(json(),Object.assign({},w,{name:"Renamed"}),r.id+": the form saves the rule");
 V("anm",r.name);fire($("#anm"));eq(json(),w,r.id);eq(raw(),nraw||0,r.id+": items kept as JSON")};
const R={v:2,enabled:true,mode:"single",max_per_min:20,conditions:[]};
const r1=Object.assign({},R,{v:1,id:"stairs",name:"Stairs light",
 triggers:[{type:"state",uid:U(1,"occupancy"),op:"equals",value:true}],conditions:[{type:"time",after:"18:00",before:"07:00"}],
 actions:[{type:"command",uid:U(4,"light"),command:"turn_on",params:{brightness:120}},{type:"delay",s:90},{type:"command",uid:U(4,"light"),command:"turn_off"}]});
rt(r1);
// What the form shows: the rule's trigger, condition and actions (0.4.3 and 0.4.4 left them at their defaults).
const sh=r=>[r.t.value,r.d&&r.d.value,r.u&&r.u.value,r.o&&r.o.value,r.v&&r.v.value];
eq(rows("T").map(sh),[["state",D(1),U(1,"occupancy"),"equals","true"]],"the trigger shown");
eq(rows("C").map(sh),[["time",null,null,null,"18:00-07:00"]],"the condition shown");
eq(rows("A").map(sh),[["command",D(4),U(4,"light"),"turn_on","120"],["delay",null,null,null,"90"],["command",D(4),U(4,"light"),"turn_off",""]],"the actions shown");
eq([$("#anm").value,$("#amd").value,rows("A")[2].v.classList.contains("hide"),$("#aCm").classList.contains("hide")],["Stairs light","single",true,true],"name, mode, no parameter, no “always”");
// Every type and operator the form has, several of each.
rt(Object.assign({},R,{id:"all",name:"All of them",max_per_min:7,
 triggers:[{type:"event",uid:U(3,"action"),event_type:"single"},{type:"event",uid:U(3,"action")},{type:"state",uid:U(3,"action",2),op:"reported",value:"single"},
  {type:"state",uid:U(3,"action",2),op:"reported"},{type:"state",uid:U(3,"action",2),op:"changed"},{type:"state",uid:U(2,"switch"),op:"changed",value:"on"},
  {type:"state",uid:U(2,"switch"),op:"not_equals",value:"off"},{type:"state",uid:U(1,"temperature"),op:"above",value:25.5}],
 conditions:[{type:"state",uid:U(1,"temperature"),op:"below",value:-3},{type:"state",uid:U(1,"temperature"),op:"equals",value:"21"},{type:"state",uid:U(1,"occupancy"),op:"not_equals",value:false},
  {type:"state",uid:U(2,"switch"),op:"equals",value:""},{type:"state",uid:U(2,"switch"),op:"equals",value:" on"},{type:"state",uid:U(1,"temperature"),op:"above",value:10},
  {type:"time",after:"22:00"},{type:"time",before:"06:30"},{type:"weekday",days:["mon","fri"]},{type:"weekday",days:[6,7]}],
 actions:[{type:"notify",message:"Door open"},{type:"delay",s:1.5},{type:"command",uid:U(5,"tilt"),command:"set_value",params:{value:21.5}},
  {type:"command",uid:U(5,"mode"),command:"select_option",params:{option:"auto"}},{type:"command",uid:U(5,"mode"),command:"select_option",params:{option:"2"}},
  {type:"command",uid:U(5,"cover"),command:"set_cover_position",params:{position:50}},{type:"command",uid:U(5,"cover"),command:"stop_cover"},
  {type:"command",uid:U(6,"thermostat"),command:"set_temperature",params:{temperature:21.5}},{type:"command",uid:U(6,"thermostat"),command:"set_hvac_mode",params:{hvac_mode:"heat"}},
  {type:"command",uid:U(4,"light"),command:"toggle"},{type:"command",uid:U(4,"identify"),command:"press"},{type:"enable",automation:"stairs"},{type:"disable",automation:"stairs"}]}));
eq(rows("T").slice(2,5).map(sh),[["state",D(3),U(3,"action",2),"reported","single"],["state",D(3),U(3,"action",2),"reported",""],["state",D(3),U(3,"action",2),"changed",""]],"a button's states as loaded");
eq(rows("C").slice(1,5).map(r=>r.v.value),['"21"',"false",'""','" on"'],"texts that read otherwise are quoted");
// Schedules, the hub's start, availability; mode, rate and a disabled rule.
rt(Object.assign({},R,{id:"clock",name:"Clock",enabled:false,mode:"restart",max_per_min:5,
 triggers:[{type:"time",cron:"30 7 * * *"},{type:"time",cron:"*/5 * * * 1-5"},{type:"time",cron:"00 7 * * *"},{type:"start"},
  {type:"availability",device:D(2),to:"unavailable"},{type:"availability",device:D(1)},{type:"availability",device:D(3),to:"available"}],
 actions:[{type:"notify",message:""}]}));
eq(rows("T").slice(0,3).map(r=>r.v.value),["07:30","*/5 * * * 1-5","00 7 * * *"],"daily times as HH:MM, other crons as they are");
// Missing and offline devices: the rule's device and entity stay, marked.
const X=U("f","occupancy");
rt(Object.assign({},R,{id:"gone",name:"Gone",
 triggers:[{type:"state",uid:X,op:"equals",value:true},{type:"state",uid:U(1,"old"),op:"changed"},{type:"availability",device:D("f")}],
 actions:[{type:"command",uid:U("e","light"),command:"turn_on",params:{brightness:10}},{type:"command",uid:U(2,"switch"),command:"turn_off"},{type:"enable",automation:"nope"}]}));
const lab=s=>s.options.find(o=>o.value==s.value).textContent;
eq(rows("T").map(r=>[r.d.value,lab(r.d),r.u?lab(r.u):null]),[["","missing device",X+" (missing)"],[D(1),"Hall sensor","Hall sensor · old (missing)"],[D("f"),D("f")+" (missing)",null]],"missing ones shown");
eq([lab(rows("A")[0].o),lab(rows("A")[1].d),lab(rows("A")[1].u),lab(rows("A")[2].o)],["turn_on","Plug","switch","nope (missing)"],"an offline device's entity, a missing rule");
// What the form cannot hold stays as it is, shown as JSON only.
const odd=[{type:"state",uid:U(1,"temperature"),attribute:"raw",op:"above",value:3},{type:"sun",event:"sunset"},{type:"state",uid:U(1,"temperature"),op:"equals",value:null}];
rt(Object.assign({},R,{id:"mixed",name:"Mixed",triggers:[odd[0],{type:"state",uid:U(1,"temperature"),op:"equals",value:"21"},odd[1],odd[2]],
 conditions:[{type:"or",conditions:[{type:"time",after:"08:00"},{type:"not",conditions:[{type:"weekday",days:["sat"]}]}]},{type:"weekday",days:"mon"},{type:"time",after:"7:5"}],
 actions:[{type:"request",request:{type:"scenes/recall",group:4097,scene:1}},{type:"notify",message:"x",data:{a:1}},{type:"command",uid:U(4,"light"),command:"turn_on",params:{brightness:9,transition:2}},
  {type:"command",uid:U(4,"light"),command:"turn_on",params:{}},{type:"mqtt",topic:"a/b",payload:"1"},{type:"delay",s:"5"},{type:"delay",s:2}]}),null,11);
eq([$("#ajd").open,rows("T")[1].j,rows("C")[2].j,rows("A")[6].j],[true,undefined,undefined,undefined],"the JSON opens; the rest has the form");
// A change in the form changes its item only.
const cv=rows("A")[6].v;cv.value="8";fire(cv);const m=json();eq([m.actions[6],m.actions[0],m.conditions[0]],[{type:"delay",s:8},{type:"request",request:{type:"scenes/recall",group:4097,scene:1}},{type:"or",conditions:[{type:"time",after:"08:00"},{type:"not",conditions:[{type:"weekday",days:["sat"]}]}]}],"an edit keeps the rest");
// Format 1: `changed` ignored its value, which goes; format 2 keeps it.
const v1=Object.assign({},R,{v:1,id:"old",name:"Old",triggers:[{type:"state",uid:U(2,"switch"),op:"changed",value:"on"},{type:"state",uid:U(2,"switch"),op:"equals",value:"on"}],actions:[{type:"command",uid:U(4,"light"),command:"toggle"}]});
rt(v1,Object.assign({},v1,{triggers:[{type:"state",uid:U(2,"switch"),op:"changed"},v1.triggers[1]]}));
eq($("#auw").classList.contains("hide"),false,"format 1 is told");rt(r1);eq($("#auw").classList.contains("hide"),true,"format 1 without such a trigger");
// Device, then its entities: another device picks its first, “received” for a button's state; a command's list follows the entity.
rt(r1);let t=rows("T")[0];t.d.value=D(3);fire(t.d);eq(json().triggers[0],{type:"state",uid:U(3,"action",2),op:"reported",value:true},"another device");
t.d.value=D(1);fire(t.d);eq([t.u.options.map(o=>o.value),json().triggers[0].op],[[U(1,"occupancy"),U(1,"temperature")],"changed"],"its entities, not the gone one");
const a=rows("A")[0];a.d.value=D(5);fire(a.d);eq([a.u.value,a.o.options.map(o=>o.value),json().actions[0]],[U(5,"cover"),["open_cover","close_cover","stop_cover","set_cover_position"],{type:"command",uid:U(5,"cover"),command:"open_cover"}],"a command's entity and commands");
a.o.value="set_cover_position";fire(a.o);eq([a.v.classList.contains("hide"),a.v.placeholder,json().actions[0].params],[false,"position",{position:120}],"its parameter");
// Rows added and removed; the JSON typed below loads into the form.
$("#aCn").click();eq([rows("C").length,json().conditions[1].type,$("#aCm").classList.contains("hide")],[2,"state",true],"a condition added");
rows("C")[1].children.find(x=>x.tagName=="BUTTON").click();eq(json().conditions.length,1,"and removed");
const j=json();j.triggers.push({type:"time",cron:"0 22 * * *"});V("auj",JSON.stringify(j));fire($("#auj"));eq([rows("T").length,rows("T")[1].v.value,json()],[2,"22:00",j],"typed JSON");
V("auj","{");fire($("#auj"));eq([rows("T").length,V("auj"),toasts.length>0],[2,"{",true],"bad JSON: the form and the text stay");
// Enabled or disabled meanwhile (the list's toggle, another client, a rule's enable action): saved so.
const tg=on=>auEv({topic:"automation_updated",automation:Object.assign({},au.rules.clock,{enabled:on})}),J=$("#auj"),blur=()=>{document.activeElement=null;if(J.onblur)J.onblur()};
tg(false);auEdit("clock");tg(true);eq(json().enabled,true,"enabled meanwhile");
// While the JSON has the focus, its text stays; the change is taken when it is left unchanged,
document.activeElement=J;tg(false);eq(json().enabled,true,"not while typing");blur();eq(json().enabled,false,"left unchanged");
// or when it is loaded, with what was typed;
document.activeElement=J;tg(true);let x=json();x.name="Typed";V("auj",JSON.stringify(x));fire(J);blur();eq([json().enabled,json().name],[true,"Typed"],"typed meanwhile");
// not into JSON that does not parse (it is kept for the user to fix).
document.activeElement=J;tg(false);V("auj","{");fire(J);blur();eq(V("auj"),"{","bad JSON kept");
// An `enabled` typed on purpose is saved.
auEdit("clock");x=json();x.enabled=true;V("auj",JSON.stringify(x));fire(J);blur();tg(false);eq(json().enabled,true,"typed on purpose");
// A new rule: the first device's (by name) state and command; nothing kept as JSON.
auEdit(null);eq([json(),raw()],[{mode:"single",triggers:[{type:"state",uid:U(5,"cover"),op:"changed"}],conditions:[],actions:[{type:"command",uid:U(5,"cover"),command:"open_cover"}]},0],"a new rule");
// Toggled while the page was disconnected: the list it reloads then is taken.
auEdit("clock");eq(json().enabled,false,"before");LIST={time_synced:true,local_time:null,rules:[Object.assign({},au.rules.clock,{enabled:true})]};onTab.auto();
setTimeout(()=>eq(json().enabled,true,"toggled while disconnected"));
"##
        );
        assert!(node(&js, page), "automation editor");
    }

    /// A page without a token (`connect()` and `onMsg`'s authentication,
    /// run in Node when it is installed) connects anyway: a session through
    /// Home Assistant's ingress, which the hub authenticates itself (its
    /// `auth_ok` follows `auth_required`), runs without one; any other gets
    /// the login form after half a second, its socket closed for good. A
    /// page with a token sends it.
    #[test]
    fn a_page_without_a_token_connects_for_ingress_then_asks_for_one() {
        let page = include_str!("../web/index.html");
        let a = page.find("function connect(){").expect("connect()");
        let b = a + page[a..].find("\n$(\"#rc\").onclick=").expect("#rc");
        let m = page.find("function onMsg(m,tok){").expect("onMsg");
        let required = page[m..].lines().nth(1).unwrap();
        assert!(required.contains("auth_required"), "{required}");
        let js = format!(
            "{}\n{}\nfunction onMsg(m,tok){{\n{required}\n if(m.type==\"auth_ok\")authed=true}}\n{}",
            r##"
let now=0,T=[],W=[],ws,authed=false,retry=1000,drop=0,st,tok=null,login=0,link=null;
const setTimeout=(f,d)=>T.push({t:now+d,f}),clearTimeout=()=>{};
const run=ms=>{const e=now+ms;for(;;){const x=T.filter(x=>x.f&&x.t<=e).sort((a,b)=>a.t-b.t)[0];if(!x)break;now=x.t;const f=x.f;x.f=null;f()}now=e};
const full={classList:{add(){},remove(){},contains:()=>true}},$=()=>full,localStorage={getItem:()=>tok},location={href:"https://ha.local/api/hassio_ingress/abc/#/devices"};
const status=s=>st=s,showLogin=()=>login++;
function WebSocket(u){this.url=u;this.sent=[];this.send=t=>this.sent.push(JSON.parse(t));this.close=()=>this.closed=true;W.push(this)}
"##,
            &page[a..b],
            r##"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(m+": "+a+" != "+b)};
const msg=t=>ws.onmessage({data:JSON.stringify({type:t})});
connect();eq(W[0].url,"wss://ha.local/api/hassio_ingress/abc/api","the API next to the page");
msg("auth_required");run(400);msg("auth_ok");run(5000);eq([W[0].sent,login,!!W[0].closed,authed],[[],0,false,true],"ingress: no token, no login");
authed=false;connect();msg("auth_required");run(499);eq(login,0,"waits for auth_ok");run(1);
eq([login,W[1].closed,W[1].onclose,W.length],[1,true,null,2],"no ingress: the login, no reconnection");
tok="t";connect();msg("auth_required");eq(W[2].sent,[{type:"auth",token:"t"}],"a token is sent");run(5000);eq(login,1,"no login with a token");
"##
        );
        assert!(node(&js, ""), "token-less sessions");
    }

    /// The login's link button (API 1.12, run in Node when it is
    /// installed): shown only when `auth_required` announces one; the
    /// button opens a session of its own that asks `hub/link/start` before
    /// `auth`, says how to press and counts down only once the hub says it
    /// waits for this page (`link_waiting`), and on the token stores it and
    /// connects; a refusal says why and the button works again.
    #[test]
    fn the_login_gets_the_token_with_the_hubs_button() {
        let page = include_str!("../web/index.html");
        let a = page.find("$(\"#lkb\").onclick=").expect("#lkb");
        let b = a + page[a..].find("w.onclose=()=>end(").expect("its onclose");
        let b = b + page[b..].find('\n').unwrap();
        let m = page.find("function onMsg(m,tok){").expect("onMsg");
        let required = page[m..].lines().nth(1).unwrap();
        assert!(page.contains("<button id=\"lkb\">Get the token with the hub's button</button>"));
        assert!(page.contains("$(\"#lk\").classList.toggle(\"hide\",!link)"), "shown only with a link button");
        let js = format!(
            "{}\n{}\nfunction onMsg(m,tok){{\n{required}\n}}\n{}",
            r##"
let W=[],I=[],ws,authed=false,link=null,connected=0,stored={};
const E={},$=s=>E[s]||(E[s]={textContent:"",disabled:false,classList:{add(){},remove(){},toggle(){}}});
const location={href:"http://hub.lan/"},localStorage={setItem:(k,v)=>stored[k]=v},connect=()=>connected++,showLogin=()=>{};
const setInterval=f=>I.push(f),clearInterval=()=>I.length=0,setTimeout=()=>{};
function WebSocket(u){this.url=u;this.sent=[];this.send=t=>this.sent.push(JSON.parse(t));this.close=()=>this.closed=true;W.push(this)}
"##,
            &page[a..b],
            r##"
const eq=(a,b,m)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(m+": "+a+" != "+b)};
ws={send(){}};onMsg({type:"auth_required",link:{press:"hold the hub's button for 3–10 s",window_s:60}},null);
eq(link.window_s,60,"auth_required's link kept");
$("#lkb").onclick();const w=W[0];eq([w.url,$("#lkb").disabled],["ws://hub.lan/api",true],"a session of its own");
w.onmessage({data:JSON.stringify({type:"auth_required"})});
eq([w.sent,$("#lkm").textContent],[[{id:1,type:"hub/link/start"}],"Asking the hub…"],"asked before auth, no hold yet");
w.onmessage({data:JSON.stringify({type:"link_waiting",id:1,left_s:59})});
eq($("#lkm").textContent,"The hub waits for this page: hold the hub's button for 3–10 s (59 s left).","its own request waits: how and how long");
I.forEach(f=>f());I.forEach(f=>f());eq($("#lkm").textContent,"The hub waits for this page: hold the hub's button for 3–10 s (57 s left).","counted down");
w.onmessage({data:JSON.stringify({id:1,type:"result",success:true,result:{token:"t0k"}})});
eq([stored.zrhToken,connected,w.closed,$("#lkb").disabled,$("#lkm").textContent],["t0k",1,true,false,""],"the token stored, connected");
$("#lkb").onclick();const v=W[1];v.onmessage({data:JSON.stringify({type:"auth_required"})});
v.onmessage({data:JSON.stringify({id:1,type:"result",success:false,error:{code:"conflict",message:"another client asked for the token at the same time, so none gets it: try again in 60 s"}})});
eq([$("#lkm").textContent,$("#lkb").disabled,connected,I.length],["another client asked for the token at the same time, so none gets it: try again in 60 s",false,1,0],"a refusal says why, no countdown");
$("#lkb").onclick();W[2].onclose();eq($("#lkm").textContent,"The connection closed: try again.","a lost session");
"##
        );
        assert!(node(&js, ""), "the login's link button");
    }

    /// Entity icons (`icPick`, run in Node when it is installed): by device
    /// class, a composite platform, the key, the unit, configuration, the
    /// platform, else the eye; doors, locks, batteries, binary sensors,
    /// lights and LQI by state. Every icon drawn is in the set, every one
    /// in the set is drawn (no dead bytes), and icons are decorative.
    #[test]
    fn entity_icons_follow_class_key_unit_and_state() {
        let page = include_str!("../web/index.html");
        let (a, b) = (
            page.find("const ICO={").unwrap(),
            page.find("const icS=").unwrap(),
        );
        let ics = page[b..].lines().next().unwrap().trim_end_matches(',');
        let js = format!(
            "{}{ics};\n{}",
            &page[a..b],
            r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
const seen=new Set,P=(e,st)=>{const r=icPick(e,st===undefined?undefined:{state:st});seen.add(r[0]);return r};
const S=(key,dc,unit,st,x)=>P(Object.assign({platform:"sensor",key,device_class:dc,unit},x),st),B=(key,dc,st,x)=>P(Object.assign({platform:"binary_sensor",key,device_class:dc},x),st);
// Device class.
eq(S("temperature","temperature","°C",21.5),["th",""]);eq(S("humidity","humidity","%",40),["hu",""]);eq(S("soil_moisture","moisture","%"),["hu",""]);
eq(S("pressure","atmospheric_pressure","hPa"),["ga",""]);eq(S("illuminance","illuminance","lx"),["lx",""]);
eq(S("voltage","voltage","V"),["sw",""]);eq(S("current","current","A"),["ac",""]);eq(S("power","power","W"),["pw",""]);eq(S("energy","energy","kWh"),["en",""]);
eq(S("co2","carbon_dioxide","ppm"),["c2",""]);eq(S("voc","volatile_organic_compounds_parts","ppm"),["mo",""]);
eq(S("rssi","signal_strength","dBm",-70),["sg",""]);eq(S("last_seen","timestamp"),["ck",""]);
eq(P({platform:"switch",key:"switch",device_class:"outlet"},true),["pl",""]);eq(P({platform:"button",key:"x",device_class:"identify"}),["id",""]);
// Binary sensors, on and off: an alarm in red, else the accent colour.
eq(B("contact","door",true),["do","on"]);eq(B("contact","door",false),["dc",""]);eq(B("occupancy","occupancy",true),["mt","on"]);
eq(B("water_leak","moisture",true),["wa","al"]);eq(B("water_leak","moisture",false),["wa",""]);eq(B("smoke","smoke",true),["sm","al"]);
eq(B("carbon_monoxide","carbon_monoxide",true),["co","al"]);eq(B("alarm","safety",true),["al","al"]);eq(B("vibration","vibration",true),["vb","on"]);
eq(B("lock","lock",true),["lo","on"]);eq(B("lock","lock",false),["lk",""]);eq(B("light","light",false),["lx",""]);
eq(B("battery_low","battery",true,{category:"diagnostic"}),["bl","wn"]);eq(B("battery_low","battery",false),["bt",""]);
eq(B("x",null,true),["ci","on"]);eq(B("x",null,false),["cr",""]);eq(B("x"),["cr",""]);
// Battery below 20 % (as the card says low); LQI as the card's dot.
eq(S("battery","battery","%",15),["bl","wn"]);eq(S("battery","battery","%",80),["bt",""]);eq(S("battery","battery","%"),["bt",""]);
eq(S("linkquality",null,null,60,{category:"diagnostic"}),["sg","al"]);eq(S("linkquality",null,null,100),["sg","wn"]);eq(S("last_message_lqi",null,null,200),["sg","ok"]);
// The key: generic and Zigbee2MQTT names.
eq(S("formaldehyd",null,"mg/m³"),["mo",""]);eq(S("pm25",null,"µg/m³"),["pm",""]);eq(S("device_temperature"),["th",""]);
eq(P({platform:"event",key:"action"}),["bu",""]);eq(P({platform:"sensor",key:"action"},"single"),["bu",""]);
eq(P({platform:"select",key:"keypad_lockout",category:"config"}),["lk",""]);eq(P({platform:"number",key:"occupancy_timeout",unit:"s",category:"config"}),["du",""]);
eq(P({platform:"button",key:"identify"}),["id",""]);eq(P({platform:"sensor",key:"target_distance",unit:"m"}),["ds",""]);
eq(B("vibration",null,true),["vb","on"]);eq(B("tamper",null,true),["al","al"]);eq(B("contact",null,true),["do","on"]);
// The unit.
eq(S("t1",null,"°C"),["th",""]);eq(S("x",null,"ppb"),["mo",""]);eq(S("x",null,"lx"),["lx",""]);eq(S("x",null,"hPa"),["ga",""]);
eq(S("x",null,"A"),["ac",""]);eq(S("x",null,"W"),["pw",""]);eq(S("x",null,"V"),["sw",""]);eq(S("x",null,"kWh"),["en",""]);eq(S("x",null,"%"),["ga",""]);
// Platforms (composite ones before the key), configuration, the default.
eq(P({platform:"light",key:"light"},"on"),["lb","wn"]);eq(P({platform:"light",key:"light"},"off"),["lb",""]);
eq(P({platform:"lock",key:"lock"},"unlocked"),["lo",""]);eq(P({platform:"lock",key:"lock"},"locked"),["lk",""]);eq(P({platform:"lock",key:"lock"}),["lk",""]);
eq(P({platform:"select",key:"child_lock"},"UNLOCK"),["lo",""]);eq(P({platform:"select",key:"child_lock"},"LOCK"),["lk",""]);
eq(P({platform:"cover",key:"cover",device_class:"curtain"},"open"),["cv",""]);eq(P({platform:"climate",key:"thermostat"}),["tt",""]);
eq(P({platform:"fan",key:"fan"}),["fa",""]);eq(P({platform:"siren",key:"siren"}),["bh",""]);eq(P({platform:"valve",key:"valve"}),["va",""]);
eq(P({platform:"switch",key:"switch"},true),["ts",""]);eq(P({platform:"select",key:"power_on_behavior"}),["tu",""]);
eq(P({platform:"number",key:"on_level",category:"config"}),["wr",""]);eq(P({platform:"sensor",key:"x"}),["ey",""]);eq(P({}),["ey",""]);
// Every icon drawn is in the set, every one in the set drawn.
for(const n of seen)if(!ICO[n])throw Error("no icon "+n);
for(const n in ICO)if(!seen.has(n))throw Error("icon "+n+" never drawn");
eq(icS("th","al"),'<svg class="ic al" viewBox="0 0 24 24" aria-hidden="true"><path d="'+ICO.th+'"/></svg>');eq(icS("ey","").slice(0,17),'<svg class="ic" v');
"#
        );
        assert!(node(&js, ""), "entity icons");
    }

    #[test]
    fn shards_follow_a_newer_catalog_manifest_once() {
        let src = include_str!("../web/ui/catalog.html");
        let (a, b) = (src.find("const ctNone=").unwrap(), src.find("const ctFetch=").unwrap());
        let b64 = include_str!("../web/index.html").lines().find(|l| l.starts_with("const b64=")).expect("b64 line");
        let signed = include_bytes!("../../hub-app/tests/golden/baseline/catalog/manifest.cose");
        let mock = r#"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
// A COSE_Sign1 around a canonical manifest map (0: 1, 1: date, 2: serial, ...).
const man=(date,serial)=>{const s=serial<24?[serial]:serial<256?[24,serial]:[25,serial>>8,serial&255];
 return Uint8Array.from([0xD2,0x84,0x43,0xA1,0x01,0x27,0xA1,0x04,0x48,0,1,1,26,0,1,1,26,0x59,0,40,0xA6,0,1,1,26,date>>>24,date>>16&255,date>>8&255,date&255,2,...s,3,0x80,4,0x80,5,0x80,0x58,0x40,...Array(64).fill(0)])};
const V=(d,s)=>d*65536+s,old=V(20261121,1),cur=V(20261124,1),next=V(20261125,1);
eq(ctVer(SIGNED),V(20261121,3));
for(const s of [0,23,24,255,256,65535])eq(ctVer(man(20261124,s)),V(20261124,s));
eq(ctVer(Uint8Array.from([1,2,3])),undefined);
// Bank and shard files of a release: its version in the first 8 bytes.
const file=(v,n)=>{const u=new Uint8Array(n);new DataView(u.buffer).setFloat64(0,v);return u};
const fv=a=>new DataView(Uint8Array.from(a).buffer).getFloat64(0);
// The hub (crates/hub-app/src/catalog/service.rs): one upload at a time;
// offset 0 starts one, refused as busy while another target's advanced in
// the last 30 s, else dropping it; other offsets continue it; a commit
// checks it (manifest anti-rollback, bank and shards against the
// manifest). `has`: the bank of that release holds the device's definition.
let H,M,log,toasts,now=0;
globalThis.setTimeout=(f,ms)=>{now+=ms;f()};
const devs={d:{name:"Remote"}},dL=d=>(d.definition||[]).filter(l=>l.source!="generic"),$=()=>({classList:{add(){},remove(){}}});
const ct0={config:{base_url:"m"}};let ct=ct0;
const ctMsg=()=>{},toast=m=>toasts.push(m),ctSay=toast,ctTxt=m=>"catalog updated to "+m.catalog_date+"."+m.catalog_serial;
const mj=v=>({version:v,catalog_date:Math.floor(v/65536),catalog_serial:v%65536});
const call=async(t,p={})=>{now+=100;if(H.other){H.up={target:"web",bytes:[]};H.at=now}
 if(t=="catalog/status")return{manifest:H.v&&mj(H.v),wants:{bank:H.bank<H.v?{name:"bank.zdb",sha256:"s"+H.v}:null},upload:H.up&&{target:H.up.target,written:H.up.bytes.length},missing:H.def?[]:[{device:"d",shards:H.noshard?[]:[0x44],refused:H.refused}],config:ct0.config};
 if(t=="devices/get")return{definition:[{source:"generic",id:"generic"}].concat(H.def?[{source:H.def,id:"ikea/x"}]:[])};
 if(t=="catalog/upload_chunk"){log.push(p.target+"@"+p.offset);
  if(p.offset==0){if(H.up&&H.up.target!=p.target&&now-H.at<30000)throw Error("a "+H.up.target+" upload is in progress");H.up={target:p.target,bytes:[]}}
  if(!H.up||H.up.target!=p.target)throw Error("no "+p.target+" upload in progress (start at offset 0)");
  if(p.offset!=H.up.bytes.length)throw Error("expected offset "+H.up.bytes.length);
  H.at=now;H.up.bytes.push(...Buffer.from(p.data,"base64"));return{written:H.up.bytes.length}}
 if(t=="catalog/commit"){log.push("commit "+p.target);const u=H.up;H.up=null;if(!u||u.target!=p.target)throw Error("no "+p.target+" upload in progress");
  if(p.target=="manifest"){const v=ctVer(Uint8Array.from(u.bytes));if(v<H.v)throw Error("manifest version "+v+" is older than the installed "+H.v);H.v=v;return Object.assign(mj(v),{wants:{bank:H.bank<v?{name:"bank.zdb",sha256:"s"+v}:null}})}
  if(fv(u.bytes)!=H.v)throw Error(p.target=="shard"?"shard 44: SHA-256 differs from the installed manifest":"bank: SHA-256 differs");
  if(p.target=="bank"){H.bank=H.v;if(H.has==H.v)H.def="catalog";return{}}
  if(!H.none)H.def="fetched";return{definitions:H.none?[]:["ikea/x"]}}};
// The mirror: manifests in turn (the last one stays), files of one release.
const ctGet=async n=>{log.push("get "+n);if(n=="bank.zdb"&&M.nobank)throw Error("bank.zdb: HTTP 404");if(n=="manifest.cose"){const v=M.man.length>1?M.man.shift():M.man[0];return man(Math.floor(v/65536),v%65536)}
 return file(M.files,n=="bank.zdb"?5000:100)};
// A new page each time (the failed files it remembers start empty).
const setup=(h,m,f)=>{H=Object.assign({v:old,bank:old},h);M={man:m,files:f};log=[];toasts=[];ctBad.clear()};
const run=async(h,m,f,upd)=>{setup(h,m,f);try{const r=await ctGo(()=>ctMiss("d"),upd);return[r.n,r.m&&r.m.version]}catch(e){return e.message}};
const DIFF="shard 44: SHA-256 differs from the installed manifest",BANK=["get bank.zdb","bank@0","bank@4096","commit bank"],SHARD=["get shard-44.cbor","shard@0","commit shard"];
(async()=>{
 // Newer online: its manifest and bank first, then the shard.
 eq(await run({},[cur],cur,1),[1,cur]);eq(log,["get manifest.cose","manifest@0","commit manifest",...BANK,...SHARD]);eq([H.v,H.bank],[cur,cur]);
 // The mirror's manifest still old at first, its shard new: refused, update, one retry.
 eq(await run({},[old,cur],cur,1),[1,cur]);eq(log,["get manifest.cose",...SHARD,"get manifest.cose","manifest@0","commit manifest",...BANK,...SHARD]);
 eq(toasts,["catalog updated to 20261124.1, retrying…"]);
 // Older online: never sent, the shard error once, no loop.
 eq(await run({v:cur,bank:cur},[old],old,1),DIFF);eq(log,["get manifest.cose",...SHARD,"get manifest.cose"]);eq(H.v,cur);
 // A mirror that keeps moving on: one update and one retry only.
 eq(await run({bank:1e15},[old,cur,next],V(20261126,1),1),DIFF);eq(log,["get manifest.cose",...SHARD,"get manifest.cose","manifest@0","commit manifest",...SHARD]);eq(H.v,cur);
 // The same online: nothing sent but the shard.
 eq(await run({v:cur,bank:cur},[cur],cur,1),[1,0]);eq(log,["get manifest.cose",...SHARD]);
 // Without updates (fetching for new devices, daily updates off): the error.
 eq(await run({},[cur],cur,0),DIFF);eq(log,SHARD);
 // The installed release's bank never arrived (same manifest online): installed.
 eq(await run({v:cur},[cur],cur,1),[1,cur]);eq(log,["get manifest.cose",...BANK,...SHARD]);eq(H.bank,cur);
 // ... interrupted 5 s ago: it continues where it stopped (no busy, no restart).
 setup({v:cur,up:{target:"bank",bytes:Array.from(file(cur,5000).subarray(0,4096))},at:now-5000,has:cur},[cur],cur);
 eq(await ctFind("d"),"catalog updated to 20261124.1; Remote now uses ikea/x");eq(log,["get manifest.cose","get bank.zdb","bank@4096","commit bank"]);
 // The mirror moved on during an interrupted install of the old release:
 // the new manifest replaces it (once idle), its bank from the start.
 setup({v:old,bank:0,up:{target:"bank",bytes:Array(4096).fill(0)},at:now-60000},[cur],cur);
 eq(await ctGo(()=>ctMiss("d"),1).then(r=>[r.n,r.m.version]),[1,cur]);eq(log,["get manifest.cose","manifest@0","commit manifest",...BANK,...SHARD]);
 // ... interrupted 5 s ago: busy, one retry 30 s later.
 setup({v:old,bank:0,up:{target:"bank",bytes:Array(4096).fill(0)},at:now-5000},[cur],cur);
 eq(await ctGo(()=>ctMiss("d"),1).then(r=>[r.n,r.m.version]),[1,cur]);eq(log,["get manifest.cose","manifest@0","manifest@0","commit manifest",...BANK,...SHARD]);
 eq(toasts,["the hub is busy with another catalog upload, trying again in 30 s…"]);
 // A failed update (the mirror lacks the bank) does not stop the shards,
 // which match the manifest it installed.
 setup({},[cur],cur);M.nobank=1;
 eq(await ctGo(()=>ctMiss("d"),1).then(r=>[r.n,r.m]),[1,undefined]);eq(log,["get manifest.cose","manifest@0","commit manifest","get bank.zdb",...SHARD]);
 // ... and with no shard to fetch, the update's error is the answer.
 setup({noshard:1},[cur],cur);M.nobank=1;
 eq(await ctFind("d").catch(e=>e.message),"catalog update: bank.zdb: HTTP 404");
 // Another client keeps uploading: one retry 30 s later each, then its error.
 setup({other:1},[cur],cur);
 eq(await ctGo(()=>ctMiss("d"),1).catch(e=>e.message),"a web upload is in progress");
 eq(log,["get manifest.cose","manifest@0","manifest@0","get shard-44.cbor","shard@0","shard@0"]);
 // A newer bank holding the device's definition: no shard, and Find definition says so.
 setup({has:cur},[cur],cur);
 eq(await ctFind("d"),"catalog updated to 20261124.1; Remote now uses ikea/x");eq(log,["get manifest.cose","manifest@0","commit manifest",...BANK]);
 // A bank that failed (the mirror lacks it) waits for a manual update:
 // automatic runs of the same page skip it (~500 KB each), the shards go on.
 setup({v:cur},[cur],cur);M.nobank=1;
 eq(await ctGo(()=>ctMiss("d"),1,1).then(r=>r.n),1);eq(log,["get manifest.cose","get bank.zdb",...SHARD]);
 delete H.def;log=[];
 eq(await ctGo(()=>ctMiss("d"),1,1).then(r=>r.n),1);eq(log,["get manifest.cose",...SHARD]);
 delete H.def;log=[];M.nobank=0;
 eq(await ctGo(()=>ctMiss("d"),1).then(r=>[r.n,r.m.version]),[1,cur]);eq(log,["get manifest.cose",...BANK,...SHARD]);
 // ... and once installed it is not skipped any more (a later release's bank).
 delete H.def;log=[];M={man:[next],files:next};
 eq(await ctGo(()=>ctMiss("d"),1,1).then(r=>r.n),1);eq(log,["get manifest.cose","manifest@0","commit manifest",...BANK,...SHARD]);
 // Nothing for it anywhere.
 setup({v:cur,bank:cur,none:1},[cur],cur);
 eq(await ctFind("d"),"the catalog has no definition for Remote");eq(log,["get manifest.cose",...SHARD]);
 // Definitions that need what this firmware lacks (hub 0.3.0 and Tuya
 // TS011F plugs): the best one named, not "no definition".
 setup({v:cur,bank:cur,none:1,refused:["tuya/ts011f_plug_1 (NEO NAS-WR01B) requires template.tuya_metering_zero_debounce","tuya/ts011f_plug_3 (Tuya TS011F_plug_3) requires template.tuya"]},[cur],cur);
 eq(await ctFind("d"),"Remote: the catalog's tuya/ts011f_plug_1 (NEO NAS-WR01B) requires template.tuya_metering_zero_debounce, which this hub firmware does not support yet");eq(log,["get manifest.cose",...SHARD]);
})().catch(e=>{console.error(e);process.exit(1)});
"#;
        let js = format!("{b64}\n{}\nconst SIGNED=Uint8Array.from({signed:?});\n{mock}", &src[a..b]);
        assert!(node(&js, ""), "catalog update checks failed");
    }

    /// The banner of a hub whose data region is not in use (`hub/system`
    /// `storage.warning`, as with only the app installed on another table).
    #[test]
    fn ram_only_banner_follows_the_storage_warning() {
        let page = include_str!("../web/index.html");
        let f = page.lines().find(|l| l.starts_with("function rmBan(")).expect("rmBan");
        assert!(page.contains("rmBan(s.storage)") && page.contains("id=\"rmban\""));
        let js = format!(
            r#"const eq=(a,b)=>{{if(a!==b)throw new Error(a+" != "+b)}};
const b={{textContent:"",h:true,classList:{{toggle(c,on){{b.h=on}}}}}},$=()=>b;
{f}
const w="The hub's data (devices, their names and settings, automations) are in RAM only and lost at every restart: the partition table is not this board's (Foreign)";
rmBan({{partition:"hubdata",in_use:false,ram_only:"x",warning:w}});eq(b.h,false);eq(b.textContent,w);
rmBan({{partition:"hubdata",in_use:true,ram_only:null,warning:null}});eq(b.h,true);
rmBan(undefined);eq(b.h,true);"#
        );
        assert!(node(&js, ""), "RAM-only banner");
    }

    /// The Catalog tab of a hub without its catalog store (`catalog/status`
    /// `unavailable`; an older firmware's answer without `config`): the
    /// reason shown, the controls off, no TypeError in the tab, Update now
    /// or a new device's event.
    #[test]
    fn catalog_tab_without_a_store_says_why() {
        let src = include_str!("../web/ui/catalog.html");
        let (a, b) = (src.find("<script>").unwrap() + "<script>".len(), src.rfind("</script>").unwrap());
        let mock = r##"
const eq=(a,b)=>{a=JSON.stringify(a);b=JSON.stringify(b);if(a!==b)throw new Error(a+" != "+b)};
// Every message the page writes to #ctm (a later ctLoad rewrites it).
let msgs=[];const els={"#ctm":{get textContent(){return msgs[msgs.length-1]||""},set textContent(m){msgs.push(m)}}};
let cvf=0;const $=q=>q=="#cvf"&&!cvf?null:els[q]||(els[q]={textContent:"",value:"",checked:false,disabled:false,offsetParent:1,options:[{},{}],classList:{add(){},remove(){}}});
let rows=[],S;
const kvAdd=(kv,k,v)=>{if(v!=null&&v!=="")rows.push(k+": "+v)},V=(i,x)=>{if(x!==undefined)$("#"+i).value=x;return $("#"+i).value};
const call=async(t,p)=>{if(t=="catalog/status")return S;throw Error("unsupported")},act=call;
// The defs card (its Find definition, #cvf) arrives after the status.
const later=ms=>new Promise(r=>setTimeout(r,ms)),ui=()=>later(10),dfTab=()=>{cvf=1};
const onTab={},toast=()=>{},el=()=>({}),ago=()=>"",skew=0,devs={},dL=()=>[];
const CTL=["#ctmo","#ctu","#ctf","#ctfi","#ctb","#cta","#ctx","#cts","#cvf"],off=()=>CTL.map(c=>$(c).disabled);
const clean=()=>{const t=msgs.filter(m=>/Cannot read|of undefined|is not a function|is not defined/.test(m));if(t.length)throw Error("TypeError shown: "+t)};
globalThis.fetch=async()=>{throw Error("no fetch expected")};
"##;
        let checks = r##"
const why="hubdata not used: the partition table is not this board's (Foreign)",NO="no catalog on this hub: "+why;
const NONE={definitions:3,user_definitions:0,features:["tuya"],unavailable:why};
(async()=>{
 S=NONE;await onTab.catalog();await later(30);
 eq(rows,["Catalog: none: "+why,"Definitions: 3"]);eq(off(),CTL.map(()=>true));
 eq(msgs,[NO]);
 // Update now (and a new device's event): the reason first, nothing fetched.
 msgs=[];await $("#ctu").onclick();await ctQ;eq(msgs[0],NO);clean();
 msgs=[];ctEv({topic:"definition_needed",device:"d"});await ctQ.catch(()=>{});await later(0);eq(msgs[0],NO);clean();
 // An older firmware's answer (the API's own, no config): the same, without a reason.
 rows=[];msgs=[];S={definitions:3,user_definitions:0,features:[]};await ctLoad();
 eq(rows,["Catalog: none: the hub's catalog store is not running","Definitions: 3"]);eq(msgs,["no catalog on this hub"]);eq(off(),CTL.map(()=>true));
 msgs=[];await $("#ctu").onclick();await ctQ;eq(msgs[0],"no catalog on this hub");clean();
 // A hub with its store: the catalog, the controls on again.
 rows=[];S={config:{base_url:"https://m",auto_update:false,auto_fetch:true},mode:{mode:"on_demand",available:["full","on_demand"],default:"on_demand"},
  web_tools:{installed:false},local:{definitions:2},space:{},warnings:[]};
 await ctLoad();
 eq(rows,["Bank: none","Compiler: not installed","Space: 2 definitions","Downloads: by this page and Home Assistant"]);
 eq(off(),CTL.map(()=>false));eq([$("#ctb").value,$("#cta").checked,$("#ctx").checked],["https://m",false,true]);
})().catch(e=>{console.error(e);process.exit(1)});
"##;
        let js = format!("{mock}\n{}\n{checks}", &src[a..b]);
        assert!(node(&js, ""), "catalog tab without a store");
    }


    #[test]
    fn basic_page_omits_manual_console_but_keeps_normal_device_controls() {
        let plain = text(PLAIN);
        for advanced in [Features { advanced: true, ota: true, ota_store: true, ..PLAIN }, Features { dev: true, ..PLAIN }] {
            let advanced = text(advanced);
            for item in ["data-tab=\"zcl\"", "zcl/read", "tuya/send", "zFrame(", "onTab.zcl"] {
                assert!(!plain.contains(item), "{item} remains in the basic page");
                assert!(advanced.contains(item), "{item} missing from the advanced page");
            }
        }
        for item in [
            "entities/command",
            "data-tab=\"groups\"",
            "data-tab=\"catalog\"",
            "data-mod=\"defs\"",
            "entities/reporting",
            "reporting/defaults/set",
        ] {
            assert!(plain.contains(item), "normal functionality lost: {item}");
        }
        let on = PLAIN.sections();
        assert!(select("// advanced:start\nx\n", &on).is_err());
        assert!(select("// store:start\n// stream:start\n", &on).is_err());
        assert!(select("// stream:end\n", &on).is_err());
        assert!(select("// ota:start\n// ota:start\n// ota:end\n// ota:end\n", &on).is_err());
        assert!(select("// ota:start\n// store:start\n// ota:end\n// store:end\n", &on).is_err());
        // Sections nest: a line is kept when every enclosing section is.
        let nested = "a\n// ota:start\nb\n// stream:start\nc\n// stream:end\n// ota:end\nd\n";
        assert_eq!(select(nested, &on).unwrap(), "a\nd\n");
        let on = Features { ota: true, ..PLAIN }.sections();
        assert_eq!(select(nested, &on).unwrap(), "a\nb\nc\nd\n");
        let on = Features { ota_store: true, ..PLAIN }.sections();
        assert_eq!(select(nested, &on).unwrap(), "a\nb\nd\n");
        // The developer edition implies the console; devmode is its absence.
        let dm = "// devmode:start\nm\n// devmode:end\n// dev:start\nd\n// dev:end\n// advanced:start\na\n// advanced:end\n";
        assert_eq!(select(dm, &PLAIN.sections()).unwrap(), "");
        assert_eq!(select(dm, &Features { advanced: true, ..PLAIN }.sections()).unwrap(), "m\na\n");
        assert_eq!(select(dm, &Features { dev: true, ..PLAIN }.sections()).unwrap(), "d\na\n");
    }

    /// Images without the OTA server (4 MB) have no Updates tab and send
    /// no `ota/*` request.
    #[test]
    fn page_without_ota_has_no_updates_tab() {
        for f in Features::all().into_iter().filter(|f| !f.ota) {
            let page = text(f);
            for item in ["data-tab=\"ota\"", "\"ota/", "\"ota\"", "otRe(", "otEv(", "otNeed(", "id=\"ot"] {
                assert!(!page.contains(item), "{item} in the page without OTA ({f:?})");
            }
            assert!(text(Features { ota: true, ..f }).contains("\"ota\""), "the OTA pages subscribe to the ota topic");
        }
    }

    /// The gateway's cards (storage claim, SONOFF's application in the
    /// other slot, Ethernet) only in the gateway's page; the firmware cards
    /// (the hub's own, the NCP's: the Dongle Max and the Thread BR board)
    /// in every page, shown by the hub's maintenance features.
    #[test]
    fn gateway_cards_only_in_the_gateway_page() {
        let items = ["\"storage/claim\"", "replace_stock", "s.ethernet", "id=\"gsb\"", "id=\"gsban\"", "gwBan(", "id=\"gfs\""];
        // gfUp: `firmware/` + begin, chunk, end; `firmware/updater/` for the updater's own install.
        let everywhere = ["m||\"firmware/\"", "q+\"chunk\"", "\"firmware/updater/\"", "\"ncp/update/start\"", "id=\"gnb\"", "f-firmware", "f-ncp_update"];
        for f in Features::all() {
            let page = text(f);
            for item in items {
                assert_eq!(page.contains(item), f.gateway, "{item}: {f:?}");
            }
            for item in everywhere {
                assert!(page.contains(item), "{item}: {f:?}");
            }
        }
    }

    /// The TI radio's streamed update (its module and the radio card's
    /// loader of it) only in the pages of firmware that has it: not in the
    /// Dongle Max's (an MG24) or the SLZB-06's gateway page.
    #[test]
    fn ti_update_only_with_its_feature() {
        for f in Features::all() {
            let has = bundle::modules(f).iter().any(|(name, _)| *name == "tiup");
            assert_eq!(has, f.ti_update, "{f:?}");
            let page = select(&src("index.html"), &f.sections()).unwrap();
            for item in [r#"ui("tiup")"#, r#"data-mod="tiup""#] {
                assert_eq!(page.contains(item), f.ti_update, "{item}: {f:?}");
            }
        }
    }

    /// The problem reports (module `rep`, its buttons and loaders) only in
    /// the images with `report`: not in the 4 MB ones.
    #[test]
    fn problem_reports_only_with_their_feature() {
        for f in Features::all() {
            let has = bundle::modules(f).iter().any(|(name, _)| *name == "rep");
            assert_eq!(has, f.report, "{f:?}");
            let page = select(&src("index.html"), &f.sections()).unwrap();
            for item in [r#"ui("rep")"#, r#"data-mod="rep""#, r#"id="rqb""#, "Report device support"] {
                assert_eq!(page.contains(item), f.report, "{item}: {f:?}");
            }
        }
    }

    /// The Updates tab offers the image source the firmware has: the store
    /// (upload) or this browser tab (streaming).
    #[test]
    fn updates_tab_follows_the_image_store() {
        for f in Features::all().into_iter().filter(|f| f.ota) {
            let page = text(f);
            for item in ["ota/upload/begin", "id=\"otb\""] {
                assert_eq!(page.contains(item), f.ota_store, "{item}");
            }
            for item in ["ota/stream/offer", "id=\"otsb\"", "beforeunload"] {
                assert_eq!(page.contains(item), !f.ota_store, "{item}");
            }
            for item in ["data-tab=\"ota\"", "ota/start", "ota/block_data", "function otRe("] {
                assert!(page.contains(item), "{item}");
            }
        }
    }

    #[test]
    fn minifier_keeps_code_and_html() {
        let html = "<p>\n  <b>x</b>\n</p>\n<style>\n a{b:c}\n\n d,\n e{f:g}\n</style>\n<script>\n// c\n let a=1,\n  b=\"//\";\n f(a,\n b)\n x=1 // y,\n z()\n</script>\n";
        let want = "<p>\n  <b>x</b>\n</p>\n<style>\na{b:c}d,e{f:g}\n</style>\n<script>\nlet a=1,b=\"//\";\nf(a,b)\nx=1 // y,\nz()\n</script>\n";
        assert_eq!(super::minify::minify(html).unwrap(), want);
        assert!(super::minify::minify("<script>\nlet s=`a\nb`\n</script>\n").is_err());
        assert!(super::minify::minify("<style>\na{b:\nc}\n</style>\n").is_err());
        assert!(super::minify::minify("<script>\nx\n").is_err());
    }

    #[test]
    fn page_is_self_contained_and_uses_only_the_api() {
        for f in Features::all() {
            let b = build(f);
            // Device pictures are the one optional outside resource (an
            // <img>, switched off in the page's settings): Zigbee2MQTT's
            // image folder. The fallback icon's SVG namespace is a name,
            // not a fetch, as is the release page a crash report's text
            // names.
            // The releases mirror and GitHub's newest hub release (Settings
            // › Firmware, "Check for update": the browser reads them, the
            // 4 MB hub has no TLS) are the only fetches outside the hub, on
            // a click only.
            let page = b
                .page
                .replacen("\"https://www.zigbee2mqtt.io/images/devices/\"", "", 1)
                .replacen("REL=\"https://faronov.github.io/zigbee-rs/flasher/\"", "", 1)
                .replacen("fetch(\"https://api.github.com/repos/faronov/zigbee-rs-hub/releases/latest\")", "", 1)
                .replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
            // A problem report opens GitHub's new issue form (a link, on a
            // click) and replaces the page's own host name in its text.
            let mut all = page.clone();
            for m in &b.modules {
                all.push_str(
                    &m.js
                        .replacen(" of https://github.com/faronov/zigbee-rs-hub/releases/tag/hub-v\"", "", 1)
                        .replacen("\"https://github.com/faronov/zigbee-rs-hub/issues/new?\"", "", 1)
                        .replacen("[location.hostname,\"<host>\"]", "", 1),
                );
            }
            for external in ["http://", "https://", "src=\"//", "<link", "<script src"] {
                assert!(!all.contains(external), "{f:?}: external reference {external:?}");
            }
            // Dynamic imports only of the hub's own web tools (`zdefc/`,
            // served from hubdata); fetches only of this build's modules
            // and, in the Catalog, of the catalog mirror the user set. The
            // hub's paths are relative to the page (Home Assistant's
            // ingress serves it under a path of its own).
            assert!(all.match_indices("import(").all(|(i, _)| all[i..].starts_with("import(\"./zdefc/")));
            let fetches = ["fetch(\"ui/\"+UIB+\"/\"+n+\".js\")", "fetch(\"status\",", "fetch(\"./\",", "fetch(REL+", "fetch(o.url)", "fetch(o.url,{signal:"];
            assert!(page.match_indices("fetch(").all(|(i, _)| fetches.iter().any(|f| page[i..].starts_with(f))));
            assert!(page.match_indices("XMLHttpRequest").all(|(i, _)| page[i..].starts_with("XMLHttpRequest;x.open(\"POST\",\"upload\")")));
            for m in &b.modules {
                let ok = |i: usize| m.name == "catalog" && m.js[i..].starts_with("fetch(ct.config.base_url+");
                assert!(m.js.match_indices("fetch(").all(|(i, _)| ok(i)), "{}: fetch", m.name);
            }
            assert!(page.contains("new WebSocket(new URL(\"api\",location.href)"));
            assert!(!all.contains("location.host"));
        }
    }

    #[test]
    fn etag_and_conditional_requests() {
        assert!(ETAG.starts_with('"') && ETAG.ends_with('"') && ETAG.len() == 18);
        assert!(not_modified(ETAG));
        assert!(not_modified(&std::format!("\"x\", W/{ETAG}")));
        assert!(!not_modified("\"0000000000000000\""));
        assert!(MODULES.iter().all(|m| m.etag != ETAG && !not_modified(m.etag) && matches(&std::format!("W/{}", m.etag), m.etag)));
    }
}
