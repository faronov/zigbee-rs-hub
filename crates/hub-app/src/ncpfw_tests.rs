//! The `FW_*` update job against the simulated NCP (`hub_ncp::sim`):
//! success, refusals before anything is sent (statement, downgrade, same
//! version, an unfinished upload, another board), an NCP reboot during the
//! transfer, a refused image, a trial image that rolls back, and the hub's
//! own download of a release.

use std::collections::HashMap;

use hub_core::espimage::{APP_DESC_MAGIC, MAGIC, chip};
use hub_ncp::lifecycle::FormRequest;
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use sha2::{Digest, Sha256};
use zigbee_zrhp::msg::ids;

use super::*;
use crate::espncp::{NCP_BOARD, NCP_PROJECT, THREAD_BR};
use crate::tests::{T, call, cfg, rig_with, session, stop};

/// An ESP32-H2 zigbee-rs NCP image `version` for the Thread BR board.
fn esp_image(version: &str, len: usize) -> Vec<u8> {
    let mut b: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    b[..0x100].fill(0);
    b[0] = MAGIC;
    b[1] = 4;
    b[3] = 0x2F;
    b[12..14].copy_from_slice(&chip::ESP32H2.to_le_bytes());
    b[32..36].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    b[48..48 + version.len()].copy_from_slice(version.as_bytes());
    b[80..80 + NCP_PROJECT.len()].copy_from_slice(NCP_PROJECT.as_bytes());
    let marks = [NCP_BOARD, b"zigbee-rs-ncp"].concat();
    b[5000..5000 + marks.len()].copy_from_slice(&marks);
    b
}

/// `image` in an imgtool envelope of version `v` (TLVs: a SHA-256 entry;
/// the NCP checks the signature, the hub only the layout).
fn envelope(v: (u8, u8, u16), image: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; 32];
    f[..4].copy_from_slice(&espncp::ENVELOPE_MAGIC.to_le_bytes());
    f[8..10].copy_from_slice(&32u16.to_le_bytes());
    f[12..16].copy_from_slice(&(image.len() as u32).to_le_bytes());
    f[20] = v.0;
    f[21] = v.1;
    f[22..24].copy_from_slice(&v.2.to_le_bytes());
    f.extend_from_slice(image);
    f.extend_from_slice(&0x6907u16.to_le_bytes());
    f.extend_from_slice(&40u16.to_le_bytes());
    f.extend_from_slice(&[0x10, 0, 32, 0]);
    let digest = Sha256::digest(&f[..32 + image.len()]);
    f.extend_from_slice(&digest);
    f
}

fn signed_file(v: (u8, u8, u16)) -> Vec<u8> {
    envelope(v, &esp_image(&format!("{}.{}.{}", v.0, v.1, v.2), 40_000))
}

/// A Thread BR board's H2: a zigbee-rs NCP 0.1.0 by its board and product.
fn br_sim(s: &SimNcp) {
    s.with(|s| {
        s.board = NCP_BOARD.to_vec();
        s.product = PRODUCT.as_bytes().to_vec();
    });
}

fn staged(file: &[u8]) -> Staging {
    let mut s = Staging::new(&THREAD_BR);
    s.begin(Part::FwUpdate, file.len() as u32, Some(Sha256::digest(file).into()), 0x1E_0000).unwrap();
    for (n, c) in file.chunks(4096).enumerate() {
        s.chunk((n * 4096) as u64, c).unwrap();
    }
    s.end().unwrap();
    s
}

fn count(sim: &SimNcp, id: u16) -> usize {
    sim.state().requests.iter().filter(|(i, _)| *i == id).count()
}

fn start(form: bool) -> (App, crate::tests::Rig) {
    let r = rig_with(Store::volatile(), br_sim);
    if form {
        r.ncp.form(FormRequest::default()).unwrap();
    }
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    (app, r)
}

