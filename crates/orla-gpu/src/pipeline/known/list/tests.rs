use std::ffi::CString;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::*;

const GAME: [u8; 32] = [7; 32];
const SECRET: &[u8] = b"SECRET-SHADER-BYTES";

fn container(n: u8) -> Vec<u8> {
    [b"DXBC".as_slice(), SECRET, &[n; 8]].concat()
}

fn hash(n: u8) -> [u8; 32] {
    *blake3::hash(&container(n)).as_bytes()
}

fn with_inputs(g: &mut GraphicsState, names: &[&str]) {
    g.names = names.iter().map(|n| CString::new(*n).unwrap()).collect();
    g.inputs = g
        .names
        .iter()
        .enumerate()
        .map(|(n, name)| D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(name.as_ptr().cast()),
            SemanticIndex: n as u32,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 1,
            AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        })
        .collect();
}

fn state() -> GraphicsState {
    let mut g = GraphicsState::default();
    g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    g.targets.NumRenderTargets = 1;
    g.targets.RTFormats[0] = DXGI_FORMAT(28);
    with_inputs(&mut g, &["POSITION"]);
    g
}

fn state_bytes(g: &GraphicsState) -> Vec<u8> {
    let mut bytes = Vec::new();
    g.put(&mut bytes);
    bytes
}

fn key_of(stages: &[(u8, [u8; 32])], g: Option<&GraphicsState>) -> [u8; 16] {
    let hex = recompute_key(stages, g);
    std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
}

fn raw(key: [u8; 16], stages: &[(u8, [u8; 32])], flag: u8, tail: &[u8]) -> Vec<u8> {
    let mut bytes = key.to_vec();
    bytes.push(stages.len() as u8);
    for (stage, hash) in stages {
        bytes.push(*stage);
        bytes.extend(hash);
    }
    bytes.push(flag);
    bytes.extend(tail);
    bytes
}

fn record(stages: &[(u8, [u8; 32])], g: Option<&GraphicsState>) -> Vec<u8> {
    let tail = g.map(state_bytes).unwrap_or_default();
    raw(key_of(stages, g), stages, u8::from(g.is_some()), &tail)
}

/// A graphics record with a vertex shader `n` and a pixel shader `n + 1`.
fn gfx(n: u8) -> Vec<u8> {
    record(&[(VERTEX, hash(n)), (PIXEL, hash(n + 1))], Some(&state()))
}

fn compute(n: u8) -> Vec<u8> {
    record(&[(COMPUTE, hash(n))], None)
}

fn refused<T>(result: Result<T, ListError>) -> ListError {
    match result {
        Err(error) => error,
        Ok(_) => panic!("accepted what should be refused"),
    }
}

fn why<T>(result: Result<T, ListError>) -> String {
    refused(result).to_string()
}

fn code<T>(result: Result<T, ListError>) -> &'static str {
    refused(result).code()
}

fn sample() -> Vec<u8> {
    encode_list(&[(true, gfx(1)), (false, compute(9)), (true, gfx(20))], GAME).unwrap()
}

fn patched(mut bytes: Vec<u8>, at: usize, with: &[u8]) -> Vec<u8> {
    bytes[at..at + with.len()].copy_from_slice(with);
    bytes
}

fn body_of(entries: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (flags, record) in entries {
        body.push(*flags);
        body.extend((record.len() as u32).to_le_bytes());
        body.extend(record);
    }
    body
}

fn sorted_pair() -> [Vec<u8>; 2] {
    let mut pair = [gfx(1), gfx(20)];
    pair.sort_by_key(|r| r[..16].to_vec());
    pair
}

/// The state's bytes with the number `change` alters set to `value`.
fn state_with(change: impl Fn(&mut GraphicsState), value: u32) -> Vec<u8> {
    let base = state_bytes(&state());
    let mut probe = state();
    change(&mut probe);
    let other = state_bytes(&probe);
    let at = base.iter().zip(&other).position(|(a, b)| a != b).expect("the probe changes a number");
    patched(base, at, &value.to_le_bytes())
}

fn check_state_bytes(bytes: &[u8]) -> Result<Checked, ListError> {
    check_record(&raw([1; 16], &[(VERTEX, hash(1)), (PIXEL, hash(2))], 1, bytes))
}

