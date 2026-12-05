use std::collections::HashSet;

use super::*;

/// Module 0 is the title (`TITLE`), 1 a system library (`SYS`), 2 our own
/// code (`OURS`); each has a few functions, and the title has a hole at
/// 0x500.
const TITLE: u64 = 0x1000_0000;
const SYS: u64 = 0x2000_0000;
const OURS: u64 = 0x3000_0000;
const SIZE: u64 = 0x100_0000;

struct Fake {
    seen: Vec<u32>,
    syscalls: HashSet<u64>,
    many: bool,
}

impl Fake {
    fn new() -> Self {
        Fake {
            seen: Vec::new(),
            syscalls: HashSet::new(),
            many: false,
        }
    }
}

fn functions(module: u32, many: bool) -> Vec<(u64, u64)> {
    match module {
        0 if many => (0..100)
            .map(|i| (0x10000 + i * 0x100, 0x10000 + (i + 1) * 0x100))
            .collect(),
        0 => vec![(0x100, 0x200), (0x200, 0x300), (0x300, 0x400)],
        1 => vec![(0x100, 0x180)],
        _ => vec![(0x1000, 0x1100)],
    }
}

impl Resolver for Fake {
    fn locate(&mut self, address: u64) -> Located {
        for (module, base) in [(0u32, TITLE), (1, SYS), (2, OURS)] {
            if (base..base + SIZE).contains(&address) {
                if !self.seen.contains(&module) {
                    self.seen.push(module);
                }
                let rva = address - base;
                let function = functions(module, self.many)
                    .into_iter()
                    .find(|&(b, e)| (b..e).contains(&rva));
                return Located {
                    module: Some(module),
                    rva,
                    function,
                    ours: module == 2,
                };
            }
        }
        Located {
            module: None,
            rva: 0,
            function: None,
            ours: false,
        }
    }
    fn follows_syscall(&mut self, address: u64) -> bool {
        self.syscalls.contains(&address)
    }
    fn modules(&self) -> Vec<Module> {
        let mut seen = self.seen.clone();
        seen.sort_unstable();
        let name = |m| ["game.exe", "ntdll.dll", "orla.exe"][m as usize].to_string();
        seen.into_iter()
            .map(|m| Module {
                index: m,
                base: [TITLE, SYS, OURS][m as usize],
                name: name(m),
            })
            .collect()
    }
}

fn meta() -> Meta {
    Meta {
        number: 3,
        from_ms: 1000,
        to_ms: 31_000,
        rounds: 40,
        every_ms: 10,
        rescues: 1,
        title: (TITLE, SIZE, "game.exe".to_string()),
        phases: BTreeMap::from([(7, 25), (2, 15)]),
        threads: HashMap::new(),
    }
}

fn counts(list: &[(u32, u32, &[u64], u64)]) -> Counts {
    list.iter()
        .map(|&(t, p, f, n)| ((t, p, f.to_vec()), n))
        .collect()
}

fn lines(text: &str, prefix: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.split(' ').next() == Some(prefix))
        .map(str::to_string)
        .collect()
}

fn render_with(list: &[(u32, u32, &[u64], u64)], fake: &mut Fake) -> Report {
    render(&meta(), &counts(list), fake)
}

#[test]
fn an_empty_window_still_writes_the_fixed_lines() {
    let mut fake = Fake::new();
    let report = render_with(&[], &mut fake);
    let expected = "hot 1\n\
        window 3 1000 31000 40 10 0 1\n\
        title 10000000 1000000 game.exe\n\
        phase 2 15\n\
        phase 7 25\n\
        where title 0\n\
        where ours 0\n\
        where syscall 0\n\
        where other 0\n";
    assert_eq!(report.summary, expected);
    assert_eq!(report.stacks, "stacks 1\n");
    assert_eq!((report.samples, report.by_where), (0, [0; 4]));
}

