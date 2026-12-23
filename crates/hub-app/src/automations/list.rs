//! `automations/list` and `automations/traces` as the client takes them: one
//! rule (or trace) at a time, from the text it is kept as.
//!
//! A rule of 460 bytes is a tree of some nine B-tree nodes, 4 KB on the
//! ESP32, and twice that while a reply is made of it: ten rules took 95 KB,
//! and Home Assistant asks for the list whenever it connects.

use super::*;

/// What is left of a list to send.
#[derive(Debug)]
pub struct ListStream {
    items: Items,
    /// The items taken from [`Self::items`].
    at: usize,
    /// No item was written yet.
    first: bool,
    /// The text after the last item; empty once it was taken.
    tail: &'static str,
    /// Text made and not sent, from [`Self::taken`].
    pending: String,
    taken: usize,
}

/// Those there were when it began: an item gone meanwhile is left out (its
/// event follows), a new one is not told twice.
#[derive(Debug)]
enum Items {
    Rules(Vec<String>),
    Traces(Vec<u32>),
}

impl ListStream {
    /// The result of request `id`: `automations/list`.
    pub(super) fn rules(a: &Automations, id: u64, clk: &Clock) -> Self {
        let local = clk.local().map_or("null".into(), |t| format!("\"{}\"", t.text()));
        let head = format!("{{\"time_synced\":{},\"local_time\":{local},\"rules\":[", clk.wall_s.is_some());
        Self::new(id, &head, Items::Rules(a.rules.keys().cloned().collect()), "]}}")
    }

    /// The result of request `id`: `automations/traces` of rule `rule`, or
    /// of all, the newest first.
    pub(super) fn traces(a: &Automations, id: u64, rule: Option<&str>, limit: usize) -> Self {
        let of = a.traces.iter().rev().filter(|t| rule.is_none_or(|r| t.rule == r));
        Self::new(id, "[", Items::Traces(of.take(limit).map(|t| t.run).collect()), "]}")
    }

    fn new(id: u64, head: &str, items: Items, tail: &'static str) -> Self {
        let pending = format!("{{\"type\":\"result\",\"id\":{id},\"success\":true,\"result\":{head}");
        Self { items, at: 0, first: true, tail, pending, taken: 0 }
    }

    /// The result of request `id`: `value`, JSON text.
    fn whole(id: u64, value: &str) -> Self {
        let mut s = Self::new(id, value, Items::Traces(Vec::new()), "");
        s.pending.push('}');
        s
    }

    /// Bytes it holds while it waits to be sent.
    pub fn held_bytes(&self) -> usize {
        size_of::<Self>()
            + self.pending.capacity()
            + match &self.items {
                Items::Rules(v) => v.capacity() * size_of::<String>() + v.iter().map(String::capacity).sum::<usize>(),
                Items::Traces(v) => v.capacity() * size_of::<u32>(),
            }
    }

    /// The next text to send; `false`: there is none.
    fn refill(&mut self, a: &Automations, clk: &Clock) -> bool {
        self.taken = 0;
        self.pending = String::new();
        loop {
            let item = match &self.items {
                Items::Rules(ids) => ids.get(self.at).map(|id| a.view_text(id, clk)),
                Items::Traces(runs) => runs.get(self.at).map(|run| a.traces.iter().find(|t| t.run == *run).map(Trace::text)),
            };
            let Some(item) = item else {
                self.pending = std::mem::take(&mut self.tail).to_string();
                return !self.pending.is_empty();
            };
            self.at += 1;
            if let Some(mut text) = item {
                if !std::mem::take(&mut self.first) {
                    text.insert(0, ',');
                }
                self.pending = text;
                return true;
            }
        }
    }

    /// The next piece, at most `size` bytes (at least one character), and
    /// whether it is the last; `None` once the last was taken.
    pub fn next_piece(&mut self, a: &Automations, clk: &Clock, size: usize) -> Option<(String, bool)> {
        let size = size.max(4);
        let mut out = String::new();
        while out.len() < size {
            if self.taken == self.pending.len() && !self.refill(a, clk) {
                break;
            }
            let rest = &self.pending[self.taken..];
            let n = rest.floor_char_boundary(size - out.len());
            if n == 0 {
                break;
            }
            if out.is_empty() {
                out.reserve_exact(size.min(16 * 1024));
            }
            out.push_str(&rest[..n]);
            self.taken += n;
        }
        let last = self.tail.is_empty() && self.taken == self.pending.len();
        (!out.is_empty()).then_some((out, last))
    }
}

/// `text`, a JSON object, with more members.
struct Object(String);

impl Object {
    fn of(mut text: String) -> Self {
        text.pop();
        Self(text)
    }

    /// Member `key`, its value as JSON text.
    fn put(&mut self, key: &str, value: impl std::fmt::Display) {
        use std::fmt::Write;
        let comma = if self.0.len() > 1 { "," } else { "" };
        let _ = write!(self.0, "{comma}\"{key}\":{value}");
    }

    fn end(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

impl Automations {
    /// The result of request `req`: rule `id`; `None`: no such rule.
    pub(super) fn rule_reply(&self, req: u64, id: &str, clk: &Clock) -> Option<Reply> {
        Some(Reply::Stream(ListStream::whole(req, &self.view_text(id, clk)?)))
    }

    /// [`Self::view`] as text, without making a tree of the rule; `None`: no
    /// such rule.
    pub(super) fn view_text(&self, id: &str, clk: &Clock) -> Option<String> {
        let r = self.rules.get(id)?;
        let mut text = String::with_capacity(r.src.len() + 192);
        text.push_str(&r.src);
        let mut o = Object::of(text);
        self.runtime(r, clk, &mut |k, v| o.put(k, v));
        Some(o.end())
    }
}

impl Trace {
    /// [`Self::json`] as text.
    fn text(&self) -> String {
        let len = self.trigger.len() + self.conditions.len() + self.actions.iter().map(|(_, a)| a.len() + 1).sum::<usize>();
        let mut o = Object::of(String::with_capacity(len + 256) + "{}");
        o.put("run", self.run);
        o.put("automation", J::from(self.rule.as_str()));
        o.put("time", J::from(ts(self.time)));
        o.put("trigger", &self.trigger);
        o.put("chain", J::from(self.chain.clone()));
        o.put("conditions", &self.conditions);
        o.put("actions", "[");
        for (i, (_, a)) in self.actions.iter().enumerate() {
            if i > 0 {
                o.0.push(',');
            }
            o.0.push_str(a);
        }
        o.0.push(']');
        o.put("result", J::from(self.result));
        o.put("count", self.count);
        o.end()
    }
}