fn end(app: App, r: crate::tests::Rig) {
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

fn job() -> JobCell {
    let j = JobCell::new();
    assert!(j.start("test".into(), 0));
    j
}

#[test]
fn the_envelope_is_parsed_and_checked() {
    let f = signed_file((0, 1, 10));
    let e = espncp::Envelope::parse(&f).unwrap();
    assert_eq!((e.hdr_size, e.img_size, e.version_word()), (32, 40_000, 0x0001_000A));
    assert_eq!(e.check_tlvs(&f), Ok(()));
    assert!(e.check_tlvs(&f[..f.len() - 1]).is_err());
    let s = staged(&f);
    let j = s.image_json();
    assert_eq!(
        (j["format"].as_str(), j["fw"].as_str(), j["board"].as_str()),
        (Some("fw_update"), Some("0.1.10"), Some("esp-thread-br-zigbee-gw"))
    );
    assert_eq!(j["authenticity"], "unauthenticated");
    // Through the ROM loader its ESP image is the app.
    let blank = vec![0xFF; espncp::OTADATA_SIZE as usize];
    let regions = s.regions(&blank);
    assert_eq!(regions[0].0, Part::App);
    assert_eq!(regions[0].2, &f[32..32 + 40_000]);
    // An app is not an envelope; an envelope of another version than its image is refused.
    let mut s = Staging::new(&THREAD_BR);
    let app = esp_image("0.1.10", 40_000);
    s.begin(Part::FwUpdate, app.len() as u32, None, 0x1E_0000).unwrap();
    assert_eq!(s.chunk(0, &app[..4096]).unwrap_err().code, "unsupported");
    let mixed = envelope((0, 1, 11), &esp_image("0.1.10", 40_000));
    let mut s = Staging::new(&THREAD_BR);
    s.begin(Part::FwUpdate, mixed.len() as u32, None, 0x1E_0000).unwrap();
    for (n, c) in mixed.chunks(4096).enumerate() {
        s.chunk((n * 4096) as u64, c).unwrap();
    }
    assert!(s.end().unwrap_err().message.contains("not one release"));
}

#[test]
fn version_policy() {
    let o = Opts::default();
    assert_eq!(version_word("zigbee-rs NCP 0.1.10-dev"), Some(0x0001_000A));
    assert_eq!(version_word("sim-ncp 0.1.0"), Some(0x0001_0000));
    assert_eq!(version_check(Some(0x0001_0009), 0x0001_000A, &o), Ok(0));
    assert_eq!(version_check(Some(0x0001_0009), 0x0001_0008, &o).unwrap_err().code, "downgrade");
    assert_eq!(version_check(Some(0x0001_0009), 0x0001_0008, &Opts { allow_downgrade: true, ..o }), Ok(FLAG_ALLOW_DOWNGRADE));
    assert_eq!(version_check(Some(0x0001_0009), 0x0001_0009, &o).unwrap_err().code, "same_version");
    assert_eq!(version_check(Some(0x0001_0009), 0x0001_0009, &Opts { reinstall: true, ..o }), Ok(0));
}

/// The whole update: backup kept, `FW_*`, trial boot, confirmation after
/// the network is back; the same version again only as a reinstall.
#[test]
fn an_update_is_sent_activated_and_confirmed() {
    let (app, r) = start(true);
    let set = staged(&signed_file((0, 1, 1)));
    assert!(matches!(choose(&*app.network_admin(), &set), Method::Zrhp(_)));
    let job = job();
    let m = run(&app, &set, &Opts::default(), &job).unwrap();
    assert!(m.contains("confirmed"), "{m}");
    let st = r.sim.state();
    assert_eq!((st.running, st.trial, st.slots[1].0), (1, false, 0x0001_0001));
    assert_eq!(count(&r.sim, ids::FW_CONFIRM), 1);
    let j = job.json(Some(&*app.network_admin()));
    assert_eq!((j["result"].as_str(), j["running"].as_bool()), (Some("confirmed"), Some(false)), "{j}");
    assert!(j["backup_epid"].is_string(), "the network was kept: {j}");
    // The same version again: only as a reinstall.
    assert!(job.start("0.1.1".into(), 0));
    let e = run(&app, &set, &Opts::default(), &job).unwrap_err();
    assert!(e.contains("reinstall"), "{e}");
    assert_eq!(count(&r.sim, ids::FW_BEGIN), 1);
    assert!(job.start("0.1.1".into(), 0));
    run(&app, &set, &Opts { reinstall: true, ..Opts::default() }, &job).unwrap();
    assert_eq!(r.sim.state().running, 0);
    end(app, r);
}

#[test]
fn a_downgrade_is_refused_before_anything_is_sent() {
    let (app, r) = start(true);
    let set = staged(&signed_file((0, 0, 9)));
    let job = job();
    let e = run(&app, &set, &Opts::default(), &job).unwrap_err();
    assert!(e.contains("older image"), "{e}");
    assert_eq!(count(&r.sim, ids::FW_BEGIN), 0);
    assert_eq!(job.json(None)["result"], "failed");
    // Asked for: FW_BEGIN carries flags bit0 (a release NCP refuses it).
    r.sim.with(|s| s.trace = Some(Vec::new()));
    assert!(job.start("0.0.9".into(), 0));
    run(&app, &set, &Opts { allow_downgrade: true, ..Opts::default() }, &job).unwrap();
    let trace = r.sim.state().trace.unwrap_or_default();
    let begin = trace.iter().find(|(id, _)| *id == ids::FW_BEGIN).expect("FW_BEGIN");
    assert_eq!(begin.1.last(), Some(&FLAG_ALLOW_DOWNGRADE));
    end(app, r);
}

#[test]
fn an_ncp_reboot_during_the_transfer_activates_nothing() {
    let (app, r) = start(true);
    let set = staged(&signed_file((0, 1, 1)));
    let sim = r.sim.clone();
    std::thread::spawn(move || {
        let t = std::time::Instant::now();
        while sim.state().staging.as_ref().is_none_or(|s| s.3.len() < 8192) && t.elapsed() < T {
            std::thread::sleep(Duration::from_millis(1));
        }
        sim.reboot();
    });
    let job = job();
    let e = run(&app, &set, &Opts::default(), &job).unwrap_err();
    assert!(e.contains("nothing was activated"), "{e}");
    assert_eq!(count(&r.sim, ids::FW_ACTIVATE), 0);
    let st = r.sim.state();
    assert_eq!((st.running, st.trial), (0, false));
    end(app, r);
}

#[test]
fn a_trial_image_that_does_not_come_back_rolls_back() {
    let (app, r) = start(true);
    r.sim.with(|s| s.crash_trial = true);
    let set = staged(&signed_file((0, 1, 1)));
    let job = job();
    let e = run(&app, &set, &Opts::default(), &job).unwrap_err();
    assert!(e.contains("went back to 0.1.0"), "{e}");
    assert_eq!(job.json(None)["result"], "rolled_back");
    assert_eq!(r.sim.state().running, 0);
    assert_eq!(count(&r.sim, ids::FW_CONFIRM), 0);
    end(app, r);
}

#[test]
fn a_refused_image_is_reported_and_aborted() {
    let (app, r) = start(true);
    r.sim.with(|s| s.finish_refusal = Some(zigbee_zrhp::types::Status::SecurityError));
    let set = staged(&signed_file((0, 1, 1)));
    let job = job();
    let e = run(&app, &set, &Opts::default(), &job).unwrap_err();
    assert!(e.contains("FW_FINISH") && e.contains("nothing was activated"), "{e}");
    assert!(count(&r.sim, ids::FW_ABORT) >= 1);
    assert_eq!(count(&r.sim, ids::FW_ACTIVATE), 0);
    end(app, r);
}

/// The API of a hub without a ROM loader: a statement this hub's keys do
/// not verify, or an upload not finished, refuse before anything is sent;
/// then a whole upload is installed.
#[test]
fn the_hook_refuses_before_sending_then_installs() {
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let (app, r) = start(true);
    app.add_hook(Box::new(Hook::new(&app, None, None, None)));
    let (sid, rx) = session(&app);
    let f = signed_file((0, 1, 1));
    let st = call(&app, sid, &rx, 1, json!({"type": "ncp/update/status"}));
    assert_eq!(st["result"]["release_board"], "thread-br-h2-ncp", "{st}");
    assert_eq!(st["result"]["zrhp"]["supported"], true, "{st}");
    // A statement signed by a key this hub does not trust.
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x42; 32]));
    let text = hub_update::statement::Statement {
        repository: NCP_REPO.into(),
        tag: "ncp-v0.1.1".into(),
        board: "thread-br-h2-ncp".into(),
        role: "fw_update".into(),
        name: "zrhp-ncp-h2-br-0.1.1-fw-signed.bin".into(),
        size: f.len() as u32,
        sha256: Sha256::digest(&f).into(),
    }
    .text();
    let sig = json!({"alg": "ed25519", "signature": b64(&*kp.sk.sign(&text, None))});
    let begin = json!({"type": "ncp/update/begin", "part": "fw_update", "size": f.len(), "release": {"statement": text, "signature": sig}});
    let b = call(&app, sid, &rx, 2, begin);
    assert_eq!(b["error"]["code"], "verification_failed", "{b}");
    // An upload that stops half-way: nothing to start.
    let b = call(&app, sid, &rx, 3, json!({"type": "ncp/update/begin", "part": "fw_update", "size": f.len()}));
    assert_eq!(b["success"], true, "{b}");
    let c = call(&app, sid, &rx, 4, json!({"type": "ncp/update/chunk", "offset": 0, "data": b64(&f[..4096])}));
    assert_eq!(c["result"]["written"], 4096, "{c}");
    let s = call(&app, sid, &rx, 5, json!({"type": "ncp/update/start", "confirm": true}));
    assert_eq!(s["error"]["code"], "not_found", "{s}");
    assert_eq!(count(&r.sim, ids::FW_BEGIN), 0, "nothing sent so far");
    // The whole file, then the update over the API.
    let b = call(&app, sid, &rx, 6, json!({"type": "ncp/update/begin", "part": "fw_update", "size": f.len()}));
    assert_eq!(b["result"]["authenticity"], "unauthenticated", "{b}");
    for (n, c) in f.chunks(4096).enumerate() {
        let chunk = json!({"type": "ncp/update/chunk", "offset": n * 4096, "data": b64(c)});
        let r = call(&app, sid, &rx, 100 + n as u64, chunk);
        assert_eq!(r["success"], true, "{r}");
    }
    let e = call(&app, sid, &rx, 7, json!({"type": "ncp/update/end"}));
    assert_eq!(e["result"]["format"], "fw_update", "{e}");
    let s = call(&app, sid, &rx, 8, json!({"type": "ncp/update/start", "confirm": true}));
    assert_eq!(s["result"]["method"], "zrhp", "{s}");
    let t = std::time::Instant::now();
    let done = loop {
        let st = call(&app, sid, &rx, 9, json!({"type": "ncp/update/status"}));
        if st["result"]["job"]["running"] == false {
            break st;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "{st}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(done["result"]["job"]["result"], "confirmed", "{done}");
    assert_eq!(r.sim.state().running, 1);
    end(app, r);
}

/// An NCP whose session is down for now (a link resync, a restart) is
/// waited for: no reason for the recovery path, which checks neither the
/// version policy nor the NCP's signature. The update runs once it answers.
#[test]
fn a_session_not_ready_for_now_is_waited_for() {
    let (app, r) = start(true);
    let set = staged(&signed_file((0, 1, 1)));
    r.sim.with(|s| s.stuck = true);
    r.sim.reboot();
    let net = app.network_admin();
    let t = std::time::Instant::now();
    while net.status().is_some_and(|s| s.session == SessionState::Ready) && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    match choose(&*net, &set) {
        Method::Wait(why) => assert!(why.contains("does not answer"), "{why}"),
        m => panic!("{m:?}"),
    }
    let sim = r.sim.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        sim.with(|s| s.stuck = false);
        sim.reboot();
    });
    let job = job();
    let m = run(&app, &set, &Opts::default(), &job).unwrap();
    assert!(m.contains("confirmed"), "{m}");
    assert_eq!(r.sim.state().running, 1);
    end(app, r);
}