#[test]
fn self_inside_caller_and_under_count_the_title_functions() {
    // A = 0x100, B = 0x200 in the title.
    let a = TITLE + 0x110;
    let b = TITLE + 0x230;
    let mut fake = Fake::new();
    let report = render_with(
        &[(1, 7, &[a, b], 5), (2, 7, &[a, TITLE + 0x144, b], 3)],
        &mut fake,
    );
    let s = &report.summary;
    // A is the innermost frame of 8 samples, by two threads.
    assert_eq!(lines(s, "self"), ["self 8 100 200 2"]);
    assert_eq!(lines(s, "inside"), ["inside 100 110 8"]);
    // The caller of A: B (5) and A itself, in recursion (3); equal keys
    // would be ordered by the key, these are not equal.
    assert_eq!(lines(s, "caller"), ["caller 100 200 5", "caller 100 100 3"]);
    // Each function counts once per sample, however often it recurs.
    assert_eq!(lines(s, "under"), ["under 8 100 200", "under 8 200 300"]);
    assert_eq!(
        lines(s, "where"),
        [
            "where title 8",
            "where ours 0",
            "where syscall 0",
            "where other 0"
        ]
    );
    assert_eq!(report.samples, 8);
}

#[test]
fn a_return_address_is_looked_up_one_byte_back() {
    // The return address is the first byte of B: the call was the last
    // instruction of A, so the caller is A.
    let mut fake = Fake::new();
    let report = render_with(&[(1, 0, &[TITLE + 0x310, TITLE + 0x200], 4)], &mut fake);
    assert_eq!(lines(&report.summary, "caller"), ["caller 300 100 4"]);
    assert_eq!(
        lines(&report.summary, "under"),
        ["under 4 100 200", "under 4 300 400"]
    );
    // The stack keeps the address itself.
    assert_eq!(lines(&report.stacks, "stack"), ["stack 1 0 4 0:310;0:200"]);
}

#[test]
fn an_address_without_unwind_data_is_a_64_byte_bucket() {
    let mut fake = Fake::new();
    // 0x520 is in the hole: its bucket is 0x500..0x540.
    let report = render_with(
        &[
            (1, 0, &[TITLE + 0x520], 2),
            (1, 0, &[TITLE + 0x53f], 1),
            (1, 0, &[TITLE + 0x540], 1),
        ],
        &mut fake,
    );
    assert_eq!(
        lines(&report.summary, "self"),
        ["self 3 500 540 1", "self 1 540 580 1"]
    );
    assert_eq!(
        lines(&report.summary, "inside"),
        ["inside 500 520 2", "inside 500 53f 1", "inside 540 540 1"]
    );
    // Another module's leaf with no entry (0x500 in ours) is a bucket too.
    let report = render_with(&[(1, 0, &[OURS + 0x4a5], 1)], &mut fake);
    assert_eq!(lines(&report.summary, "leaf"), ["leaf 1 2:480"]);
}

#[test]
fn calls_name_the_function_just_inside_the_innermost_title_frame() {
    let mut fake = Fake::new();
    let nowhere = 0x7fff_0000_0000u64;
    let report = render_with(
        &[
            // system, ours, title C (0x300), title B
            (
                1,
                0,
                &[SYS + 0x120, OURS + 0x1010, TITLE + 0x308, TITLE + 0x209],
                6,
            ),
            // no module, title C
            (1, 0, &[nowhere, TITLE + 0x308], 2),
            // the title's own samples are not calls
            (1, 0, &[TITLE + 0x308, SYS + 0x120], 9),
        ],
        &mut fake,
    );
    assert_eq!(
        lines(&report.summary, "calls"),
        ["calls 6 300 2:1000", "calls 2 300 -:7fff00000000"]
    );
    // The title is under all three.
    assert_eq!(lines(&report.summary, "under")[0], "under 17 300 400");
}

