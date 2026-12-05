//! The counting and the text of one window. Nothing here calls Windows:
//! the caller says how an address resolves, so made-up stacks can be fed.
//!
//! A sample is one thread at one round with at least one frame; frame 0 is
//! the innermost. Numbers in hex have no prefix.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What was counted: `(thread, phase, frames)` and how many times.
pub(super) type Counts = HashMap<(u32, u32, Vec<u64>), u64>;

/// An address placed in a module.
pub(super) struct Located {
    /// The module's index, if the address is in one.
    pub(super) module: Option<u32>,
    /// The address as an offset into its module (0 when none).
    pub(super) rva: u64,
    /// The unwind table's function covering it, as rvas `(begin, end)`.
    pub(super) function: Option<(u64, u64)>,
    /// Whether the module is the one this code is in.
    pub(super) ours: bool,
}

/// A module seen in some frame.
pub(super) struct Module {
    pub(super) index: u32,
    pub(super) base: u64,
    pub(super) name: String,
}

/// How the caller places addresses. Module 0 is the title image.
pub(super) trait Resolver {
    fn locate(&mut self, address: u64) -> Located;
    /// Whether the two bytes before `address` are a `syscall`.
    fn follows_syscall(&mut self, address: u64) -> bool;
    /// The modules seen by `locate` so far, by index.
    fn modules(&self) -> Vec<Module>;
}

/// What the window itself says.
pub(super) struct Meta {
    pub(super) number: u32,
    pub(super) from_ms: u64,
    pub(super) to_ms: u64,
    pub(super) rounds: u64,
    pub(super) every_ms: u64,
    pub(super) rescues: u32,
    /// The title image: base, size, file name.
    pub(super) title: (u64, u64, String),
    /// Rounds by phase.
    pub(super) phases: BTreeMap<u32, u64>,
    pub(super) threads: HashMap<u32, ThreadMeta>,
}

/// A thread's own facts, for its line.
#[derive(Default)]
pub(super) struct ThreadMeta {
    pub(super) user_ms: u64,
    pub(super) kernel_ms: u64,
    /// The address it started at (0 when unknown).
    pub(super) start: u64,
    pub(super) name: String,
}

/// The two files of a window, and what they total.
pub(super) struct Report {
    pub(super) summary: String,
    pub(super) stacks: String,
    pub(super) samples: u64,
    /// Samples by where: title, ours, syscall, other.
    pub(super) by_where: [u64; 4],
}

/// How many of each list the summary keeps.
const SELF_TOP: usize = 80;
const INSIDE_OF: usize = 24;
const INSIDE_EACH: usize = 12;
const CALLER_EACH: usize = 6;
const UNDER_TOP: usize = 80;
const CALLS_TOP: usize = 80;
const LEAF_TOP: usize = 80;
const SYSCALL_TOP: usize = 40;
/// How many frames of a stack the stacks file keeps.
const STACK_FRAMES: usize = 24;
/// The size of the bucket an address without unwind data falls in.
const BUCKET: u64 = 0x40;
/// What a sample is, by its frame 0, in the order the summary lists them.
const WHERE: [&str; 4] = ["title", "ours", "syscall", "other"];
const TITLE: usize = 0;
const OURS: usize = 1;
const SYSCALL: usize = 2;
const OTHER: usize = 3;

/// A place that may have no module: the module's index and an offset or
/// function start in it, or no module and an address. Orders without
/// module first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Site(Option<u32>, u64);

impl Site {
    fn text(self) -> String {
        match self.0 {
            Some(module) => format!("{module}:{:x}", self.1),
            None => format!("-:{:x}", self.1),
        }
    }
}

/// One frame placed.
struct Frame {
    address: u64,
    module: Option<u32>,
    /// The address as an offset into its module.
    rva: u64,
    /// The function covering it as rvas: the unwind table's, or the
    /// 64-byte bucket of a module's code that has none. None without module.
    function: Option<(u64, u64)>,
    ours: bool,
}

