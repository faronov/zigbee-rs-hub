//! `firmware/*` on a simulated pair of app slots: the S3's policy (chip,
//! flash size, PSRAM marker, the OTA image store's slot, trial) and the
//! Dongle Max's (SONOFF's application in the target), the upload's
//! refusals before anything is written, and the update lock.

use std::sync::{Arc, Mutex};

use base64::Engine;
use hub_core::espimage::{APP_DESC_MAGIC, MAGIC, chip};
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};

use super::*;

#[derive(Default)]
struct State {
    image: Vec<u8>,
    begun: Option<u32>,
    aborted: u32,
    finished: bool,
    activated: bool,
    trial: Option<Trial>,
    holds: Option<(String, String)>,
    fail_finish: bool,
}

#[derive(Clone, Default)]
struct FakeSlot(Arc<Mutex<State>>);

impl FakeSlot {
    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }
}

impl OtaSlot for FakeSlot {
    fn running(&self) -> String {
        "ota_0".into()
    }
    fn version(&self) -> String {
        "tbr-hub-0.4.4".into()
    }
    fn target(&self) -> Option<Target> {
        Some(Target { label: "ota_1".into(), size: 0x30_0000, holds: self.st().holds.clone() })
    }
    fn begin(&mut self, size: u32) -> Result<(), String> {
        let mut s = self.st();
        s.begun = Some(size);
        s.image.clear();
        Ok(())
    }
    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        let mut s = self.st();
        assert!(s.begun.is_some(), "write before begin");
        s.image.extend_from_slice(data);
        Ok(())
    }
    fn abort(&mut self) {
        let mut s = self.st();
        s.aborted += 1;
        s.begun = None;
    }
    fn finish(&mut self) -> Result<(String, String), String> {
        let mut s = self.st();
        s.begun = None;
        if s.fail_finish {
            return Err("ESP_ERR_IMAGE_INVALID".into());
        }
        s.finished = true;
        let v = String::from_utf8_lossy(&s.image[48..80]).trim_end_matches('\0').to_string();
        Ok(("libespidf".into(), v))
    }
    fn activate(&mut self) -> Result<(), String> {
        self.st().activated = true;
        Ok(())
    }
    fn trial(&self) -> Trial {
        self.st().trial.unwrap_or(Trial::Confirmed)
    }
}

const OCTAL: &[u8] = b";psram=octal;";

fn s3_policy() -> Policy {
    Policy {
        image: "tbr-hub-",
        chip: chip::ESP32S3,
        flash_size: Some(3),
        needle: Some((OCTAL, "built for quad PSRAM; this hub has octal PSRAM")),
        stock: None,
        app_slot: true,
        board: Some("thread-br-s3-hub-8mb-opi"),
    }
}

fn dongle_policy() -> Policy {
    Policy { image: "zrh-donglem", chip: chip::ESP32, flash_size: None, needle: None, stock: Some("Dongle-M"), app_slot: false, board: None }
}

/// An app image of `len` bytes: chip, flash size code, version, and the
/// PSRAM marker somewhere in the middle.
fn image(chip: u16, flash: u8, version: &str, marker: &[u8], len: usize) -> Vec<u8> {
    let mut b: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    b[..0x100].fill(0);
    b[0] = MAGIC;
    b[1] = 5;
    b[3] = (flash << 4) | 0x0F;
    b[12..14].copy_from_slice(&chip.to_le_bytes());
    b[32..36].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    b[48..48 + version.len()].copy_from_slice(version.as_bytes());
    b[80..89].copy_from_slice(b"libespidf");
    // Across a chunk boundary.
    let at = CHUNK_MAX * 2 - 5;
    b[at..at + marker.len()].copy_from_slice(marker);
    b
}

fn s3_image() -> Vec<u8> {
    image(chip::ESP32S3, 3, "tbr-hub-0.4.5", b"tbr-hub-build:features=mqtt,ota-store;psram=octal;", 3 * CHUNK_MAX + 100)
}