#[test]
fn leaves_syscalls_and_where_split_the_samples_by_frame_zero() {
    let mut fake = Fake::new();
    fake.syscalls.insert(SYS + 0x120);
    let nowhere = 0x00de_adbe_ef45_u64;
    let report = render_with(
        &[
            (1, 0, &[TITLE + 0x110], 1),
            (2, 0, &[OURS + 0x1010], 2),
            (3, 0, &[SYS + 0x140], 3),
            (4, 0, &[SYS + 0x120, TITLE + 0x110], 4),
            (5, 0, &[nowhere], 5),
        ],
        &mut fake,
    );
    let s = &report.summary;
    assert_eq!(
        lines(s, "where"),
        [
            "where title 1",
            "where ours 2",
            "where syscall 4",
            "where other 8"
        ]
    );
    assert_eq!(report.by_where, [1, 2, 4, 8]);
    // Ours and other, not syscalls; no module is its 64-byte bucket.
    assert_eq!(
        lines(s, "leaf"),
        ["leaf 5 -:deadbeef40", "leaf 3 1:100", "leaf 2 2:1000"]
    );
    assert_eq!(lines(s, "syscall"), ["syscall 4 1:120"]);
    // The syscall sample is not the title's own, but it is under it.
    assert_eq!(lines(s, "self"), ["self 1 100 200 1"]);
    assert_eq!(lines(s, "under"), ["under 5 100 200"]);
    assert_eq!(lines(s, "calls"), ["calls 4 100 1:100"]);
}

#[test]
fn threads_come_by_samples_then_id_with_their_times_and_kinds() {
    let mut fake = Fake::new();
    let mut m = meta();
    m.threads.insert(
        9,
        ThreadMeta {
            user_ms: 120,
            kernel_ms: 30,
            start: TITLE + 0x10,
            name: "render main".into(),
        },
    );
    let c = counts(&[
        (9, 0, &[TITLE + 0x110], 4),
        (9, 1, &[OURS + 0x1010], 2),
        (3, 0, &[SYS + 0x140], 6),
        (5, 0, &[SYS + 0x140], 6),
    ]);
    let report = render(&m, &c, &mut fake);
    assert_eq!(
        lines(&report.summary, "thread"),
        [
            "thread 3 6 0 0 0 0 0 6 - -",
            "thread 5 6 0 0 0 0 0 6 - -",
            "thread 9 6 120 30 4 2 0 0 0:10 render main",
        ]
    );
}

#[test]
fn every_top_list_is_cut_and_ties_are_ordered_by_key() {
    let mut fake = Fake::new();
    fake.many = true;
    // 90 functions, each hit once, all at function k's first byte + 4.
    let list: Vec<(u32, u32, Vec<u64>, u64)> = (0..90u64)
        .map(|k| {
            (
                1,
                0,
                vec![TITLE + 0x10000 + k * 0x100 + 4],
                1 + (k == 89) as u64,
            )
        })
        .collect();
    let borrowed: Vec<(u32, u32, &[u64], u64)> = list
        .iter()
        .map(|(t, p, f, n)| (*t, *p, f.as_slice(), *n))
        .collect();
    let report = render_with(&borrowed, &mut fake);
    let selfs = lines(&report.summary, "self");
    assert_eq!(selfs.len(), 80);
    // The heaviest first, then by begin ascending.
    assert_eq!(selfs[0], "self 2 15900 15a00 1");
    assert_eq!(selfs[1], "self 1 10000 10100 1");
    assert_eq!(selfs[79], "self 1 14e00 14f00 1");
    // Inside lines come for the 24 best functions only.
    assert_eq!(lines(&report.summary, "inside").len(), 24);
    assert_eq!(lines(&report.summary, "under").len(), 80);
}

#[test]
fn a_stack_keeps_24_frames_and_names_a_frame_without_module_by_address() {
    let mut fake = Fake::new();
    let mut deep: Vec<u64> = vec![TITLE + 0x110];
    deep.extend((0..30).map(|_| TITLE + 0x244));
    let report = render_with(
        &[
            (2, 1, &[0x1234_5678, TITLE + 0x110], 2),
            (1, 1, &deep, 7),
            (1, 0, &[TITLE + 0x110], 7),
        ],
        &mut fake,
    );
    let stacks = lines(&report.stacks, "stack");
    assert_eq!(stacks.len(), 3);
    // By count, then thread, then phase.
    assert!(stacks[0].starts_with("stack 1 0 7 0:110"), "{}", stacks[0]);
    let long = &stacks[1];
    assert!(long.starts_with("stack 1 1 7 0:110;0:244;"), "{long}");
    assert_eq!(long.split(' ').nth(4).unwrap().split(';').count(), 24);
    assert_eq!(stacks[2], "stack 2 1 2 -:12345678;0:110");
    assert!(
        report
            .stacks
            .starts_with("stacks 1\nmodule 0 10000000 game.exe\n")
    );
}