#[test]
fn list_round_trips_entries_used_flags_and_game_identity() {
    let records = [gfx(1), compute(9), gfx(20)];
    let list = read_list(&sample()).unwrap();
    assert_eq!(list.header.game, GAME);
    assert_eq!(list.entries.len(), 3);
    let keys: Vec<_> = list.entries.iter().map(|e| *e.key()).collect();
    assert!(keys.windows(2).all(|w| w[0] < w[1]));
    for (n, record) in records.iter().enumerate() {
        let entry = list.entries.iter().find(|e| e.record() == record).expect("record kept");
        assert_eq!(entry.key()[..], record[..16]);
        assert_eq!(entry.used(), n != 1);
    }
    let compute_entry = list.entries.iter().find(|e| e.stages().len() == 1).unwrap();
    assert_eq!(compute_entry.stages(), [(COMPUTE, hash(9))]);
}

#[test]
fn encode_refuses_empty_duplicate_and_unchecked_records() {
    assert_eq!(code(encode_list(&[], GAME)), "list_empty");
    assert_eq!(code(encode_list(&[(true, gfx(1)), (false, gfx(1))], GAME)), "list_invalid");
    assert_eq!(code(encode_list(&[(true, vec![0; 60])], GAME)), "list_invalid");
}

fn put_catalogue(dir: &Path, records: &[Vec<u8>], containers: &[u8]) {
    let mut shaders = Vec::new();
    for n in containers {
        let bytes = container(*n);
        shaders.extend([VERTEX]);
        shaders.extend(hash(*n));
        shaders.extend((bytes.len() as u32).to_le_bytes());
        shaders.extend(bytes);
    }
    let mut recipes = Vec::new();
    for record in records {
        recipes.extend((record.len() as u32).to_le_bytes());
        recipes.extend(record);
    }
    Journal::default().append(dir, &[shaders, recipes]).unwrap();
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn list_holds_no_shader_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let records = [gfx(1), compute(9)];
    put_catalogue(tmp.path(), &records, &[1, 2, 9]);
    let exported = export_list(tmp.path(), GAME, false).unwrap();
    assert_eq!(exported.entries, 2);
    for needle in [b"DXBC".as_slice(), SECRET] {
        assert!(!contains(&exported.bytes, needle));
    }
    let header = read_header(&exported.bytes).unwrap();
    let body = inflate_exact(&exported.bytes[HEADER_LEN..], header.body_len as usize).unwrap();
    for needle in [b"DXBC".as_slice(), SECRET] {
        assert!(!contains(&body, needle));
    }
    let expected: usize = records.iter().map(|r| 5 + r.len()).sum();
    assert_eq!(body.len(), expected);
}

#[test]
fn export_reads_only_the_live_catalogue_and_skips_bad_and_invalid_records() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (used, unused, bad, seed) = (gfx(1), gfx(20), gfx(40), gfx(60));
    let mut broken = gfx(80);
    broken[0] ^= 1;
    put_catalogue(dir, &[used.clone(), unused.clone(), bad.clone(), broken], &[]);
    std::fs::create_dir(dir.join("seed")).unwrap();
    put_catalogue(&dir.join("seed"), &[seed.clone()], &[]);
    std::fs::write(dir.join(super::super::super::library::EARLY_FILE), format!("{}\n", key_hex(&key16(&used)))).unwrap();
    let bad_line = format!("{} fp=0011223344556677 hung for 180 s\n", key_hex(&key16(&bad)));
    std::fs::write(dir.join(WARM_BAD_FILE), bad_line).unwrap();

    let exported = export_list(dir, GAME, false).unwrap();
    assert_eq!((exported.entries, exported.used), (2, 1));
    assert_eq!((exported.skipped_bad, exported.skipped_invalid), (1, 1));
    let list = read_list(&exported.bytes).unwrap();
    let kept: Vec<_> = list.entries.iter().map(|e| e.record().to_vec()).collect();
    assert!(kept.contains(&used) && kept.contains(&unused));
    assert!(!kept.contains(&seed) && !kept.contains(&bad));
}

fn key16(record: &[u8]) -> [u8; 16] {
    record[..16].try_into().unwrap()
}

#[test]
fn export_used_only_keeps_keys_from_early_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (used, unused) = (gfx(1), gfx(20));
    put_catalogue(dir, &[used.clone(), unused], &[]);
    std::fs::write(dir.join(super::super::super::library::EARLY_FILE), key_hex(&key16(&used))).unwrap();
    let exported = export_list(dir, GAME, true).unwrap();
    assert_eq!((exported.entries, exported.used), (1, 1));
    assert_eq!(read_list(&exported.bytes).unwrap().entries[0].record(), used);
}