fn sha(d: &[u8]) -> String {
    Sha256::digest(d).iter().map(|b| format!("{b:02x}")).collect()
}

/// A hub update has the OTA image store's slot.
fn slot_taken(f: &Firmware) -> bool {
    #[cfg(feature = "ota-store")]
    return f.arbiter.hub_updating();
    #[cfg(not(feature = "ota-store"))]
    {
        let _ = f;
        false
    }
}

fn call(f: &Firmware, ty: &str, req: J) -> Result<J, ApiError> {
    f.request(ty, &req)
}

fn upload(f: &Firmware, data: &[u8], chunk: usize) -> Result<J, ApiError> {
    call(f, "firmware/begin", json!({"size": data.len(), "sha256": sha(data)}))?;
    for (n, c) in data.chunks(chunk).enumerate() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(c);
        call(f, "firmware/chunk", json!({"offset": n * chunk, "data": b64}))?;
    }
    call(f, "firmware/end", json!({}))
}

#[test]
fn an_image_for_this_hub_is_written_checked_and_selected() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let img = s3_image();
    let r = upload(&f, &img, CHUNK_MAX).unwrap();
    assert_eq!(r["version"], "tbr-hub-0.4.5");
    assert_eq!(r["target"], "ota_1");
    {
        let s = slot.st();
        assert_eq!(s.image, img);
        assert!(s.finished && s.activated);
        assert_eq!(s.aborted, 0);
    }
    let st = f.status();
    assert_eq!((st["state"].as_str(), st["ready_version"].as_str()), (Some("ready"), Some("tbr-hub-0.4.5")));
    assert_eq!(st["board"], "thread-br-s3-hub-8mb-opi");
    assert_eq!(st["trial"], "confirmed");
    // The OTA image store lost its slot until the reboot; the lock stays.
    assert_eq!(slot_taken(&f), cfg!(feature = "ota-store"));
    assert_eq!(f.lock.holder(), Some(HUB_UPDATE));
    let again = call(&f, "firmware/begin", json!({"size": img.len()})).unwrap_err();
    assert_eq!(again.code, "busy");
}

/// The upload is refused at its first chunk, before the slot is touched.
fn refused_at_first_chunk(policy: Policy, img: &[u8], want: &str) {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), policy);
    let e = upload(&f, img, CHUNK_MAX).unwrap_err();
    assert_eq!(e.code, "unsupported", "{e:?}");
    assert!(e.message.contains(want), "{}", e.message);
    {
        let s = slot.st();
        assert!(s.begun.is_none() && s.image.is_empty() && !s.activated, "nothing written");
    }
    assert!(!slot_taken(&f), "the OTA image store keeps its slot");
    assert_eq!(f.lock.holder(), None);
    assert_eq!(f.status()["state"], "idle");
}

#[test]
fn a_dongle_max_image_is_refused_on_the_s3() {
    let img = image(chip::ESP32, 4, "zrh-donglem-0.4.5", b"", 3 * CHUNK_MAX);
    refused_at_first_chunk(s3_policy(), &img, "an image for ESP32 (chip id 0), this hub is an ESP32-S3");
}

#[test]
fn a_4mb_image_is_refused_on_the_8mb_layout() {
    let img = image(chip::ESP32S3, 2, "tbr-hub-0.4.5", b";psram=octal;", 3 * CHUNK_MAX);
    refused_at_first_chunk(s3_policy(), &img, "built for 4 MB of flash, this hub's layout for 8 MB");
}

#[test]
fn another_firmware_for_the_s3_is_refused() {
    let img = image(chip::ESP32S3, 3, "tbr-bridge-0.2.7", b";psram=octal;", 3 * CHUNK_MAX);
    refused_at_first_chunk(s3_policy(), &img, "\"tbr-bridge-0.2.7\" (libespidf) is not a tbr-hub image");
    let mut elf = s3_image();
    elf[..4].copy_from_slice(b"\x7fELF");
    refused_at_first_chunk(s3_policy(), &elf, "not an ESP image");
}

