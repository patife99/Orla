//! A list of pipelines for another computer: pipeline keys, shader container
//! hashes and fixed-function state descriptors, never shader bytes or
//! compiled caches.
//!
//! File layout (little endian):
//! `magic[8] | version u16 | reserved u16 | entries u32 | body_len u64 |
//! body_blake3[32] | game[32] | packed_len u64 | zlib stream`.
//! The inflated body is the entries sorted by key, each one
//! `flags u8 | record_len u32 | record`, the record being the
//! `known-pipelines.bin` record byte for byte. The whole file is checked
//! before anything is used: one bad byte refuses all of it.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use super::journal::Journal;
use super::super::host::{QUADS, RECTANGLES};
use super::{GraphicsState, STAGES, WARM_BAD_FILE, is_hex, recipes};

/// File extension of a pipeline list.
pub const EXTENSION: &str = "orlalist";
/// Keys of the imported lists' used pipelines, read by the warm-up only.
pub const IMPORTED_USED_FILE: &str = "imported-used.txt";

const MAGIC: [u8; 8] = *b"ORLAPIPE";
const VERSION: u16 = 1;
/// Bytes before the zlib stream.
pub const HEADER_LEN: usize = 96;
/// Largest list file.
pub const MAX_FILE: u64 = 64 << 20;
const MAX_BODY: u64 = 256 << 20;
/// Most pipelines in one list. The title's own catalogue is on the order of
/// one hundred thousand recipes, so this leaves room and no more. An export
/// of a catalogue with more live recipes than this is refused as too large
/// (use the used-only export), never cut short, so a list written here is
/// always one an import takes.
const MAX_ENTRIES: u32 = 262_144;
/// Deflate never inflates more than this many bytes per packed byte.
const MAX_INFLATE_RATIO: u64 = 1032;
/// Smallest record: key, one stage, graphics flag 0.
const MIN_RECORD: usize = 51;
const MAX_RECORD: usize = 4096;
const MAX_STAGES: usize = 3;
const MAX_INPUTS: usize = 32;
const MAX_NAME: usize = 64;
/// Highest DXGI format number accepted.
const MAX_FORMAT: u32 = 191;
const IMPORTED_USED_MAX: usize = 100_000;
/// Containers waiting to be written, at most, before a write.
const FLUSH_AT: usize = 32 << 20;

const VERTEX: u8 = 0;
const PIXEL: u8 = 1;
const GEOMETRY: u8 = 4;
const COMPUTE: u8 = 5;
const MESH: u8 = 7;

/// Why a list was refused.
#[derive(Debug)]
pub enum ListError {
    Invalid(&'static str),
    Version(u16),
    TooLarge,
    Empty,
    Io(io::Error),
}

impl ListError {
    /// The code Aurora shows the player.
    pub fn code(&self) -> &'static str {
        match self {
            ListError::Invalid(_) => "list_invalid",
            ListError::Version(_) => "list_version",
            ListError::TooLarge => "list_too_large",
            ListError::Empty => "list_empty",
            ListError::Io(_) => "list_io",
        }
    }
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListError::Invalid(why) => write!(f, "not a valid pipeline list: {why}"),
            ListError::Version(v) => write!(f, "pipeline list version {v} is newer than this build reads"),
            ListError::TooLarge => f.write_str("pipeline list is larger than allowed"),
            ListError::Empty => f.write_str("no pipelines to put in a list"),
            ListError::Io(error) => write!(f, "pipeline list input or output failed: {error}"),
        }
    }
}

impl std::error::Error for ListError {}

impl From<io::Error> for ListError {
    fn from(error: io::Error) -> Self {
        ListError::Io(error)
    }
}

/// The fixed part of a list file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub entries: u32,
    pub body_len: u64,
    pub body_hash: [u8; 32],
    /// Blake3 of the game executable the list was made with, zeros if unknown.
    pub game: [u8; 32],
    pub packed_len: u64,
}

/// One pipeline of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    key: [u8; 16],
    used: bool,
    record: Vec<u8>,
    stages: Vec<(u8, [u8; 32])>,
}

impl Entry {
    pub fn key(&self) -> &[u8; 16] {
        &self.key
    }

    /// Whether a session of the exporting machine used the pipeline.
    pub fn used(&self) -> bool {
        self.used
    }

    pub fn record(&self) -> &[u8] {
        &self.record
    }

    /// The stage number and container hash of each shader.
    pub fn stages(&self) -> &[(u8, [u8; 32])] {
        &self.stages
    }
}

