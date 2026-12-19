//! The updater's own update on a fake flash (the whole chip: bootloader,
//! table, otadata, `factory`, `ota_0`) with power cuts after every erase,
//! write and record store; bad, foreign and keyless statements and images,
//! downgrades, a file that differs between the passes or from its
//! statement, and a flash that does not keep what was written.

use std::cell::Cell;
use std::rc::Rc;

use base64::Engine;
use ed25519_compact::{KeyPair, Seed};
use hub_core::espimage::chip;

use super::*;
use crate::otadata::{self, Entry, SlotState};
use crate::release::trust_marker;

const FLASH: usize = 0x40_0000;
const OTADATA: usize = 0xE000;
const FACTORY: usize = 0x1_0000;
const FACTORY_SIZE: u32 = 0x4_0000;
const BOARD: &str = "avatto-gw90";

/// Erases, writes and record stores left before the power goes (`None`: no cut).
type Budget = Rc<Cell<Option<usize>>>;

fn spend(b: &Budget) -> bool {
    match b.get() {
        None => true,
        Some(0) => false,
        Some(n) => {
            b.set(Some(n - 1));
            true
        }
    }
}

/// The whole flash; the trait sees `factory` only.
struct Chip {
    bytes: Vec<u8>,
    budget: Budget,
    /// Bytes at this factory offset are written with a bit flipped.
    flip: Option<u32>,
    /// Reads fail (a flash or bus error), the bytes stay.
    read_fails: bool,
    ops: usize,
}

impl Chip {
    fn new(budget: &Budget, old: &[u8]) -> Self {
        let mut bytes: Vec<u8> = (0..FLASH).map(|i| (i * 7 + 3) as u8).collect();
        // otadata: one VALID entry selecting ota_0 (seq 1), the other sector erased.
        bytes[OTADATA..OTADATA + 0x2000].fill(0xFF);
        bytes[OTADATA..OTADATA + otadata::ENTRY]
            .copy_from_slice(&Entry::new(1, otadata::state::VALID).encode());
        bytes[FACTORY..FACTORY + FACTORY_SIZE as usize].fill(0xFF);
        bytes[FACTORY..FACTORY + old.len()].copy_from_slice(old);
        Chip {
            bytes,
            budget: budget.clone(),
            flip: None,
            read_fails: false,
            ops: 0,
        }
    }

    fn factory(&self, len: usize) -> &[u8] {
        &self.bytes[FACTORY..FACTORY + len]
    }

    /// Everything but `factory`.
    fn outside(&self) -> Vec<u8> {
        let mut v = self.bytes[..FACTORY].to_vec();
        v.extend_from_slice(&self.bytes[FACTORY + FACTORY_SIZE as usize..]);
        v
    }

    /// The slot the bootloader boots and its state.
    fn boots(&self) -> (Option<u32>, SlotState) {
        let e =
            |i: usize| Entry::parse(&self.bytes[OTADATA + i * 0x1000..][..otadata::ENTRY]).unwrap();
        let e = [e(0), e(1)];
        (
            otadata::active(&e).map(|i| e[i].slot(1)),
            otadata::slot_state(&e, 0, 1),
        )
    }
}

impl Flash for Chip {
    fn size(&self) -> u32 {
        FACTORY_SIZE
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), String> {
        assert!(
            offset.is_multiple_of(SECTOR)
                && len.is_multiple_of(SECTOR)
                && offset + len <= FACTORY_SIZE,
            "erase {offset:#x}+{len:#x}"
        );
        for s in (offset..offset + len).step_by(SECTOR as usize) {
            let at = FACTORY + s as usize;
            if !spend(&self.budget) {
                // Torn: half of the sector erased.
                self.bytes[at..at + SECTOR as usize / 2].fill(0xFF);
                return Err("power cut".into());
            }
            self.ops += 1;
            self.bytes[at..at + SECTOR as usize].fill(0xFF);
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, data: &[u8]) -> Result<(), String> {
        assert!(
            offset as usize + data.len() <= FACTORY_SIZE as usize,
            "write {offset:#x}+{}",
            data.len()
        );
        let at = FACTORY + offset as usize;
        let torn = !spend(&self.budget);
        let n = if torn { data.len() / 2 } else { data.len() };
        for (i, b) in data[..n].iter().enumerate() {
            let cell = &mut self.bytes[at + i];
            assert_eq!(
                *cell,
                0xFF,
                "write over unerased flash at factory+{:#x}",
                offset as usize + i
            );
            let flip = self.flip == Some(offset + i as u32);
            *cell = if flip { b ^ 1 } else { *b };
        }
        if torn {
            return Err("power cut".into());
        }
        self.ops += 1;
        Ok(())
    }

    fn hub_selected(&self) -> bool {
        self.boots().0 == Some(0)
    }

    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), String> {
        if self.read_fails {
            return Err("ESP_ERR_FLASH_OP_FAIL".into());
        }
        let at = FACTORY + offset as usize;
        buf.copy_from_slice(&self.bytes[at..at + buf.len()]);
        Ok(())
    }
}

/// NVS namespace `sb`: a `set` erases the key, then writes it (as
/// esp-idf-svc's `EspNvs::set_str`), each a step the power can cut.
struct Nvs {
    keys: std::collections::BTreeMap<String, String>,
    /// Keys whose read fails.
    unreadable: std::collections::BTreeSet<String>,
    budget: Budget,
    fail: bool,
}

impl Nvs {
    fn new(budget: &Budget) -> Self {
        Nvs {
            keys: Default::default(),
            unreadable: Default::default(),
            budget: budget.clone(),
            fail: false,
        }
    }

    fn step(&self) -> Result<(), String> {
        if self.fail || !spend(&self.budget) {
            return Err("power cut".into());
        }
        Ok(())
    }
}

impl Kv for Nvs {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        if self.unreadable.contains(key) {
            return Err("read error".into());
        }
        Ok(self.keys.get(key).cloned())
    }
    fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        self.step()?;
        self.keys.remove(key);
        self.step()?;
        self.keys.insert(key.into(), value.into());
        Ok(())
    }
    fn remove(&mut self, key: &str) -> Result<(), String> {
        self.step()?;
        self.keys.remove(key);
        Ok(())
    }
}

impl Records<Nvs> {
    fn record(&mut self) -> Option<Record> {
        self.load().record
    }

    fn empty(&self) -> bool {
        self.kv.keys.is_empty()
    }
}

fn kp(seed: u8) -> KeyPair {
    KeyPair::from_seed(Seed::new([seed; 32]))
}