#[test]
fn export_refuses_an_empty_catalogue() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(code(export_list(tmp.path(), GAME, false)), "list_empty");
}

#[test]
fn refuses_wrong_magic() {
    assert_eq!(code(read_list(&patched(sample(), 0, b"XRLAPIPE"))), "list_invalid");
}

#[test]
fn refuses_newer_format_version() {
    let err = refused(read_list(&patched(sample(), 8, &2u16.to_le_bytes())));
    assert!(matches!(err, ListError::Version(2)));
    assert_eq!(err.code(), "list_version");
}

#[test]
fn refuses_format_version_zero() {
    assert_eq!(code(read_list(&patched(sample(), 8, &0u16.to_le_bytes()))), "list_invalid");
}

#[test]
fn refuses_nonzero_reserved_field() {
    assert_eq!(code(read_list(&patched(sample(), 10, &1u16.to_le_bytes()))), "list_invalid");
}

#[test]
fn refuses_short_header() {
    assert_eq!(code(read_list(&sample()[..95])), "list_invalid");
}

#[test]
fn refuses_declared_sizes_over_caps() {
    let big_entries = patched(sample(), 12, &(MAX_ENTRIES + 1).to_le_bytes());
    let big_body = patched(sample(), 16, &(MAX_BODY + 1).to_le_bytes());
    let big_packed = patched(sample(), 88, &(MAX_FILE - HEADER_LEN as u64 + 1).to_le_bytes());
    for bytes in [big_entries, big_body, big_packed] {
        assert_eq!(code(read_header(&bytes)), "list_too_large");
    }
    let zero_entries = patched(sample(), 12, &0u32.to_le_bytes());
    assert_eq!(code(read_header(&zero_entries)), "list_invalid");
    let lying_body = patched(sample(), 16, &10u64.to_le_bytes());
    assert_eq!(code(read_header(&lying_body)), "list_invalid");
    assert_eq!(code(read_list(&vec![0; MAX_FILE as usize + 1])), "list_too_large");
}

#[test]
fn refuses_packed_length_not_matching_file() {
    let mut longer = sample();
    longer.push(0);
    assert_eq!(code(read_list(&longer)), "list_invalid");
    let mut shorter = sample();
    shorter.pop();
    assert_eq!(code(read_list(&shorter)), "list_invalid");
}

fn body_len_of(bytes: &[u8]) -> u64 {
    le_u64(&bytes[16..24])
}

#[test]
fn refuses_stream_shorter_than_declared_body() {
    let bytes = sample();
    let more = body_len_of(&bytes) + 1;
    assert_eq!(code(read_list(&patched(bytes, 16, &more.to_le_bytes()))), "list_invalid");
}

#[test]
fn refuses_stream_longer_than_declared_body() {
    let bytes = sample();
    let less = body_len_of(&bytes) - 1;
    assert_eq!(code(read_list(&patched(bytes, 16, &less.to_le_bytes()))), "list_invalid");
}

#[test]
fn refuses_corrupt_zlib_stream() {
    let mut bytes = sample();
    let middle = HEADER_LEN + (bytes.len() - HEADER_LEN) / 2;
    bytes[middle] ^= 0x55;
    assert_eq!(code(read_list(&bytes)), "list_invalid");
}

#[test]
fn refuses_body_hash_mismatch() {
    let mut bytes = sample();
    bytes[30] ^= 1;
    assert_eq!(code(read_list(&bytes)), "list_invalid");
}

#[test]
fn refuses_entry_count_mismatch() {
    let [a, b] = sorted_pair();
    let body = body_of(&[(0, a), (1, b)]);
    assert!(read_list(&pack(&body, 2, GAME).unwrap()).is_ok());
    assert!(why(read_list(&pack(&body, 3, GAME).unwrap())).contains("fewer entries"));
    assert!(why(read_list(&pack(&body, 1, GAME).unwrap())).contains("more entries"));
}

#[test]
fn refuses_unknown_entry_flags() {
    let [a, b] = sorted_pair();
    let body = body_of(&[(2, a), (0, b)]);
    assert!(why(read_list(&pack(&body, 2, GAME).unwrap())).contains("flags"));
}

