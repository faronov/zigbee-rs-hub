//! Whether the hub may write a release's firmware onto its own ESP32-H2
//! while that does not answer (`ncp/update/start` `method: "recover"`, the
//! web UI's one button): decided here, by the hub, at the request and again
//! once it has the radio's UART and has looked at its flash
//! ([`admit`]). Any "no" writes nothing. `force` is not needed and not
//! taken; the manual start keeps it.
//!
//! **Which image.** The radio reports its flash chip's size, never the
//! layout it runs, and a 2 MB image runs on a 4 MB chip: its network is then
//! where the 4 MB image does not look. So the layout counts first: the one of
//! the partition table on the radio ([`LAYOUT_ROWS`]), else the one the hub
//! saw there last; the chip's size only when neither is known, which with a
//! network in the hub's records needs the owner's word ([`Asked`]).

use crate::espncp::{Part, Staging, Target};

pub use hub_core::esprom::{H2_NCP_LAYOUTS as LAYOUTS, H2_NCP_ROWS as LAYOUT_ROWS};

/// Why not: the API's code and the reason. Nothing was written.
pub type No = (&'static str, &'static str);

/// What the hub sees as it decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// The outage under way, long enough to count; `None`: the radio answers.
    pub outage: Option<u32>,
    /// A kept network is being restored, or a network operation, an update
    /// or a trial image is under way.
    pub busy: bool,
    /// The hub has records of a network.
    pub records: bool,
    /// The radio's flash chip in bytes (0: not known).
    pub chip: u32,
    /// The layout on it, as its flash size (0: not known).
    pub layout: u32,
}

impl Facts {
    /// The flash the image must be for (0: not known).
    pub fn flash(&self) -> u32 {
        // A layout larger than the chip never ran a network.
        if self.layout != 0 && self.layout <= self.chip { self.layout } else { self.chip }
    }

    /// Where a network was kept is not known: the image may not find it.
    pub fn may_lose(&self) -> bool {
        self.records && self.chip != 0 && self.layout == 0
    }
}

/// What the request says its owner agreed to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Asked {
    /// The outage he saw (`ncp/update/status` `silent.outage`).
    pub outage: Option<u32>,
    /// He knows that the network may not be found ([`Facts::may_lose`]).
    pub lose_network: bool,
}

/// The radio is still in the outage `asked` names and nothing else uses it.
pub fn quiet(f: &Facts, asked: &Asked) -> Result<(), No> {
    if f.outage.is_none() || f.outage != asked.outage {
        return Err(("invalid_state", "the radio answers, or has answered since: nothing was written"));
    }
    if f.busy {
        return Err(("busy", "a network operation, a restore or an update is under way: try again when it is done"));
    }
    Ok(())
}

/// Whether `set` may go onto the radio now; else why not.
pub fn admit(f: &Facts, asked: &Asked, set: &Staging, target: &Target) -> Result<(), No> {
    quiet(f, asked)?;
    if f.chip == 0 {
        return Err(("invalid_state", "the size of the radio's flash is not known (ncp/update/probe)"));
    }
    let board = target.release_board_for(f.flash()).ok_or(("unsupported", "no image for the size of the radio's flash"))?;
    set.release_set(board).map_err(|e| ("verification_failed", e))?;
    if f.may_lose() && !asked.lose_network {
        return Err(("confirm_required", "the hub has records of a network, but the radio's flash does not show where it kept it (lose_network)"));
    }
    Ok(())
}