/// An updater image of `len` bytes.
fn image(version: &str, keys: [Option<[u8; 32]>; 2], chip_id: u16, len: usize) -> Vec<u8> {
    // One segment, its checksum ending a 16-byte block, the SHA-256 appended.
    assert!(len.is_multiple_of(16) && len > 1024);
    let mut b: Vec<u8> = (0..len).map(|i| (i * 31 + i / 251) as u8).collect();
    b[..32].fill(0);
    b[0] = espimage::MAGIC;
    b[1] = 1;
    b[3] = 0x40;
    b[12..14].copy_from_slice(&chip_id.to_le_bytes());
    b[23] = 1;
    b[24..28].copy_from_slice(&0x3F40_0020u32.to_le_bytes());
    b[28..32].copy_from_slice(&((len - 80) as u32).to_le_bytes());
    b[32..36].copy_from_slice(&espimage::APP_DESC_MAGIC.to_le_bytes());
    b[48..80].fill(0);
    b[48..48 + version.len()].copy_from_slice(version.as_bytes());
    b[80..112].fill(0);
    b[80..80 + 12].copy_from_slice(b"zrh-safeboot");
    let t = TRUST_OFFSET as usize;
    b[t..t + TRUST_LEN].copy_from_slice(&trust_marker(keys));
    seal(&mut b);
    b
}

/// The checksum and the appended SHA-256 of an [`image`] after a change.
fn seal(b: &mut [u8]) {
    let (mut at, mut sum) = (24, 0xEFu8);
    for _ in 0..b[1] {
        let n = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap()) as usize;
        at += 8;
        sum = b[at..at + n].iter().fold(sum, |s, x| s ^ x);
        at += n;
    }
    let end = at + 16 - at % 16;
    b[at..end - 1].fill(0);
    b[end - 1] = sum;
    let h: [u8; 32] = Sha256::digest(&b[..end]).into();
    b[end..end + 32].copy_from_slice(&h);
    assert_eq!(end + 32, b.len(), "an image's length");
}

fn keyed(version: &str) -> Vec<u8> {
    image(
        version,
        [
            Some(kp(1).pk.as_ref().try_into().unwrap()),
            Some(kp(2).pk.as_ref().try_into().unwrap()),
        ],
        chip::ESP32,
        50_000,
    )
}

fn keys() -> Vec<[u8; 32]> {
    vec![
        kp(1).pk.as_ref().try_into().unwrap(),
        kp(2).pk.as_ref().try_into().unwrap(),
    ]
}

fn statement_for(img: &[u8], name: &str, board: &str, role: &str) -> Statement {
    Statement {
        repository: HUB_REPO.into(),
        tag: "hub-v0.7.2".into(),
        board: board.into(),
        role: role.into(),
        name: name.into(),
        size: img.len() as u32,
        sha256: Sha256::digest(img).into(),
    }
}

fn sign(s: &Statement, k: &KeyPair) -> Vec<u8> {
    serde_json::json!({
        "alg": "ed25519",
        "key_id": hex(&key_id(&k.pk.as_ref().try_into().unwrap())),
        "signature": base64::engine::general_purpose::STANDARD.encode(*k.sk.sign(s.text(), None)),
    })
    .to_string()
    .into_bytes()
}

fn ctx(keys: &[[u8; 32]]) -> Context<'_> {
    Context {
        board: Some(BOARD),
        chip: chip::ESP32,
        keys,
        running_ota0: true,
        trial: Trial::Confirmed,
        revision: 300,
    }
}

/// The chip of [`ctx`].
const TARGET: Target = Target {
    chip: chip::ESP32,
    revision: 300,
};

const OLD: &str = "zrh-safeboot-0.2.0";
const NEW: &str = "zrh-safeboot-0.2.2";

struct Rig {
    budget: Budget,
    chip: Chip,
    nvs: Records<Nvs>,
    up: Updater,
    old: Vec<u8>,
    /// The last install begun.
    id: u32,
    /// Restarts so far (each one's install ids start elsewhere).
    boots: u32,
}

impl Rig {
    fn new() -> Self {
        let budget: Budget = Rc::new(Cell::new(None));
        let old = keyed(OLD);
        let chip = Chip::new(&budget, &old);
        let nvs = Records::new(Nvs::new(&budget));
        let up = Updater::new(
            &boot_check(&chip, TARGET, &Loaded::default()),
            &Loaded::default(),
            1,
        );
        Rig {
            budget,
            chip,
            nvs,
            up,
            old,
            id: 0,
            boots: 1,
        }
    }

    fn begin(&mut self, s: &Statement, sig: &[u8]) -> Result<Begun, Refused> {
        let k = keys();
        let b = self.up.begin(
            &ctx(&k),
            &self.chip,
            &mut self.nvs,
            FACTORY_SIZE,
            &s.text(),
            sig,
            s.size,
            Some(s.sha256),
            0,
        )?;
        self.id = b.install;
        Ok(b)
    }

    fn pass(&mut self, img: &[u8]) -> Result<End, Refused> {
        for (i, c) in img.chunks(CHUNK_MAX).enumerate() {
            self.up.chunk(
                self.id,
                &mut self.chip,
                &mut self.nvs,
                (i * CHUNK_MAX) as u32,
                c,
                1,
            )?;
        }
        self.up.end(self.id, &mut self.chip, &mut self.nvs, 1)
    }

    /// Both passes of `img` with its own good statement.
    fn install(&mut self, img: &[u8], version: &str) -> Result<End, Refused> {
        let s = statement_for(img, &format!("{version}-gw90.bin"), BOARD, ROLE);
        self.begin(&s, &sign(&s, &kp(1)))?;
        match self.pass(img)? {
            End::Verified { version: v } => assert_eq!(v, version),
            e => panic!("first pass: {e:?}"),
        }
        self.pass(img)
    }

    /// A restart: the record checked against `factory`.
    fn reboot(&mut self) -> BootCheck {
        self.budget.set(None);
        let loaded = self.nvs.load();
        let check = boot_check(&self.chip, TARGET, &loaded);
        if check.clear {
            let _ = self.nvs.store(None);
        }
        self.boots += 1;
        self.up = Updater::new(&check, &loaded, self.boots.wrapping_mul(0x9E37_79B9));
        check
    }
}

