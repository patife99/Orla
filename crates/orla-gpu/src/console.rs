//! Which console the title runs on. Titles pick settings (resolution,
//! memory budgets) by it, so the user chooses; Series X unless told.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use orla_formats::texture::{Dimension, Error, RbPlusProfile, Texture, TextureDesc};

const GIB: usize = 1 << 30;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Console {
    #[default]
    SeriesX,
    SeriesS,
}

impl Console {
    /// Title memory in bytes: (GPU-optimal, standard). Series X in the
    /// advanced configuration; Series S has one range, counted as standard
    /// (7,776 MiB, the published console-mode figure).
    // shortcut: later system updates gave Series S titles more (amount not
    // published here); the title sizes nothing from this figure
    // (it goes by the device type), so update it if a title does.
    pub const fn title_memory(self) -> (usize, usize) {
        match self {
            Console::SeriesX => (10 * GIB, 7 * GIB / 2),
            Console::SeriesS => (0, 7_776 << 20),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Console::SeriesX => "Xbox Series X",
            Console::SeriesS => "Xbox Series S",
        }
    }
}

static SERIES_S: AtomicBool = AtomicBool::new(false);

/// Set before the title starts.
pub fn set(console: Console) {
    SERIES_S.store(console == Console::SeriesS, Ordering::Relaxed);
}

pub fn current() -> Console {
    if SERIES_S.load(Ordering::Relaxed) {
        Console::SeriesS
    } else {
        Console::SeriesX
    }
}

/// XG and the D3D12 resource must agree on the same guest address equation.
/// A diagnostic profile explicitly selects a PAL topology with a zero base
/// XOR. Descriptors with a bank rotation still require an independent fixture.
pub fn texture_layout(desc: &TextureDesc, encoded_layout: u32) -> Result<Texture, Error> {
    if !desc.swizzle.xor() || desc.dimension != Dimension::Tex2d
        || desc.samples != 1 || encoded_layout & 0xf000 != 0
    {
        return Texture::new(desc);
    }
    static PROFILE: OnceLock<Option<RbPlusProfile>> = OnceLock::new();
    let profile = PROFILE.get_or_init(|| {
        let setting = std::env::var("ORLA_GUEST_XOR_PROFILE").ok()?;
        let profile = match setting.as_str() {
            "32p8pk" => RbPlusProfile::Pipes32Packers8,
            "8p4pk" => RbPlusProfile::Pipes8Packers4,
            "" | "off" => return None,
            _ => {
                tracing::warn!("unknown ORLA_GUEST_XOR_PROFILE; using standard guest addressing");
                return None;
            }
        };
        tracing::info!(?profile, "using experimental guest texture addressing with base XOR zero");
        Some(profile)
    });
    match *profile {
        Some(profile) => Texture::for_gpu(desc, profile, 0),
        None => Texture::new(desc),
    }
}