#[derive(Debug)]
pub struct List {
    pub header: Header,
    pub entries: Vec<Entry>,
}

fn le_u16(b: &[u8]) -> u16 {
    u16::from_le_bytes(b.try_into().expect("two bytes"))
}

fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b.try_into().expect("four bytes"))
}

fn le_u64(b: &[u8]) -> u64 {
    u64::from_le_bytes(b.try_into().expect("eight bytes"))
}

/// Reads and checks the header of `bytes`.
pub fn read_header(bytes: &[u8]) -> Result<Header, ListError> {
    let Some(head) = bytes.first_chunk::<HEADER_LEN>() else {
        return Err(ListError::Invalid("short header"));
    };
    if head[..8] != MAGIC {
        return Err(ListError::Invalid("wrong magic"));
    }
    match le_u16(&head[8..10]) {
        0 => return Err(ListError::Invalid("version zero")),
        VERSION => {}
        newer => return Err(ListError::Version(newer)),
    }
    if le_u16(&head[10..12]) != 0 {
        return Err(ListError::Invalid("reserved field is not zero"));
    }
    let header = Header {
        entries: le_u32(&head[12..16]),
        body_len: le_u64(&head[16..24]),
        body_hash: head[24..56].try_into().expect("32 bytes"),
        game: head[56..88].try_into().expect("32 bytes"),
        packed_len: le_u64(&head[88..96]),
    };
    check_sizes(&header)?;
    Ok(header)
}

fn check_sizes(h: &Header) -> Result<(), ListError> {
    if h.entries == 0 {
        return Err(ListError::Invalid("no entries"));
    }
    if h.entries > MAX_ENTRIES || h.body_len > MAX_BODY || h.packed_len > MAX_FILE - HEADER_LEN as u64 {
        return Err(ListError::TooLarge);
    }
    let entries = u64::from(h.entries);
    let least = entries * (5 + MIN_RECORD) as u64;
    let most = entries * (5 + MAX_RECORD) as u64;
    if h.body_len < least || h.body_len > most {
        return Err(ListError::Invalid("body length does not fit the entry count"));
    }
    if h.body_len > h.packed_len.saturating_mul(MAX_INFLATE_RATIO).saturating_add(64) {
        return Err(ListError::Invalid("body length is more than the packed stream can hold"));
    }
    Ok(())
}

/// Reads a whole list; any fault refuses all of it.
pub fn read_list(bytes: &[u8]) -> Result<List, ListError> {
    if bytes.len() as u64 > MAX_FILE {
        return Err(ListError::TooLarge);
    }
    let header = read_header(bytes)?;
    let packed = &bytes[HEADER_LEN..];
    if header.packed_len != packed.len() as u64 {
        return Err(ListError::Invalid("packed length does not match the file"));
    }
    let body = inflate_exact(packed, header.body_len as usize)?;
    if *blake3::hash(&body).as_bytes() != header.body_hash {
        return Err(ListError::Invalid("body hash mismatch"));
    }
    let entries = parse_entries(&body, header.entries)?;
    Ok(List { header, entries })
}

/// Inflates `packed` into exactly `len` bytes using exactly all of `packed`.
fn inflate_exact(packed: &[u8], len: usize) -> Result<Vec<u8>, ListError> {
    use zlib_rs::{Inflate, InflateFlush, Status};
    const BAD: ListError = ListError::Invalid("corrupt compressed body");
    let mut state = Inflate::new(true, 15);
    let mut out = vec![0u8; len];
    let (mut in_pos, mut out_pos) = (0usize, 0usize);
    loop {
        let status = state
            .decompress(&packed[in_pos..], &mut out[out_pos..], InflateFlush::NoFlush)
            .map_err(|_| BAD)?;
        let (next_in, next_out) = (state.total_in() as usize, state.total_out() as usize);
        match status {
            Status::StreamEnd if next_out == len && next_in == packed.len() => return Ok(out),
            Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            _ => return Err(BAD),
        }
    }
}