#[test]
fn refuses_record_length_out_of_range() {
    for len in [MIN_RECORD - 1, MAX_RECORD + 1] {
        assert!(why(check_record(&vec![0; len])).contains("length"));
    }
    let [a, b] = sorted_pair();
    let mut body = body_of(&[(0, a), (0, b)]);
    body[1..5].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(code(read_list(&pack(&body, 2, GAME).unwrap())), "list_invalid");
}

#[test]
fn refuses_unsorted_or_duplicate_keys() {
    let [a, b] = sorted_pair();
    let descending = body_of(&[(0, b), (0, a.clone())]);
    assert!(why(read_list(&pack(&descending, 2, GAME).unwrap())).contains("ascending"));
    let twice = body_of(&[(0, a.clone()), (0, a)]);
    assert!(why(read_list(&pack(&twice, 2, GAME).unwrap())).contains("ascending"));
}

#[test]
fn refuses_stage_index_out_of_range() {
    assert!(why(check_record(&raw([1; 16], &[(8, hash(1))], 0, &[]))).contains("stage index"));
}

#[test]
fn refuses_unbuildable_stage_sets() {
    let h = |s: u8| (s, hash(s));
    let cases: [&[(u8, [u8; 32])]; 8] = [
        &[h(3), h(0)],
        &[h(2), h(0)],
        &[h(6), h(7)],
        &[h(7), h(4)],
        &[(0, hash(1)), (0, hash(2))],
        &[h(5), h(1)],
        &[h(1)],
        &[h(0), h(1), h(4), h(7)],
    ];
    for stages in cases {
        let flag = u8::from(stages.iter().all(|s| s.0 != COMPUTE));
        let tail = if flag == 1 { state_bytes(&state()) } else { Vec::new() };
        assert_eq!(code(check_record(&raw([1; 16], stages, flag, &tail))), "list_invalid", "{stages:?}");
    }
}

#[test]
fn refuses_compute_with_graphics_state() {
    let tail = state_bytes(&state());
    assert!(why(check_record(&raw([1; 16], &[(COMPUTE, hash(1))], 1, &tail))).contains("compute"));
}

#[test]
fn refuses_graphics_flag_other_than_zero_or_one() {
    assert!(why(check_record(&raw([1; 16], &[(COMPUTE, hash(1))], 2, &[]))).contains("graphics flag"));
}

#[test]
fn refuses_trailing_bytes_after_record() {
    let mut after_state = gfx(1);
    after_state.push(0);
    assert!(why(check_record(&after_state)).contains("canonical"));
    let mut after_flag = compute(9);
    after_flag.push(0);
    assert!(why(check_record(&after_flag)).contains("without state"));
}

#[test]
fn refuses_non_canonical_graphics_state() {
    let mut bounds = state_bytes(&state());
    bounds[0] = 2;
    assert!(why(check_state_bytes(&bounds)).contains("canonical"));
    let mask = state_with(|g| g.depth.StencilReadMask = 7, 300);
    assert!(why(check_state_bytes(&mask)).contains("canonical"));
}

#[test]
fn refuses_state_values_out_of_range() {
    let cases = [
        state_with(|g| g.rasterizer.CullMode = D3D12_CULL_MODE_NONE, 9),
        state_with(|g| g.blend.RenderTarget[0].SrcBlend = D3D12_BLEND(3), 0),
        state_with(|g| g.samples.Count = 2, 3),
        state_with(|g| g.targets.NumRenderTargets = 2, 9),
        state_with(|g| g.targets.RTFormats[1] = DXGI_FORMAT(5), 999),
        state_with(|g| g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_LINE, 7),
    ];
    for bytes in cases {
        assert!(why(check_state_bytes(&bytes)).contains("out of range"), "{bytes:?}");
    }
    let mut slot_class = state();
    slot_class.inputs[0].InputSlotClass = D3D12_INPUT_CLASSIFICATION(2);
    assert!(why(check_state_bytes(&state_bytes(&slot_class))).contains("input element"));
}

#[test]
fn refuses_non_finite_depth_bias() {
    for bad in [f32::NAN, f32::INFINITY] {
        let mut clamp = state();
        clamp.rasterizer.DepthBiasClamp = bad;
        let mut slope = state();
        slope.rasterizer.SlopeScaledDepthBias = bad;
        for g in [clamp, slope] {
            assert!(why(check_state_bytes(&state_bytes(&g))).contains("finite"));
        }
    }
}