#[test]
fn modules_are_listed_the_same_in_both_files() {
    let mut fake = Fake::new();
    let report = render_with(
        &[(1, 0, &[SYS + 0x120, OURS + 0x1010, TITLE + 0x110], 1)],
        &mut fake,
    );
    let modules = [
        "module 0 10000000 game.exe",
        "module 1 20000000 ntdll.dll",
        "module 2 30000000 orla.exe",
    ];
    assert_eq!(lines(&report.summary, "module"), modules);
    assert_eq!(lines(&report.stacks, "module"), modules);
    assert_eq!(
        lines(&report.summary, "title"),
        ["title 10000000 1000000 game.exe"]
    );
    assert_eq!(
        lines(&report.summary, "window"),
        ["window 3 1000 31000 40 10 1 1"]
    );
}

#[test]
fn ties_in_every_list_are_ordered_by_key() {
    let nowhere = 0x7fff_0000_0000u64;
    // Fed in the reverse of the order they must come out in.
    let render_of = |list: &[(u32, u32, &[u64], u64)], syscalls: &[u64]| {
        let mut fake = Fake::new();
        fake.syscalls.extend(syscalls.iter().copied());
        render_with(list, &mut fake).summary
    };
    let s = render_of(
        &[
            (1, 0, &[OURS + 0x1010], 1),
            (1, 0, &[SYS + 0x200], 1),
            (1, 0, &[SYS + 0x110], 1),
            (1, 0, &[nowhere], 1),
        ],
        &[],
    );
    assert_eq!(
        lines(&s, "leaf"),
        [
            "leaf 1 -:7fff00000000",
            "leaf 1 1:100",
            "leaf 1 1:200",
            "leaf 1 2:1000"
        ]
    );
    let s = render_of(
        &[(1, 0, &[SYS + 0x220], 1), (1, 0, &[SYS + 0x120], 1)],
        &[SYS + 0x220, SYS + 0x120],
    );
    assert_eq!(lines(&s, "syscall"), ["syscall 1 1:120", "syscall 1 1:220"]);
    let s = render_of(
        &[
            (1, 0, &[SYS + 0x120, TITLE + 0x308], 1),
            (1, 0, &[SYS + 0x120, TITLE + 0x208], 1),
            (1, 0, &[OURS + 0x1010, TITLE + 0x208], 1),
        ],
        &[],
    );
    assert_eq!(
        lines(&s, "calls"),
        ["calls 1 200 1:100", "calls 1 200 2:1000", "calls 1 300 1:100"]
    );
    let s = render_of(
        &[(1, 0, &[TITLE + 0x150], 1), (1, 0, &[TITLE + 0x120], 1)],
        &[],
    );
    assert_eq!(
        lines(&s, "inside"),
        ["inside 100 120 1", "inside 100 150 1"]
    );
    let s = render_of(
        &[
            (1, 0, &[TITLE + 0x110, TITLE + 0x310], 1),
            (1, 0, &[TITLE + 0x110, TITLE + 0x210], 1),
        ],
        &[],
    );
    assert_eq!(
        lines(&s, "caller"),
        ["caller 100 200 1", "caller 100 300 1"]
    );
}

#[test]
fn a_return_address_at_the_start_of_a_bucket_belongs_to_the_bucket_before() {
    let mut fake = Fake::new();
    // 0x540 is the first byte of the bucket 0x540..0x580, but as a return
    // address it is the end of the hole's bucket 0x500..0x540.
    let report = render_with(&[(1, 0, &[TITLE + 0x310, TITLE + 0x540], 2)], &mut fake);
    assert_eq!(lines(&report.summary, "caller"), ["caller 300 500 2"]);
    assert_eq!(
        lines(&report.summary, "under"),
        ["under 2 300 400", "under 2 500 540"]
    );
    assert_eq!(
        lines(&report.stacks, "stack"),
        ["stack 1 0 2 0:310;0:540"]
    );
}