fn parse_entries(body: &[u8], expected: u32) -> Result<Vec<Entry>, ListError> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let Some(head) = body[at..].first_chunk::<5>() else {
            return Err(ListError::Invalid("truncated entry"));
        };
        if head[0] > 1 {
            return Err(ListError::Invalid("unknown entry flags"));
        }
        let start = at + 5;
        let end = start.saturating_add(le_u32(&head[1..]) as usize);
        let record = body.get(start..end).ok_or(ListError::Invalid("record runs past the body"))?;
        let (key, stages, _) = check_record(record)?;
        if entries.last().is_some_and(|last| last.key >= key) {
            return Err(ListError::Invalid("keys are not strictly ascending"));
        }
        if entries.len() >= expected as usize {
            return Err(ListError::Invalid("more entries than declared"));
        }
        entries.push(Entry { key, used: head[0] == 1, record: record.to_vec(), stages });
        at = end;
    }
    if entries.len() != expected as usize {
        return Err(ListError::Invalid("fewer entries than declared"));
    }
    Ok(entries)
}

type Checked = ([u8; 16], Vec<(u8, [u8; 32])>, Option<GraphicsState>);

/// Checks one recipe record: the stages can be built, the state is exactly
/// what the engine writes and in range, and the key is the one its contents
/// make.
fn check_record(record: &[u8]) -> Result<Checked, ListError> {
    if !(MIN_RECORD..=MAX_RECORD).contains(&record.len()) {
        return Err(ListError::Invalid("record length out of range"));
    }
    let key: [u8; 16] = record[..16].try_into().expect("16 bytes");
    let (stages, rest) = read_stages(&record[16..])?;
    check_stage_set(&stages)?;
    let (&flag, tail) = rest.split_first().ok_or(ListError::Invalid("missing graphics flag"))?;
    let state = match flag {
        0 if tail.is_empty() => None,
        0 => return Err(ListError::Invalid("bytes after a record without state")),
        1 if stages[0].0 == COMPUTE => return Err(ListError::Invalid("compute shaders take no state")),
        1 => Some(read_state(tail)?),
        _ => return Err(ListError::Invalid("unknown graphics flag")),
    };
    if recompute_key(&stages, state.as_ref()) != key_hex(&key) {
        return Err(ListError::Invalid("key does not match the contents"));
    }
    Ok((key, stages, state))
}

type Stages = Vec<(u8, [u8; 32])>;

fn read_stages(bytes: &[u8]) -> Result<(Stages, &[u8]), ListError> {
    let (&count, mut rest) = bytes.split_first().ok_or(ListError::Invalid("missing stage count"))?;
    if !(1..=MAX_STAGES).contains(&usize::from(count)) {
        return Err(ListError::Invalid("stage count out of range"));
    }
    let mut stages: Stages = Vec::new();
    for _ in 0..count {
        let (head, after) = rest.split_first_chunk::<33>().ok_or(ListError::Invalid("truncated stage"))?;
        rest = after;
        if usize::from(head[0]) >= STAGES.len() || stages.iter().any(|s| s.0 == head[0]) {
            return Err(ListError::Invalid("stage index out of range or repeated"));
        }
        stages.push((head[0], head[1..].try_into().expect("32 bytes")));
    }
    Ok((stages, rest))
}

/// A set of stages the engine can build a pipeline from.
fn check_stage_set(stages: &[(u8, [u8; 32])]) -> Result<(), ListError> {
    let has = |n: u8| stages.iter().any(|s| s.0 == n);
    if has(COMPUTE) {
        return if stages.len() == 1 { Ok(()) } else { Err(ListError::Invalid("compute mixed with other stages")) };
    }
    let allowed = stages.iter().all(|s| matches!(s.0, VERTEX | PIXEL | GEOMETRY | MESH));
    if !allowed || has(VERTEX) == has(MESH) || (has(MESH) && has(GEOMETRY)) {
        return Err(ListError::Invalid("stages cannot make a pipeline"));
    }
    Ok(())
}

fn read_state(bytes: &[u8]) -> Result<GraphicsState, ListError> {
    let state = GraphicsState::get(bytes).ok_or(ListError::Invalid("unreadable graphics state"))?;
    let mut again = Vec::new();
    state.put(&mut again);
    if again != bytes {
        return Err(ListError::Invalid("graphics state is not in canonical form"));
    }
    validate_state(&state)?;
    Ok(state)
}

fn recompute_key(stages: &[(u8, [u8; 32])], state: Option<&GraphicsState>) -> String {
    let named: Vec<(&str, String)> = stages
        .iter()
        .map(|(stage, hash)| (STAGES[usize::from(*stage)], blake3::Hash::from_bytes(*hash).to_hex()[..16].to_owned()))
        .collect();
    super::super::make::pipeline_key(named.iter().map(|(s, h)| (*s, h.as_str())), state)
}

