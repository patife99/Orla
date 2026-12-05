use std::collections::HashMap;

use super::container::SigElement;
use super::counted::{self, Count, LiteralLoops, Rel};
use super::*;
use crate::native::{PsInput, StageIo, Usage};

/// `SPI_PS_INPUT_ADDR` bit: PERSP_CENTER.
const PERSP_CENTER: u32 = 1 << 1;
const S_ENDPGM: u32 = 0xBF81_0000;

/// `exp mrt0, v<r>, v<r>, v<r>, v<r> done vm`.
fn exp_mrt0(r: u32) -> [u32; 2] {
    [0xF800_180F, r * 0x0101_0101]
}

fn element(name: &str, kind: u8, row: u32) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp: 0,
        row: Some(row),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    }
}

/// Translates a pixel program with the input VGPRs `input_addr` enables and
/// one float4 TEXCOORD0 attribute (attr 0, row 0).
fn pixel(words: &[u32], input_addr: u32) -> Result<HostShader, ShaderError> {
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 8,
        layout: vec![],
        used: vec![],
        io: StageIo::Ps {
            inputs: vec![PsInput {
                usage: Usage::Generic,
                row: 0,
                mask: 0b1111,
                attr: 0,
                flat: false,
                fp16: false,
                pack2: false,
                row2: 0,
            }],
            input_addr,
            db_shader_control: 0,
            patches: vec![],
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let mut target = element("SV_Target", 16, 0);
    target.usage = 15;
    let isg1 = container::signature(&[element("TEXCOORD", 0, 0)], true);
    let osg1 = container::signature(&[target], false);
    let bytes = crate::dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes).unwrap();
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs)?;
    let res = resource::track(&p, &native.layout, native.stage, None)?;
    let io = io::raise(&p, &native)?;
    let st = structure::structure(&p)?;
    emit(&c, &native, &p, &st, &io, &res)
}

fn validate(shader: &HostShader) {
    #[cfg(windows)]
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref()) {
        v.validate(&mut shader.dxil.clone()).unwrap();
    }
    let _ = shader;
}

/// What the recogniser finds in `words` as a program with cap `cap`.
fn census(words: &[u32], cap: u32) -> (HashMap<usize, u32>, LiteralLoops) {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, false, 8).unwrap();
    let order = ir::reverse_postorder(&p.blocks);
    let mut rpo = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        rpo[b] = n;
    }
    let reached = |b: usize| rpo[b] != usize::MAX;
    let back = |h: usize, q: usize| reached(q) && rpo[h] <= rpo[q];
    let headers: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&b| p.blocks[b].preds.iter().any(|&q| back(b, q)))
        .collect();
    counted::own_counts(&p, &headers, back, reached, cap)
}

fn with_switch<T>(on: bool, f: impl FnOnce() -> T) -> T {
    counted::TEST_COUNTED_LOOPS.set(Some(on));
    let out = f();
    counted::TEST_COUNTED_LOOPS.set(None);
    out
}

/// FNV-1a, 64 bits.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A pixel program whose loop counts `s4` from 0 to `n`.
fn counting_pixel(n: u32) -> Vec<u32> {
    let [e0, e1] = exp_mrt0(1);
    vec![
        0xBE84_0380, // @0 s_mov_b32 s4, 0
        0x7E02_0280, // @4 v_mov_b32 v1, 0
        0x0602_02F2, // @8 v_add_f32 v1, 1.0, v1
        0x8004_8104, // @12 s_add_u32 s4, s4, 1
        0xBF0A_FF04, // @16 s_cmp_lt_u32 s4, n
        n,
        0xBF85_FFFB, // @24 s_cbranch_scc1 back to @8
        e0,          // @28
        e1,
        S_ENDPGM, // @36
    ]
}

/// The length and fingerprint of the pixel translation of
/// `counting_pixel(1000)` with the switch off.
const SWITCH_OFF_1000: (usize, u64) = (1951, 0xb83f_016b_e46f_f291);