#[test]
fn an_s3_image_is_refused_on_the_dongle_max() {
    refused_at_first_chunk(dongle_policy(), &s3_image(), "an image for ESP32-S3 (chip id 9), this hub is an ESP32");
}

#[test]
fn the_other_psram_variant_is_refused_at_the_end() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let quad = image(chip::ESP32S3, 3, "tbr-hub-0.4.5", b"tbr-hub-build:features=mqtt;psram=quad;", 3 * CHUNK_MAX);
    let e = upload(&f, &quad, CHUNK_MAX).unwrap_err();
    assert_eq!(e.code, "unsupported");
    assert!(e.message.contains("built for quad PSRAM"), "{}", e.message);
    let s = slot.st();
    assert_eq!(s.aborted, 1);
    assert!(!s.activated);
    assert!(!slot_taken(&f), "a failed update gives the slot back");
    assert_eq!(f.lock.holder(), None);
}

#[test]
fn a_wrong_sha256_or_a_short_upload_aborts() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let img = s3_image();
    call(&f, "firmware/begin", json!({"size": img.len(), "sha256": sha(b"other")})).unwrap();
    for (n, c) in img.chunks(CHUNK_MAX).enumerate() {
        call(&f, "firmware/chunk", json!({"offset": n * CHUNK_MAX, "data": base64::engine::general_purpose::STANDARD.encode(c)})).unwrap();
    }
    assert_eq!(call(&f, "firmware/end", json!({})).unwrap_err().code, "verification_failed");
    assert_eq!(slot.st().aborted, 1);

    call(&f, "firmware/begin", json!({"size": img.len()})).unwrap();
    let c0 = base64::engine::general_purpose::STANDARD.encode(&img[..CHUNK_MAX]);
    call(&f, "firmware/chunk", json!({"offset": 0, "data": c0})).unwrap();
    // A chunk at the wrong offset is refused; the upload goes on.
    let bad = call(&f, "firmware/chunk", json!({"offset": 0, "data": c0})).unwrap_err();
    assert_eq!(bad.code, "invalid_value");
    assert_eq!(f.status()["written"], CHUNK_MAX);
    assert_eq!(call(&f, "firmware/end", json!({})).unwrap_err().code, "invalid_value");
    assert_eq!(slot.st().aborted, 2);
    assert_eq!(f.lock.holder(), None);
}

#[test]
fn the_first_chunk_must_hold_the_image_header() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let e = upload(&f, &s3_image(), 100).unwrap_err();
    assert!(e.message.contains("at least 176 bytes"), "{}", e.message);
    assert!(slot.st().image.is_empty());
}

#[test]
fn an_image_the_platform_finds_invalid_is_not_selected() {
    let slot = FakeSlot::default();
    slot.st().fail_finish = true;
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let e = upload(&f, &s3_image(), CHUNK_MAX).unwrap_err();
    assert_eq!(e.code, "failed");
    let s = slot.st();
    assert!(!s.activated);
    assert_eq!(s.aborted, 0, "esp_ota_end ended the writing itself");
    assert!(!slot_taken(&f));
    assert_eq!(f.lock.holder(), None);
}

#[test]
fn an_update_waits_for_the_running_image_to_confirm() {
    let slot = FakeSlot::default();
    slot.st().trial = Some(Trial::Pending);
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    let e = call(&f, "firmware/begin", json!({"size": 4096})).unwrap_err();
    assert_eq!(e.code, "busy");
    assert!(e.message.contains("on trial"));
    assert_eq!(f.status()["trial"], "pending");
}

#[test]
fn one_update_at_a_time() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    f.lock.take(NCP_UPDATE).unwrap();
    let e = call(&f, "firmware/begin", json!({"size": 4096})).unwrap_err();
    assert_eq!((e.code.as_str(), e.message.as_str()), ("busy", "an NCP firmware update is running"));
    assert_eq!(f.status()["busy"], "an NCP firmware update");
    f.lock.give(NCP_UPDATE);
    call(&f, "firmware/begin", json!({"size": 4096})).unwrap();
    // The NCP's update waits for the hub's.
    assert_eq!(f.lock.take(NCP_UPDATE), Err(HUB_UPDATE));
    call(&f, "firmware/abort", json!({})).unwrap();
    assert_eq!(f.lock.holder(), None);
}

