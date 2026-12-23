//! What the hub sends its WebSocket clients: the frames of each connection
//! in order, written to sockets that never wait.
//!
//! One thread writes for every client. A socket may take part of a frame: the
//! rest stays first in that connection's queue, and nothing else goes to it
//! before the frame is whole (bytes in between would be read as its
//! payload). The other clients go on meanwhile. `firmware/espapp` `ws` has
//! the sockets.

use std::collections::VecDeque;

use hub_core::resources::{Resources, WsAdmit, WsQueue, ws_admit, ws_may_wait};

/// Bytes a queued frame costs besides its payload.
pub const FRAME_OVERHEAD: usize = 64;

/// A client whose socket took nothing for this long is closed.
pub const STALLED_MS: u32 = 4000;

/// Frame types (RFC 6455 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    Continuation = 0,
    Text = 1,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

/// A socket's error: the connection is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

/// Offers bytes to socket `fd` without waiting: how many it took, 0 when it
/// has no room.
pub type Write<'a> = &'a mut dyn FnMut(i32, &[u8]) -> Result<usize, Broken>;

struct Frame {
    op: Op,
    fin: bool,
    /// Longer than the client's budget, counted apart.
    over: bool,
    payload: Vec<u8>,
    /// Bytes of the header and the payload the socket has.
    sent: usize,
}

impl Frame {
    /// The payload's block, not its length: a piece made in a buffer of the
    /// piece size holds all of it.
    fn cost(&self) -> usize {
        self.payload.capacity() + FRAME_OVERHEAD
    }

    /// Unmasked, as a server's frames are.
    fn header(&self) -> ([u8; 10], usize) {
        let mut h = [0; 10];
        h[0] = u8::from(self.fin) << 7 | self.op as u8;
        let len = self.payload.len();
        let n = if len <= 125 {
            h[1] = len as u8;
            2
        } else if let Ok(len) = u16::try_from(len) {
            h[1] = 126;
            h[2..4].copy_from_slice(&len.to_be_bytes());
            4
        } else {
            h[1] = 127;
            h[2..].copy_from_slice(&(len as u64).to_be_bytes());
            10
        };
        (h, n)
    }

    /// Offers what is left of it. Whether the socket took some, and whether
    /// it has all of it now.
    fn write(&mut self, fd: i32, write: Write) -> Result<(bool, bool), Broken> {
        let (head, n) = self.header();
        let before = self.sent;
        loop {
            let rest = if self.sent < n { &head[self.sent..n] } else { &self.payload[self.sent - n..] };
            if rest.is_empty() {
                return Ok((true, true));
            }
            match write(fd, rest)?.min(rest.len()) {
                0 => return Ok((self.sent > before, false)),
                took => self.sent += took,
            }
        }
    }
}

struct Client {
    fd: i32,
    /// Of the connection: the next one may have the same socket number.
    generation: u32,
    frames: VecDeque<Frame>,
    count: WsQueue,
    /// The answer to its last PING, once the frame being sent is whole. A
    /// client that sends PINGs and reads nothing takes no more than this.
    pong: Option<Box<[u8]>>,
    /// Since when its socket takes nothing, ms.
    stuck: Option<u32>,
}

impl Client {
    fn between_frames(&self) -> bool {
        self.frames.front().is_none_or(|f| f.sent == 0)
    }
}

/// Every client's queue.
#[derive(Default)]
pub struct Outbox {
    clients: Vec<Client>,
}

/// What came of [`Outbox::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    Queued,
    /// The client fell behind (its queue, all queues): it is out of the
    /// outbox, and its socket is to be closed.
    Behind(usize, usize),
    /// No such connection any more.
    Gone,
}

/// What came of [`Outbox::pump`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pumped {
    /// Frames are left that sockets may have room for.
    pub more: bool,
    /// Sockets to close: they failed (`false`), or took nothing for
    /// [`STALLED_MS`] (`true`). Their clients are out of the outbox.
    pub close: Vec<(i32, bool)>,
}

impl Outbox {
    pub const fn new() -> Self {
        Self { clients: Vec::new() }
    }

    fn at(&self, fd: i32, generation: u32) -> Option<usize> {
        self.clients.iter().position(|c| (c.fd, c.generation) == (fd, generation))
    }

    /// A connection opened on socket `fd`; an earlier one there is gone.
    pub fn open(&mut self, fd: i32, generation: u32) {
        self.close(fd);
        let (frames, count) = (VecDeque::new(), WsQueue::default());
        self.clients.push(Client { fd, generation, frames, count, pong: None, stuck: None });
    }

    /// The connection on `fd` is over: its frames are dropped.
    pub fn close(&mut self, fd: i32) {
        self.clients.retain(|c| c.fd != fd);
    }

