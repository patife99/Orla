//! The writer checks the complete on-disk prefix before each append. A failed
//! write keeps the original records queued; the next writer can retain a
//! complete prefix and discard a torn record without mixing two processes.
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{PIPELINES, SHADERS, recipes};

#[derive(Default)]
pub(super) struct Journal {
    ends: [u64; 2],
    pub(super) shaders: HashSet<[u8; 32]>,
    pub(super) pipelines: HashSet<[u8; 16]>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Open both files before repairing either. Deny concurrent writers without
/// the sidecar protocol on Windows, including replacing the named files.
fn open_data(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};

        options.share_mode(1); // FILE_SHARE_READ
        // During process teardown NT can release the sidecar lock before
        // closing the last data handle. Keep the gate and let that handle
        // close. A persistent conflict still returns to the queued writer.
        let deadline = Instant::now() + Duration::from_millis(400);
        let mut delay = Duration::from_millis(2);
        loop {
            match options.open(path) {
                Err(error) if error.raw_os_error() == Some(32) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(error);
                    }
                    std::thread::sleep(delay.min(left));
                    delay = (delay * 2).min(Duration::from_millis(32));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    options.open(path)
}

fn shaders(
    reader: &mut (impl Read + Seek),
    mut at: u64,
    end: u64,
    mut visit: impl FnMut(u8, [u8; 32], u64, u32),
) -> io::Result<u64> {
    reader.seek(SeekFrom::Start(at))?;
    let mut header = [0; 37];
    while end - at >= header.len() as u64 {
        reader.read_exact(&mut header)?;
        let size = u32::from_le_bytes(header[33..].try_into().unwrap());
        let data = at + header.len() as u64;
        if u64::from(size) > end - data {
            break;
        }
        reader.seek_relative(i64::from(size))?;
        visit(header[0], header[1..33].try_into().unwrap(), data, size);
        at = data + u64::from(size);
    }
    Ok(at)
}

pub(super) fn walk_shader_file(
    file: &File,
    visit: impl FnMut(u8, [u8; 32], u64, u32),
) -> io::Result<u64> {
    let len = file.metadata()?.len();
    shaders(&mut BufReader::new(file), 0, len, visit)
}

impl Journal {
    pub(super) fn append(&mut self, dir: &Path, pending: &[Vec<u8>; 2]) -> io::Result<()> {
        // Each operation owns a distinct handle. Closing it releases the lock,
        // including error returns and process termination.
        std::fs::create_dir_all(dir)?;
        let gate = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("known-catalogue.lock"))?;
        gate.lock()?;
        let mut files = [
            open_data(&dir.join(SHADERS))?,
            open_data(&dir.join(PIPELINES))?,
        ];
        self.recover(&mut files)?;
        let mut missing = Vec::new();
        let mut shader_ids = Vec::new();
        let input = &pending[0];
        let read = shaders(
            &mut Cursor::new(input),
            0,
            input.len() as u64,
            |_, id, at, len| {
                if !self.shaders.contains(&id) {
                    missing.extend_from_slice(&input[at as usize - 37..at as usize + len as usize]);
                    shader_ids.push(id);
                }
            },
        )?;
        if read != input.len() as u64 {
            return Err(invalid("incomplete queued shader record"));
        }
        self.write(&mut files[0], 0, &missing, !input.is_empty())?;
        self.shaders.extend(shader_ids);

        missing.clear();
        let mut keys = Vec::new();
        let input = &pending[1];
        let mut malformed = false;
        let read = recipes::walk(input, |r| {
            let Some(key) = input[r.clone()].first_chunk::<16>() else {
                malformed = true;
                return;
            };
            if !self.pipelines.contains(key) {
                missing.extend_from_slice(&input[r.start - 4..r.end]);
                keys.push(*key);
            }
        });
        if malformed || read != input.len() {
            return Err(invalid("invalid queued pipeline record"));
        }
        self.write(&mut files[1], 1, &missing, !input.is_empty())?;
        self.pipelines.extend(keys);
        Ok(())
    }