fn count(start: u32, step: u32, ahead: u32, rel: Rel, signed: bool, bound: u32, stays: bool) -> Count {
    Count { start, step, ahead, rel, signed, bound, stays }
}

#[test]
fn the_switch_is_on_only_for_1() {
    use std::ffi::OsStr;
    assert!(!counted::switch_on(None));
    for off in ["0", "true", " 1", ""] {
        assert!(!counted::switch_on(Some(OsStr::new(off))), "{off:?}");
    }
    assert!(counted::switch_on(Some(OsStr::new("1"))));
}

#[test]
fn a_limit_is_never_below_the_cap() {
    assert_eq!(counted::limit(128, None), 128);
    assert_eq!(counted::limit(128, Some(100)), 128);
    assert_eq!(counted::limit(128, Some(1000)), 1000);
    assert_eq!(counted::limit(4096, Some(1000)), 4096);
}

#[test]
fn compares_name_their_relation_sign_and_bound() {
    assert_eq!(counted::relation("s_cmp_lt_u32"), Some((Rel::Lt, false, false)));
    assert_eq!(counted::relation("s_cmpk_ge_i32"), Some((Rel::Ge, true, true)));
    assert_eq!(counted::relation("s_cmp_lg_i32"), Some((Rel::Ne, true, false)));
    assert_eq!(counted::relation("s_cmp_eq_u64"), None);
    assert_eq!(counted::relation("s_bitcmp1_b32"), None);
    assert_eq!(counted::relation("s_add_u32"), None);
}

#[test]
fn a_count_is_followed_through_wrapping_and_sign() {
    let followed = counted::FOLLOWED;
    let lt = count(0, 1, 1, Rel::Lt, false, 1000, true);
    assert_eq!(counted::passes_of(lt, followed), Some(1000));
    let wrapped = count(0xFFFF_FFF0, 1, 0, Rel::Lt, false, 0xFFFF_FFFF, true);
    assert_eq!(counted::passes_of(wrapped, followed), Some(16));
    let down = count(1000, 0xFFFF_FFFF, 0xFFFF_FFFF, Rel::Gt, true, 0, true);
    assert_eq!(counted::passes_of(down, followed), Some(1000));
    let eq = count(0, 1, 1, Rel::Eq, false, 500, false);
    assert_eq!(counted::passes_of(eq, followed), Some(500));
    let never = count(1, 2, 0, Rel::Ne, false, 0, true);
    assert_eq!(counted::passes_of(never, 100), None);
}

#[test]
fn the_census_is_kept_only_inside_its_wrapper() {
    counted::note(LiteralLoops { cap: 9, ..LiteralLoops::default() });
    let ((), found) = counted::with_literal_loops(|| ());
    assert_eq!(found, LiteralLoops::default());
    let a = LiteralLoops { cap: 1, raised: 1, ..LiteralLoops::default() };
    let b = LiteralLoops { cap: 2, held: 3, ..LiteralLoops::default() };
    let ((), found) = counted::with_literal_loops(|| {
        counted::note(a);
        counted::note(b);
    });
    assert_eq!(found, b);
}

fn one_raised(words: &[u32], passes: u32) {
    let (own, found) = census(words, 128);
    assert_eq!(own.values().copied().collect::<Vec<_>>(), vec![passes]);
    assert_eq!(found.raised, 1);
    assert_eq!(found.most, passes);
}

#[test]
fn a_loop_counting_to_a_literal_is_raised_past_the_cap() {
    let words = [0xBE84_0380, 0x8004_8104, 0xBF0A_FF04, 1000, 0xBF85_FFFC, S_ENDPGM];
    let (own, found) = census(&words, 128);
    assert_eq!(own.len(), 1);
    assert_eq!(own.values().copied().next(), Some(1000));
    assert_eq!(
        found,
        LiteralLoops { cap: 128, loops: 1, counted: 1, raised: 1, held: 0, most: 1000, held_most: 0 }
    );
}