#[test]
fn installs_in_two_passes_and_reads_back() {
    let mut r = Rig::new();
    let outside = r.chip.outside();
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let b = r.begin(&s, &sign(&s, &kp(1))).unwrap();
    assert_eq!(b.current.as_deref(), Some(OLD));
    assert_eq!(b.key_id, key_id(&keys()[0]));
    // First pass: nothing written, no record, app updates still allowed.
    assert!(matches!(r.pass(&img).unwrap(), End::Verified { .. }));
    assert_eq!(r.chip.ops, 0);
    assert_eq!(r.chip.factory(r.old.len()), &r.old[..]);
    assert!(r.nvs.empty());
    assert_eq!(r.up.state(), "ok");
    assert!(r.up.app_update_blocked().is_none());
    // Second pass.
    for (i, c) in img.chunks(CHUNK_MAX).enumerate() {
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, (i * CHUNK_MAX) as u32, c, 1)
            .unwrap();
        assert_eq!(r.up.state(), "installing");
        assert!(r.up.app_update_blocked().is_some());
        assert_eq!(r.nvs.record().unwrap().from, OLD);
        // The first sector stays erased until the end: no half image ever reads as one.
        assert_eq!(installed(&r.chip), None);
    }
    match r.up.end(r.id, &mut r.chip, &mut r.nvs, 1).unwrap() {
        End::Installed {
            version,
            authenticity,
        } => {
            assert_eq!(version, NEW);
            assert_eq!(authenticity.as_str(), "verified");
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(r.chip.factory(img.len()), &img[..]);
    assert!(r.nvs.empty());
    assert_eq!(r.up.state(), "ok");
    assert!(r.up.app_update_blocked().is_none());
    assert_eq!(r.chip.outside(), outside);
    assert_eq!(r.chip.boots(), (Some(0), SlotState::Valid));
    let c = r.reboot();
    assert_eq!((c.health, c.clear), (Health::Ok, false));
    assert_eq!(installed(&r.chip).as_deref(), Some(NEW));
}

#[test]
fn a_power_cut_at_every_step_leaves_a_booting_hub_and_a_known_updater() {
    let img = keyed(NEW);
    let total = {
        let mut r = Rig::new();
        r.install(&img, NEW).unwrap();
        r.chip.ops + 4 // and the record: its key erased, written; both keys removed
    };
    let (mut old, mut new, mut broken) = (0, 0, 0);
    for cut in 0..total {
        let mut r = Rig::new();
        let outside = r.chip.outside();
        r.budget.set(Some(cut));
        let res = r.install(&img, NEW);
        let c = r.reboot();
        // The hub's slot is selected and confirmed throughout; nothing else changed.
        assert_eq!(r.chip.outside(), outside, "cut {cut}");
        assert_eq!(r.chip.boots(), (Some(0), SlotState::Valid), "cut {cut}");
        match &c.health {
            Health::Ok => {
                let now = installed(&r.chip);
                if now.as_deref() == Some(OLD) {
                    old += 1;
                    assert!(res.is_err(), "cut {cut}");
                    assert_eq!(r.chip.factory(r.old.len()), &r.old[..], "cut {cut}");
                } else {
                    new += 1;
                    assert_eq!(now.as_deref(), Some(NEW), "cut {cut}");
                    assert_eq!(r.chip.factory(img.len()), &img[..], "cut {cut}");
                }
                assert!(r.nvs.empty(), "cut {cut}");
                assert!(r.up.app_update_blocked().is_none(), "cut {cut}");
            }
            Health::Broken(why) => {
                broken += 1;
                assert!(res.is_err(), "cut {cut}");
                assert!(why.contains("did not finish"), "cut {cut}: {why}");
                assert!(r.up.app_update_blocked().is_some(), "cut {cut}");
                assert_eq!(r.up.state(), "broken");
                // The next start finds it broken too, until the install runs again.
                let rec = r.nvs.record().unwrap();
                assert_eq!((rec.version.as_str(), rec.from.as_str()), (NEW, OLD));
                assert_eq!(
                    boot_check(&r.chip, TARGET, &Some(rec).into()).health,
                    c.health
                );
                r.install(&img, NEW)
                    .unwrap_or_else(|e| panic!("cut {cut}: retry: {e}"));
                assert_eq!(r.reboot().health, Health::Ok);
                assert_eq!(r.chip.factory(img.len()), &img[..]);
            }
            Health::Unread(why) => panic!("cut {cut}: {why}"),
        }
    }
    // Before the record (old: its key erased or not), every erase and write (broken), the records' removal (new).
    assert_eq!((old, new, broken), (2, 2, total - 4));
}

#[test]
fn a_cut_after_the_read_back_but_before_the_record_goes_is_finished_at_boot() {
    let mut r = Rig::new();
    let img = keyed(NEW);
    r.nvs.kv.fail = false;
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    for (i, c) in img.chunks(CHUNK_MAX).enumerate() {
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, (i * CHUNK_MAX) as u32, c, 1)
            .unwrap();
    }
    r.nvs.kv.fail = true;
    assert!(matches!(
        r.up.end(r.id, &mut r.chip, &mut r.nvs, 1),
        Ok(End::Installed { .. })
    ));
    r.nvs.kv.fail = false;
    assert!(!r.nvs.empty());
    let c = r.reboot();
    assert_eq!(c.health, Health::Ok);
    assert!(c.clear);
    assert!(c.message.unwrap().contains("installed"));
    assert!(r.nvs.empty());
}

fn refused_untouched(r: &Rig, e: &Refused, code: &str, text: &str) {
    assert_eq!(e.code, code, "{e}");
    assert!(e.message.contains(text), "{e}");
    assert_eq!(r.chip.ops, 0);
    assert_eq!(r.chip.factory(r.old.len()), &r.old[..]);
    assert!(r.nvs.empty());
    assert_eq!(r.up.state(), "ok");
}

#[test]
fn a_statement_of_another_key_board_or_role_is_refused() {
    let img = keyed(NEW);
    let name = "zrh-safeboot-0.2.2-gw90.bin";
    let mut r = Rig::new();
    let s = statement_for(&img, name, BOARD, ROLE);
    let e = r.begin(&s, &sign(&s, &kp(9))).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "does not trust");
    let mut bad = sign(&s, &kp(1));
    let at = bad.len() - 6;
    bad[at] = if bad[at] == b'A' { b'B' } else { b'A' };
    let e = r.begin(&s, &bad).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "does not verify");
    let s = statement_for(&img, "zrh-safeboot-0.2.2-lite.bin", "hmg01-plus", ROLE);
    let e = r.begin(&s, &sign(&s, &kp(1))).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "board hmg01-plus");
    let s = statement_for(&img, name, BOARD, "app");
    let e = r.begin(&s, &sign(&s, &kp(1))).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "app file");
    let mut s = statement_for(&img, name, BOARD, ROLE);
    s.repository = "someone/else".into();
    let e = r.begin(&s, &sign(&s, &kp(1))).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "this updater takes");
}

#[test]
fn only_a_confirmed_hub_with_release_keys_installs() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let sig = sign(&s, &kp(1));
    let k = keys();
    let mut r = Rig::new();
    for (c, code) in [
        (
            Context {
                trial: Trial::Pending,
                ..ctx(&k)
            },
            "busy",
        ),
        (
            Context {
                trial: Trial::NoRollback,
                ..ctx(&k)
            },
            "unsupported",
        ),
        (
            Context {
                trial: Trial::Failed,
                ..ctx(&k)
            },
            "unsupported",
        ),
        (
            Context {
                running_ota0: false,
                ..ctx(&k)
            },
            "unsupported",
        ),
        (
            Context {
                board: None,
                ..ctx(&k)
            },
            "unsupported",
        ),
        (ctx(&[]), "unsupported"),
    ] {
        let e =
            r.up.begin(
                &c,
                &r.chip,
                &mut r.nvs,
                FACTORY_SIZE,
                &s.text(),
                &sig,
                s.size,
                None,
                0,
            )
            .unwrap_err();
        refused_untouched(&r, &e, code, "");
    }
    let e =
        r.up.begin(
            &ctx(&k),
            &r.chip,
            &mut r.nvs,
            40_000,
            &s.text(),
            &sig,
            s.size,
            None,
            0,
        )
        .unwrap_err();
    refused_untouched(&r, &e, "invalid_value", "factory slot");
}