impl Frame {
    fn in_title(&self) -> bool {
        self.module == Some(0)
    }

    /// The frame as the stacks file says it.
    fn text(&self) -> String {
        Site(
            self.module,
            if self.module.is_some() {
                self.rva
            } else {
                self.address
            },
        )
        .text()
    }
}

/// Places frame `i` of a stack. A return address may be the first byte of the
/// function after the caller, so frames from 1 up are looked up one byte back
/// (and keep their own offset).
fn frame(resolver: &mut dyn Resolver, i: usize, address: u64) -> Frame {
    let back = u64::from(i > 0);
    let at = address.wrapping_sub(back);
    let placed = resolver.locate(at);
    let function = placed.module.map(|_| {
        placed.function.unwrap_or_else(|| {
            let begin = placed.rva & !(BUCKET - 1);
            (begin, begin + BUCKET)
        })
    });
    let rva = if placed.module.is_some() {
        placed.rva + back
    } else {
        0
    };
    Frame {
        address,
        module: placed.module,
        rva,
        function,
        ours: placed.ours,
    }
}

/// The best `n` of a count, by samples and then by key.
fn top<K: Ord + Clone>(counted: &HashMap<K, u64>, n: usize) -> Vec<(K, u64)> {
    let mut all: Vec<(K, u64)> = counted.iter().map(|(k, &v)| (k.clone(), v)).collect();
    all.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(n);
    all
}

fn bump<K: std::hash::Hash + Eq>(counted: &mut HashMap<K, u64>, key: K, n: u64) {
    *counted.entry(key).or_default() += n;
}

/// A thread's samples, by where.
#[derive(Default)]
struct ThreadTally {
    samples: u64,
    by_where: [u64; 4],
}

/// Everything the summary counts.
#[derive(Default)]
struct Tally {
    samples: u64,
    by_where: [u64; 4],
    threads: HashMap<u32, ThreadTally>,
    /// Title functions by samples whose frame 0 is in them, and by which threads.
    own: HashMap<(u64, u64), u64>,
    own_threads: HashMap<(u64, u64), BTreeSet<u32>>,
    /// For each of them: frame-0 offsets, and the title functions of frame 1.
    inside: HashMap<(u64, u64), HashMap<u64, u64>>,
    callers: HashMap<(u64, u64), HashMap<u64, u64>>,
    /// Title functions in any frame, once per sample.
    under: HashMap<(u64, u64), u64>,
    /// Innermost title function and what it calls, for samples outside the title.
    calls: HashMap<(u64, Site), u64>,
    leaf: HashMap<Site, u64>,
    syscalls: HashMap<Site, u64>,
}

impl Tally {
    fn add(&mut self, thread: u32, count: u64, frames: &[Frame], after_syscall: bool) {
        let Some(first) = frames.first() else { return };
        let kind = if after_syscall {
            SYSCALL
        } else if first.in_title() {
            TITLE
        } else if first.ours {
            OURS
        } else {
            OTHER
        };
        self.samples += count;
        self.by_where[kind] += count;
        let t = self.threads.entry(thread).or_default();
        t.samples += count;
        t.by_where[kind] += count;
        if kind == TITLE {
            self.add_own(thread, count, frames);
        }
        let mut seen = BTreeSet::new();
        seen.extend(
            frames
                .iter()
                .filter(|f| f.in_title())
                .filter_map(|f| f.function),
        );
        for function in seen {
            bump(&mut self.under, function, count);
        }
        if !first.in_title() {
            self.add_call(count, frames);
        }
        match kind {
            SYSCALL => bump(
                &mut self.syscalls,
                Site(
                    first.module,
                    if first.module.is_some() {
                        first.rva
                    } else {
                        first.address
                    },
                ),
                count,
            ),
            OURS | OTHER => {
                let site = match (first.module, first.function) {
                    (Some(_), Some((begin, _))) => Site(first.module, begin),
                    _ => Site(None, first.address & !(BUCKET - 1)),
                };
                bump(&mut self.leaf, site, count);
            }
            _ => {}
        }
    }