#[test]
fn a_cmpk_bound_is_read_as_its_immediate() {
    // s_cmpk_lt_u32 s4, 300
    one_raised(&[0xBE84_0380, 0x8004_8104, 0xB684_012C, 0xBF85_FFFD, S_ENDPGM], 300);
}

#[test]
fn a_counted_down_signed_loop_is_raised() {
    // s_movk_i32 s4, 1000; s_add_i32 s4, s4, -1; s_cmp_gt_i32 s4, 0
    one_raised(&[0xB004_03E8, 0x8104_C104, 0xBF02_8004, 0xBF85_FFFD, S_ENDPGM], 1000);
}

#[test]
fn a_loop_left_on_scc0_is_raised() {
    // s_cmp_eq_u32 s4, 500; s_cbranch_scc0
    one_raised(&[0xBE84_0380, 0x8004_8104, 0xBF06_FF04, 500, 0xBF84_FFFC, S_ENDPGM], 500);
}

#[test]
fn an_unrolled_loop_with_an_immediate_step_is_raised() {
    // s_addk_i32 s4, 3 after the +1: four a pass; s_cmpk_lt_u32 s4, 1024
    one_raised(
        &[0xBE84_0380, 0x8004_8104, 0xB784_0003, 0xB684_0400, 0xBF85_FFFC, S_ENDPGM],
        256,
    );
}

#[test]
fn a_loop_within_the_cap_keeps_the_cap() {
    let (own, found) = census(&counting_pixel(100), 128);
    assert!(own.is_empty());
    assert_eq!((found.counted, found.raised, found.held), (1, 0, 0));
}

#[test]
fn a_loop_past_the_most_passes_keeps_the_cap() {
    let (own, found) = census(&counting_pixel(5000), 128);
    assert!(own.is_empty());
    assert_eq!((found.counted, found.raised, found.held, found.held_most), (1, 0, 1, 5000));
}

#[test]
fn nested_counted_loops_keep_the_cap() {
    let words = [
        0xBE84_0380, // @0 s_mov_b32 s4, 0
        0xBE85_0380, // @4 s_mov_b32 s5, 0
        0x8005_8105, // @8 s_add_u32 s5, s5, 1
        0xBF0A_FF05, // @12 s_cmp_lt_u32 s5, 1000
        1000,
        0xBF85_FFFC, // @20
        0x8004_8104, // @24 s_add_u32 s4, s4, 1
        0xBF0A_FF04, // @28 s_cmp_lt_u32 s4, 1000
        1000,
        0xBF85_FFF7, // @36
        S_ENDPGM,    // @40
    ];
    let (own, found) = census(&words, 128);
    assert!(own.is_empty());
    assert_eq!((found.loops, found.counted, found.raised, found.held, found.held_most), (2, 2, 0, 2, 1000));
}

#[test]
fn a_loop_compared_with_a_register_is_not_counted() {
    let words = [0xBE84_0380, 0x8004_8104, 0xBF0A_0504, 0xBF85_FFFD, S_ENDPGM];
    let (own, found) = census(&words, 128);
    assert_eq!((found.loops, found.counted), (1, 0));
    assert!(own.is_empty());
}

#[test]
fn a_loop_started_from_an_input_is_not_counted() {
    let words = [0xBE84_0302, 0x8004_8104, 0xBF0A_FF04, 1000, 0xBF85_FFFC, S_ENDPGM];
    assert_eq!(census(&words, 128).1.counted, 0);
}

#[test]
fn a_loop_stepped_by_a_register_is_not_counted() {
    let words = [0xBE84_0380, 0x8004_0504, 0xBF0A_FF04, 1000, 0xBF85_FFFC, S_ENDPGM];
    assert_eq!(census(&words, 128).1.counted, 0);
}

#[test]
fn a_loop_that_never_meets_its_bound_is_not_counted() {
    // s4 = 1, += 2, until s4 == 0 (s_cmp_lg_u32 s4, 0)
    let words = [0xBE84_0381, 0x8004_8204, 0xBF07_8004, 0xBF85_FFFD, S_ENDPGM];
    assert_eq!(census(&words, 128).1.counted, 0);
}

