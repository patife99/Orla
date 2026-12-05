use super::{Desc, Layout, Mip, Swizzle, copy_run};

mod equations;

/// The RB+ pipe and packer configuration of the GPU that laid out a surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RbPlusProfile {
    /// 32 pipes, eight packers.
    Pipes32Packers8,
    /// Eight pipes, four packers.
    Pipes8Packers4,
}

#[derive(Debug, PartialEq, Eq)]
struct Equation(&'static [u16], &'static [u16], &'static [u16]);

/// The contribution of one coordinate to the byte offset within a macro block.
/// Bits beyond the extent of the equation repeat periodically.
fn address_bits(masks: &[u16], coord: u32) -> u32 {
    let mut bits = coord & ((1 << masks.len()) - 1);
    let mut value = 0;
    while bits != 0 {
        value ^= u32::from(masks[bits.trailing_zeros() as usize]);
        bits &= bits - 1;
    }
    value
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ThinXor {
    equation: &'static Equation,
    base: u32,
}

impl ThinXor {
    pub(super) fn new(desc: &Desc, gpu: RbPlusProfile, pipe_bank_xor: u32) -> Option<Self> {
        let mode = match desc.swizzle {
            Swizzle::SW_64KB_S_T => 0,
            Swizzle::SW_64KB_D_T => 1,
            Swizzle::SW_4KB_S_X => 2,
            Swizzle::SW_4KB_D_X => 3,
            Swizzle::SW_64KB_Z_X if desc.element_bytes <= 8 && desc.block == 1 => 4,
            Swizzle::SW_64KB_S_X => 5,
            Swizzle::SW_64KB_D_X => 6,
            Swizzle::SW_64KB_R_X => 7,
            _ => return None,
        };
        let (profile, pipe_bits) = match gpu {
            RbPlusProfile::Pipes32Packers8 => (0, 5),
            RbPlusProfile::Pipes8Packers4 => (1, 3),
        };
        let block_bits = desc.swizzle.block_log2()?;
        // Eight interleave bits, followed by pipes, two columns, then up to four banks.
        let bank_bits = block_bits.saturating_sub(8 + pipe_bits + 2).min(4);
        let pipes = (1 << pipe_bits) - 1;
        let banks = ((1 << bank_bits) - 1) << (pipe_bits + 2);
        let base = ((pipe_bank_xor & (pipes | banks)) << 8) & ((1 << block_bits) - 1);
        Some(Self {
            equation: &equations::TABLE[mode][profile]
                [desc.element_bytes.trailing_zeros() as usize],
            base,
        })
    }

    fn column(self, layout: &Layout, mip: &Mip, x: u32) -> u64 {
        let block_x = u64::from(x / layout.block[0]) * layout.alignment;
        let x = x + mip.tail.map_or(0, |tail| tail.x);
        block_x | u64::from(address_bits(self.equation.0, x))
    }

    fn row(self, layout: &Layout, mip: &Mip, y: u32, slice_mask: u32) -> (u64, u64) {
        let block_y = u64::from(y / layout.block[1]) * u64::from(mip.pitch / layout.block[0]);
        let y = y + mip.tail.map_or(0, |tail| tail.y);
        (
            block_y * layout.alignment,
            u64::from(address_bits(self.equation.1, y) ^ slice_mask),
        )
    }

    pub(super) fn offset(self, layout: &Layout, mip: &Mip, x: u32, y: u32, slice: u32) -> u64 {
        let slice_mask = self.base ^ address_bits(self.equation.2, slice);
        let (row, mask) = self.row(layout, mip, y, slice_mask);
        u64::from(slice) * layout.slice_size
            + mip.offset
            + row
            + (self.column(layout, mip, x) ^ mask)
    }

    pub(super) fn copy<const DETILE: bool>(
        self,
        layout: &Layout,
        mip: &Mip,
        slice: u32,
        src: &[u8],
        dst: &mut [u8],
        pitch: usize,
    ) {
        let bytes = layout.desc.element_bytes as usize;
        let slice_mask = self.base ^ address_bits(self.equation.2, slice);
        let base = (u64::from(slice) * layout.slice_size + mip.offset) as usize;
        let columns: Vec<_> = (0..mip.width)
            .map(|x| self.column(layout, mip, x) as usize)
            .collect();
        for y in 0..mip.height {
            let (row, mask) = self.row(layout, mip, y, slice_mask);
            let row_base = base + row as usize;
            let linear = y as usize * pitch;
            for (x, &column) in columns.iter().enumerate() {
                copy_run::<DETILE>(
                    src,
                    dst,
                    row_base + (column ^ mask as usize),
                    linear + x * bytes,
                    bytes,
                );
            }
        }
    }
}