#[test]
fn an_older_updater_is_never_installed_the_same_one_is() {
    let mut r = Rig::new();
    let img = keyed("zrh-safeboot-0.1.2");
    let e = r.install(&img, "zrh-safeboot-0.1.2").unwrap_err();
    refused_untouched(&r, &e, "unsupported", "never downgraded");
    let img = keyed(OLD);
    assert!(matches!(r.install(&img, OLD), Ok(End::Installed { .. })));
    assert_eq!(r.chip.factory(img.len()), &img[..]);
}

#[test]
fn a_broken_updater_is_not_repaired_with_an_older_one() {
    let mut r = Rig::new();
    let img = keyed(NEW);
    // Cut in the middle of the second pass.
    r.budget.set(Some(5));
    assert!(r.install(&img, NEW).is_err());
    let c = r.reboot();
    assert!(matches!(c.health, Health::Broken(_)));
    assert_eq!(installed(&r.chip), None);
    let older = keyed("zrh-safeboot-0.1.2");
    let e = r.install(&older, "zrh-safeboot-0.1.2").unwrap_err();
    assert_eq!(e.code, "unsupported");
    assert!(e.message.contains(OLD), "{e}");
    // The one it replaced, or a newer one, repairs it.
    r.install(&keyed(OLD), OLD).unwrap();
    assert_eq!(r.reboot().health, Health::Ok);
    assert_eq!(installed(&r.chip).as_deref(), Some(OLD));
}

#[test]
fn keyless_or_foreign_key_updaters_and_other_chips_are_refused() {
    let k1: [u8; 32] = kp(1).pk.as_ref().try_into().unwrap();
    let k7: [u8; 32] = kp(7).pk.as_ref().try_into().unwrap();
    for (img, code, text) in [
        (
            image(NEW, [None, None], chip::ESP32, 20_000),
            "unsupported",
            "keyless",
        ),
        (
            image(NEW, [Some(k7), None], chip::ESP32, 20_000),
            "verification_failed",
            "does not trust the release key",
        ),
        (
            image(NEW, [Some(k1), None], chip::ESP32S3, 20_000),
            "unsupported",
            "another chip",
        ),
        (
            image("tbr-hub-0.7.2", [Some(k1), None], chip::ESP32, 20_000),
            "unsupported",
            "not an updater",
        ),
    ] {
        let mut r = Rig::new();
        let e = r.install(&img, NEW).unwrap_err();
        refused_untouched(&r, &e, code, text);
    }
    // No marker at all (a 0.1.x image).
    let mut img = image(NEW, [Some(k1), None], chip::ESP32, 20_000);
    img[TRUST_OFFSET as usize] ^= 0xFF;
    let mut r = Rig::new();
    let e = r.install(&img, NEW).unwrap_err();
    refused_untouched(&r, &e, "unsupported", "no trust marker");
    // The statement's name and the image's version must agree.
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.3.0-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 0)
            .unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "statement names");
    // A new updater may trust another key besides this hub's (a rotation it announces).
    let mut r = Rig::new();
    let img = image(NEW, [Some(k1), Some(k7)], chip::ESP32, 20_000);
    assert!(r.install(&img, NEW).is_ok());
}

#[test]
fn a_file_other_than_its_statement_is_refused_before_anything_is_written() {
    let mut r = Rig::new();
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    let mut other = img.clone();
    other[30_000] ^= 0x55;
    let e = r.pass(&other).unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "SHA-256 differs");
    assert!(!r.up.busy());
}

#[test]
fn a_second_pass_that_differs_from_the_first_stops_at_that_chunk() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    // Its first chunk differs: nothing erased yet.
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    let mut first = img[..CHUNK_MAX].to_vec();
    first[100] ^= 1;
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &first, 1)
            .unwrap_err();
    refused_untouched(&r, &e, "verification_failed", "first pass");
    // A later chunk differs: refused before it is written, the updater is broken.
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    for (i, c) in img.chunks(CHUNK_MAX).take(3).enumerate() {
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, (i * CHUNK_MAX) as u32, c, 1)
            .unwrap();
    }
    let ops = r.chip.ops;
    let mut c = img[3 * CHUNK_MAX..4 * CHUNK_MAX].to_vec();
    c[0] ^= 1;
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 3 * CHUNK_MAX as u32, &c, 1)
            .unwrap_err();
    assert_eq!(e.code, "verification_failed");
    assert_eq!(r.chip.ops, ops);
    assert_eq!(r.up.state(), "broken");
    assert!(r.up.app_update_blocked().is_some());
    assert!(matches!(r.reboot().health, Health::Broken(_)));
}

#[test]
fn a_flash_that_does_not_keep_the_bytes_fails_the_read_back() {
    let mut r = Rig::new();
    let img = keyed(NEW);
    r.chip.flip = Some(20_001);
    let e = r.install(&img, NEW).unwrap_err();
    assert_eq!(e.code, "failed");
    assert!(e.message.contains("read back"), "{e}");
    assert_eq!(r.up.state(), "broken");
    assert!(!r.nvs.empty());
    assert!(matches!(r.reboot().health, Health::Broken(_)));
    r.chip.flip = None;
    r.install(&img, NEW).unwrap();
    assert_eq!(r.reboot().health, Health::Ok);
}

#[test]
fn an_idle_install_is_dropped_and_breaks_the_updater_only_once_written() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    // The platform's update lock: given back by every settle without an install.
    let mut held = true;
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
        .unwrap();
    r.up.settle(IDLE_MS, &mut || held = false);
    assert!(r.up.busy() && held);
    r.up.settle(IDLE_MS + 2, &mut || held = false);
    assert!(!r.up.busy());
    assert!(!held, "an expired install keeps the update lock");
    assert_eq!(r.up.state(), "ok");
    held = true;
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 10)
        .unwrap();
    r.up.settle(10 + IDLE_MS + 1, &mut || held = false);
    assert!(!held);
    assert_eq!(r.up.state(), "broken");
    assert!(r.up.message().unwrap().contains("two minutes"));
}

#[test]
fn chunks_are_4_kib_but_the_last() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 0)
        .unwrap();
    // A short chunk before the end (1-byte chunks would grow the digest table without bound).
    let at = CHUNK_MAX as u32;
    let e =
        r.up.chunk(
            r.id,
            &mut r.chip,
            &mut r.nvs,
            at,
            &img[CHUNK_MAX..CHUNK_MAX + 1],
            0,
        )
        .unwrap_err();
    assert_eq!(e.code, "invalid_value");
    assert!(e.message.contains("4096"), "{e}");
    assert!(!r.up.busy());
    // In 4 KiB chunks, the last one shorter (50 000 B: 12 of 4096 and one of 848): accepted.
    assert_ne!(img.len() % CHUNK_MAX, 0);
    assert!(r.install(&img, NEW).is_ok());
}