#[test]
fn refuses_bad_semantic_names() {
    let long = "A".repeat(65);
    for name in ["", long.as_str(), "PO SITION", "1POS", "POSIÇÃO"] {
        let mut g = state();
        with_inputs(&mut g, &[name]);
        assert!(why(check_state_bytes(&state_bytes(&g))).contains("identifier"), "{name:?}");
    }
    let mut longest = state();
    with_inputs(&mut longest, &[&"A".repeat(MAX_NAME)]);
    assert!(check_state_bytes(&state_bytes(&longest)).is_err(), "only the key is wrong here");
    assert!(why(check_state_bytes(&state_bytes(&longest))).contains("key"));
}

#[test]
fn refuses_more_than_32_input_elements() {
    let names: Vec<String> = (0..33).map(|n| format!("N{n}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut g = state();
    with_inputs(&mut g, &refs);
    assert!(why(check_state_bytes(&state_bytes(&g))).contains("too many"));
}

#[test]
fn refuses_key_that_does_not_match_contents() {
    let mut bytes = gfx(1);
    bytes[20] ^= 1;
    assert!(why(check_record(&bytes)).contains("key"));
    assert!(check_record(&gfx(1)).is_ok());
}

fn list_of(entries: &[(bool, Vec<u8>)]) -> List {
    read_list(&encode_list(entries, [0; 32]).unwrap()).unwrap()
}

fn sizes(dir: &Path) -> (u64, u64) {
    let len = |name: &str| std::fs::metadata(dir.join(name)).map_or(0, |m| m.len());
    (len(super::super::SHADERS), len(super::super::PIPELINES))
}

#[test]
fn importer_adds_found_containers_and_recipes_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let list = list_of(&[(true, gfx(1)), (false, compute(3))]);
    let mut importer = Importer::open(dir, &list).unwrap();
    assert_eq!(importer.missing(), 3);
    for n in [1, 2, 3] {
        assert!(importer.offer(&container(n)).unwrap());
    }
    assert_eq!(importer.missing(), 0);
    let merged = importer.finish(&list).unwrap();
    assert_eq!(merged, Merged { total: 2, added: 2, known: 0, missing: 0, used: 1 });
    let recipes = recipes::Recipes::open(dir, None).unwrap();
    assert_eq!(recipes.iter().count(), 2);
    let mut seen = 0;
    let file = std::fs::File::open(dir.join(super::super::SHADERS)).unwrap();
    super::super::walk_shader_file(&file, |_, _, _, _| seen += 1).unwrap();
    assert_eq!(seen, 3);
    let before = sizes(dir);
    let again = Importer::open(dir, &list).unwrap();
    assert_eq!(again.missing(), 0);
    let merged = again.finish(&list).unwrap();
    assert_eq!((merged.added, merged.known), (0, 2));
    assert_eq!(sizes(dir), before);
}

#[test]
fn importer_skips_entries_whose_containers_are_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let list = list_of(&[(true, gfx(1))]);
    let mut importer = Importer::open(dir, &list).unwrap();
    assert!(importer.offer(&container(1)).unwrap());
    let merged = importer.finish(&list).unwrap();
    assert_eq!((merged.added, merged.missing, merged.used), (0, 1, 0));
    assert_eq!(sizes(dir).1, 0);
}

#[test]
fn importer_ignores_offered_containers_nobody_wants() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let list = list_of(&[(false, compute(3))]);
    let mut importer = Importer::open(dir, &list).unwrap();
    let before = sizes(dir);
    assert!(!importer.offer(&container(99)).unwrap());
    importer.flush().unwrap();
    assert_eq!(sizes(dir), before);
}

#[test]
fn importer_writes_imported_used_as_sorted_unique_keys_with_cap() {
    let key = |c: char| c.to_string().repeat(32);
    let before = format!("{}\nnot a key\n{}\n{}\n", key('c'), key('a'), key('A'));
    let text = merge_used(&before, vec![key('b'), key('c')], 100);
    assert_eq!(text, [key('a'), key('b'), key('c')].join("\n"));
    let capped = merge_used(&before, vec![key('b')], 2);
    assert_eq!(capped, [key('a'), key('b')].join("\n"));
}

