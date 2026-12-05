//! The upscaler serving the title, for the FPS panel: which one, its quality
//! and its last dispatch's sizes. Stored on each dispatch, read a few times a
//! second, no lock.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

/// 0 none, 1 DLSS, `0x80 | major` FSR.
static KIND: AtomicU8 = AtomicU8::new(0);
/// 0 native .. 4 ultra performance; `u8::MAX` when unknown.
static QUALITY: AtomicU8 = AtomicU8::new(u8::MAX);
/// The last dispatch's render and output sizes, see [`pack`].
static SIZES: AtomicU64 = AtomicU64::new(0);

const DLSS: u8 = 1;
const FSR: u8 = 0x80;
/// The highest quality mode (ultra performance).
const QUALITY_MAX: u8 = 4;

/// Which upscaler serves the title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    #[default]
    None,
    /// FSR, by major version (0 when it is not known).
    Fsr(u8),
    Dlss,
}

impl Kind {
    /// The name shown; `None` when the title's own upscaler is in use.
    pub(crate) fn label(self) -> Option<String> {
        match self {
            Kind::None => None,
            Kind::Fsr(3) => Some("FSR 3.1".to_owned()),
            Kind::Fsr(0) => Some("FSR".to_owned()),
            Kind::Fsr(major) => Some(format!("FSR {major}")),
            Kind::Dlss => Some("DLSS".to_owned()),
        }
    }

    fn encode(self) -> u8 {
        match self {
            Kind::None => 0,
            Kind::Dlss => DLSS,
            Kind::Fsr(major) => FSR | major.min(0x7F),
        }
    }

    fn decode(v: u8) -> Kind {
        match v {
            0 => Kind::None,
            DLSS => Kind::Dlss,
            v if v & FSR != 0 => Kind::Fsr(v & 0x7F),
            _ => Kind::None,
        }
    }
}

/// The major version of an FSR SDK version text (`4.1.2` is 4); 0 when there
/// is none or it is not below 128.
pub(crate) fn fsr_major(version: &str) -> u8 {
    let lead = version.trim().split('.').next().unwrap_or("");
    lead.parse::<u8>().ok().filter(|&m| m < FSR).unwrap_or(0)
}

/// Both sizes in one word, so they are never read half updated: four 16-bit
/// fields, render width and height, then output width and height. 0 when a
/// value is 0 or does not fit.
pub(crate) fn pack(render: [u32; 2], output: [u32; 2]) -> u64 {
    let fields = [render[0], render[1], output[0], output[1]];
    if fields.iter().any(|&v| v == 0 || v > 0xFFFF) {
        return 0;
    }
    fields.iter().fold(0u64, |word, &v| word << 16 | u64::from(v))
}

/// What [`pack`] stored: `((render width, height), (output width, height))`.
pub(crate) fn unpack(word: u64) -> Option<((u32, u32), (u32, u32))> {
    if word == 0 {
        return None;
    }
    let field = |shift: u32| ((word >> shift) & 0xFFFF) as u32;
    Some(((field(48), field(32)), (field(16), field(0))))
}

/// FSR serves the title, from the SDK `version` text.
pub fn serve_fsr(version: &str) {
    KIND.store(Kind::Fsr(fsr_major(version)).encode(), Relaxed);
}

/// DLSS serves the title.
pub fn serve_dlss() {
    KIND.store(DLSS, Relaxed);
}

/// The quality mode the launch chose (0 native .. 4 ultra performance);
/// anything else is ignored.
pub fn set_quality(mode: u8) {
    if mode <= QUALITY_MAX {
        QUALITY.store(mode, Relaxed);
    }
}

/// The sizes of a dispatch that went through.
pub fn dispatched(render: [u32; 2], output: [u32; 2]) {
    SIZES.store(pack(render, output), Relaxed);
}

/// What the panel reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Upscaling {
    pub(crate) kind: Kind,
    /// 0 native .. 4 ultra performance.
    pub(crate) quality: Option<u8>,
    pub(crate) sizes: Option<((u32, u32), (u32, u32))>,
}

/// The upscaler as it is now.
pub(crate) fn now() -> Upscaling {
    Upscaling {
        kind: Kind::decode(KIND.load(Relaxed)),
        quality: Some(QUALITY.load(Relaxed)).filter(|&q| q <= QUALITY_MAX),
        sizes: unpack(SIZES.load(Relaxed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upscaler_names_from_sdk_versions() {
        assert_eq!(fsr_major("4.1.2"), 4);
        assert_eq!(fsr_major("3.1.4"), 3);
        assert_eq!(fsr_major(""), 0);
        assert_eq!(fsr_major("x.y"), 0);
        assert_eq!(fsr_major("200.1"), 0);
        assert_eq!(Kind::Fsr(4).label().as_deref(), Some("FSR 4"));
        assert_eq!(Kind::Fsr(3).label().as_deref(), Some("FSR 3.1"));
        assert_eq!(Kind::Fsr(0).label().as_deref(), Some("FSR"));
        assert_eq!(Kind::Dlss.label().as_deref(), Some("DLSS"));
        assert_eq!(Kind::None.label(), None);
        for k in [Kind::None, Kind::Dlss, Kind::Fsr(0), Kind::Fsr(3), Kind::Fsr(4)] {
            assert_eq!(Kind::decode(k.encode()), k);
        }
    }

    #[test]
    fn sizes_pack_and_unpack() {
        assert_eq!(unpack(pack([2560, 1440], [3840, 2160])), Some(((2560, 1440), (3840, 2160))));
        assert_eq!(pack([0, 1440], [3840, 2160]), 0);
        assert_eq!(pack([2560, 1440], [70_000, 2160]), 0);
        assert_eq!(unpack(0), None);
    }

    #[test]
    fn the_quality_modes_are_kept_and_others_are_not() {
        // One test owns the statics, so the order here is the order they see.
        set_quality(9);
        assert_eq!(now().quality, None);
        set_quality(1);
        serve_fsr("4.1.2");
        dispatched([1280, 720], [1920, 1080]);
        let u = now();
        assert_eq!((u.kind, u.quality, u.sizes), (Kind::Fsr(4), Some(1), Some(((1280, 720), (1920, 1080)))));
        set_quality(7);
        assert_eq!(now().quality, Some(1));
        serve_dlss();
        assert_eq!(now().kind, Kind::Dlss);
    }
}