#[test]
fn chunks_come_in_order_within_the_size() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..100], 0)
            .unwrap_err();
    assert!(e.message.contains("4096"), "{e}");
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 0)
        .unwrap();
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 0)
            .unwrap_err();
    assert!(e.message.contains("expected"), "{e}");
    assert!(r.up.end(r.id, &mut r.chip, &mut r.nvs, 1).is_err());
}

#[test]
fn a_factory_without_an_updater_is_broken_at_boot() {
    let budget: Budget = Rc::new(Cell::new(None));
    let chip = Chip::new(&budget, &[0xFF; 64]);
    let c = boot_check(&chip, TARGET, &Loaded::default());
    assert!(matches!(c.health, Health::Broken(_)));
    assert!(
        Updater::new(&c, &Loaded::default(), 1)
            .app_update_blocked()
            .is_some()
    );
}

#[test]
fn record_round_trip() {
    let r = Record {
        version: NEW.into(),
        tag: "hub-v0.7.2".into(),
        from: OLD.into(),
        size: 876_336,
        sha256: [0xAB; 32],
    };
    assert_eq!(Record::parse(&r.encode().unwrap()).unwrap(), r);
    assert!(Record::parse("v1;version=x").is_err());
    let bad = Record {
        tag: "a;b".into(),
        ..r
    };
    assert!(bad.encode().is_err());
}

/// hub-v0.7.1's AVATTO GW90-TI updater (its first 4 KiB, the first chunk) and its signed
/// statement from the release's `image-signatures.json`, checked with this
/// tree's release keys.
#[test]
fn the_released_gw90_updater_and_its_statement_pass_the_checks() {
    let statement = include_str!("fixtures/zrh-safeboot-0.2.1-gw90.statement");
    let sig = include_bytes!("fixtures/zrh-safeboot-0.2.1-gw90.sig");
    let head = include_bytes!("fixtures/zrh-safeboot-0.2.1-gw90.head");
    let keys = crate::release::release_keys();
    if keys.is_empty() {
        return;
    }
    let mut r = Rig::new();
    let c = ctx(&keys);
    let s = Statement::parse(statement).unwrap();
    let b =
        r.up.begin(
            &c,
            &r.chip,
            &mut r.nvs,
            0x1F_0000,
            statement,
            sig,
            s.size,
            Some(s.sha256),
            0,
        )
        .unwrap();
    r.id = b.install;
    assert_eq!(
        (b.tag.as_str(), hex(&b.key_id).as_str()),
        ("hub-v0.7.1", "9f5af66f6b888699")
    );
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, head, 0)
        .unwrap();
    let p = r.up.progress().unwrap();
    assert_eq!(p.version.as_deref(), Some("zrh-safeboot-0.2.1"));
    assert!(p.keys.contains(&"9f5af66f6b888699".to_string()));
    // Another board's hub refuses it.
    r.up.cancel(r.id, 1).unwrap();
    let other = Context {
        board: Some("hmg01-plus"),
        ..c
    };
    assert!(
        r.up.begin(
            &other, &r.chip, &mut r.nvs, 0x1F_0000, statement, sig, s.size, None, 0
        )
        .is_err()
    );
}

#[test]
fn an_install_belongs_to_its_client() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    let first = r.begin(&s, &sign(&s, &kp(1))).unwrap().install;
    // Another tab's begin while it runs: refused, the first one goes on.
    let e = r.begin(&s, &sign(&s, &kp(1))).unwrap_err();
    assert_eq!(e.code, "busy");
    r.id = first;
    r.up.chunk(first, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
        .unwrap();
    // Its chunks, its end and its abort need its id.
    let other = first.wrapping_add(1);
    for e in [
        r.up.chunk(
            other,
            &mut r.chip,
            &mut r.nvs,
            CHUNK_MAX as u32,
            &img[CHUNK_MAX..2 * CHUNK_MAX],
            1,
        )
        .unwrap_err(),
        r.up.end(other, &mut r.chip, &mut r.nvs, 1).unwrap_err(),
        r.up.cancel(other, 1).unwrap_err(),
    ] {
        assert!(e.message.contains("another client"), "{e}");
    }
    assert!(r.up.busy());
    r.up.cancel(first, 1).unwrap();
    assert!(!r.up.busy());
    assert_eq!(r.up.state(), "ok");
    // A new install gets a new id.
    let second = r.begin(&s, &sign(&s, &kp(1))).unwrap().install;
    assert_ne!(second, first);
    assert!(r.up.cancel(first, 1).is_err());
}

#[test]
fn settle_gives_back_only_a_lock_its_own_install_held() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    let mut gives = 0;
    // The platform took the lock for a begin still under way (or someone
    // else holds it): no install of this state, nothing to give back.
    r.up.settle(0, &mut || gives += 1);
    assert_eq!(
        gives, 0,
        "a lock taken for a begin under way was given away"
    );
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.up.settle(1, &mut || gives += 1);
    assert_eq!(gives, 0);
    r.up.cancel(r.id, 2).unwrap();
    r.up.settle(3, &mut || gives += 1);
    r.up.settle(4, &mut || gives += 1);
    assert_eq!(
        gives, 1,
        "given back once its install ended, then never again"
    );
}

#[test]
fn nothing_is_written_while_the_next_boot_is_not_the_hub() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    // A hand-over to the updater selected factory between the passes (otadata erased).
    r.chip.bytes[OTADATA..OTADATA + 0x2000].fill(0xFF);
    let e =
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
            .unwrap_err();
    assert_eq!(e.code, "failed");
    assert!(e.message.contains("next boot"), "{e}");
    assert_eq!(r.chip.ops, 0);
    assert_eq!(r.chip.factory(r.old.len()), &r.old[..]);
    assert!(r.nvs.empty());
    assert_eq!(r.up.state(), "ok");
}

#[test]
fn an_install_id_from_before_a_restart_names_nothing_after_it() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    let stale = r.begin(&s, &sign(&s, &kp(1))).unwrap().install;
    r.reboot();
    let new = r.begin(&s, &sign(&s, &kp(1))).unwrap().install;
    assert_ne!(stale, new, "install ids restart after a reboot");
    let next = CHUNK_MAX as u32;
    r.up.chunk(new, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
        .unwrap();
    assert!(
        r.up.chunk(
            stale,
            &mut r.chip,
            &mut r.nvs,
            next,
            &img[CHUNK_MAX..2 * CHUNK_MAX],
            1
        )
        .is_err()
    );
    assert!(r.up.end(stale, &mut r.chip, &mut r.nvs, 1).is_err());
    assert!(r.up.cancel(stale, 1).is_err());
    assert!(r.up.busy());
}

