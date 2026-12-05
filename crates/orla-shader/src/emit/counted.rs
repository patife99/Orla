//! Loops that count to a number written in the code.
//!
//! The lowering leaves every loop after a cap per stage
//! (`lower::Lower::loop_cap`), because a loop whose end depends on data the
//! host does not have yet would otherwise run for seconds. A loop whose
//! counter starts at a constant, moves by a constant each pass and is
//! compared with a constant on its one back edge ends where the code says.
//! With `ORLA_COUNTED_LOOPS=1` such a loop keeps that count as its limit
//! where it is above the cap, up to [`COUNTED_MOST_PASSES`], and only when no
//! other loop encloses it or lies inside it. The counter stays, so the limit
//! is never below the cap and never above the bound.
//!
//! The shape that is recognised:
//!
//! - R1: the header has exactly one predecessor on a back edge, the latch
//!   (which may be the header itself).
//! - R2: the latch ends in a conditional branch, and exactly one of its two
//!   targets is the header.
//! - R3: that branch is `s_cbranch_scc1` or `s_cbranch_scc0`, and it reads
//!   the SCC value some compare wrote.
//! - R4: the compare is a 32-bit scalar compare of one scalar register with
//!   an inline integer, a literal or a 16-bit immediate.
//! - R5: the compared register is the loop's counter (a phi of the header)
//!   moved ahead by constant steps, in plain scalar adds, subtracts, `addk`
//!   and copies.
//! - R6: the counter's value on the back edge is the same phi moved by a
//!   constant step that is not zero, and every other way into the header
//!   gives one common constant.
//!
//! Scalar instructions and an SCC branch are the same for every lane of a
//! wave, so every lane makes the same passes.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::sync::OnceLock;

use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, Inst, Program, Reg, Value};

/// The most passes a loop's own count may raise its limit to; the compute
/// cap, which the host already runs.
pub const COUNTED_MOST_PASSES: u32 = 1 << 12;

/// How far a count is followed; a loop not ended by then is not counted.
pub(super) const FOLLOWED: u32 = 1 << 20;

/// Changes whenever this module changes which loops are raised or to what;
/// part of the shader cache key while the switch is on.
pub const COUNTED_REVISION: u32 = 1;

/// Plain copies followed from a value to what it copies.
const COPIES: usize = 8;
/// Constant steps followed from a value to the counter it moves.
const STEPS: usize = 64;

/// Whether loops that count to a number in the code keep that count
/// (`ORLA_COUNTED_LOOPS=1`). Part of the translation: the shader cache keys
/// on it.
pub fn counted_loops() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_COUNTED_LOOPS.get() {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switch_on(std::env::var_os("ORLA_COUNTED_LOOPS").as_deref()))
}

/// Only the exact value `1` turns the switch on.
pub(super) fn switch_on(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

#[cfg(test)]
thread_local! {
    /// The switch for one test thread, over the environment.
    pub(super) static TEST_COUNTED_LOOPS: Cell<Option<bool>> = const { Cell::new(None) };
}

/// What the lowering found in one program.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiteralLoops {
    /// The program's cap.
    pub cap: u32,
    /// Its loop headers.
    pub loops: u32,
    /// Those that count to a literal within `FOLLOWED`.
    pub counted: u32,
    /// Those whose limit is now their own count.
    pub raised: u32,
    /// Counted loops over the cap but left at it, because they are past
    /// [`COUNTED_MOST_PASSES`] or not alone in their nest.
    pub held: u32,
    /// The largest raised count.
    pub most: u32,
    /// The largest held count.
    pub held_most: u32,
}

thread_local! {
    static CENSUS: Cell<Option<LiteralLoops>> = const { Cell::new(None) };
}

/// Runs `f` and returns what the lowering found while it translated. A
/// second try of the same translation replaces the first one's numbers.
pub fn with_literal_loops<T>(f: impl FnOnce() -> T) -> (T, LiteralLoops) {
    let before = CENSUS.replace(Some(LiteralLoops::default()));
    let out = f();
    let found = CENSUS.replace(before).unwrap_or_default();
    (out, found)
}

/// Records `found` for the wrapper around the running translation, if any.
pub(super) fn note(found: LiteralLoops) {
    if CENSUS.get().is_some() {
        CENSUS.set(Some(found));
    }
}

