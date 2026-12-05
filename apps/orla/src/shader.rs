//! Survey shader containers: bitcode, console additions and native code.

pub(crate) mod scan;
mod inventory;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use orla_game::sgd5;
use orla_shader::gfx10::{self, Instruction};
use orla_shader::{Container, DxilProgram, FourCC, HwStage, ShaderError, native_programs};

/// Files above this size are skipped (read whole into memory for now).
pub(crate) const MAX_FILE: u64 = 2 << 30;

/// Scanner receipts before this revision hashed raw containers with unrelated
/// file bytes after them. Re-scan once, retaining all valid existing entries.
pub(crate) const SCAN_VERSION: &str = "dxbc-span-v1";

/// A completed population belongs to this installation and translator. Older
/// receipts keep their count for diagnostics and get one full scan on upgrade.
pub(crate) fn scan_key(translation: &str, roots: &[PathBuf]) -> std::io::Result<String> {
    let inventory = inventory::fingerprint(roots)?;
    let mut hash = blake3::Hasher::new();
    hash.update(b"Orla full shader scan v2");
    hash.update(translation.as_bytes());
    hash.update(inventory.as_bytes());
    Ok(hash.finalize().to_hex().to_string())
}

// Hash two small windows of the verified prefix. Appends after that boundary
// never invalidate a packed receipt; a missing or shortened pack always does.
fn pack_anchor(dir: &std::path::Path, size: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(dir.join("shaders-pack.bin"))?;
    if file.metadata()?.len() < size { return Err(std::io::Error::other("shader pack was truncated")); }
    let mut buf = [0u8; 64];
    let n = size.min(buf.len() as u64) as usize;
    let mut hash = blake3::Hasher::new();
    for offset in [0, size - n as u64] {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut buf[..n])?;
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn loose_path(dir: &std::path::Path, key: &str) -> Option<PathBuf> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some(dir.join(&key[..2]).join(&key[2..]))
}

pub(crate) fn write_scan_receipt(
    out: &mut impl std::io::Write, dir: &std::path::Path, key: &str, ready: usize, total: usize,
    storage: Option<Option<u64>>, loose: &[(PathBuf, u64)],
) -> std::io::Result<()> {
    let invalid = || std::io::Error::other("could not verify every persisted shader");
    if key.is_empty() || ready > total { return Err(invalid()); }
    match storage.ok_or_else(invalid)? {
        Some(size) => {
            let packed = ready.checked_sub(loose.len()).ok_or_else(invalid)?;
            if (size / 36) < packed as u64 { return Err(invalid()); }
            let anchor = pack_anchor(dir, size)?;
            if loose.is_empty() {
                return writeln!(out, "{key} {ready} {SCAN_VERSION} {total} pack-v1 {size} {anchor}");
            }
            writeln!(out, "{key} {ready} {SCAN_VERSION} {total} mixed-v1 {size} {anchor} {}", loose.len())?;
        }
        None => {
            if loose.len() != ready { return Err(invalid()); }
            writeln!(out, "{key} {ready} {SCAN_VERSION} {total} loose-v1")?;
        }
    }
    for (path, size) in loose {
        let parent = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).ok_or_else(invalid)?;
        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(invalid)?;
        let hash = format!("{parent}{name}");
        if loose_path(dir, &hash).as_ref() != Some(path) || *size == 0 || std::fs::metadata(path)?.len() != *size { return Err(invalid()); }
        writeln!(out, "{hash} {size}")?;
    }
    Ok(())
}