#[test]
fn importer_writes_the_used_file_from_present_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let list = list_of(&[(true, gfx(1)), (true, gfx(20))]);
    let mut importer = Importer::open(dir, &list).unwrap();
    for n in [1, 2] {
        importer.offer(&container(n)).unwrap();
    }
    let merged = importer.finish(&list).unwrap();
    assert_eq!((merged.added, merged.missing, merged.used), (1, 1, 1));
    let text = std::fs::read_to_string(dir.join(IMPORTED_USED_FILE)).unwrap();
    let present = list.entries.iter().find(|e| e.stages()[0].1 == hash(1)).unwrap();
    assert_eq!(text, key_hex(present.key()));
}

fn with_topology(t: i32) -> Vec<u8> {
    let mut g = state();
    g.topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE(t);
    record(&[(VERTEX, hash(1)), (PIXEL, hash(2))], Some(&g))
}

#[test]
fn rectangle_and_quad_recipes_pass_the_check() {
    for t in [super::super::super::host::RECTANGLES, super::super::super::host::QUADS] {
        assert!(check_record(&with_topology(t)).is_ok(), "{t}");
    }
    for t in [5, 7, 18, 20, 31, 33, -1] {
        assert!(check_record(&with_topology(t)).is_err(), "{t}");
    }
}

#[test]
fn rectangle_and_quad_recipes_survive_export_and_import() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let records = [with_topology(19), with_topology(32)];
    let mut sorted = records.to_vec();
    sorted.sort_by_key(|r| r[..16].to_vec());
    assert_ne!(sorted[0][..16], sorted[1][..16]);
    put_catalogue(dir, &records, &[]);
    let exported = export_list(dir, GAME, false).unwrap();
    assert_eq!((exported.entries, exported.skipped_invalid), (2, 0));
    let list = read_list(&exported.bytes).unwrap();
    let kept: Vec<_> = list.entries.iter().map(|e| e.record().to_vec()).collect();
    assert_eq!(kept, sorted);
}

#[test]
fn refuses_a_step_rate_on_per_vertex_data() {
    let mut per_vertex = state();
    per_vertex.inputs[0].InstanceDataStepRate = 1;
    let rejected = check_record(&record(&[(VERTEX, hash(1)), (PIXEL, hash(2))], Some(&per_vertex)));
    assert!(why(rejected).contains("input element"));
    let mut per_instance = state();
    per_instance.inputs[0].InputSlotClass = D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA;
    per_instance.inputs[0].InstanceDataStepRate = 4;
    assert!(check_record(&record(&[(VERTEX, hash(1)), (PIXEL, hash(2))], Some(&per_instance))).is_ok());
}

/// A header that passes the magic and version checks.
fn header_bytes(entries: u32, body_len: u64, packed_len: u64) -> Vec<u8> {
    let mut bytes = sample()[..HEADER_LEN].to_vec();
    bytes = patched(bytes, 12, &entries.to_le_bytes());
    bytes = patched(bytes, 16, &body_len.to_le_bytes());
    patched(bytes, 88, &packed_len.to_le_bytes())
}

#[test]
fn refuses_a_body_length_the_packed_stream_cannot_inflate_to() {
    let lying = header_bytes(65_457, MAX_BODY, 1);
    assert!(why(read_header(&lying)).contains("packed stream"));
    let tiny = patched(sample(), 88, &1u64.to_le_bytes());
    assert_eq!(code(read_list(&tiny)), "list_invalid");
    let honest = header_bytes(65_457, MAX_BODY, MAX_BODY / 1000);
    assert!(read_header(&honest).is_ok());
}

#[test]
fn entry_cap_is_one_fewer_than_the_first_refused_list() {
    assert_eq!(MAX_ENTRIES, 262_144);
    let at_cap = header_bytes(MAX_ENTRIES, u64::from(MAX_ENTRIES) * 60, 1 << 20);
    assert_eq!(read_header(&at_cap).unwrap().entries, MAX_ENTRIES);
    let over = header_bytes(MAX_ENTRIES + 1, u64::from(MAX_ENTRIES + 1) * 60, 1 << 20);
    assert_eq!(code(read_header(&over)), "list_too_large");
}

#[test]
fn export_refuses_more_records_than_an_import_takes() {
    let over: Vec<(bool, Vec<u8>)> = vec![(false, Vec::new()); MAX_ENTRIES as usize + 1];
    assert_eq!(code(encode_list(&over, GAME)), "list_too_large");
}