fn key_hex(key: &[u8; 16]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the signed D3D12 number `v` is in `lo..=hi`.
fn within(v: i32, lo: u32, hi: u32) -> bool {
    (lo..=hi).contains(&(v as u32))
}

fn flag(v: i32) -> bool {
    within(v, 0, 1)
}

fn validate_state(g: &GraphicsState) -> Result<(), ListError> {
    validate_blend(g)?;
    validate_raster_depth(g)?;
    validate_targets(g)?;
    validate_inputs(g)
}

fn validate_blend(g: &GraphicsState) -> Result<(), ListError> {
    const BAD: ListError = ListError::Invalid("blend state out of range");
    if !flag(g.blend.AlphaToCoverageEnable.0) || !flag(g.blend.IndependentBlendEnable.0) {
        return Err(BAD);
    }
    for t in &g.blend.RenderTarget {
        let factors = [t.SrcBlend.0, t.DestBlend.0, t.SrcBlendAlpha.0, t.DestBlendAlpha.0];
        let ok = flag(t.BlendEnable.0)
            && flag(t.LogicOpEnable.0)
            && factors.iter().all(|&f| within(f, 1, 21))
            && within(t.BlendOp.0, 1, 5)
            && within(t.BlendOpAlpha.0, 1, 5)
            && within(t.LogicOp.0, 0, 15)
            && t.RenderTargetWriteMask <= 15;
        if !ok {
            return Err(BAD);
        }
    }
    Ok(())
}

fn validate_raster_depth(g: &GraphicsState) -> Result<(), ListError> {
    let r = &g.rasterizer;
    let raster = within(r.FillMode.0, 2, 3)
        && within(r.CullMode.0, 1, 3)
        && flag(r.FrontCounterClockwise.0)
        && flag(r.DepthClipEnable.0)
        && flag(r.MultisampleEnable.0)
        && flag(r.AntialiasedLineEnable.0)
        && r.ForcedSampleCount <= 16
        && within(r.ConservativeRaster.0, 0, 1);
    if !raster {
        return Err(ListError::Invalid("rasterizer state out of range"));
    }
    if !r.DepthBiasClamp.is_finite() || !r.SlopeScaledDepthBias.is_finite() {
        return Err(ListError::Invalid("depth bias is not a finite number"));
    }
    let d = &g.depth;
    let faces = [&d.FrontFace, &d.BackFace].iter().all(|f| {
        [f.StencilFailOp.0, f.StencilDepthFailOp.0, f.StencilPassOp.0].iter().all(|&o| within(o, 1, 8))
            && within(f.StencilFunc.0, 0, 8)
    });
    let depth = flag(d.DepthEnable.0)
        && within(d.DepthWriteMask.0, 0, 1)
        && within(d.DepthFunc.0, 0, 8)
        && flag(d.StencilEnable.0)
        && faces;
    if depth { Ok(()) } else { Err(ListError::Invalid("depth state out of range")) }
}

fn validate_targets(g: &GraphicsState) -> Result<(), ListError> {
    let quality = g.samples.Quality;
    let ok = within(g.strip_cut.0, 0, 2)
        && (within(g.topology.0, 0, 4) || matches!(g.topology.0, RECTANGLES | QUADS))
        && g.targets.NumRenderTargets <= 8
        && g.targets.RTFormats.iter().all(|f| within(f.0, 0, MAX_FORMAT))
        && within(g.depth_format.0, 0, MAX_FORMAT)
        && matches!(g.samples.Count, 1 | 2 | 4 | 8 | 16)
        && (quality <= 32 || quality == 0xFFFF_FFFF || quality == 0xFFFF_FFFE);
    if ok { Ok(()) } else { Err(ListError::Invalid("target or sample state out of range")) }
}

fn validate_inputs(g: &GraphicsState) -> Result<(), ListError> {
    if g.inputs.len() > MAX_INPUTS || g.inputs.len() != g.names.len() {
        return Err(ListError::Invalid("too many input elements"));
    }
    for (e, name) in g.inputs.iter().zip(&g.names) {
        if !is_identifier(name.to_bytes()) {
            return Err(ListError::Invalid("input name is not a short identifier"));
        }
        let ok = within(e.Format.0, 0, MAX_FORMAT)
            && e.InputSlot < 32
            && (e.AlignedByteOffset <= 2048 || e.AlignedByteOffset == u32::MAX)
            && within(e.InputSlotClass.0, 0, 1)
            // Only per-instance data (class 1) may have a step rate.
            && (e.InputSlotClass.0 == 1 || e.InstanceDataStepRate == 0);
        if !ok {
            return Err(ListError::Invalid("input element out of range"));
        }
    }
    Ok(())
}

/// Letters, digits and underscores, not starting with a digit, up to `MAX_NAME`.
fn is_identifier(name: &[u8]) -> bool {
    let first = name.first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_');
    first && name.len() <= MAX_NAME && name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Writes a list of `(used, record)` pairs. The records are checked.
pub fn encode_list(entries: &[(bool, Vec<u8>)], game: [u8; 32]) -> Result<Vec<u8>, ListError> {
    if entries.is_empty() {
        return Err(ListError::Empty);
    }
    if entries.len() > MAX_ENTRIES as usize {
        return Err(ListError::TooLarge);
    }
    let mut keyed = Vec::with_capacity(entries.len());
    for (used, record) in entries {
        let (key, ..) = check_record(record)?;
        keyed.push((key, *used, record));
    }
    keyed.sort_by_key(|e| e.0);
    if keyed.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(ListError::Invalid("duplicate key"));
    }
    let mut body = Vec::new();
    for (_, used, record) in &keyed {
        body.push(u8::from(*used));
        body.extend((record.len() as u32).to_le_bytes());
        body.extend(*record);
    }
    pack(&body, keyed.len() as u32, game)
}

fn pack(body: &[u8], entries: u32, game: [u8; 32]) -> Result<Vec<u8>, ListError> {
    if body.len() as u64 > MAX_BODY {
        return Err(ListError::TooLarge);
    }
    let mut packed = vec![0u8; zlib_rs::compress_bound(body.len())];
    let (stream, code) = zlib_rs::compress_slice(&mut packed, body, zlib_rs::DeflateConfig::new(6));
    if code != zlib_rs::ReturnCode::Ok {
        return Err(ListError::Io(io::Error::other("could not compress the list")));
    }
    let mut out = Vec::with_capacity(HEADER_LEN + stream.len());
    out.extend(MAGIC);
    out.extend(VERSION.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(entries.to_le_bytes());
    out.extend((body.len() as u64).to_le_bytes());
    out.extend(blake3::hash(body).as_bytes());
    out.extend(game);
    out.extend((stream.len() as u64).to_le_bytes());
    out.extend(&*stream);
    if out.len() as u64 > MAX_FILE {
        return Err(ListError::TooLarge);
    }
    Ok(out)
}

/// A list made from a catalogue, and what was left out.
pub struct Exported {
    pub bytes: Vec<u8>,
    pub entries: usize,
    pub used: usize,
    pub skipped_bad: usize,
    pub skipped_invalid: usize,
}

/// Makes a list from the live catalogue in `dir` (never the seed catalogue
/// and never the shader containers). Pipelines named in `warm-bad.txt` under
/// any fingerprint and records that fail the import's checks are left out.
pub fn export_list(dir: &Path, game: [u8; 32], used_only: bool) -> Result<Exported, ListError> {
    let catalogue = recipes::read(dir)?;
    let bad = bad_keys(dir);
    let used = used_keys(dir);
    let mut seen = HashSet::new();
    let mut chosen: Vec<(bool, Vec<u8>)> = Vec::new();
    let (mut skipped_bad, mut skipped_invalid) = (0, 0);
    recipes::walk(&catalogue, |range| {
        let record = &catalogue[range];
        let Some(key) = record.first_chunk::<16>() else {
            skipped_invalid += 1;
            return;
        };
        let hex = key_hex(key);
        if !seen.insert(*key) {
            return;
        }
        if bad.contains(&hex) {
            skipped_bad += 1;
        } else if check_record(record).is_err() {
            skipped_invalid += 1;
        } else if !used_only || used.contains(&hex) {
            chosen.push((used.contains(&hex), record.to_vec()));
        }
    });
    let bytes = encode_list(&chosen, game)?;
    Ok(Exported {
        bytes,
        entries: chosen.len(),
        used: chosen.iter().filter(|c| c.0).count(),
        skipped_bad,
        skipped_invalid,
    })
}

/// Keys in column one of `warm-bad.txt` (or column two of a line that starts
/// with a fingerprint).
fn bad_keys(dir: &Path) -> HashSet<String> {
    let text = std::fs::read_to_string(dir.join(WARM_BAD_FILE)).unwrap_or_default();
    let mut keys = HashSet::new();
    for line in text.lines().map(str::trim_start).filter(|l| !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let (first, second) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        if is_hex(first, 32) {
            keys.insert(first.to_ascii_lowercase());
        } else if is_hex(first, 16) && is_hex(second, 32) {
            keys.insert(second.to_ascii_lowercase());
        }
    }
    keys
}

/// Keys the runtime listed as used in sessions of this machine.
fn used_keys(dir: &Path) -> HashSet<String> {
    let text = std::fs::read_to_string(dir.join(super::super::library::EARLY_FILE)).unwrap_or_default();
    text.lines().map(str::trim).filter(|l| is_hex(l, 32)).map(str::to_ascii_lowercase).collect()
}

/// What an import did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Merged {
    pub total: usize,
    pub added: usize,
    pub known: usize,
    pub missing: usize,
    pub used: usize,
}

/// Adds a list to the catalogue in `dir`: the shaders it wants are offered
/// from the player's own game files, and a pipeline is added once all of its
/// shaders are there.
pub struct Importer {
    dir: PathBuf,
    journal: Journal,
    wanted: HashMap<[u8; 32], u8>,
    pending: Vec<u8>,
}

impl Importer {
    pub fn open(dir: &Path, list: &List) -> io::Result<Importer> {
        let mut journal = Journal::default();
        journal.append(dir, &[Vec::new(), Vec::new()])?;
        let mut wanted = HashMap::new();
        for (stage, hash) in list.entries.iter().flat_map(|e| e.stages.iter()) {
            if !journal.shaders.contains(hash) {
                wanted.entry(*hash).or_insert(*stage);
            }
        }
        Ok(Importer { dir: dir.to_owned(), journal, wanted, pending: Vec::new() })
    }

    /// Containers the list wants that were not offered yet.
    pub fn missing(&self) -> usize {
        self.wanted.len()
    }

    /// Takes `container` if the list wants it.
    pub fn offer(&mut self, container: &[u8]) -> io::Result<bool> {
        let hash = *blake3::hash(container).as_bytes();
        let Some(stage) = self.wanted.remove(&hash) else {
            return Ok(false);
        };
        self.pending.push(stage);
        self.pending.extend(hash);
        self.pending.extend((container.len() as u32).to_le_bytes());
        self.pending.extend(container);
        if self.pending.len() >= FLUSH_AT {
            self.flush()?;
        }
        Ok(true)
    }

    fn flush(&mut self) -> io::Result<()> {
        let shaders = std::mem::take(&mut self.pending);
        self.journal.append(&self.dir, &[shaders, Vec::new()])
    }

    /// Writes the containers, then the pipelines whose containers are all
    /// known, then the used keys.
    pub fn finish(mut self, list: &List) -> io::Result<Merged> {
        self.flush()?;
        let mut merged = Merged { total: list.entries.len(), added: 0, known: 0, missing: 0, used: 0 };
        let mut records = Vec::new();
        let mut used = Vec::new();
        for entry in &list.entries {
            if self.journal.pipelines.contains(&entry.key) {
                merged.known += 1;
            } else if entry.stages.iter().all(|(_, h)| self.journal.shaders.contains(h)) {
                merged.added += 1;
                records.extend((entry.record.len() as u32).to_le_bytes());
                records.extend(&entry.record);
            } else {
                merged.missing += 1;
                continue;
            }
            if entry.used {
                used.push(key_hex(&entry.key));
            }
        }
        self.journal.append(&self.dir, &[Vec::new(), records])?;
        merged.used = used.len();
        self.write_used(used)?;
        Ok(merged)
    }

    fn write_used(&self, used: Vec<String>) -> io::Result<()> {
        let path = self.dir.join(IMPORTED_USED_FILE);
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        let text = merge_used(&before, used, IMPORTED_USED_MAX);
        super::super::library::write_atomically(&path, text.as_bytes())
    }
}

/// The union of the keys in `before` and `added`: only 32-hex lines, sorted,
/// unique, at most `cap` of them.
fn merge_used(before: &str, added: Vec<String>, cap: usize) -> String {
    let mut keys: Vec<String> = before
        .lines()
        .map(str::trim)
        .filter(|l| is_hex(l, 32))
        .map(str::to_ascii_lowercase)
        .chain(added)
        .collect();
    keys.sort();
    keys.dedup();
    keys.truncate(cap);
    keys.join("\n")
}

#[cfg(test)]
mod tests;