#[cfg(feature = "ota-store")]
#[test]
fn devices_downloading_from_the_slot_hold_the_update_off() {
    let slot = FakeSlot::default();
    let f = Firmware::isolated(Box::new(slot.clone()), s3_policy());
    assert!(f.arbiter.set_devices(true));
    let e = upload(&f, &s3_image(), CHUNK_MAX).unwrap_err();
    assert_eq!(e.code, "busy");
    assert!(slot.st().begun.is_none());
    assert_eq!(f.lock.holder(), None);
    f.arbiter.set_devices(false);
    upload(&f, &s3_image(), CHUNK_MAX).unwrap();
}

#[test]
fn sonoffs_application_is_replaced_only_when_asked() {
    let slot = FakeSlot::default();
    slot.st().holds = Some(("Dongle-M".into(), "1.0.7".into()));
    let f = Firmware::isolated(Box::new(slot.clone()), dongle_policy());
    assert_eq!(f.status()["replaces_stock"], true);
    let e = call(&f, "firmware/begin", json!({"size": 4096})).unwrap_err();
    assert_eq!(e.code, "confirm_required");
    let img = image(chip::ESP32, 4, "zrh-donglem-0.4.5", b"", 3 * CHUNK_MAX);
    call(&f, "firmware/begin", json!({"size": img.len(), "replace_stock": true})).unwrap();
    for (n, c) in img.chunks(CHUNK_MAX).enumerate() {
        call(&f, "firmware/chunk", json!({"offset": n * CHUNK_MAX, "data": base64::engine::general_purpose::STANDARD.encode(c)})).unwrap();
    }
    assert_eq!(call(&f, "firmware/end", json!({})).unwrap()["version"], "zrh-donglem-0.4.5");
    assert!(slot.st().activated);
    // The Dongle Max's store is not in the app slot.
    assert!(!slot_taken(&f));
}

/// A release statement of `img` for `board`, signed with a throwaway key of this test.
fn statement(img: &[u8], board: &str) -> (J, [u8; 32]) {
    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([0x24; 32]));
    let s = hub_update::statement::Statement {
        repository: hub_update::release::HUB_REPO.into(),
        tag: "hub-v0.4.5".into(),
        board: board.into(),
        role: "app".into(),
        name: "tbr-hub-0.4.5-8mb-opi-app.bin".into(),
        size: img.len() as u32,
        sha256: Sha256::digest(img).into(),
    };
    let sig = json!({
        "alg": "ed25519",
        "key_id": hub_update::hex(&hub_update::release::key_id(&kp.pk)),
        "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(s.text(), None)),
    });
    (json!({"statement": s.text(), "signature": sig}), *kp.pk)
}

fn with_keys(f: Firmware, keys: Vec<[u8; 32]>) -> Firmware {
    Firmware { keys: Arc::new(keys), ..f }
}

fn upload_with(f: &Firmware, data: &[u8], release: J) -> Result<J, ApiError> {
    let begin = call(f, "firmware/begin", json!({"size": data.len(), "release": release}))?;
    for (n, c) in data.chunks(CHUNK_MAX).enumerate() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(c);
        call(f, "firmware/chunk", json!({"offset": n * CHUNK_MAX, "data": b64}))?;
    }
    let end = call(f, "firmware/end", json!({}))?;
    assert_eq!(begin["authenticity"], end["authenticity"]);
    Ok(end)
}