/// A loop's limit: its own count where that is above the cap, else the cap.
pub(super) fn limit(cap: u32, own: Option<u32>) -> u32 {
    own.map_or(cap, |n| n.max(cap))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rel {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

/// A 32-bit scalar compare's relation, whether it is signed and whether it
/// takes a 16-bit immediate (`s_cmpk_*`).
pub(super) fn relation(name: &str) -> Option<(Rel, bool, bool)> {
    let (rest, immediate) = match name.strip_prefix("s_cmpk_") {
        Some(rest) => (rest, true),
        None => (name.strip_prefix("s_cmp_")?, false),
    };
    let (rel, kind) = rest.split_once('_')?;
    let signed = match kind {
        "i32" => true,
        "u32" => false,
        _ => return None,
    };
    let rel = match rel {
        "eq" => Rel::Eq,
        "lg" => Rel::Ne,
        "gt" => Rel::Gt,
        "ge" => Rel::Ge,
        "lt" => Rel::Lt,
        "le" => Rel::Le,
        _ => return None,
    };
    Some((rel, signed, immediate))
}

fn holds(rel: Rel, signed: bool, a: u32, b: u32) -> bool {
    let order = if signed {
        (a as i32).cmp(&(b as i32))
    } else {
        a.cmp(&b)
    };
    match rel {
        Rel::Eq => order.is_eq(),
        Rel::Ne => order.is_ne(),
        Rel::Gt => order.is_gt(),
        Rel::Ge => order.is_ge(),
        Rel::Lt => order.is_lt(),
        Rel::Le => order.is_le(),
    }
}

/// An inline integer or a literal. Floats and special sources are refused.
fn constant(op: Operand) -> Option<u32> {
    match op {
        Operand::Const(c @ 128..=208) => crate::resource::inline(c),
        Operand::Literal(n) => Some(n),
        _ => None,
    }
}

fn is_scalar(op: &Operand) -> bool {
    matches!(op, Operand::Scalar { dwords: 1, .. })
}

fn sign_extended(k: u16) -> u32 {
    k as i16 as i32 as u32
}

/// The one scalar register the instruction reads.
fn one_scalar(inst: &Inst) -> Option<Value> {
    match inst.reads.as_slice() {
        [(Reg::S(_), v)] => Some(*v),
        _ => None,
    }
}

/// A compare of one scalar with a constant: relation, signedness, bound and
/// the value tested.
fn compare(inst: &Inst) -> Option<(Rel, bool, u32, Value)> {
    let (rel, signed, immediate) = relation(inst.name())?;
    let Fields::Sop { src, imm, .. } = &inst.fields else {
        return None;
    };
    let bound = match (immediate, src.as_slice(), imm) {
        (true, [s], Some(k)) if is_scalar(s) => {
            if signed {
                sign_extended(*k)
            } else {
                u32::from(*k)
            }
        }
        (false, [s, k], _) if is_scalar(s) => constant(*k)?,
        _ => return None,
    };
    Some((rel, signed, bound, one_scalar(inst)?))
}

/// A scalar moved by a constant: the value it moves and the step.
fn stepped(inst: &Inst) -> Option<(Value, u32)> {
    let Fields::Sop { src, imm, .. } = &inst.fields else {
        return None;
    };
    let step = match (inst.name(), src.as_slice(), imm) {
        ("s_add_u32" | "s_add_i32", [s, k], _) if is_scalar(s) => constant(*k)?,
        ("s_add_u32" | "s_add_i32", [k, s], _) if is_scalar(s) => constant(*k)?,
        ("s_sub_u32" | "s_sub_i32", [s, k], _) if is_scalar(s) => constant(*k)?.wrapping_neg(),
        ("s_addk_i32", [], Some(k)) => sign_extended(*k),
        _ => return None,
    };
    (step != 0).then_some(())?;
    Some((one_scalar(inst)?, step))
}

/// Where each value is made, to follow copies and steps back.
struct Values<'a> {
    p: &'a Program,
    made: HashMap<Value, (usize, usize)>,
}

impl<'a> Values<'a> {
    fn new(p: &'a Program) -> Self {
        let mut made = HashMap::new();
        for (b, block) in p.blocks.iter().enumerate() {
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, v) in &inst.writes {
                    made.insert(v, (b, i));
                }
            }
        }
        Values { p, made }
    }

    fn inst(&self, v: Value) -> Option<&'a Inst> {
        let &(b, i) = self.made.get(&v)?;
        self.p.blocks.get(b)?.insts.get(i)
    }

    /// `v` after up to [`COPIES`] plain scalar copies are undone.
    fn source(&self, mut v: Value) -> Value {
        for _ in 0..COPIES {
            let Some(inst) = self.inst(v) else { break };
            let plain = inst.name() == "s_mov_b32"
                && matches!(&inst.fields, Fields::Sop { src, .. } if matches!(src.as_slice(), [s] if is_scalar(s)));
            match one_scalar(inst).filter(|_| plain) {
                Some(from) => v = from,
                None => break,
            }
        }
        v
    }

    /// The value `v` is a constant number of steps from, and that number.
    fn plus(&self, v: Value) -> (Value, u32) {
        let mut v = self.source(v);
        let mut total = 0u32;
        for _ in 0..STEPS {
            let Some((from, step)) = self.inst(v).and_then(stepped) else {
                break;
            };
            total = total.wrapping_add(step);
            v = self.source(from);
        }
        (v, total)
    }

    fn constant_of(&self, v: Value) -> Option<u32> {
        let v = self.source(v);
        let inst = self.inst(v)?;
        let Fields::Sop { src, imm, .. } = &inst.fields else {
            return None;
        };
        match (inst.name(), src.as_slice(), imm) {
            ("s_mov_b32", [k], _) => constant(*k),
            ("s_movk_i32", [], Some(k)) => Some(sign_extended(*k)),
            _ => None,
        }
    }

    /// The loop at `header`, if it has the shape R1 to R6.
    fn count(&self, header: usize, back: impl Fn(usize) -> bool) -> Option<Count> {
        let block = &self.p.blocks[header];
        let mut latches = block
            .preds
            .iter()
            .enumerate()
            .filter(|&(_, &q)| back(q));
        let (at, &latch) = latches.next()?;
        if latches.next().is_some() {
            return None;
        }
        let latch_block = &self.p.blocks[latch];
        let Exit::Branch { taken, not_taken } = latch_block.exit else {
            return None;
        };
        if (taken == header) == (not_taken == header) {
            return None;
        }
        let branch = latch_block.insts.last()?;
        let on_set = match branch.name() {
            "s_cbranch_scc1" => true,
            "s_cbranch_scc0" => false,
            _ => return None,
        };
        let stays = on_set == (taken == header);
        let scc = branch.read(Reg::Scc)?;
        let (rel, signed, bound, tested) = compare(self.inst(scc)?)?;
        let (join, ahead) = self.plus(tested);
        let phi = block.phis.iter().find(|phi| phi.value == join)?;
        if phi.args.len() != block.preds.len() {
            return None;
        }
        let mut start = None;
        let mut step = 0;
        for (i, &arg) in phi.args.iter().enumerate() {
            if i == at {
                let (from, by) = self.plus(arg);
                if from != join || by == 0 {
                    return None;
                }
                step = by;
            } else {
                let k = self.constant_of(arg)?;
                if *start.get_or_insert(k) != k {
                    return None;
                }
            }
        }
        Some(Count {
            start: start?,
            step,
            ahead,
            rel,
            signed,
            bound,
            stays,
        })
    }
}