/// A population is usable only while the backing store it attested is available.
pub(crate) fn scan_population(stamp: &str, current_key: &str, dir: &std::path::Path, storage: Option<Option<u64>>) -> Option<(usize, usize)> {
    let mut lines = stamp.lines();
    let mut fields = lines.next()?.split_whitespace();
    if current_key.is_empty() || fields.next()? != current_key { return None; }
    let ready: usize = fields.next()?.parse().ok()?;
    if fields.next()? != SCAN_VERSION { return None; }
    let total: usize = fields.next()?.parse().ok()?;
    if ready > total { return None; }
    let mode = storage?;
    let expected_loose = match fields.next()? {
        kind @ ("pack-v1" | "mixed-v1") => {
            let size = fields.next()?.parse::<u64>().ok()?;
            let anchor = fields.next()?;
            let loose = if kind == "mixed-v1" { fields.next()?.parse().ok()? } else { 0 };
            let packed = ready.checked_sub(loose)?;
            if size > mode? || size / 36 < packed as u64 || pack_anchor(dir, size).ok()? != anchor { return None; }
            loose
        }
        "loose-v1" => ready,
        _ => return None,
    };
    let mut seen = std::collections::HashSet::new();
    for line in lines {
        let (key, bytes) = line.split_once(' ')?;
        let size = bytes.parse::<u64>().ok()?;
        if seen.len() >= expected_loose || size == 0 || !seen.insert(key) || std::fs::metadata(loose_path(dir, key)?).ok()?.len() != size { return None; }
    }
    (fields.next().is_none() && seen.len() == expected_loose).then_some((ready, total))
}

/// A shader container in a file: as is, or packed in an SGD5 record.
pub(crate) enum Source<'a> {
    Raw { offset: usize, data: &'a [u8] },
    Packed(sgd5::Record<'a>),
}

impl Source<'_> {
    /// The container bytes; `None` if a packed record is corrupt.
    pub(crate) fn bytes(&self) -> Option<Cow<'_, [u8]>> {
        match self {
            Source::Raw { data, .. } => Some(Cow::Borrowed(data)),
            Source::Packed(r) => r.unpack().map(Cow::Owned),
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Source::Raw { offset, .. } => format!("@{offset:#x}"),
            Source::Packed(r) => format!("@{:#x} {}", r.offset, r.name.unwrap_or("?")),
        }
    }
}

/// The packed records of SGD5 data, and every container stored as is (the
/// executable keeps some records uncompressed), found by its magic.
pub(crate) fn sources(data: &[u8]) -> Vec<Source<'_>> {
    let mut out: Vec<Source<'_>> = Vec::new();
    if sgd5::is_sgd5(data) {
        out.extend(sgd5::records(data).map(Source::Packed));
    }
    let raw = memchr::memmem::find_iter(data, b"DXBC")
        .filter_map(|offset| {
            let bytes = &data[offset..];
            Container::parse(bytes).ok()?;
            // Parsing accepts trailing file bytes, but hashing/caching them
            // would create a different key from the exact Bytecode.size
            // buffer the title hands the renderer. Keep only this container.
            let size = u32::from_le_bytes(bytes[0x18..0x1c].try_into().ok()?) as usize;
            Some(Source::Raw { offset, data: &bytes[..size] })
        });
    out.extend(raw);
    out
}

#[derive(Default)]
struct Totals {
    containers: usize,
    with_dxil_part: usize,
    with_bitcode: usize,
    standard_layout: usize,
    xdat: usize,
    xbop: usize,
    kinds: BTreeMap<String, usize>,
    with_native: usize,
    native_stages: BTreeMap<HwStage, usize>,
    native_errors: BTreeMap<String, usize>,
    decoded: usize,
    instructions: usize,
    unnamed: BTreeMap<String, usize>,
    decode_errors: BTreeMap<&'static str, usize>,
    files_with_shaders: usize,
}

