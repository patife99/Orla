use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

use super::*;

/// The base and size of the image this test runs from.
fn this_image() -> (usize, usize) {
    // SAFETY: a null name asks for the process's own executable.
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
    // SAFETY: the headers of a mapped image: `e_lfanew` is at 0x3c, and
    // `SizeOfImage` is 0x50 bytes into the NT headers.
    let size = unsafe {
        let nt = (base as *const u8).add((base as *const u8).add(0x3c).cast::<u32>().read_unaligned() as usize);
        nt.add(0x50).cast::<u32>().read_unaligned() as usize
    };
    (base, size)
}

/// A summary line's numbers: the fields from the second on that parse.
fn numbers(line: &str) -> Vec<u64> {
    line.split(' ').skip(1).filter_map(|f| f.parse().ok()).collect()
}

fn line<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix} line in {text}"))
}

/// The real sampler, in this process, on a thread that spins, for two
/// windows: the files come out whole, each window counts and times only
/// itself, and the spinner (in this image, the "title") is sampled.
#[test]
fn the_sampler_writes_both_files_of_each_window() {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let spinner = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            // SAFETY: plain query.
            tx.send(unsafe { GetCurrentThreadId() }).expect("the id is sent");
            let mut n = 0u64;
            while !stop.load(Ordering::Relaxed) {
                n = std::hint::black_box(n.wrapping_add(1));
            }
            n
        })
    };
    let id = rx.recv().expect("the spinner's id");
    let dir = tempfile::tempdir().expect("a temporary folder");
    let config = Config {
        every: Duration::from_millis(5),
        window: Duration::from_millis(1500),
        windows: 2,
    };
    let (base, size) = this_image();
    sample(dir.path(), config, (base, size), || 7);
    stop.store(true, Ordering::Relaxed);
    spinner.join().expect("the spinner ends");

    let mut ended = 0;
    for number in 0..2u64 {
        let summary = std::fs::read_to_string(dir.path().join(format!("hot-{number:03}.txt")))
            .expect("the summary was written");
        let stacks = std::fs::read_to_string(dir.path().join(format!("hot-{number:03}-stacks.txt")))
            .expect("the stacks were written");
        assert!(summary.starts_with("hot 1\n"), "{summary}");
        assert!(stacks.starts_with("stacks 1\n"), "{stacks}");
        assert!(stacks.lines().any(|l| l.starts_with("stack ")), "{stacks}");
        // window <n> <from> <to> <rounds> <every> <samples> <rescues>
        let window = numbers(line(&summary, "window "));
        assert_eq!(window[0], number);
        assert!(window[3] > 0, "no rounds: {summary}");
        assert_eq!(window[4], 5);
        assert!(window[2] >= window[1] + 1500, "{summary}");
        assert!(window[1] >= ended, "a window begins after the last one ended");
        ended = window[2];
        assert!(
            line(&summary, "title ").starts_with(&format!("title {base:x} {size:x} ")),
            "{summary}"
        );
        assert!(
            line(&summary, "module 0 ").starts_with(&format!("module 0 {base:x} ")),
            "{summary}"
        );
        // The spinner is in this image: its samples are the title's.
        let title: u64 = numbers(line(&summary, "where title "))[0];
        assert!(title > 0, "nothing was the title's: {summary}");
        // thread <id> <samples> <user ms> <kernel ms> <title> ... <start> <name>
        let mine = summary
            .lines()
            .filter(|l| l.starts_with("thread "))
            .find(|l| l.split(' ').nth(1) == Some(&id.to_string()))
            .unwrap_or_else(|| panic!("the spinner was not sampled: {summary}"));
        let fields: Vec<&str> = mine.split(' ').collect();
        assert!(fields.len() >= 11, "a thread line has all its fields: {mine}");
        let [samples, user, kernel, in_title] = [2, 3, 4, 5].map(|i| fields[i].parse::<u64>().expect("a number"));
        // One sample per thread per round, and the counts start over.
        assert!(samples > 0 && samples <= window[3], "{mine} of {} rounds", window[3]);
        assert!(in_title > 0, "{mine}");
        // The processor time is the window's own, not the thread's total.
        let wall = window[2] - window[1];
        assert!(user + kernel > 0, "{mine}");
        assert!(user + kernel <= wall + 300, "{mine} in {wall} ms");
    }
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .expect("the folder reads")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(left.is_empty(), "left over: {left:?}");
}

/// A thread that has ended is closed and forgotten; one that runs is kept.
#[test]
fn an_ended_thread_is_pruned() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let parked = std::thread::spawn(move || {
        // SAFETY: plain query.
        tx.send(unsafe { GetCurrentThreadId() }).expect("the id is sent");
        stop_rx.recv().ok();
    });
    let id = rx.recv().expect("the thread's id");
    let mut threads = HashMap::new();
    choose(&mut threads, &mut Vec::new(), &[]);
    assert!(threads.contains_key(&id));
    prune_exited(&mut threads);
    assert!(threads.contains_key(&id), "a running thread is kept");
    stop_tx.send(()).expect("the thread is waiting");
    parked.join().expect("the thread ends");
    prune_exited(&mut threads);
    assert!(!threads.contains_key(&id), "an ended thread is dropped");
    for t in threads.values().filter(|t| !t.handle.is_null()) {
        // SAFETY: opened by `choose`, closed here only.
        unsafe { CloseHandle(t.handle) };
    }
}
