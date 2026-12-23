//! The built-in sprite sheet: soft shapes for emitters with no image of their
//! own, one kind a row: blobs, rings, stars, sparkles, smoke and flames.

use std::sync::LazyLock;

/// Sprites across the sheet: the shapes of one kind.
pub const SHEET_COLUMNS: u32 = 4;
/// Kinds of sprite, a row each.
pub const SHEET_ROWS: u32 = 6;
/// Sprites on the sheet.
pub const SPRITES: u32 = SHEET_COLUMNS * SHEET_ROWS;
/// Texels along a side of one sprite.
const CELL: u32 = 128;
/// Mip levels: down to 8 texels a sprite, where its empty border still keeps
/// it from its neighbours.
const MIPS: u32 = 5;

/// A pseudorandom value in 0 to 1 for a lattice point.
fn lattice(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}

/// Smooth noise in 0 to 1, features a unit across.
fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let (u, v) = (ease(x - x.floor()), ease(y - y.floor()));
    let along = |iy| {
        let (a, b) = (lattice(ix, iy, seed), lattice(ix + 1, iy, seed));
        a + (b - a) * u
    };
    let (top, bottom) = (along(iy), along(iy + 1));
    top + (bottom - top) * v
}

/// Five octaves of [`noise`], in 0 to 1.
fn billows(x: f32, y: f32, seed: u32) -> f32 {
    (0..5).fold(0.0, |sum, octave| {
        let scale = (1 << octave) as f32;
        sum + noise(x * scale, y * scale, seed + octave) / scale
    }) / 1.9375
}

/// The opacity of sprite `index` at `(x, y)`, -1 to 1 across it, `y` down.
fn opacity(index: u32, x: f32, y: f32) -> f32 {
    let kind = (index % SHEET_COLUMNS) as f32;
    let r = x.hypot(y);
    match index / SHEET_COLUMNS {
        // Blobs, from soft to hard edged.
        0 => 1.0 - r.powf(1.0 + kind * 2.0),
        // Rings, from thick to thin.
        1 => {
            let (inner, outer) = (0.3 + kind * 0.12, 0.85);
            let ring = 1.0 - ((r - (inner + outer) * 0.5).abs() / ((outer - inner) * 0.5)).min(1.0);
            ring * ring
        }
        // Stars, with more points each.
        2 => {
            let points = 4.0 + kind * 1.5;
            let reach = 0.5 + 0.5 * (y.atan2(x) * points).cos().abs();
            1.0 - r / reach * 1.5
        }
        // Sparkles: a cross, ever thinner, gone before the cell ends.
        3 => {
            let thin = 3.0 + kind * 2.5;
            let cross = (1.0 - x.hypot(y * thin)).max(1.0 - y.hypot(x * thin));
            cross.clamp(0.0, 1.0).powi(2) * (1.0 - r * r).max(0.0)
        }
        // Smoke: a puff whose edge and inside billow.
        4 => {
            let fold = billows(x * 1.5 + 9.0, y * 1.5, index) - 0.5;
            let detail = billows(x * 2.2 + fold * 2.0, y * 2.2 - fold * 2.0, index + 40);
            let puff = (1.0 - r) * 1.7 + (detail - 0.5) * 2.4 - 0.15;
            let body = puff.clamp(0.0, 1.0);
            body * body * (3.0 - 2.0 * body) * (0.35 + 0.9 * detail) * (1.0 - r.powi(4)).max(0.0)
        }
        // Flames: tongues that lean and part as they rise.
        _ => {
            // 0 at the root, 1 at the tip.
            let up = (1.0 - y) * 0.5;
            let lean = (billows(up * 2.4, 3.0, index) - 0.5) * 1.5 * up;
            let across = (x - lean)
                / (0.62 * (1.0 - up).max(0.0).powf(0.7) * (up * 5.0).min(1.0).sqrt() + 1e-3);
            let tongue = billows(x * 3.2 + lean, y * 1.3 + 5.0, index + 80);
            let body = (1.0 - across * across) + (tongue - 0.55) * 2.6 * (0.3 + up);
            let body = body.clamp(0.0, 1.0);
            body * body * (3.0 - 2.0 * body) * (0.45 + 0.75 * tongue) * (1.0 - r.powi(6)).max(0.0)
        }
    }
    .clamp(0.0, 1.0)
}

/// A mip level's sides in texels.
fn sides(mip: u32) -> [u32; 2] {
    [SHEET_COLUMNS, SHEET_ROWS].map(|cells| cells * (CELL >> mip))
}

/// The sheet's texels, one byte of opacity each, every mip after the last.
static TEXELS: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let [width, height] = sides(0);
    let mut out = Vec::with_capacity((width * height) as usize * 4 / 3);
    let across = |i: u32| ((i % CELL) as f32 + 0.5) / CELL as f32 * 2.0 - 1.0;
    for y in 0..height {
        for x in 0..width {
            let index = y / CELL * SHEET_COLUMNS + x / CELL;
            out.push((opacity(index, across(x), across(y)) * 255.0 + 0.5) as u8);
        }
    }
    let mut finer = 0;
    for mip in 1..MIPS {
        let [width, height] = sides(mip);
        let base = out.len();
        for y in 0..height {
            for x in 0..width {
                let at = |dx, dy| {
                    u32::from(out[finer + ((y * 2 + dy) * width * 2 + x * 2 + dx) as usize])
                };
                let mean = (at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4;
                out.push(mean as u8);
            }
        }
        finer = base;
    }
    out
});

/// The sheet on the GPU (`R8Unorm`).
pub fn sheet(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    use wgpu::util::DeviceExt;
    let [width, height] = sides(0);
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("Particle Sprites"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: MIPS,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &TEXELS,
        )
        .create_view(&Default::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every sprite shows something and is empty at its cell's border, so
    /// neighbours never bleed into each other.
    #[test]
    fn sprites_fill_their_cells_and_end_inside_them() {
        let [width, _] = sides(0);
        for index in 0..SPRITES {
            let (ox, oy) = (index % SHEET_COLUMNS * CELL, index / SHEET_COLUMNS * CELL);
            let at = |x: u32, y: u32| TEXELS[((oy + y) * width + ox + x) as usize];
            let sum: u32 = (0..CELL * CELL)
                .map(|i| u32::from(at(i % CELL, i / CELL)))
                .sum();
            assert!(sum > CELL * CELL / 4, "sprite {index} is empty");
            for i in 0..CELL {
                for edge in [at(i, 0), at(i, CELL - 1), at(0, i), at(CELL - 1, i)] {
                    assert!(edge < 20, "sprite {index} is cut off: {edge}");
                }
            }
        }
    }

    /// Each mip is there and holds as much of the sheet as the one before.
    #[test]
    fn the_mips_keep_the_sheets_opacity() {
        let mut from = 0;
        let means = (0..MIPS).map(|mip| {
            let texels = sides(mip).iter().product::<u32>() as usize;
            let level = &TEXELS[from..from + texels];
            from += texels;
            level.iter().map(|&t| f64::from(t)).sum::<f64>() / texels as f64
        });
        let means: Vec<_> = means.collect();
        assert!(
            means.iter().all(|m| (m - means[0]).abs() < 1.0),
            "{means:?}"
        );
        assert_eq!(from, TEXELS.len());
    }
}