    /// The same for one connection. Whether it was there.
    pub fn close_one(&mut self, fd: i32, generation: u32) -> bool {
        self.at(fd, generation).map(|i| self.clients.swap_remove(i)).is_some()
    }

    pub fn is_open(&self, fd: i32, generation: u32) -> bool {
        self.at(fd, generation).is_some()
    }

    /// Bytes a client has not taken, a frame counted until all of it is.
    pub fn queued(&self, fd: i32, generation: u32) -> usize {
        self.at(fd, generation).map_or(0, |i| self.clients[i].count.queued)
    }

    /// Nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.clients.iter().all(|c| c.frames.is_empty() && c.pong.is_none())
    }

    /// Queues a frame within the budgets of `r`, with `free` bytes of
    /// internal heap ([`ws_admit`], [`ws_may_wait`]).
    pub fn push(&mut self, fd: i32, generation: u32, op: Op, fin: bool, payload: Vec<u8>, r: &Resources, free: usize) -> Pushed {
        let Some(i) = self.at(fd, generation) else { return Pushed::Gone };
        let mut all = WsQueue::default();
        for c in &self.clients {
            all.queued += c.count.queued;
            all.over += c.count.over;
        }
        let mine = self.clients[i].count;
        let mut frame = Frame { op, fin, over: false, payload, sent: 0 };
        let cost = frame.cost();
        let admit = if ws_may_wait(mine, free, r.ws_min_free) {
            ws_admit(mine, all, cost, r.ws_client_bytes, r.ws_total_bytes)
        } else {
            WsAdmit::Refused
        };
        let c = &mut self.clients[i];
        match admit {
            WsAdmit::Refused => {
                self.clients.swap_remove(i);
                return Pushed::Behind(mine.queued, all.queued);
            }
            WsAdmit::Oversize => {
                frame.over = true;
                c.count.over += cost;
            }
            WsAdmit::Queued => {}
        }
        c.count.queued += cost;
        c.frames.push_back(frame);
        Pushed::Queued
    }

    /// Answers a PING on `fd`: before the queued frames, after the one being
    /// sent.
    pub fn pong(&mut self, fd: i32, payload: &[u8]) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.fd == fd) {
            c.pong = Some(payload.into());
        }
    }

    /// The last frame on `fd`, a CLOSE with `payload`: sent at once if the
    /// socket has room and no frame is half sent (it would be read as the
    /// rest of that one; a connection that is out of the outbox may have
    /// ended so). The connection is out of the outbox then.
    pub fn farewell(&mut self, fd: i32, payload: &[u8], write: Write) {
        if self.clients.iter().any(|c| c.fd == fd && c.between_frames()) {
            let mut f = Frame { op: Op::Close, fin: true, over: false, payload: payload.into(), sent: 0 };
            let _ = f.write(fd, write);
        }
        self.close(fd);
    }

    /// Writes up to `most` frames, the clients in turn, to the sockets that
    /// have room; `now` in ms.
    pub fn pump(&mut self, now: u32, most: usize, write: Write) -> Pumped {
        let mut out = Pumped::default();
        let mut left = most;
        let mut full: Vec<i32> = Vec::new();
        loop {
            let mut any = false;
            let mut i = 0;
            while i < self.clients.len() {
                let c = &mut self.clients[i];
                i += 1;
                if full.contains(&c.fd) {
                    continue;
                }
                if c.between_frames()
                    && let Some(p) = c.pong.take()
                {
                    let f = Frame { op: Op::Pong, fin: true, over: false, payload: p.into(), sent: 0 };
                    c.count.queued += f.cost();
                    c.frames.push_front(f);
                }
                let Some(f) = c.frames.front_mut() else { continue };
                if left == 0 {
                    out.more = true;
                    return out;
                }
                left -= 1;
                any = true;
                match f.write(c.fd, write) {
                    Ok((_, true)) => {
                        let (cost, over) = (f.cost(), f.over);
                        c.count.queued -= cost;
                        c.count.over -= if over { cost } else { 0 };
                        c.frames.pop_front();
                        c.stuck = None;
                        continue;
                    }
                    Ok((some, false)) => {
                        full.push(c.fd);
                        let since = *c.stuck.get_or_insert(now);
                        if some {
                            c.stuck = Some(now);
                            continue;
                        }
                        if now.wrapping_sub(since) < STALLED_MS {
                            continue;
                        }
                        out.close.push((c.fd, true));
                    }
                    Err(Broken) => out.close.push((c.fd, false)),
                }
                i -= 1;
                self.clients.swap_remove(i);
            }
            if !any {
                return out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Sockets with room for so many bytes, and what each took.
    #[derive(Default)]
    struct Net {
        room: BTreeMap<i32, usize>,
        got: BTreeMap<i32, Vec<u8>>,
        broken: Vec<i32>,
    }

    impl Net {
        fn write(&mut self, fd: i32, b: &[u8]) -> Result<usize, Broken> {
            if self.broken.contains(&fd) {
                return Err(Broken);
            }
            let room = self.room.entry(fd).or_default();
            let n = b.len().min(*room);
            *room -= n;
            self.got.entry(fd).or_default().extend(&b[..n]);
            Ok(n)
        }

        fn pump(&mut self, o: &mut Outbox, now: u32) -> Pumped {
            o.pump(now, 16, &mut |fd, b| self.write(fd, b))
        }

        /// The whole frames `fd` got: type, final, payload.
        fn frames(&self, fd: i32) -> Vec<(u8, bool, Vec<u8>)> {
            let (mut b, mut out) = (&self.got[&fd][..], Vec::new());
            while !b.is_empty() {
                let (len, n) = match b[1] {
                    126 => (usize::from(u16::from_be_bytes([b[2], b[3]])), 4),
                    127 => (u64::from_be_bytes(b[2..10].try_into().unwrap()) as usize, 10),
                    n => (usize::from(n), 2),
                };
                out.push((b[0] & 15, b[0] & 0x80 != 0, b[n..n + len].to_vec()));
                b = &b[n + len..];
            }
            out
        }
    }

    fn text(o: &mut Outbox, fd: i32, op: Op, fin: bool, payload: &[u8]) -> Pushed {
        o.push(fd, 1, op, fin, payload.to_vec(), &Resources::PSRAM, usize::MAX)
    }

    fn two() -> Outbox {
        let mut o = Outbox::new();
        o.open(1, 1);
        o.open(2, 1);
        o
    }

    /// A socket takes the pieces of a message a few bytes at a time, also in
    /// the middle of a header: the client reads whole frames.
    #[test]
    fn a_frame_goes_on_where_the_socket_stopped() {
        for step in [1, 3, 4, 5, 1000, 5760, 70_000] {
            let (mut o, mut net) = (two(), Net::default());
            let pieces = [vec![b'a'; 8192], vec![b'b'; 125], vec![b'c'; 126], vec![b'd'; 66_000]];
            for (i, p) in pieces.iter().enumerate() {
                let op = if i == 0 { Op::Text } else { Op::Continuation };
                assert_eq!(text(&mut o, 1, op, i == 3, p), Pushed::Queued);
            }
            let mut now = 0;
            while !o.is_empty() {
                net.room.insert(1, step);
                assert_eq!(net.pump(&mut o, now).close, []);
                now += STALLED_MS - 1;
            }
            assert_eq!(o.queued(1, 1), 0);
            let want: Vec<_> = pieces.into_iter().enumerate().map(|(i, p)| (u8::from(i == 0), i == 3, p)).collect();
            assert_eq!(net.frames(1), want, "{step}");
        }
    }

    /// The hub's PING and the answer to the client's go between frames, the
    /// answer first; one that is overtaken by the next is not sent.
    #[test]
    fn control_frames_wait_for_the_frame_being_sent() {
        let (mut o, mut net) = (two(), Net::default());
        text(&mut o, 1, Op::Text, false, &[b'a'; 1000]);
        text(&mut o, 1, Op::Continuation, true, b"end");
        text(&mut o, 1, Op::Ping, true, b"");
        net.room.insert(1, 500);
        net.pump(&mut o, 0);
        o.pong(1, b"one");
        o.pong(1, b"two");
        net.pump(&mut o, 1);
        assert_eq!(net.got[&1].len(), 500);
        net.room.insert(1, 5000);
        net.pump(&mut o, 2);
        let kinds: Vec<_> = net.frames(1).into_iter().map(|(op, _, p)| (op, p.len())).collect();
        assert_eq!(kinds, [(1, 1000), (10, 3), (0, 3), (9, 0)]);
        assert_eq!(net.frames(1)[1].2, b"two");
        assert_eq!((o.queued(1, 1), o.is_empty()), (0, true));
    }

    /// A CLOSE is the last frame, or is left out when it would land in the
    /// middle of one.
    #[test]
    fn a_close_never_lands_in_a_frame() {
        for (sent, whole) in [(0, true), (500, false)] {
            let (mut o, mut net) = (two(), Net::default());
            text(&mut o, 1, Op::Text, true, &[b'a'; 1000]);
            net.room.insert(1, sent);
            net.pump(&mut o, 0);
            net.room.insert(1, 5000);
            o.farewell(1, &1003u16.to_be_bytes(), &mut |fd, b| net.write(fd, b));
            if whole {
                assert_eq!(net.frames(1), [(8, true, vec![3, 235])]);
            } else {
                assert_eq!(net.got[&1].len(), 500);
            }
            assert_eq!((o.is_open(1, 1), o.is_empty()), (false, true));
            let len = net.got[&1].len();
            o.farewell(1, &[], &mut |fd, b| net.write(fd, b));
            net.pump(&mut o, 1);
            assert_eq!(net.got[&1].len(), len, "nothing after it");
        }
    }

    /// One client takes nothing: the other gets all of its own, and the
    /// stuck one is closed in the end.
    #[test]
    fn a_stuck_client_holds_up_nobody() {
        let (mut o, mut net) = (two(), Net::default());
        net.room.extend([(1, 100), (2, usize::MAX)]);
        for i in 0..40u8 {
            text(&mut o, 1, Op::Text, true, &[i; 300]);
            text(&mut o, 2, Op::Text, true, &[i; 300]);
        }
        let first = net.pump(&mut o, 0);
        assert!(first.more, "the thread has other work, too");
        while net.pump(&mut o, 0).more {}
        assert_eq!(net.frames(2).len(), 40);
        assert_eq!((o.queued(2, 1), net.got[&1].len()), (0, 100));
        assert_eq!(net.pump(&mut o, STALLED_MS - 1), Pumped::default());
        // It took some: the time starts again.
        net.room.insert(1, 10);
        assert_eq!(net.pump(&mut o, STALLED_MS), Pumped::default());
        assert_eq!(net.pump(&mut o, 2 * STALLED_MS - 1), Pumped::default());
        assert_eq!(net.pump(&mut o, 2 * STALLED_MS).close, [(1, true)]);
        assert!(!o.is_open(1, 1) && o.is_empty());
    }

    /// Whatever ends a connection drops what was queued for it, at once and
    /// with no other client connected.
    #[test]
    fn nothing_stays_queued_for_a_closed_client() {
        let r = Resources::NO_PSRAM;
        let end: [fn(&mut Outbox, &mut Net); 5] = [
            |o, _| o.close(1),
            |o, _| assert!(o.close_one(1, 1) && !o.close_one(1, 1)),
            |o, _| o.open(1, 2),
            |o, net| {
                net.broken.push(1);
                assert_eq!(net.pump(o, 0).close, [(1, false)]);
            },
            |o, _| {
                let r = Resources::NO_PSRAM;
                let p = vec![0; r.ws_client_bytes - 100];
                assert!(matches!(o.push(1, 1, Op::Text, true, p, &r, usize::MAX), Pushed::Behind(..)));
            },
        ];
        for end in end {
            let (mut o, mut net) = (Outbox::new(), Net::default());
            o.open(1, 1);
            assert_eq!(o.push(1, 1, Op::Text, true, vec![0; 1000], &r, usize::MAX), Pushed::Queued);
            net.room.insert(1, 10);
            net.pump(&mut o, 0);
            end(&mut o, &mut net);
            assert!(o.is_empty() && !o.is_open(1, 1) && o.queued(1, 1) == 0);
            assert_eq!(o.push(1, 1, Op::Text, true, vec![0; 10], &r, usize::MAX), Pushed::Gone);
            assert_eq!(net.got[&1].len(), 10);
        }
    }

    /// The budgets count a frame until all of it is sent, a long one apart.
    #[test]
    fn frames_count_until_they_are_whole() {
        let r = Resources::NO_PSRAM;
        let (mut o, mut net) = (two(), Net::default());
        let long = vec![0; r.ws_client_bytes + 1];
        let cost = long.len() + FRAME_OVERHEAD;
        assert_eq!(o.push(1, 1, Op::Text, true, long, &r, usize::MAX), Pushed::Queued);
        assert_eq!(o.push(1, 1, Op::Text, true, vec![0; 100], &r, usize::MAX), Pushed::Queued, "not behind");
        net.room.insert(1, cost - FRAME_OVERHEAD);
        net.pump(&mut o, 0);
        assert_eq!(o.queued(1, 1), cost + 100 + FRAME_OVERHEAD);
        net.room.insert(1, 1000);
        net.pump(&mut o, 0);
        assert_eq!(o.queued(1, 1), 0);
        // Low memory: nothing waits behind another frame.
        net.room.insert(1, 0);
        assert_eq!(o.push(1, 1, Op::Text, true, vec![0; 100], &r, 0), Pushed::Queued);
        assert_eq!(o.push(1, 1, Op::Text, true, vec![0; 100], &r, 0), Pushed::Behind(164, 164));
    }
}