#[test]
fn an_ncp_of_another_board_is_not_updated_over_fw() {
    let r = rig_with(Store::volatile(), |s| s.with(|s| s.product = PRODUCT.as_bytes().to_vec()));
    let app = App::start(r.ncp.clone(), cfg());
    let set = staged(&signed_file((0, 1, 1)));
    match choose(&*app.network_admin(), &set) {
        Method::Recovery(why) => assert!(why.contains("not the Thread BR board"), "{why}"),
        m => panic!("{m:?}"),
    }
    end(app, r);
}

/// A fetcher answering from memory.
struct Fake(HashMap<String, Vec<u8>>);

impl Fetch for Fake {
    fn get(&self, url: &str, _accept: &str, max: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
        let body = self.0.get(url).ok_or_else(|| format!("{url}: HTTP 404"))?;
        if body.len() as u64 > max {
            return Err("too large".into());
        }
        for c in body.chunks(1000) {
            sink(c)?;
        }
        Ok(body.len() as u64)
    }
}

/// The hub's own download: the manifest's signature against the release
/// keys, the file against the manifest; staged `verified`.
#[test]
fn the_hub_downloads_a_signed_release() {
    use base64::Engine;
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x24; 32]));
    let f = signed_file((0, 1, 10));
    let sha = |b: &[u8]| hub_update::hex(&Sha256::digest(b));
    let manifest = json!({"tag": "ncp-v0.1.10", "version": "0.1.10", "boards": [{
        "id": "thread-br-h2-ncp", "app_version": "0.1.10",
        "files": {"app": {"name": "zrhp-ncp-h2-br-0.1.10-app.bin", "size": 40_000, "sha256": sha(&f[32..40_032])}},
        "fw_update": {"signed": true, "version_word": "0x0001000A",
            "file": {"name": "zrhp-ncp-h2-br-0.1.10-fw-signed.bin", "size": f.len(), "sha256": sha(&f)}}
    }]})
    .to_string()
    .into_bytes();
    let sig = json!({
        "alg": "ed25519",
        "key_id": hub_update::hex(&release::key_id(&kp.pk)),
        "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(&manifest, None)),
    })
    .to_string()
    .into_bytes();
    let base = "https://example/releases";
    let file_url = format!("{base}/download/ncp-v0.1.10/zrhp-ncp-h2-br-0.1.10-fw-signed.bin");
    let mut files = HashMap::new();
    // The newest release's manifest names its tag; that release's own is the one checked (hub_update::release::check_direct).
    files.insert(format!("{base}/latest/download/release-manifest.json"), manifest.clone());
    files.insert(format!("{base}/download/ncp-v0.1.10/release-manifest.json"), manifest);
    files.insert(format!("{base}/download/ncp-v0.1.10/release-manifest.json.sig"), sig);
    files.insert(file_url.clone(), f.clone());
    let mut s = Staging::new(&THREAD_BR);
    let d = download_with(&Fake(files.clone()), base, &[*kp.pk], &mut s, None, Some("0.1.9"), 0x1E_0000).unwrap();
    assert_eq!((d.tag.as_str(), d.version.as_str()), ("ncp-v0.1.10", "0.1.10"));
    let j = s.image_json();
    assert_eq!((j["authenticity"].as_str(), j["release"].as_str()), (Some("verified"), Some("ncp-v0.1.10")), "{j}");
    // A 2 MB H2 needs the 2 MB build: a release without it installs nothing.
    let mut s = Staging::new(&THREAD_BR);
    s.set_ncp_flash(2 << 20);
    let e = download_with(&Fake(files.clone()), base, &[*kp.pk], &mut s, None, Some("0.1.9"), 0xE_0000).unwrap_err();
    assert!(e.contains("no board thread-br-h2-ncp-2mb"), "{e}");
    assert!(s.fw_update().is_none());
    // Older than the running one on the newest-release path: refused.
    let mut s = Staging::new(&THREAD_BR);
    let e = download_with(&Fake(files.clone()), base, &[*kp.pk], &mut s, None, Some("0.1.11"), 0x1E_0000).unwrap_err();
    assert!(e.contains("rollback"), "{e}");
    // Another key: refused; a file that is not the manifest's: refused, nothing staged.
    let other = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x25; 32]));
    let mut s = Staging::new(&THREAD_BR);
    assert!(download_with(&Fake(files.clone()), base, &[*other.pk], &mut s, None, None, 0x1E_0000).is_err());
    let mut g = f.clone();
    g[20_000] ^= 1;
    files.insert(file_url, g);
    let mut s = Staging::new(&THREAD_BR);
    assert!(download_with(&Fake(files), base, &[*kp.pk], &mut s, None, None, 0x1E_0000).is_err());
    assert!(s.fw_update().is_none());
}