/// A loop's counter: its first value, the step per pass, how far ahead of
/// the counter the compare looks, and the compare.
#[derive(Clone, Copy, Debug)]
pub(super) struct Count {
    pub(super) start: u32,
    pub(super) step: u32,
    pub(super) ahead: u32,
    pub(super) rel: Rel,
    pub(super) signed: bool,
    pub(super) bound: u32,
    /// Whether the compare holding makes the loop go on.
    pub(super) stays: bool,
}

/// The passes the loop makes before the compare ends it, if within
/// `followed`.
pub(super) fn passes_of(c: Count, followed: u32) -> Option<u32> {
    let mut value = c.start;
    for n in 1..=followed {
        if holds(c.rel, c.signed, value.wrapping_add(c.ahead), c.bound) != c.stays {
            return Some(n);
        }
        value = value.wrapping_add(c.step);
    }
    None
}

/// The blocks of the loop at `header`: the header and what reaches its
/// latches without passing it.
fn body(
    p: &Program,
    header: usize,
    back: impl Fn(usize) -> bool,
    reached: &impl Fn(usize) -> bool,
) -> HashSet<usize> {
    let mut set = HashSet::from([header]);
    let mut stack: Vec<usize> = p.blocks[header]
        .preds
        .iter()
        .copied()
        .filter(|&q| back(q))
        .collect();
    while let Some(b) = stack.pop() {
        if reached(b) && set.insert(b) {
            stack.extend(p.blocks[b].preds.iter().copied());
        }
    }
    set
}

/// The loops among `headers` whose own count raises their limit above `cap`,
/// by header block, and what was found. `back(header, pred)` tells a back
/// edge; `reached(block)` whether the lowering reaches the block.
pub(super) fn own_counts(
    p: &Program,
    headers: &[usize],
    back: impl Fn(usize, usize) -> bool,
    reached: impl Fn(usize) -> bool,
    cap: u32,
) -> (HashMap<usize, u32>, LiteralLoops) {
    let values = Values::new(p);
    let bodies: Vec<HashSet<usize>> = headers
        .iter()
        .map(|&h| body(p, h, |q| back(h, q), &reached))
        .collect();
    let alone = |i: usize| {
        (0..headers.len()).all(|j| {
            j == i || (!bodies[i].contains(&headers[j]) && !bodies[j].contains(&headers[i]))
        })
    };
    let mut found = LiteralLoops {
        cap,
        loops: u32::try_from(headers.len()).unwrap_or(u32::MAX),
        ..LiteralLoops::default()
    };
    let mut own = HashMap::new();
    for (i, &h) in headers.iter().enumerate() {
        let Some(n) = values
            .count(h, |q| back(h, q))
            .and_then(|c| passes_of(c, FOLLOWED))
        else {
            continue;
        };
        found.counted += 1;
        if n <= cap {
            continue;
        }
        if n > COUNTED_MOST_PASSES || !alone(i) {
            found.held += 1;
            found.held_most = found.held_most.max(n);
            continue;
        }
        found.raised += 1;
        found.most = found.most.max(n);
        own.insert(h, n);
    }
    (own, found)
}