#[test]
fn a_late_chunk_or_end_does_not_revive_an_expired_install() {
    let img = keyed(NEW);
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    let mut r = Rig::new();
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
        .unwrap();
    // Exactly IDLE_MS after its last chunk, nobody having settled it.
    let late = 1 + IDLE_MS;
    let e =
        r.up.chunk(
            r.id,
            &mut r.chip,
            &mut r.nvs,
            CHUNK_MAX as u32,
            &img[CHUNK_MAX..2 * CHUNK_MAX],
            late,
        )
        .unwrap_err();
    assert!(e.message.contains("no updater install"), "{e}");
    assert!(!r.up.busy());
    // The same for a whole first pass whose end comes too late.
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    for (i, c) in img.chunks(CHUNK_MAX).enumerate() {
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, (i * CHUNK_MAX) as u32, c, 10)
            .unwrap();
    }
    assert!(
        r.up.end(r.id, &mut r.chip, &mut r.nvs, 10 + IDLE_MS)
            .is_err()
    );
    assert!(!r.up.busy());
}

#[test]
fn a_cut_while_the_first_sector_is_written_is_repaired_with_the_previous_updater() {
    let img = keyed(NEW);
    let total = {
        let mut r = Rig::new();
        r.install(&img, NEW).unwrap();
        r.chip.ops + 4
    };
    let mut found = false;
    for cut in 0..total {
        let mut r = Rig::new();
        r.budget.set(Some(cut));
        let _ = r.install(&img, NEW);
        let c = r.reboot();
        // The torn first sector shows the new updater's head, its body is not whole.
        if !matches!(c.health, Health::Broken(_)) || installed(&r.chip).as_deref() != Some(NEW) {
            continue;
        }
        found = true;
        // The version the install replaced repairs it: no downgrade from what a torn head shows.
        r.install(&r.old.clone(), OLD)
            .unwrap_or_else(|e| panic!("cut {cut}: repair with {OLD}: {e}"));
        assert_eq!(r.reboot().health, Health::Ok);
        assert_eq!(installed(&r.chip).as_deref(), Some(OLD));
    }
    assert!(found, "no cut leaves a torn first sector");
}

/// A torn first sector (its head readable, the rest not) after a cut while
/// the head is written; `None` when no cut leaves one.
fn torn_head(img: &[u8]) -> Option<Rig> {
    let total = {
        let mut r = Rig::new();
        r.install(img, NEW).unwrap();
        r.chip.ops + 4
    };
    (0..total).find_map(|cut| {
        let mut r = Rig::new();
        r.budget.set(Some(cut));
        let _ = r.install(img, NEW);
        let c = r.reboot();
        (matches!(c.health, Health::Broken(_)) && installed(&r.chip).as_deref() == Some(NEW))
            .then_some(r)
    })
}

#[test]
fn a_cut_while_a_repair_replaces_the_record_keeps_the_one_before() {
    let img = keyed(NEW);
    let mut r = torn_head(&img).expect("a torn first sector");
    let before = r.nvs.record().unwrap();
    // The repair's first pass goes through; the cut comes as its record replaces
    // the old one (the key erased, not yet written), before factory is touched.
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    assert!(matches!(r.pass(&img), Ok(End::Verified { .. })));
    r.budget.set(Some(1));
    assert!(
        r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
            .is_err()
    );
    // The old record is still there: the torn head is not taken for a whole updater.
    assert_eq!(r.nvs.record(), Some(before));
    assert!(matches!(r.reboot().health, Health::Broken(_)));
    r.install(&r.old.clone(), OLD).unwrap();
    assert_eq!(r.reboot().health, Health::Ok);
    assert_eq!(installed(&r.chip).as_deref(), Some(OLD));
    assert!(r.nvs.empty());
}

#[test]
fn records_alternate_and_the_newest_counts() {
    let budget: Budget = Rc::new(Cell::new(None));
    let mut n = Records::new(Nvs::new(&budget));
    let rec = |v: &str| Record {
        version: v.into(),
        tag: "hub-v0.8.0".into(),
        from: OLD.into(),
        size: 4096,
        sha256: [7; 32],
    };
    n.store(Some(&rec(NEW))).unwrap();
    n.store(Some(&rec("zrh-safeboot-0.2.3"))).unwrap();
    assert_eq!(n.kv.keys.len(), 2);
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.3");
    n.store(Some(&rec("zrh-safeboot-0.2.4"))).unwrap();
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.4");
    // A cut while it is removed: the older goes first, the newest stays.
    budget.set(Some(1));
    assert!(n.store(None).is_err());
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.4");
    budget.set(None);
    n.store(None).unwrap();
    assert!(n.empty() && n.load() == Loaded::default());
}

#[test]
fn a_broken_updater_without_a_floor_takes_any_signed_version() {
    // Nothing readable before the install that broke it (record `from` empty):
    // the torn head's version (0.2.2 here) is no floor for a repair with 0.2.0.
    let img = keyed(NEW);
    let mut r = torn_head(&img).expect("a torn first sector");
    let mut rec = r.nvs.record().unwrap();
    rec.from.clear();
    r.nvs.kv.keys.clear();
    r.nvs.store(Some(&rec)).unwrap();
    assert!(matches!(r.reboot().health, Health::Broken(_)));
    assert_eq!(installed(&r.chip).as_deref(), Some(NEW));
    r.install(&r.old.clone(), OLD)
        .unwrap_or_else(|e| panic!("repair with {OLD}: {e}"));
    assert_eq!(r.reboot().health, Health::Ok);
}