    /// A sample whose frame 0 is in the title.
    fn add_own(&mut self, thread: u32, count: u64, frames: &[Frame]) {
        let Some(first) = frames.first() else { return };
        let Some(function) = first.function else {
            return;
        };
        bump(&mut self.own, function, count);
        self.own_threads.entry(function).or_default().insert(thread);
        bump(self.inside.entry(function).or_default(), first.rva, count);
        let caller = frames
            .get(1)
            .filter(|f| f.in_title())
            .and_then(|f| f.function);
        if let Some((begin, _)) = caller {
            bump(self.callers.entry(function).or_default(), begin, count);
        }
    }

    /// A sample whose frame 0 is not in the title, with some frame that is.
    fn add_call(&mut self, count: u64, frames: &[Frame]) {
        let Some(j) = frames.iter().position(Frame::in_title).filter(|&j| j >= 1) else {
            return;
        };
        let (Some((begin, _)), Some(callee)) = (frames[j].function, frames.get(j - 1)) else {
            return;
        };
        let site = match callee.function {
            Some((at, _)) if callee.module.is_some() => Site(callee.module, at),
            _ => Site(None, callee.address),
        };
        bump(&mut self.calls, (begin, site), count);
    }
}

/// The summary file.
fn summary(
    meta: &Meta,
    tally: &Tally,
    modules: &[Module],
    starts: &HashMap<u32, String>,
) -> String {
    let mut out = String::from("hot 1\n");
    out.push_str(&format!(
        "window {} {} {} {} {} {} {}\n",
        meta.number,
        meta.from_ms,
        meta.to_ms,
        meta.rounds,
        meta.every_ms,
        tally.samples,
        meta.rescues
    ));
    out.push_str(&format!(
        "title {:x} {:x} {}\n",
        meta.title.0, meta.title.1, meta.title.2
    ));
    for (phase, rounds) in &meta.phases {
        out.push_str(&format!("phase {phase} {rounds}\n"));
    }
    push_modules(&mut out, modules);
    for (name, n) in WHERE.iter().zip(tally.by_where) {
        out.push_str(&format!("where {name} {n}\n"));
    }
    push_threads(&mut out, meta, tally, starts);
    push_own(&mut out, tally);
    for ((begin, end), n) in top(&tally.under, UNDER_TOP) {
        out.push_str(&format!("under {n} {begin:x} {end:x}\n"));
    }
    for ((begin, callee), n) in top(&tally.calls, CALLS_TOP) {
        out.push_str(&format!("calls {n} {begin:x} {}\n", callee.text()));
    }
    for (site, n) in top(&tally.leaf, LEAF_TOP) {
        out.push_str(&format!("leaf {n} {}\n", site.text()));
    }
    for (site, n) in top(&tally.syscalls, SYSCALL_TOP) {
        out.push_str(&format!("syscall {n} {}\n", site.text()));
    }
    out
}

fn push_modules(out: &mut String, modules: &[Module]) {
    for m in modules {
        out.push_str(&format!("module {} {:x} {}\n", m.index, m.base, m.name));
    }
}

fn push_threads(out: &mut String, meta: &Meta, tally: &Tally, starts: &HashMap<u32, String>) {
    let mut order: Vec<(&u32, &ThreadTally)> = tally.threads.iter().collect();
    order.sort_unstable_by(|a, b| b.1.samples.cmp(&a.1.samples).then(a.0.cmp(b.0)));
    let nobody = ThreadMeta::default();
    for (id, t) in order {
        let m = meta.threads.get(id).unwrap_or(&nobody);
        let start = starts.get(id).map_or("-", String::as_str);
        let name = if m.name.is_empty() { "-" } else { m.name.as_str() };
        let [title, ours, syscall, other] = t.by_where;
        out.push_str(&format!(
            "thread {id} {} {} {} {title} {ours} {syscall} {other} {start} {name}\n",
            t.samples, m.user_ms, m.kernel_ms
        ));
    }
}