#[test]
fn a_loop_on_exec_is_not_counted() {
    let words = [
        0xD765_0000, 0x0001_00C1, // v_mbcnt_lo_u32_b32 v0, -1, 0
        0x7E02_0280, // v_mov_b32 v1, 0
        0xBE97_037E, // s_mov_b32 s23, exec_lo
        0x7E18_0500, // v_readfirstlane_b32 s12, v0
        0x7D84_000C, // v_cmp_eq_u32 vcc, s12, v0
        0xBE95_3C6A, // s_and_saveexec_b32 s21, vcc_lo
        0xBF80_0000, // s_nop 0
        0x7E02_02FF, 0x3F80_0000, // v_mov_b32 v1, 1.0
        0x897E_157E, // s_xor_b32 exec_lo, exec_lo, s21
        0xBF89_FFF8, // s_cbranch_execnz loop
        0xBEFE_0317, // s_mov_b32 exec_lo, s23
        S_ENDPGM,
    ];
    let (own, found) = census(&words, 128);
    assert!(found.loops >= 1);
    assert_eq!(found.counted, 0);
    assert!(own.is_empty());
}

#[test]
fn switch_off_keeps_the_translation_as_it_was() {
    let shader = with_switch(false, || pixel(&counting_pixel(1000), PERSP_CENTER)).unwrap();
    let (len, fp) = (shader.dxil.len(), fingerprint(&shader.dxil));
    assert_eq!(
        (len, fp),
        SWITCH_OFF_1000,
        "record ({len}, 0x{fp:016x}) in SWITCH_OFF_1000 only when the pixel translation was meant to change"
    );
}

#[test]
fn switch_on_raises_only_a_literal_loop_past_the_cap() {
    let words = counting_pixel(1000);
    let (off, seen_off) =
        counted::with_literal_loops(|| with_switch(false, || pixel(&words, PERSP_CENTER).unwrap()));
    let (on, seen_on) =
        counted::with_literal_loops(|| with_switch(true, || pixel(&words, PERSP_CENTER).unwrap()));
    assert!(off.dxil != on.dxil, "the raised loop changed nothing");
    assert_eq!(seen_off, LiteralLoops::default());
    assert_eq!(
        seen_on,
        LiteralLoops { cap: 128, loops: 1, counted: 1, raised: 1, held: 0, most: 1000, held_most: 0 }
    );
    validate(&on);
}

#[test]
fn switch_on_leaves_a_loop_within_the_cap_alone() {
    let words = counting_pixel(100);
    let off = with_switch(false, || pixel(&words, PERSP_CENTER).unwrap());
    let (on, seen) =
        counted::with_literal_loops(|| with_switch(true, || pixel(&words, PERSP_CENTER).unwrap()));
    assert!(off.dxil == on.dxil, "the translation changed");
    assert_eq!((seen.counted, seen.raised), (1, 0));
}

#[test]
fn switch_on_leaves_a_data_dependent_loop_alone() {
    let [e0, e1] = exp_mrt0(1);
    let words = [
        0xBE84_0380, // @0 s_mov_b32 s4, 0
        0x7E0A_0500, // @4 v_readfirstlane_b32 s5, v0
        0x7E02_0280, // @8 v_mov_b32 v1, 0
        0x0602_02F2, // @12 v_add_f32 v1, 1.0, v1
        0x8004_8104, // @16 s_add_u32 s4, s4, 1
        0xBF0A_0504, // @20 s_cmp_lt_u32 s4, s5
        0xBF85_FFFC, // @24
        e0,          // @28
        e1,
        S_ENDPGM, // @36
    ];
    let off = with_switch(false, || pixel(&words, PERSP_CENTER).unwrap());
    let (on, seen) =
        counted::with_literal_loops(|| with_switch(true, || pixel(&words, PERSP_CENTER).unwrap()));
    assert!(off.dxil == on.dxil, "the translation changed");
    assert!(seen.loops >= 1);
    assert_eq!(seen.counted, 0);
}
