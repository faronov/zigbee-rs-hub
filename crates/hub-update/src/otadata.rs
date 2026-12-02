//! ESP-IDF's `otadata` (two 4 KiB sectors, one `esp_ota_select_entry_t`
//! each) as the bootloader, `esp_ota_set_boot_partition` and the running
//! image read it: which entry is active, which slot it selects, and the
//! trial state of a slot. The ESP glue reads the two entries from flash
//! and asks here (`zrh-espupdate` `ota::trial`, the updater's slot state),
//! so a slot whose trial already failed (`ABORTED`) is never taken for
//! confirmed.
//!
//! The tests model the bootloader with app rollback and the select calls
//! (`components/bootloader_support` and `app_update` of ESP-IDF 5.5.1) on
//! the safeboot layout (factory + one OTA slot): selecting `ota_0` once on
//! erased otadata puts it on one trial, after which a crash boots
//! `factory`; selecting it twice writes the same sequence number into both
//! sectors, and a crash on trial boots it again (the updater erases
//! otadata before it selects, and selects once).

/// Bytes of one entry: `ota_seq`, `seq_label[20]`, `ota_state`, `crc` (LE).
pub const ENTRY: usize = 32;

/// `esp_ota_img_states_t`.
pub mod state {
    /// Selected, not booted yet.
    pub const NEW: u32 = 0;
    /// Booted once on trial, not confirmed.
    pub const PENDING_VERIFY: u32 = 1;
    /// Confirmed.
    pub const VALID: u32 = 2;
    /// Marked invalid by the app.
    pub const INVALID: u32 = 3;
    /// Its trial ended without a confirmation (the bootloader's mark).
    pub const ABORTED: u32 = 4;
    /// No state (written without rollback, or by an installer).
    pub const UNDEFINED: u32 = u32::MAX;
}

/// One otadata entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Sequence number: slot `(seq - 1) % ota slots`; `u32::MAX`: erased.
    pub seq: u32,
    /// [`state`].
    pub state: u32,
    /// CRC-32 of `seq`.
    pub crc: u32,
}