pub fn run(paths: Vec<PathBuf>, verbose: bool, disasm: bool, ops: Option<PathBuf>) -> Result<()> {
    let paths = crate::default_paths(paths)?;
    let mut t = Totals::default();
    let mut census = ops.as_ref().map(|_| OpCensus::default());
    let mut scan = scan::FileScan::new(MAX_FILE, verbose);
    for root in &paths {
        for (path, data) in scan.files(root) {
            let mut found_here = 0;
            for source in sources(&data) {
                let Some(bytes) = source.bytes() else {
                    eprintln!("corrupt record {}{}", path.display(), source.label());
                    continue;
                };
                let Ok(container) = Container::parse(&bytes) else {
                    continue;
                };
                found_here += 1;
                t.containers += 1;
                let dxil = container.part(FourCC::DXIL).or(container.part(FourCC::ACCC));
                t.with_dxil_part += usize::from(dxil.is_some());
                let program = dxil.and_then(|p| DxilProgram::parse(p.data).ok());
                let mut listing = Vec::new();
                // Independent of the bitcode: titles may strip it.
                let native = match dxil.map(|p| native_programs(p.data)) {
                    Some(Ok(programs)) if !programs.is_empty() => {
                        t.with_native += 1;
                        let mut list = Vec::new();
                        let notes = if disasm {
                            dxil.and_then(|p| orla_shader::program_notes(p.data).ok()).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        for (k, n) in programs.iter().enumerate() {
                            if let Some(note) = notes.get(k).filter(|note| note.stage == n.stage) {
                                listing.push(format!(
                                    "    {:?} float mode {:#x}, dx10 clamp {}, ieee {}",
                                    note.stage, note.float_mode, note.dx10_clamp, note.ieee_mode
                                ));
                                listing.extend(note.descriptor_loads.iter().map(|d| format!("    {d:?}")));
                            }
                            *t.native_stages.entry(n.stage).or_default() += 1;
                            list.push(format!("{:?} {} B", n.stage, n.code.len()));
                            if disasm {
                                listing.push(format!("    {:?} stage I/O: {:?}", n.stage, n.io));
                                listing.extend(n.layout.iter().map(|p| format!("    {p:?}")));
                                listing.extend(n.used.iter().map(|u| format!("    {u:?}")));
                            }
                            match gfx10::decode(&n.code) {
                                Ok(insts) => {
                                    t.decoded += 1;
                                    t.instructions += insts.len();
                                    if let Some(census) = census.as_mut() {
                                        let hash = blake3::hash(&bytes).to_hex();
                                        let example = format!("{} {:?}", &hash[..16], n.stage);
                                        census.add(&insts, n.wave64, &example);
                                    }
                                    for i in insts.iter().filter(|i| i.name().is_none()) {
                                        let key = format!("{:?} {:#x}", i.encoding, i.opcode);
                                        *t.unnamed.entry(key).or_default() += 1;
                                    }
                                    if disasm {
                                        listing.extend(
                                            insts.iter().map(|i| format_instruction(i, n.wave64)),
                                        );
                                    }
                                }
                                Err(e) => {
                                    let reason = match e {
                                        ShaderError::Isa { reason, .. } => reason,
                                        _ => "other",
                                    };
                                    *t.decode_errors.entry(reason).or_default() += 1;
                                    list.push(format!("({e})"));
                                }
                            }
                        }
                        format!(", native {}", list.join(" "))
                    }
                    Some(Err(e)) => {
                        *t.native_errors.entry(e.to_string()).or_default() += 1;
                        format!(", native: {e}")
                    }
                    _ => String::new(),
                };
                let line = match &program {
                    Some(p) => {
                        t.with_bitcode += 1;
                        let x = p.xbox_extras();
                        t.standard_layout += usize::from(p.is_standard_layout());
                        t.xdat += usize::from(x.xdat);
                        t.xbop += usize::from(x.xbop);
                        *t.kinds.entry(format!("{:?}", p.kind)).or_default() += 1;
                        format!(
                            "{:?} sm{}.{} bitcode {} B, xdat {}, xbop {}",
                            p.kind,
                            p.shader_model.0,
                            p.shader_model.1,
                            p.bitcode.len(),
                            x.xdat,
                            x.xbop
                        )
                    }
                    None => "no parsable DXIL program".to_owned(),
                } + &native;
                if verbose {
                    // As a run's log and a replay name it (`hash=`).
                    let hash = blake3::hash(&bytes).to_hex();
                    println!("{}{} #{}: {line}", path.display(), source.label(), &hash[..16]);
                    for l in &listing {
                        println!("{l}");
                    }
                }
            }
            t.files_with_shaders += usize::from(found_here > 0);
        }
    }
    println!(
        "containers found       {} (in {} files)",
        t.containers, t.files_with_shaders
    );
    println!("  with DXIL part       {}", t.with_dxil_part);
    println!("  with LLVM bitcode    {}", t.with_bitcode);
    println!("  PC-standard layout   {}", t.standard_layout);
    println!("  XDAT prefix          {}", t.xdat);
    println!("  xbop trailer         {}", t.xbop);
    for (k, n) in &t.kinds {
        println!("  {k:<20} {n}");
    }
    println!("  with native code     {}", t.with_native);
    for (stage, n) in &t.native_stages {
        println!("    {:<18} {n}", format!("{stage:?}"));
    }
    for (e, n) in &t.native_errors {
        println!("  native unreadable    {n}: {e}");
    }
    if t.with_native > 0 {
        println!(
            "  decoded programs     {} ({} instructions)",
            t.decoded, t.instructions
        );
        for (e, n) in &t.decode_errors {
            println!("  decode failed        {n}: {e}");
        }
        let mut unnamed: Vec<_> = t.unnamed.iter().collect();
        unnamed.sort_by_key(|&(_, n)| std::cmp::Reverse(*n));
        for (op, n) in unnamed.iter().take(10) {
            println!("  opcode not in table  {op} x{n}");
        }
    }
    if t.containers == 0 {
        println!("(none found: shaders may sit in compressed or encrypted archives)");
    }
    println!("{scan}");
    if let (Some(census), Some(path)) = (census, ops) {
        let n = census.write(&path)?;
        println!("{n} opcode signatures written to {}", path.display());
    }
    Ok(())
}

/// Opcode uses by signature ([`gfx10::signature`]), for `--ops`.
#[derive(Default)]
struct OpCensus {
    /// Uses, programs, an example program.
    by: std::collections::HashMap<String, (u64, u64, String)>,
}

impl OpCensus {
    fn add(&mut self, insts: &[Instruction], wave64: bool, example: &str) {
        let mut here = std::collections::HashSet::new();
        for i in insts {
            let sig = gfx10::signature::signature(i, wave64);
            let e = self.by.entry(sig.clone()).or_insert_with(|| (0, 0, example.to_owned()));
            e.0 += 1;
            if here.insert(sig) {
                e.1 += 1;
            }
        }
    }

    fn write(&self, path: &std::path::Path) -> Result<usize> {
        use std::io::Write as _;
        let mut rows: Vec<_> = self.by.iter().collect();
        rows.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(b.0)));
        let mut out = std::io::BufWriter::new(std::fs::File::create(path)?);
        writeln!(out, "uses\tprograms\texample\tsignature")?;
        for (sig, (uses, programs, example)) in &rows {
            writeln!(out, "{uses}\t{programs}\t{example}\t{sig}")?;
        }
        out.flush()?;
        Ok(rows.len())
    }
}