/// An 8 or 16 MB radio (SYS_GET_INFO reports the chip's flash) running the
/// 4 MB release build: the next 4 MB build goes over FW_* as on a 4 MB one.
#[test]
fn a_larger_flash_radio_takes_the_4_mb_build_over_fw() {
    for flash in [8u32 << 20, 16 << 20] {
        let r = rig_with(Store::volatile(), |s| {
            br_sim(s);
            s.with(|s| s.flash_size = flash);
        });
        r.ncp.form(FormRequest::default()).unwrap();
        let app = App::start(r.ncp.clone(), cfg());
        assert!(app.wait(T, |s| s.endpoint_registered));
        let net = app.network_admin();
        assert_eq!(layout_facts(&*net), (flash, false));
        let set = staged(&signed_file((0, 1, 1)));
        assert!(matches!(choose(&*net, &set), Method::Zrhp(_)), "{} MB", flash >> 20);
        let m = run(&app, &set, &Opts::default(), &job()).unwrap();
        assert!(m.contains("confirmed"), "{m}");
        assert_eq!(count(&r.sim, ids::FW_CONFIRM), 1);
        end(app, r);
    }
}

/// A 2 MB H2 running the 4 MB build (layout mismatch): the in-band file,
/// even the 2 MB build's, does not go over FW_* (it would land in the
/// running layout's slot); auto takes the recovery path, a job refuses.
#[test]
fn a_layout_mismatch_radio_takes_no_fw_update() {
    let r = rig_with(Store::volatile(), |s| {
        br_sim(s);
        s.with(|s| s.layout_mismatch = true);
    });
    let app = App::start(r.ncp.clone(), cfg());
    let net = app.network_admin();
    let t0 = std::time::Instant::now();
    while layout_facts(&*net) != (2 << 20, true) {
        assert!(t0.elapsed() < T, "the fault");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut image = esp_image("0.1.11", 40_000);
    image[3] = 0x1F;
    let set = staged(&envelope((0, 1, 11), &image));
    match choose(&*net, &set) {
        Method::Recovery(why) => assert!(why.contains("FW_*"), "{why}"),
        m => panic!("{m:?}"),
    }
    let e = run(&app, &set, &Opts::default(), &job()).unwrap_err();
    assert!(e.contains("does not fit its 2 MB"), "{e}");
    assert_eq!(count(&r.sim, ids::FW_BEGIN), 0, "nothing sent");
    end(app, r);
}