/// The ROM's `crc32_le(init, data)` (zlib's CRC-32 continuing from `init`).
pub fn crc32_le(init: u32, data: &[u8]) -> u32 {
    let mut c = !init;
    for b in data {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

impl Entry {
    /// An erased sector's entry.
    pub const ERASED: Entry = Entry {
        seq: u32::MAX,
        state: u32::MAX,
        crc: u32::MAX,
    };

    /// An entry as `esp_ota_set_boot_partition` writes it.
    pub fn new(seq: u32, state: u32) -> Entry {
        Entry {
            seq,
            state,
            crc: crc32_le(u32::MAX, &seq.to_le_bytes()),
        }
    }

    /// From the first [`ENTRY`] bytes of a sector (`None`: too short).
    pub fn parse(b: &[u8]) -> Option<Entry> {
        let w = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
        Some(Entry {
            seq: w(0)?,
            state: w(24)?,
            crc: w(28)?,
        })
    }

    /// Its [`ENTRY`] bytes (the label erased).
    pub fn encode(&self) -> [u8; ENTRY] {
        let mut b = [0xFF; ENTRY];
        b[..4].copy_from_slice(&self.seq.to_le_bytes());
        b[24..28].copy_from_slice(&self.state.to_le_bytes());
        b[28..].copy_from_slice(&self.crc.to_le_bytes());
        b
    }

    /// Written and intact (any state): `seq` set and its CRC right.
    pub fn written(&self) -> bool {
        self.seq != u32::MAX && self.crc == crc32_le(u32::MAX, &self.seq.to_le_bytes())
    }

    /// `bootloader_common_ota_select_valid`: written, and neither
    /// `INVALID` nor `ABORTED`.
    pub fn valid(&self) -> bool {
        self.written() && self.state != state::INVALID && self.state != state::ABORTED
    }

    /// The OTA slot it selects.
    pub fn slot(&self, ota_slots: u32) -> u32 {
        self.seq.wrapping_sub(1) % ota_slots.max(1)
    }
}

/// `bootloader_common_get_active_otadata`: the valid entry with the larger
/// sequence number (sector 0 on a tie), `None` without one: the bootloader
/// then boots `factory`.
pub fn active(e: &[Entry; 2]) -> Option<usize> {
    match (e[0].valid(), e[1].valid()) {
        (true, true) => Some(if e[0].seq >= e[1].seq { 0 } else { 1 }),
        (true, false) => Some(0),
        (false, true) => Some(1),
        (false, false) => None,
    }
}

/// What otadata says of one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    /// No written entry selects it.
    None,
    /// Selected, not booted yet (`NEW`).
    New,
    /// On trial (`PENDING_VERIFY`).
    Pending,
    /// Confirmed, or selected without rollback (`VALID`, `UNDEFINED`).
    Valid,
    /// Its trial failed, or the app marked it invalid (`ABORTED`,
    /// `INVALID`): never confirmed.
    Failed,
}

/// The state of `slot`: of the written entries that select it, the one with
/// the larger sequence number. On a tie (both sectors with one number, as a
/// double select writes them) a failed trial in either sector wins, so the
/// image is not taken for confirmed by the other; otherwise the active entry
/// (the one the bootloader moved to trial and the image confirms) counts.
pub fn slot_state(e: &[Entry; 2], slot: u32, ota_slots: u32) -> SlotState {
    let of = |x: &Entry| match x.state {
        state::NEW => SlotState::New,
        state::PENDING_VERIFY => SlotState::Pending,
        state::INVALID | state::ABORTED => SlotState::Failed,
        _ => SlotState::Valid,
    };
    let mine = |i: usize| e[i].written() && e[i].slot(ota_slots) == slot;
    let top = match (mine(0), mine(1)) {
        (false, false) => return SlotState::None,
        (true, false) => return of(&e[0]),
        (false, true) => return of(&e[1]),
        (true, true) if e[0].seq != e[1].seq => {
            return of(&e[if e[0].seq > e[1].seq { 0 } else { 1 }]);
        }
        (true, true) => [of(&e[0]), of(&e[1])],
    };
    if top.contains(&SlotState::Failed) {
        return SlotState::Failed;
    }
    // Both valid with one number: the bootloader takes sector 0.
    top[active(e).unwrap_or(0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ESP-IDF on the safeboot layout: factory + `ota_slots` OTA slots,
    /// app rollback on.
    struct Model {
        e: [Entry; 2],
        ota_slots: u32,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Boot {
        Factory,
        Ota(u32),
    }

    impl Model {
        fn new() -> Self {
            Model {
                e: [Entry::ERASED; 2],
                ota_slots: 1,
            }
        }

        /// `esp_ota_set_boot_partition(factory)`: otadata erased.
        fn select_factory(&mut self) {
            self.e = [Entry::ERASED; 2];
        }

        /// `esp_ota_set_boot_partition(ota_<slot>)` (`esp_rewrite_ota_data`).
        fn select(&mut self, slot: u32) {
            let n = self.ota_slots;
            match active(&self.e) {
                Some(a) => {
                    let seq = self.e[a].seq;
                    let base = (slot + 1) % n;
                    let mut i = 0;
                    while seq > base + i * n {
                        i += 1;
                    }
                    self.e[a ^ 1] = Entry::new(base + i * n, state::NEW);
                }
                None => self.e[0] = Entry::new(slot + 1, state::NEW),
            }
        }

        /// The bootloader (`bootloader_utility_get_selected_boot_partition`).
        fn boot(&mut self) -> Boot {
            for x in &mut self.e {
                if x.state == state::PENDING_VERIFY {
                    *x = Entry {
                        state: state::ABORTED,
                        ..*x
                    };
                }
            }
            match active(&self.e) {
                None => Boot::Factory,
                Some(a) => {
                    if self.e[a].state == state::NEW {
                        self.e[a].state = state::PENDING_VERIFY;
                    }
                    Boot::Ota(self.e[a].slot(self.ota_slots))
                }
            }
        }

        /// `esp_ota_mark_app_valid_cancel_rollback` in the running image.
        fn confirm(&mut self) {
            let a = active(&self.e).expect("running from an OTA slot");
            self.e[a].state = state::VALID;
        }
    }

    #[test]
    fn crc_and_bytes_are_the_roms() {
        // tools/make-otadata.py (binascii.crc32(seq, 0xFFFFFFFF)).
        assert_eq!(Entry::new(1, state::VALID).crc, 0x4743_989A);
        assert_eq!(Entry::new(2, state::NEW).crc, 0x55F6_3774);
        let e = Entry::new(3, state::PENDING_VERIFY);
        assert_eq!(Entry::parse(&e.encode()), Some(e));
        assert_eq!(Entry::parse(&[0xFF; ENTRY]), Some(Entry::ERASED));
        assert!(!Entry::ERASED.written());
        assert!(!Entry { crc: 0, ..e }.written(), "a torn write");
    }

    #[test]
    fn one_select_gives_one_trial_then_the_updater() {
        let mut m = Model::new();
        // The hub asks for the updater, which writes the image and selects once.
        m.select_factory();
        assert_eq!(m.boot(), Boot::Factory);
        m.select(0);
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::New);
        assert_eq!(m.boot(), Boot::Ota(0));
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Pending);
        // It crashes on trial: the updater, which sees the failed trial.
        assert_eq!(m.boot(), Boot::Factory);
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Failed);
        assert_eq!(m.boot(), Boot::Factory);
    }

    #[test]
    fn a_confirmed_image_keeps_booting() {
        let mut m = Model::new();
        m.select(0);
        assert_eq!(m.boot(), Boot::Ota(0));
        m.confirm();
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Valid);
        assert_eq!(m.boot(), Boot::Ota(0));
        assert_eq!(m.boot(), Boot::Ota(0));
        // The next update starts from the updater with otadata erased.
        m.select_factory();
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::None);
        assert_eq!(m.boot(), Boot::Factory);
    }

    #[test]
    fn a_double_select_gives_a_crashing_image_a_second_trial() {
        // What the updater did before: select in finish() and again to boot.
        let mut m = Model::new();
        m.select(0);
        m.select(0);
        assert_eq!(
            m.e[0].seq, m.e[1].seq,
            "one sequence number in both sectors"
        );
        assert_eq!(m.boot(), Boot::Ota(0));
        // A crash on trial 1 … boots it again from the other sector.
        assert_eq!(m.boot(), Boot::Ota(0));
        // The image must not take that for confirmed.
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Failed);
        // Erasing first (the updater's select) leaves one entry again.
        m.select_factory();
        m.select(0);
        assert_eq!(m.e[1], Entry::ERASED);
        assert_eq!(m.boot(), Boot::Ota(0));
        assert_eq!(m.boot(), Boot::Factory);
    }

    #[test]
    fn a_double_selected_image_that_confirmed_is_confirmed() {
        // Installed by an updater that selected twice, then confirmed: the
        // other sector still says NEW.
        let mut m = Model::new();
        m.select(0);
        m.select(0);
        assert_eq!(m.boot(), Boot::Ota(0));
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Pending);
        m.confirm();
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Valid);
        assert_eq!(m.boot(), Boot::Ota(0));
        assert_eq!(slot_state(&m.e, 0, 1), SlotState::Valid);
    }

    #[test]
    fn slot_states_of_two_slots() {
        // A/B (the gateways): the newer entry of each slot counts.
        let e = [Entry::new(3, state::VALID), Entry::new(4, state::NEW)];
        assert_eq!(active(&e), Some(1));
        assert_eq!(slot_state(&e, 0, 2), SlotState::Valid);
        assert_eq!(slot_state(&e, 1, 2), SlotState::New);
        let e = [Entry::new(3, state::ABORTED), Entry::new(2, state::VALID)];
        assert_eq!(active(&e), Some(1));
        assert_eq!(slot_state(&e, 0, 2), SlotState::Failed);
        assert_eq!(slot_state(&e, 1, 2), SlotState::Valid);
        assert_eq!(slot_state(&[Entry::ERASED; 2], 0, 2), SlotState::None);
        let e = [Entry::new(1, state::UNDEFINED), Entry::ERASED];
        assert_eq!(
            slot_state(&e, 0, 1),
            SlotState::Valid,
            "an installer's entry"
        );
    }
}