fn format_instruction(i: &Instruction, wave64: bool) -> String {
    let words: Vec<_> = i.words.iter().map(|w| format!("{w:08X}")).collect();
    let text = match i.name() {
        Some(_) => i.text(wave64),
        None => format!("<{:?} {:#x}>", i.encoding, i.opcode),
    };
    format!("    {:06x}: {:<44} {text}", i.offset, words.join(" "))
}

#[cfg(test)]
mod source_tests {
    use super::*;

    fn container(tag: u8) -> Vec<u8> {
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[4] = tag;
        bytes[0x14] = 1;
        bytes[0x18..0x1c].copy_from_slice(&32u32.to_le_bytes());
        bytes
    }

    #[test]
    fn raw_preload_hashes_match_runtime_containers_not_the_file_tail() {
        let first = container(1);
        let second = container(2);
        let mut file = b"prefix".to_vec();
        file.extend(&first);
        file.extend(&second);
        file.extend(b"trailing bytes and malformed DXBC");
        let found = sources(&file);
        assert_eq!(found.len(), 2);
        for (source, runtime) in found.iter().zip([&first, &second]) {
            let bytes = source.bytes().unwrap();
            assert_eq!(bytes.as_ref(), runtime.as_slice());
            assert_eq!(blake3::hash(&bytes), blake3::hash(runtime));
        }
    }