#[test]
fn no_version_is_read_from_an_updater_being_written_or_broken() {
    let img = keyed(NEW);
    let mut r = Rig::new();
    assert_eq!(r.up.version().as_deref(), Some(OLD));
    let mut r2 = torn_head(&img).expect("a torn first sector");
    // Its head reads as the new updater's; the updater is broken: no version.
    assert_eq!(installed(&r2.chip).as_deref(), Some(NEW));
    assert_eq!(r2.up.version(), None);
    // Being written: none either.
    let s = statement_for(&img, "zrh-safeboot-0.2.2-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.pass(&img).unwrap();
    r.up.chunk(r.id, &mut r.chip, &mut r.nvs, 0, &img[..CHUNK_MAX], 1)
        .unwrap();
    assert_eq!(r.up.state(), "installing");
    assert_eq!(r.up.version(), None);
    r2.install(&img, NEW).unwrap();
    assert_eq!(r2.up.version().as_deref(), Some(NEW));
}

fn rec(v: &str) -> Record {
    Record {
        version: v.into(),
        tag: "hub-v0.8.0".into(),
        from: OLD.into(),
        size: 4096,
        sha256: [7; 32],
    }
}

#[test]
fn a_whole_updater_is_healthy_whatever_the_records_say() {
    // The old updater whole in factory; the records unreadable or no records.
    for (key, bad) in [
        (RECORD_KEYS[0], None),
        (RECORD_KEYS[1], Some("v1;version=zrh-safeboot-0.2.2")),
        (RECORD_KEYS[1], Some("garbage")),
    ] {
        let mut r = Rig::new();
        match bad {
            None => {
                r.nvs.kv.unreadable.insert(key.into());
            }
            Some(v) => {
                r.nvs.kv.keys.insert(key.into(), v.into());
            }
        }
        let c = r.reboot();
        assert_eq!(c.health, Health::Ok, "{key} {bad:?}");
        assert!(r.up.app_update_blocked().is_none());
        // Not cleared while in doubt.
        assert!(!r.nvs.empty() || bad.is_none(), "{key} {bad:?}");
    }
}

#[test]
fn a_readable_head_alone_never_passes() {
    // A torn first sector whose head reads as the new updater, its records gone
    // (NVS drops an entry whose CRC does not match: no doubt left).
    let img = keyed(NEW);
    let mut r = torn_head(&img).expect("a torn first sector");
    r.nvs.kv.keys.clear();
    assert_eq!(installed(&r.chip).as_deref(), Some(NEW));
    assert!(matches!(r.reboot().health, Health::Broken(_)));
    assert!(r.up.app_update_blocked().is_some());
    assert_eq!(r.up.version(), None);
}

#[test]
fn records_unread_at_boot_are_read_again_before_a_repair() {
    let img = keyed(NEW);
    let mut r = torn_head(&img).expect("a torn first sector");
    // A read error at boot: broken, its floor unknown.
    r.nvs.kv.unreadable.insert(RECORD_KEYS[0].into());
    r.nvs.kv.unreadable.insert(RECORD_KEYS[1].into());
    assert!(matches!(r.reboot().health, Health::Broken(_)));
    // Still unreadable: no repair, nothing erased.
    let e = r.install(&r.old.clone(), OLD).unwrap_err();
    assert!(e.message.contains("cannot be read"), "{e}");
    // The keys read again: the recovered floor (0.2.0) refuses an older updater.
    r.nvs.kv.unreadable.clear();
    let older = keyed("zrh-safeboot-0.1.2");
    let e = r.install(&older, "zrh-safeboot-0.1.2").unwrap_err();
    assert!(e.message.contains("never downgraded"), "{e}");
    r.install(&r.old.clone(), OLD).unwrap();
    assert_eq!(r.reboot().health, Health::Ok);
}

#[test]
fn records_are_cleared_by_the_key_last_written_not_by_a_new_read() {
    let budget: Budget = Rc::new(Cell::new(None));
    let mut n = Records::new(Nvs::new(&budget));
    n.store(Some(&rec(NEW))).unwrap();
    n.store(Some(&rec("zrh-safeboot-0.2.3"))).unwrap();
    // The newest key does not read now; a cut after the first removal.
    n.kv.unreadable.insert(RECORD_KEYS[1].into());
    budget.set(Some(1));
    assert!(n.store(None).is_err());
    n.kv.unreadable.clear();
    budget.set(None);
    // The older went, the newest stays.
    assert!(!n.kv.keys.contains_key(RECORD_KEYS[0]));
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.3");
    // Without a record read whole or written, a doubtful key defers the clearing.
    let mut fresh = Records::new(Nvs::new(&budget));
    fresh.kv = std::mem::replace(&mut n.kv, Nvs::new(&budget));
    fresh.kv.unreadable.insert(RECORD_KEYS[0].into());
    assert!(fresh.store(None).is_err());
    assert_eq!(fresh.kv.keys.len(), 1);
}

#[test]
fn records_go_older_first_whatever_reads() {
    let budget: Budget = Rc::new(Cell::new(None));
    let mut n = Records::new(Nvs::new(&budget));
    n.store(Some(&rec(NEW))).unwrap();
    n.store(Some(&rec("zrh-safeboot-0.2.3"))).unwrap();
    // The older key does not read: it goes anyway, before the newest.
    n.kv.unreadable.insert(RECORD_KEYS[0].into());
    budget.set(Some(1));
    assert!(n.store(None).is_err());
    n.kv.unreadable.clear();
    assert!(!n.kv.keys.contains_key(RECORD_KEYS[0]));
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.3");
    budget.set(None);
    n.store(None).unwrap();
    assert!(n.empty());
    // A failed removal of the older key leaves the newest.
    n.store(Some(&rec(NEW))).unwrap();
    n.store(Some(&rec("zrh-safeboot-0.2.3"))).unwrap();
    n.kv.fail = true;
    assert!(n.store(None).is_err());
    assert_eq!(n.kv.keys.len(), 2);
}

#[test]
fn nothing_is_recorded_while_a_key_does_not_read() {
    let budget: Budget = Rc::new(Cell::new(None));
    let mut n = Records::new(Nvs::new(&budget));
    n.store(Some(&rec(NEW))).unwrap();
    n.kv.unreadable.insert(RECORD_KEYS[1].into());
    assert!(n.store(Some(&rec("zrh-safeboot-0.2.3"))).is_err());
    n.kv.unreadable.clear();
    assert_eq!(n.load().record.unwrap().version, NEW);
    // An install stops before anything of factory is erased.
    let mut r = Rig::new();
    r.nvs.kv.unreadable.insert(RECORD_KEYS[0].into());
    let img = keyed(NEW);
    assert!(r.install(&img, NEW).is_err());
    assert_eq!(r.chip.factory(r.old.len()), &r.old[..]);
}

#[test]
fn generations_wrap_from_u32_max_to_zero() {
    let budget: Budget = Rc::new(Cell::new(None));
    let mut n = Records::new(Nvs::new(&budget));
    let put = |n: &mut Records<Nvs>, key: &str, v: &str, g: u32| {
        n.kv.keys
            .insert(key.into(), format!("{};gen={g}", rec(v).encode().unwrap()));
    };
    put(&mut n, RECORD_KEYS[0], NEW, u32::MAX);
    put(&mut n, RECORD_KEYS[1], "zrh-safeboot-0.2.3", 0);
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.3");
    // The next goes over the older (u32::MAX) with generation 1, and counts.
    n.store(Some(&rec("zrh-safeboot-0.2.4"))).unwrap();
    assert!(n.kv.keys[RECORD_KEYS[0]].ends_with(";gen=1"));
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.4");
    // A tie: the first key, every time.
    put(&mut n, RECORD_KEYS[1], "zrh-safeboot-0.2.5", 1);
    assert_eq!(n.load().record.unwrap().version, "zrh-safeboot-0.2.4");
}

#[test]
fn records_of_development_builds_are_ignored() {
    let mut r = Rig::new();
    for k in LEGACY_KEYS {
        assert!(!RECORD_KEYS.contains(&k));
        r.nvs
            .kv
            .keys
            .insert(k.into(), format!("{};gen=9", rec(NEW).encode().unwrap()));
    }
    assert_eq!(r.nvs.load(), Loaded::default());
    assert_eq!(r.reboot().health, Health::Ok);
}

/// A flash holding `bytes` (and erased after).
struct Mem(Vec<u8>);

impl Flash for Mem {
    fn size(&self) -> u32 {
        self.0.len() as u32 + SECTOR
    }
    fn erase(&mut self, _: u32, _: u32) -> Result<(), String> {
        unreachable!()
    }
    fn write(&mut self, _: u32, _: &[u8]) -> Result<(), String> {
        unreachable!()
    }
    fn hub_selected(&self) -> bool {
        true
    }
    fn read(&self, offset: u32, buf: &mut [u8]) -> Result<(), String> {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = *self.0.get(offset as usize + i).unwrap_or(&0xFF);
        }
        Ok(())
    }
}

