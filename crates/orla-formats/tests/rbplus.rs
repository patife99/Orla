use orla_formats::texture::{
    Desc, Dimension, Error, Layout, RbPlusProfile, Swizzle, Texture, TextureDesc,
};

fn surface(mode: u32, bytes: u32) -> Desc {
    Desc {
        dimension: Dimension::Tex2d,
        width: 157,
        height: 139,
        depth: 3,
        mips: 8,
        element_bytes: bytes,
        block: 1,
        samples: 1,
        swizzle: Swizzle(mode),
    }
}

fn payload(x: u32, y: u32, slice: u32, mip: u32, lane: usize) -> u8 {
    let value = x.wrapping_mul(0x9e3779b9) ^ y.wrapping_mul(0x85ebca6b) ^ (slice * 61) ^ (mip * 37);
    let lane = lane as u32;
    (value.rotate_left(lane * 5 + 1) ^ (lane * 47)) as u8
}

fn fnv1a(hash: u64, byte: u8) -> u64 {
    (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
}

// The fixture contains outputs of AMD PAL c5e800072a32f68b6ccc4422936d96167c6e0728:
// Addr2ComputeSurfaceInfo and Addr2ComputeSurfaceAddrFromCoord on GFX10 RB+, with
// GB_ADDR_CONFIG (3 << 8) | 5 for X, (2 << 8) | 3 for S. Each FNV-1a digest
// covers every byte address as little-endian u64 in mip, slice, row, column order.
// The surface digest covers the payload placed at those AMD offsets, including
// untouched padding. BC surface sizes come from ADDR_FMT_BC1 and ADDR_FMT_BC7.
#[test]
fn xor_addresses_and_transfers_match_addrlib() {
    let fixture = include_str!("fixtures/gfx10-rbplus.csv");
    let mut cases = 0;
    for row in fixture.lines().skip(1) {
        let fields: Vec<_> = row.split(',').collect();
        let gpu = match fields[0] {
            "X" => RbPlusProfile::Pipes32Packers8,
            "S" => RbPlusProfile::Pipes8Packers4,
            _ => panic!("unknown fixture profile"),
        };
        let mut desc = surface(fields[1].parse().unwrap(), fields[2].parse().unwrap());
        desc.block = fields[8].parse().unwrap();
        if desc.block == 4 {
            desc.width = 625;
            desc.height = 553;
        }
        let base = fields[3].parse().unwrap();
        let layout = Layout::for_gpu(&desc, gpu, base).unwrap();
        assert_eq!(layout.size, fields[6].parse::<u64>().unwrap(), "{row}");
        assert_eq!(
            layout.first_tail_mip,
            fields[7].parse::<u32>().unwrap(),
            "{row}"
        );
        let mut hash = 0xcbf29ce484222325u64;
        let mut count = 0;
        let bytes = desc.element_bytes as usize;
        let mut tiled = vec![0xbd; layout.size as usize];
        for (level, mip) in layout.mips.iter().enumerate() {
            for slice in 0..desc.depth {
                // An odd row pitch catches accidental reads or writes into padding.
                let pitch = mip.width as usize * bytes + 13;
                let mut linear = vec![0xa6; pitch * mip.height as usize];
                for y in 0..mip.height {
                    for x in 0..mip.width {
                        let at = layout.offset(level as u32, x, y, slice).unwrap();
                        hash = at.to_le_bytes().into_iter().fold(hash, fnv1a);
                        let start = y as usize * pitch + x as usize * bytes;
                        for k in 0..bytes {
                            linear[start + k] = payload(x, y, slice, level as u32, k);
                        }
                        count += 1;
                    }
                }
                layout
                    .tile(&mut tiled, level as u32, slice, &linear, pitch, 0)
                    .unwrap();
                let mut read = vec![0xa6; linear.len()];
                layout
                    .detile(&tiled, level as u32, slice, &mut read, pitch, 0)
                    .unwrap();
                assert!(read == linear, "detile {row}, mip {level}, slice {slice}");
            }
        }
        assert_eq!(count, fields[4].parse::<usize>().unwrap());
        assert_eq!(hash, u64::from_str_radix(fields[5], 16).unwrap(), "{row}");
        let surface_hash = tiled.into_iter().fold(0xcbf29ce484222325u64, fnv1a);
        assert_eq!(
            surface_hash,
            u64::from_str_radix(fields[9], 16).unwrap(),
            "{row}"
        );
        cases += 1;
    }
    assert_eq!(cases, 106);
}

#[test]
fn xor_requires_a_supported_mode_dimension_and_sample_count() {
    let gpu = RbPlusProfile::Pipes32Packers8;
    for desc in [
        surface(24, 16),
        surface(23, 4),
        Desc {
            block: 4,
            ..surface(24, 8)
        },
        Desc {
            samples: 2,
            mips: 1,
            ..surface(27, 8)
        },
        Desc {
            dimension: Dimension::Tex3d,
            ..surface(27, 4)
        },
    ] {
        let layout = Layout::for_gpu(&desc, gpu, 1).unwrap();
        assert!(!layout.addressable());
        assert_eq!(layout.offset(0, 0, 0, 0), Err(Error::Unsupported));
    }
    let desc = surface(27, 4);
    assert!(!Layout::new(&desc).unwrap().addressable());
    let desc = surface(5, 4);
    assert_eq!(Layout::new(&desc), Layout::for_gpu(&desc, gpu, u32::MAX));
}

// A readback observed in the title requests R32_FLOAT, layout word 0, resolved
// by the renderer to 64KB_R_X. Both profiles allocate 256 KiB for this surface.
#[test]
fn r32_readback_requires_the_producers_topology_even_with_zero_base() {
    let desc = TextureDesc {
        dimension: Dimension::Tex2d,
        width: 256,
        height: 256,
        depth_or_array: 1,
        mips: 1,
        format: 41,
        samples: 1,
        swizzle: Swizzle::SW_64KB_R_X,
    };
    let pitch = 256 * 4;
    let mut linear = vec![0; pitch * 256];
    for (index, texel) in linear.chunks_exact_mut(4).enumerate() {
        for (lane, byte) in texel.iter_mut().enumerate() {
            *byte = payload((index % 256) as u32, (index / 256) as u32, 0, 0, lane);
        }
    }
    for (gpu, offset, surface_hash) in [
        (RbPlusProfile::Pipes32Packers8, 0x2000, 0xa6c432990a51d071),
        (RbPlusProfile::Pipes8Packers4, 0x0800, 0x8167f6ce6f9e68c1),
    ] {
        let texture = Texture::for_gpu(&desc, gpu, 0).unwrap();
        assert_eq!(texture.size, 262144);
        let layout = &texture.planes[0].layout;
        assert_eq!(layout.offset(0, 8, 0, 0), Ok(offset));
        let mut tiled = vec![0; texture.size as usize];
        layout.tile(&mut tiled, 0, 0, &linear, pitch, 0).unwrap();
        assert_eq!(
            tiled.into_iter().fold(0xcbf29ce484222325, fnv1a),
            surface_hash
        );
    }
}