    #[test]
    fn population_proof_requires_the_original_packed_prefix_and_allows_append() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("shaders-pack.bin");
        std::fs::write(&path, [17; 128]).unwrap();
        let mut out = Vec::new();
        write_scan_receipt(&mut out, dir, "build", 1, 2, Some(Some(128)), &[]).unwrap();
        let stamp = std::str::from_utf8(&out).unwrap();
        let read = |end| scan_population(stamp, "build", dir, Some(Some(end)));
        assert_eq!(read(128), Some((1, 2)));
        assert_eq!(scan_population(stamp, "other", dir, Some(Some(128))), None);
        assert_eq!(scan_population(stamp, "build", dir, None), None);
        assert_eq!(scan_population(stamp, "build", dir, Some(None)), None);
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(&[18; 80]).unwrap();
        assert_eq!(read(208), Some((1, 2)));
        std::fs::write(&path, [19; 208]).unwrap();
        assert_eq!(read(208), None);
        std::fs::write(&path, [17; 80]).unwrap();
        assert_eq!(read(128), None);
        std::fs::remove_file(path).unwrap();
        assert_eq!(read(128), None);
        assert_eq!(scan_population(&format!("build 1 {SCAN_VERSION} 2"), "build", dir, Some(Some(128))), None);
    }

    #[test]
    fn mixed_population_requires_both_the_packed_prefix_and_every_loose_entry() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let pack = dir.join("shaders-pack.bin");
        std::fs::write(&pack, [1; 120]).unwrap();
        let path = loose_path(dir, &"ce".repeat(32)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [2; 10]).unwrap();
        let mut stamp = Vec::new();
        write_scan_receipt(&mut stamp, dir, "build", 2, 3, Some(Some(120)), &[(path.clone(), 10)]).unwrap();
        let stamp = std::str::from_utf8(&stamp).unwrap();
        let check = |stamp| scan_population(stamp, "build", dir, Some(Some(120)));
        assert_eq!(check(stamp), Some((2, 3)));
        assert_eq!(scan_population(stamp, "build", dir, Some(None)), None);
        assert_eq!(check(stamp.lines().next().unwrap()), None);
        std::fs::write(&pack, [3; 120]).unwrap();
        assert_eq!(check(stamp), None);
        std::fs::write(&pack, [1; 120]).unwrap();
        std::fs::write(&path, [2; 9]).unwrap();
        assert_eq!(check(stamp), None);
        std::fs::remove_file(path).unwrap();
        assert_eq!(check(stamp), None);
    }

    #[test]
    fn loose_population_proof_checks_only_the_named_persisted_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = loose_path(dir, &"a".repeat(64)).unwrap();
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [1; 18]).unwrap();
        let mut out = Vec::new();
        write_scan_receipt(&mut out, dir, "build", 1, 3, Some(None), &[(path.clone(), 18)]).unwrap();
        let stamp = std::str::from_utf8(&out).unwrap();
        let read = || scan_population(stamp, "build", dir, Some(None));
        std::fs::write(dir.join("unrelated"), b"other entry").unwrap();
        assert_eq!(read(), Some((1, 3)));
        assert_eq!(scan_population(stamp, "build", dir, None), None);
        assert!(write_scan_receipt(&mut Vec::new(), dir, "build", 1, 3, Some(None), &[]).is_err());
        assert!(write_scan_receipt(&mut Vec::new(), dir, "build", 1, 3, None, &[]).is_err());
        std::fs::write(&path, [1; 17]).unwrap();
        assert_eq!(read(), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read(), None);
    }
}
