//! Offline compute PSOs need only one shader. Graphics PSOs also need the
//! title's state, so a standalone vertex or pixel shader is never a recipe.
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use orla_shader::{Container, FourCC};

use super::{PIPELINES, SHADERS, key_bytes};

pub struct ComputeSeeds {
    shaders: BufWriter<File>,
    pipelines: BufWriter<File>,
    seen: HashSet<[u8; 32]>,
}

pub fn seed_lengths(dir: &Path) -> io::Result<(u64, u64)> {
    Ok((dir.join(SHADERS).metadata()?.len(), dir.join(PIPELINES).metadata()?.len()))
}

impl ComputeSeeds {
    /// Called only inside a generation directory under its builder lock.
    pub fn create(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            shaders: BufWriter::new(File::create(dir.join(SHADERS))?),
            pipelines: BufWriter::new(File::create(dir.join(PIPELINES))?),
            seen: HashSet::new(),
        })
    }

    pub fn add(&mut self, bytes: &[u8]) -> io::Result<Option<String>> {
        let Some(bytes) = compute_bytes(bytes) else { return Ok(None) };
        let hash = blake3::hash(bytes);
        if !self.seen.insert(*hash.as_bytes()) { return Ok(None); }
        let key = super::super::make::pipeline_key(
            std::iter::once(("compute", &hash.to_hex()[..16])), None,
        );
        self.shaders.write_all(&[5])?;
        self.shaders.write_all(hash.as_bytes())?;
        self.shaders.write_all(&(bytes.len() as u32).to_le_bytes())?;
        self.shaders.write_all(bytes)?;
        // The same record as note(): key, one compute stage + its full
        // container hash, no graphics state. Workers use the normal parser.
        self.pipelines.write_all(&51u32.to_le_bytes())?;
        self.pipelines.write_all(&key_bytes(&key))?;
        self.pipelines.write_all(&[1, 5])?;
        self.pipelines.write_all(hash.as_bytes())?;
        self.pipelines.write_all(&[0])?;
        Ok(Some(key))
    }

    pub fn finish(mut self) -> io::Result<usize> {
        for file in [&mut self.shaders, &mut self.pipelines] {
            file.flush()?;
            file.get_ref().sync_data()?;
        }
        Ok(self.seen.len())
    }
}

fn compute_bytes(bytes: &[u8]) -> Option<&[u8]> {
    let len = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?) as usize;
    let bytes = bytes.get(..len)?;
    let container = Container::parse(bytes).ok()?;
    let part = container.part(FourCC::DXIL).or_else(|| container.part(FourCC::ACCC))?;
    // D3D program kind occupies the upper word of the version token, even
    // in console programs whose LLVM bitcode was stripped.
    (part.data.get(2..4)? == 5u16.to_le_bytes()).then_some(bytes)
}