impl Staging {
    /// The staged set is a whole one from one release, for `board`: the
    /// app, the bootloader and the partition table, each with its own
    /// verified statement. (Their bytes are checked against their SHA-256
    /// again right before the flash.)
    fn release_set(&self, board: &str) -> Result<(), &'static str> {
        for p in [Part::App, Part::Bootloader, Part::PartitionTable] {
            match self.get(p) {
                None => return Err("the staged set is not complete: application, bootloader, partition table"),
                Some(s) if s.board.as_deref() != Some(board) => return Err("a staged file is not a release's for this radio's flash"),
                Some(_) => {}
            }
        }
        match self.authenticity() {
            Some(a) if a.as_str() == "verified" => Ok(()),
            _ => Err("the staged files are not all signed, or not of one release"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u32 = 1024 * 1024;
    use crate::espncp::tests::{RELEASE, set_of};
    use crate::espncp::{RELEASE_BOARD, RELEASE_BOARD_2MB, THREAD_BR};

    const ALL: [Part; 3] = [Part::App, Part::Bootloader, Part::PartitionTable];

    /// Every reason of the hub's to say no, each alone in an otherwise good
    /// request, and the good ones.
    #[test]
    fn the_hub_decides() {
        let two = || set_of(RELEASE_BOARD_2MB, &ALL.map(|p| (p, Some(RELEASE))));
        let good = Facts { outage: Some(7), busy: false, records: true, chip: 2 * MB, layout: 2 * MB };
        let ask = Asked { outage: Some(7), lose_network: false };
        let without = |gone: Part| set_of(RELEASE_BOARD_2MB, &ALL.iter().filter(|p| **p != gone).map(|p| (*p, Some(RELEASE))).collect::<Vec<_>>());
        let with = |odd: Part, tag| set_of(RELEASE_BOARD_2MB, &ALL.map(|p| (p, if p == odd { tag } else { Some(RELEASE) })));
        let cases: Vec<(&str, Facts, Asked, Staging, Option<&str>)> = vec![
            ("good", good, ask, two(), None),
            ("it answers", Facts { outage: None, ..good }, ask, two(), Some("has answered")),
            ("it answers, no outage named", Facts { outage: None, ..good }, Asked::default(), two(), Some("has answered")),
            ("it answered and stopped again", Facts { outage: Some(8), ..good }, ask, two(), Some("has answered")),
            ("no outage named", good, Asked::default(), two(), Some("has answered")),
            ("busy", Facts { busy: true, ..good }, ask, two(), Some("is under way")),
            ("size not known", Facts { chip: 0, layout: 0, ..good }, ask, two(), Some("size of the radio's flash")),
            ("nothing staged", good, ask, Staging::new(&THREAD_BR), Some("not complete")),
            ("no bootloader", good, ask, without(Part::Bootloader), Some("not complete")),
            ("no table", good, ask, without(Part::PartitionTable), Some("not complete")),
            ("an unsigned app", good, ask, with(Part::App, None), Some("not a release's")),
            ("an unsigned table", good, ask, with(Part::PartitionTable, None), Some("not a release's")),
            ("two releases", good, ask, with(Part::Bootloader, Some("ncp-v0.1.9")), Some("not of one release")),
            ("for 4 MB", good, ask, set_of(RELEASE_BOARD, &ALL.map(|p| (p, Some(RELEASE)))), Some("not a release's")),
            // The network's layout before the chip's size.
            ("2 MB layout, 4 MB chip", Facts { chip: 4 * MB, ..good }, ask, two(), None),
            ("the same, 4 MB files", Facts { chip: 4 * MB, ..good }, ask, set_of(RELEASE_BOARD, &ALL.map(|p| (p, Some(RELEASE)))), Some("not a release's")),
            ("4 MB layout on a 2 MB chip", Facts { layout: 4 * MB, ..good }, ask, two(), None),
            // Nobody knows where the network was.
            ("layout not known", Facts { layout: 0, ..good }, ask, two(), Some("does not show where")),
            ("the same, agreed", Facts { layout: 0, ..good }, Asked { lose_network: true, ..ask }, two(), None),
            ("the same, no network", Facts { layout: 0, records: false, ..good }, ask, two(), None),
            ("agreed, but it answers", Facts { outage: None, layout: 0, ..good }, Asked { lose_network: true, ..ask }, two(), Some("has answered")),
        ];
        for (name, f, a, set, want) in cases {
            match (admit(&f, &a, &set, &THREAD_BR), want) {
                (Ok(()), None) => {}
                (Err((_, e)), Some(w)) if e.contains(w) => {}
                (r, w) => panic!("{name}: {r:?}, expected {w:?}"),
            }
        }
    }
}