    fn recover(&mut self, files: &mut [File; 2]) -> io::Result<()> {
        let lens = [files[0].metadata()?.len(), files[1].metadata()?.len()];
        if lens
            .iter()
            .zip(self.ends)
            .any(|(&now, before)| now < before)
        {
            return Err(invalid(
                "known catalogue shrank since the last verified append",
            ));
        }
        let mut shader_ids = Vec::new();
        let shader_end = shaders(
            &mut BufReader::new(&files[0]),
            self.ends[0],
            lens[0],
            |_, hash, _, _| shader_ids.push(hash),
        )?;
        let mut data = Vec::new();
        files[1].seek(SeekFrom::Start(self.ends[1]))?;
        let expected = lens[1] - self.ends[1];
        (&mut files[1]).take(expected).read_to_end(&mut data)?;
        if data.len() as u64 != expected {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut keys = Vec::new();
        let pipeline_end = self.ends[1]
            + recipes::walk(&data, |range| {
                keys.extend(data[range].first_chunk::<16>().copied());
            }) as u64;
        // All metadata, seeks and reads for both files succeeded. Only a
        // record extending beyond the captured EOF can now be discarded.
        let ends = [shader_end, pipeline_end];
        for i in 0..2 {
            if ends[i] < lens[i] {
                files[i].set_len(ends[i])?;
            }
        }
        self.shaders.extend(shader_ids);
        self.pipelines.extend(keys);
        self.ends = ends;
        Ok(())
    }

    fn write(&mut self, file: &mut File, i: usize, data: &[u8], sync: bool) -> io::Result<()> {
        if !data.is_empty() {
            file.seek(SeekFrom::Start(self.ends[i]))?;
            file.write_all(data)?;
        }
        // A previous write could have reached EOF but failed to synchronize.
        // Synchronize a retry even when recovery found every key already.
        if sync {
            file.sync_data()?;
        }
        self.ends[i] += data.len() as u64;
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::fs;

    pub(in crate::pipeline::known) fn records(id: u8) -> [Vec<u8>; 2] {
        let hash = [id; 32];
        let shader = [&[5][..], &hash, &3u32.to_le_bytes(), &[id; 3]].concat();
        let recipe = [&51u32.to_le_bytes()[..], &[id; 16], &[1, 5], &hash, &[0]].concat();
        [shader, recipe]
    }

    #[test]
    fn shader_read_failure_after_a_complete_record_is_not_a_torn_tail() {
        struct FailsAfter {
            bytes: Cursor<Vec<u8>>,
            stop: u64,
        }
        impl Read for FailsAfter {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.bytes.position() >= self.stop {
                    return Err(io::Error::other("injected read failure"));
                }
                self.bytes.read(out)
            }
        }
        impl Seek for FailsAfter {
            fn seek(&mut self, at: SeekFrom) -> io::Result<u64> {
                self.bytes.seek(at)
            }
        }
        let [first, _] = records(1);
        let [second, _] = records(2);
        let stop = first.len() as u64;
        let bytes = [first, second].concat();
        let len = bytes.len() as u64;
        let mut input = FailsAfter {
            bytes: Cursor::new(bytes),
            stop,
        };
        let mut seen = Vec::new();
        let error = shaders(&mut input, 0, len, |_, hash, _, _| seen.push(hash)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(seen, [[1; 32]]);
        // The same first record with a genuinely incomplete final header.
        assert_eq!(
            shaders(&mut input.bytes, 0, stop + 2, |_, _, _, _| {}).unwrap(),
            stop
        );
    }

    #[cfg(windows)]
    #[test]
    fn retiring_data_handle_is_retried_under_the_catalogue_gate() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut journal = Journal::default();
        let one = records(1);
        let two = records(2);
        journal.append(dir, &one).unwrap();
        // Mimic the crash window: the gate is free but the old writer's
        // data handle still prevents another write-exclusive open.
        let old = File::options()
            .append(true)
            .open(dir.join(PIPELINES))
            .unwrap();
        let gate = File::options()
            .read(true)
            .write(true)
            .open(dir.join("known-catalogue.lock"))
            .unwrap();
        let (sent, result) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| sent.send(journal.append(dir, &two)).unwrap());
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                match gate.try_lock() {
                    Err(std::fs::TryLockError::WouldBlock) => break,
                    Ok(()) => gate.unlock().unwrap(),
                    Err(error) => panic!("could not inspect catalogue lock: {error}"),
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(matches!(
                result.recv_timeout(Duration::from_millis(30)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            drop(old);
            result
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
        });
        for (i, name) in [SHADERS, PIPELINES].iter().enumerate() {
            assert_eq!(
                fs::read(dir.join(name)).unwrap(),
                [&one[i][..], &two[i]].concat()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn denied_read_never_truncates_either_catalogue() {
        use std::os::windows::fs::OpenOptionsExt;
        for name in [SHADERS, PIPELINES] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let old = records(1);
            Journal::default().append(dir, &old).unwrap();
            // Permit write-only handles while denying reads, as in the
            // former startup bug (failed scan -> successful set_len(0)).
            let deny = OpenOptions::new()
                .read(true)
                .share_mode(2)
                .open(dir.join(name))
                .unwrap();
            let mut journal = Journal::default();
            assert!(journal.append(dir, &Default::default()).is_err());
            assert!(journal.append(dir, &records(2)).is_err());
            drop(deny);
            for (i, file) in [SHADERS, PIPELINES].iter().enumerate() {
                assert_eq!(fs::read(dir.join(file)).unwrap(), old[i]);
            }
            journal.append(dir, &records(2)).unwrap();
            assert_eq!(journal.pipelines.len(), 2);
            assert_eq!(journal.shaders.len(), 2);
        }
    }

    fn await_file(path: &Path) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !path.is_file() {
            assert!(
                std::time::Instant::now() < until,
                "timed out waiting for {}",
                path.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    #[ignore = "child process for interrupted catalogue writes"]
    fn interrupted_catalogue_writer_child() {
        let Some(dir) = std::env::var_os("ORLA_TEST_TORN_CATALOGUE").map(std::path::PathBuf::from)
        else {
            return;
        };
        let gate = File::options()
            .read(true)
            .write(true)
            .open(dir.join("known-catalogue.lock"))
            .unwrap();
        gate.lock().unwrap();
        let records = records(2);
        File::options()
            .append(true)
            .open(dir.join(SHADERS))
            .unwrap()
            .write_all(&records[0])
            .unwrap();
        let mut file = File::options()
            .append(true)
            .open(dir.join(PIPELINES))
            .unwrap();
        file.write_all(&records[1][..11]).unwrap();
        fs::write(dir.join("partial"), []).unwrap();
        await_file(&dir.join("exit-now"));
        std::process::exit(23); // The OS releases the lock and the torn file.
    }

    #[test]
    fn another_process_completes_records_after_a_writer_dies() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut journal = Journal::default();
        let one = records(1);
        let two = records(2);
        let three = records(3);
        journal.append(dir, &one).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "pipeline::known::journal::tests::interrupted_catalogue_writer_child",
            ])
            .env("ORLA_TEST_TORN_CATALOGUE", dir)
            .spawn()
            .unwrap();
        await_file(&dir.join("partial"));
        let gate = File::options()
            .read(true)
            .write(true)
            .open(dir.join("known-catalogue.lock"))
            .unwrap();
        assert!(matches!(
            gate.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(gate);
        std::thread::scope(|scope| {
            let next = scope.spawn(|| journal.append(dir, &three));
            fs::write(dir.join("exit-now"), []).unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(23));
            next.join().unwrap().unwrap();
        });
        // The interrupted writer retries its full records. Keep the shader
        // it already finished and put its entire pipeline after the new one.
        journal.append(dir, &two).unwrap();
        journal.append(dir, &three).unwrap();
        assert_eq!(
            fs::read(dir.join(SHADERS)).unwrap(),
            [&one[0][..], &two[0], &three[0]].concat()
        );
        assert_eq!(
            fs::read(dir.join(PIPELINES)).unwrap(),
            [&one[1][..], &three[1], &two[1]].concat()
        );
    }
}