#[test]
fn a_release_statement_makes_the_update_verified_and_an_upload_without_one_is_labelled() {
    let img = s3_image();
    let (release, key) = statement(&img, "thread-br-s3-hub-8mb-opi");
    let slot = FakeSlot::default();
    let f = with_keys(Firmware::isolated(Box::new(slot.clone()), s3_policy()), vec![key]);
    let r = upload_with(&f, &img, release.clone()).unwrap();
    assert_eq!((r["authenticity"].as_str(), r["release"].as_str()), (Some("verified"), Some("hub-v0.4.5")));
    let st = f.status();
    assert_eq!((st["ready_authenticity"].as_str(), st["ready_release"].as_str()), (Some("verified"), Some("hub-v0.4.5")));
    // The offline path: an upload without a statement is still taken, labelled.
    let f = with_keys(Firmware::isolated(Box::new(FakeSlot::default()), s3_policy()), vec![key]);
    let r = upload(&f, &img, CHUNK_MAX).unwrap();
    assert_eq!((r["authenticity"].as_str(), r["release"].as_str()), (Some("unauthenticated"), None));
    assert_eq!(f.status()["ready_authenticity"], "unauthenticated");
    // An image built without a release key cannot check it: unchecked, never verified.
    let f = with_keys(Firmware::isolated(Box::new(FakeSlot::default()), s3_policy()), vec![]);
    assert_eq!(upload_with(&f, &img, release).unwrap()["authenticity"], "unchecked");
}

#[test]
fn a_statement_for_another_board_or_file_refuses_the_update() {
    let img = s3_image();
    let slot = FakeSlot::default();
    let (release, key) = statement(&img, "thread-br-s3-hub-8mb");
    let f = with_keys(Firmware::isolated(Box::new(slot.clone()), s3_policy()), vec![key]);
    // The quad PSRAM board's statement: refused at begin, nothing written, the lock free.
    let e = upload_with(&f, &img, release).unwrap_err();
    assert_eq!(e.code, "verification_failed", "{e:?}");
    assert!(e.message.contains("board thread-br-s3-hub-8mb"), "{}", e.message);
    assert!(slot.st().begun.is_none() && f.lock.holder().is_none());
    // The right statement, another image of the same size: refused at the end, not selected.
    let (release, key) = statement(&img, "thread-br-s3-hub-8mb-opi");
    let f = with_keys(Firmware::isolated(Box::new(slot.clone()), s3_policy()), vec![key]);
    let mut other = img.clone();
    let last = other.len() - 1;
    other[last] ^= 1;
    let e = upload_with(&f, &other, release.clone()).unwrap_err();
    assert_eq!(e.code, "verification_failed", "{e:?}");
    assert!(!slot.st().activated && f.status()["state"] == "idle");
    // A statement nobody signed with a trusted key.
    let f = with_keys(Firmware::isolated(Box::new(FakeSlot::default()), s3_policy()), vec![[9; 32]]);
    assert_eq!(upload_with(&f, &img, release).unwrap_err().code, "verification_failed");
}