/// `self`, then the `inside` and `caller` lines of the best of them.
fn push_own(out: &mut String, tally: &Tally) {
    let best = top(&tally.own, SELF_TOP);
    for (function, n) in &best {
        let threads = tally.own_threads.get(function).map_or(0, BTreeSet::len);
        out.push_str(&format!(
            "self {n} {:x} {:x} {threads}\n",
            function.0, function.1
        ));
    }
    for (function, _) in best.iter().take(INSIDE_OF) {
        for (rva, n) in tally
            .inside
            .get(function)
            .map_or_else(Vec::new, |m| top(m, INSIDE_EACH))
        {
            out.push_str(&format!("inside {:x} {rva:x} {n}\n", function.0));
        }
    }
    for (function, _) in best.iter().take(INSIDE_OF) {
        for (caller, n) in tally
            .callers
            .get(function)
            .map_or_else(Vec::new, |m| top(m, CALLER_EACH))
        {
            out.push_str(&format!("caller {:x} {caller:x} {n}\n", function.0));
        }
    }
}

/// The stacks file: every counted stack, the most counted first.
fn stacks_file(mut stacks: Vec<(u64, u32, u32, String)>, modules: &[Module]) -> String {
    stacks.sort_unstable_by(|a, b| {
        Reverse(a.0)
            .cmp(&Reverse(b.0))
            .then_with(|| (a.1, a.2, &a.3).cmp(&(b.1, b.2, &b.3)))
    });
    let mut out = String::from("stacks 1\n");
    push_modules(&mut out, modules);
    for (count, thread, phase, text) in stacks {
        out.push_str(&format!("stack {thread} {phase} {count} {text}\n"));
    }
    out
}

/// Where each sampled thread started, as `<module>:<rva>` (the same form as a
/// frame) or `-` when unknown. Placed after every frame, so the modules the
/// frames name keep their numbers.
fn start_sites(meta: &Meta, tally: &Tally, resolver: &mut dyn Resolver) -> HashMap<u32, String> {
    let mut ids: Vec<u32> = tally.threads.keys().copied().collect();
    ids.sort_unstable();
    let mut starts = HashMap::new();
    for id in ids {
        let Some(address) = meta.threads.get(&id).map(|m| m.start).filter(|&a| a != 0) else {
            continue;
        };
        let placed = resolver.locate(address);
        let rva = if placed.module.is_some() { placed.rva } else { address };
        starts.insert(id, Site(placed.module, rva).text());
    }
    starts
}

/// Counts a window's stacks and writes its two files' text. Stacks are
/// taken in order of their key, so the modules are numbered the same
/// whatever order they were counted in.
pub(super) fn render(meta: &Meta, counts: &Counts, resolver: &mut dyn Resolver) -> Report {
    let mut entries: Vec<(&(u32, u32, Vec<u64>), u64)> = counts
        .iter()
        .filter(|(k, n)| **n > 0 && !k.2.is_empty())
        .map(|(k, n)| (k, *n))
        .collect();
    entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
    let mut tally = Tally::default();
    let mut stacks = Vec::new();
    for (&(thread, phase, ref addresses), count) in entries {
        let frames: Vec<Frame> = addresses
            .iter()
            .enumerate()
            .map(|(i, &a)| frame(resolver, i, a))
            .collect();
        let after_syscall = addresses
            .first()
            .is_some_and(|&a| resolver.follows_syscall(a));
        tally.add(thread, count, &frames, after_syscall);
        let text: Vec<String> = frames.iter().take(STACK_FRAMES).map(Frame::text).collect();
        stacks.push((count, thread, phase, text.join(";")));
    }
    let starts = start_sites(meta, &tally, resolver);
    let modules = resolver.modules();
    Report {
        summary: summary(meta, &tally, &modules, &starts),
        stacks: stacks_file(stacks, &modules),
        samples: tally.samples,
        by_where: tally.by_where,
    }
}

#[cfg(test)]
mod tests;