/// [`verify`]'s length of a whole image, or why not.
fn verify_mem(m: &Mem) -> Result<u32, String> {
    verify_on(m, TARGET)
}

fn verify_on(m: &Mem, target: Target) -> Result<u32, String> {
    match verify(m, target) {
        Ok(Verdict::Whole(i)) => Ok(i.len),
        Ok(Verdict::Invalid(why)) => Err(why),
        Err(e) => Err(format!("read: {e}")),
    }
}

#[test]
fn verify_takes_a_whole_image_and_nothing_less() {
    let img = keyed(NEW);
    assert_eq!(verify_mem(&Mem(img.clone())), Ok(img.len() as u32));
    for at in [0, 1, 23, 30, 40, 4000, img.len() - 33, img.len() - 1] {
        let mut b = img.clone();
        b[at] ^= 1;
        assert!(verify_mem(&Mem(b)).is_err(), "byte {at}");
    }
    assert!(verify_mem(&Mem(img[..img.len() - 1].to_vec())).is_err());
    assert!(verify_mem(&Mem(vec![0xFF; 4096])).is_err());
}

/// Release updater files pass [`verify`] as the bootloader's checks would
/// (`ZRH_UPDATER_IMAGES`: paths separated by `:`).
#[test]
#[ignore = "needs release files: ZRH_UPDATER_IMAGES=a.bin:b.bin cargo test -p hub-update -- --ignored release_updater"]
fn release_updater_files_verify() {
    let paths = std::env::var("ZRH_UPDATER_IMAGES").expect("ZRH_UPDATER_IMAGES");
    for p in paths.split(':') {
        let b = std::fs::read(p).unwrap();
        // The chip the file is for, at the oldest revision it takes.
        let target = Target {
            chip: u16::from_le_bytes([b[12], b[13]]),
            revision: u16::from_le_bytes([b[15], b[16]]),
        };
        assert_eq!(
            verify_on(&Mem(b.clone()), target),
            Ok(b.len() as u32),
            "{p}"
        );
        let mut torn = b.clone();
        torn[b.len() / 2] ^= 0x80;
        assert!(verify_on(&Mem(torn), target).is_err(), "{p}");
    }
}

#[test]
fn a_factory_not_read_at_boot_is_verified_before_a_repair() {
    let mut r = Rig::new();
    r.install(&keyed(NEW), NEW).unwrap();
    // A read error at boot: not verified, nothing starts the updater.
    r.chip.read_fails = true;
    assert!(matches!(r.reboot().health, Health::Unread(_)));
    assert_eq!(r.up.state(), "broken");
    assert!(r.up.app_update_blocked().is_some());
    // Still unreadable: no install.
    let e = r.install(&r.old.clone(), OLD).unwrap_err();
    assert!(e.message.contains("cannot be read"), "{e}");
    // Readable again: verified whole, its version (0.2.2) the floor: 0.2.0 is a downgrade.
    r.chip.read_fails = false;
    let e = r.install(&r.old.clone(), OLD).unwrap_err();
    assert!(e.message.contains("never downgraded"), "{e}");
    assert_eq!(r.up.state(), "ok");
    assert_eq!(installed(&r.chip).as_deref(), Some(NEW));
}

#[test]
fn a_healthy_updater_keeps_its_floor_when_factory_does_not_read_later() {
    let mut r = Rig::new();
    r.install(&keyed(NEW), NEW).unwrap();
    r.reboot();
    // The head cannot be read again at begin: the version verified at boot stays the floor.
    r.chip.read_fails = true;
    let s = statement_for(&r.old.clone(), "zrh-safeboot-0.2.0-gw90.bin", BOARD, ROLE);
    r.begin(&s, &sign(&s, &kp(1))).unwrap();
    r.chip.read_fails = false;
    let old = r.old.clone();
    let e = r.pass(&old).unwrap_err();
    assert!(e.message.contains("never downgraded"), "{e}");
}

#[test]
fn verify_takes_only_images_this_chip_boots() {
    let img = keyed(NEW);
    let with = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = img.clone();
        f(&mut b);
        seal(&mut b);
        verify_mem(&Mem(b))
    };
    assert!(with(&|_| {}).is_ok());
    // An S3 image in a classic ESP32's factory.
    let s3 = with(&|b| b[12..14].copy_from_slice(&chip::ESP32S3.to_le_bytes()));
    assert!(s3.unwrap_err().contains("another chip"));
    // Revisions: v3.01 at least, or v2.99 at most (this chip: v3.00).
    let min = with(&|b| b[15..17].copy_from_slice(&301u16.to_le_bytes()));
    assert!(min.unwrap_err().contains("revision"));
    let max = with(&|b| b[17..19].copy_from_slice(&299u16.to_le_bytes()));
    assert!(max.unwrap_err().contains("revision"));
    // A mapped (DROM) segment off its 64 KiB page.
    let off = with(&|b| b[24..28].copy_from_slice(&0x3F40_0024u32.to_le_bytes()));
    assert!(off.unwrap_err().contains("page"));
    // Segment lengths: not 4-byte aligned; a first segment shorter than the app description.
    let len = |b: &mut Vec<u8>, n: u32, extra: usize| {
        // One segment of `n` bytes followed by a second one holding the rest.
        b[28..32].copy_from_slice(&n.to_le_bytes());
        let rest = (img.len() - 80 - n as usize - 8) as u32 + extra as u32;
        let at = 32 + n as usize;
        b[1] = 2;
        b[at..at + 4].copy_from_slice(&0x3FFB_0000u32.to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&rest.to_le_bytes());
    };
    assert!(with(&|b| len(b, 4096, 0)).is_ok());
    assert!(with(&|b| len(b, 4094, 2)).unwrap_err().contains("length"));
    assert!(with(&|b| len(b, 128, 0)).unwrap_err().contains("too short"));
}

#[test]
fn an_install_that_stopped_before_writing_is_not_reported_installed() {
    // The same version, other bytes (a rebuilt 0.2.0): its record goes in, then the power.
    let mut r = Rig::new();
    let mut other = r.old.clone();
    other[5000] ^= 0xFF;
    seal(&mut other);
    let s = statement_for(&other, "zrh-safeboot-0.2.0-gw90.bin", BOARD, ROLE);
    r.nvs
        .store(Some(&Record {
            version: OLD.into(),
            tag: s.tag.clone(),
            from: OLD.into(),
            size: s.size,
            sha256: s.sha256,
        }))
        .unwrap();
    let c = r.reboot();
    assert_eq!(c.health, Health::Ok);
    let m = c.message.unwrap();
    assert!(m.contains("not installed") && m.contains("kept"), "{m}");
}
