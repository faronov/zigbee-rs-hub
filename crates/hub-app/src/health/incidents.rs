//! This network's recent changes, independent of the web session. No frames
//! or names: the UI resolves device IDs against the current device list.

use std::collections::VecDeque;

use super::{Health, Jw, reasons};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Change {
    Route,
    Failed,
    Rejoin,
    Left,
    LeavingToRejoin,
    AgedOut,
    Reset,
    Flags(u8),
}

#[derive(Debug)]
struct Incident {
    ieee: u64,
    at: u32,
    change: Change,
    count: u16,
}

#[derive(Debug, Default)]
pub(super) struct Journal(VecDeque<Incident>);

impl Journal {
    pub(super) fn ram_bytes(&self) -> usize {
        self.0.capacity() * size_of::<Incident>()
    }

    pub(super) fn write(&self, w: &mut Jw, now: u32, room: usize) {
        w.key("incidents").arr();
        for e in self.0.iter().rev() {
            let mark = w.mark();
            let kind = match e.change {
                Change::Route => "route_changed",
                Change::Failed => "not_delivered",
                Change::Rejoin => "rejoined",
                Change::Left => "left",
                Change::LeavingToRejoin => "leave_rejoin",
                Change::AgedOut => "aged_out",
                Change::Reset => "ncp_reset",
                Change::Flags(0) => "flags_cleared",
                Change::Flags(_) => "weak_link",
            };
            w.obj().key("age_s").num(now.saturating_sub(e.at)).key("kind").str(kind);
            if e.change != Change::Reset {
                w.key("device").str(&hub_devices::hub::zigbee_id(e.ieee));
            }
            if e.count > 1 {
                w.key("count").num(e.count);
            }
            if let Change::Flags(flags) = e.change {
                w.key("reasons").arr();
                for name in reasons(flags) {
                    w.str(name);
                }
                w.end_arr();
            }
            w.end_obj();
            if w.len() > room || w.is_oom() {
                w.rollback(mark);
                break;
            }
        }
        w.end_arr();
    }
}

impl Health {
    pub(super) fn record(&mut self, ieee: u64, change: Change, now: u32) {
        let log = &mut self.incidents.0;
        // A burst of retries should not push the preceding change out.
        if matches!(change, Change::Failed | Change::Route)
            && let Some(last) = log.back_mut()
            && last.ieee == ieee
            && last.change == change
            && now.saturating_sub(last.at) < 60
        {
            last.count = last.count.saturating_add(1);
            return;
        }
        let limit = if self.cap >= 64 { 64 } else { 8 };
        if log.len() == limit {
            log.pop_front();
        } else if log.capacity() == 0 && log.try_reserve_exact(limit).is_err() {
            return;
        }
        log.push_back(Incident { ieee, at: now, change, count: 1 });
    }
}