/// The safeboot layout's install of the updater holds [`LOCK`] while its
/// client sends the file; the client goes away. An NCP update (or the app's
/// tick, [`Lock::holder`]) then finds the lock held and reclaims it through
/// the registered reclaim, which expires the idle install: nobody polls the
/// updater's status.
#[test]
fn a_dropped_updater_install_frees_the_lock_for_the_next_taker() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use hub_update::factory::{self, BootCheck, Health, Updater};
    use hub_update::statement::Statement;

    static LOCK2: Lock = Lock::new();
    static UPD: Mutex<Option<Updater>> = Mutex::new(None);
    static NOW: AtomicU64 = AtomicU64::new(0);
    const INSTALL: &str = "an install of the updater";
    fn reclaim() {
        if let Ok(mut g) = UPD.try_lock()
            && let Some(u) = g.as_mut()
        {
            u.settle(NOW.load(Ordering::Relaxed), &mut || LOCK2.give(INSTALL));
        }
    }
    LOCK2.set_reclaim(reclaim);

    let kp = ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([7; 32]));
    let key: [u8; 32] = *kp.pk;
    let s = Statement {
        repository: hub_update::release::HUB_REPO.into(),
        tag: "hub-v0.7.2".into(),
        board: "avatto-gw90".into(),
        role: factory::ROLE.into(),
        name: "zrh-safeboot-0.2.2-gw90.bin".into(),
        size: 50_000,
        sha256: [1; 32],
    };
    let sig = json!({
        "alg": "ed25519",
        "key_id": hub_update::hex(&hub_update::release::key_id(&key)),
        "signature": base64::engine::general_purpose::STANDARD.encode(*kp.sk.sign(s.text(), None)),
    })
    .to_string();
    let image = factory::Image { len: 0x10_0000, sha256: [0; 32], version: "zrh-safeboot-0.2.1".into() };
    let check = BootCheck { health: Health::Ok, message: None, clear: false, image: Some(image) };
    let mut u = Updater::new(&check, &factory::Loaded::default(), 0x5EED);
    let ctx = factory::Context {
        board: Some("avatto-gw90"),
        chip: chip::ESP32,
        keys: &[key],
        running_ota0: true,
        trial: Trial::Confirmed,
        revision: 300,
    };
    // The platform takes the lock, then begins: an NCP update asking in
    // between (no install yet) must not get it (the reclaim gives back only
    // a lock an install of this state held).
    LOCK2.take(INSTALL).unwrap();
    *UPD.lock().unwrap() = Some(u);
    assert_eq!(LOCK2.take(NCP_UPDATE), Err(INSTALL));
    struct NoRecords;
    impl factory::Journal for NoRecords {
        fn store(&mut self, _: Option<&factory::Record>) -> Result<(), String> {
            Ok(())
        }
        fn load(&mut self) -> factory::Loaded {
            factory::Loaded::default()
        }
    }
    struct NoFlash;
    impl factory::Flash for NoFlash {
        fn size(&self) -> u32 {
            0x1F_0000
        }
        fn erase(&mut self, _: u32, _: u32) -> Result<(), String> {
            Err("not here".into())
        }
        fn write(&mut self, _: u32, _: &[u8]) -> Result<(), String> {
            Err("not here".into())
        }
        fn hub_selected(&self) -> bool {
            true
        }
        fn read(&self, _: u32, _: &mut [u8]) -> Result<(), String> {
            Err("not here".into())
        }
    }
    UPD.lock().unwrap().as_mut().unwrap().begin(&ctx, &NoFlash, &mut NoRecords, 0x1F_0000, &s.text(), sig.as_bytes(), s.size, None, 0).unwrap();

    // Within its idle time the install keeps the lock.
    NOW.store(factory::IDLE_MS - 1, Ordering::Relaxed);
    assert_eq!(LOCK2.take(NCP_UPDATE), Err(INSTALL));
    assert_eq!(LOCK2.holder(), Some(INSTALL));
    // Two minutes without a chunk: the next taker gets it.
    NOW.store(factory::IDLE_MS, Ordering::Relaxed);
    assert_eq!(LOCK2.take(NCP_UPDATE), Ok(()));
    assert!(!UPD.lock().unwrap().as_ref().unwrap().busy());
    LOCK2.give(NCP_UPDATE);
    assert_eq!(LOCK2.holder(), None);
}

/// A hand-over to the updater holds [`LOCK`] until the restart. A second
/// one (the console's `safeboot` after an accepted online update) is
/// refused without running: it neither replaces the first's request nor,
/// failing, gives the first's lock back.
#[test]
fn a_second_hand_over_neither_runs_nor_frees_the_first() {
    const HAND_OVER: &str = "a restart into the updater";
    let lock = Lock::new();
    assert_eq!(lock.hand_over(HAND_OVER, || Ok(())), Ok(()));
    let mut ran = false;
    let e = lock
        .hand_over(HAND_OVER, || {
            ran = true;
            Err("no 8 KiB stack".into())
        })
        .unwrap_err();
    assert!(!ran && e.contains(HAND_OVER), "{e}");
    assert_eq!(lock.holder(), Some(HAND_OVER));
    // A failed hand-over gives its own lock back.
    let lock = Lock::new();
    assert!(lock.hand_over(HAND_OVER, || Err("select failed".into())).is_err());
    assert_eq!(lock.holder(), None);
}
