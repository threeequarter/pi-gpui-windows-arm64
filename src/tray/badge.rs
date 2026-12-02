//! Renders numbered tray icons and owns the resulting non-shared Win32 handles.

use std::num::NonZeroIsize;

use image::{
    ExtendedColorType, ImageEncoder, ImageFormat, Rgba, RgbaImage, codecs::png::PngEncoder,
    imageops::FilterType,
};

const ART: &[u8] = include_bytes!("../../resources/linux/pi-gpui.png");
const MAX_ICON_SIZE: u32 = 256;
const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;
const BASE_ICON_SIZE: u32 = 16;
const GLYPH_WIDTH: u32 = 4;
const GLYPH_HEIGHT: usize = 7;
const BADGE_COLOR: Rgba<u8> = Rgba([32, 32, 32, 255]);
const TEXT_COLOR: Rgba<u8> = Rgba([255, 255, 255, 255]);
const GLYPHS: [[u8; GLYPH_HEIGHT]; 11] = [
    [0b0110, 0b1001, 0b1001, 0b1001, 0b1001, 0b1001, 0b0110],
    [0b0010, 0b0110, 0b0010, 0b0010, 0b0010, 0b0010, 0b0111],
    [0b0110, 0b1001, 0b0001, 0b0010, 0b0100, 0b1000, 0b1111],
    [0b1110, 0b0001, 0b0001, 0b0110, 0b0001, 0b0001, 0b1110],
    [0b1001, 0b1001, 0b1001, 0b1111, 0b0001, 0b0001, 0b0001],
    [0b1111, 0b1000, 0b1000, 0b1110, 0b0001, 0b0001, 0b1110],
    [0b0110, 0b1000, 0b1000, 0b1110, 0b1001, 0b1001, 0b0110],
    [0b1111, 0b0001, 0b0010, 0b0010, 0b0100, 0b0100, 0b0100],
    [0b0110, 0b1001, 0b1001, 0b0110, 0b1001, 0b1001, 0b0110],
    [0b0110, 0b1001, 0b1001, 0b0111, 0b0001, 0b0001, 0b0110],
    [0b0000, 0b0000, 0b0100, 0b1110, 0b0100, 0b0000, 0b0000],
];

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateIconFromResourceEx(
        bits: *mut u8,
        size: u32,
        icon: i32,
        version: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn DestroyIcon(icon: isize) -> i32;
}

pub(super) struct BadgeIcon(NonZeroIsize);

impl BadgeIcon {
    pub(super) fn handle(&self) -> isize {
        self.0.get()
    }
}

impl Drop for BadgeIcon {
    fn drop(&mut self) {
        // SAFETY: this is the owned, non-shared handle returned by CreateIconFromResourceEx.
        unsafe { DestroyIcon(self.handle()) };
    }
}

pub(super) fn render(count: usize, width: i32, height: i32) -> Option<BadgeIcon> {
    if count == 0 {
        return None;
    }
    let (pixel_width, pixel_height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    if !(1..=MAX_ICON_SIZE).contains(&pixel_width) || !(1..=MAX_ICON_SIZE).contains(&pixel_height) {
        return None;
    }

    let mut art = image::load_from_memory_with_format(ART, ImageFormat::Png)
        .ok()?
        .resize_exact(pixel_width, pixel_height, FilterType::Lanczos3)
        .into_rgba8();
    draw_badge(&mut art, count)?;

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            art.as_raw(),
            pixel_width,
            pixel_height,
            ExtendedColorType::Rgba8,
        )
        .ok()?;
    create_icon(&png, width, height)
}

fn draw_badge(art: &mut RgbaImage, count: usize) -> Option<()> {
    let label = if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    };
    let scale = (art.width().min(art.height()) / BASE_ICON_SIZE).max(1);
    let advance = GLYPH_WIDTH + 1;
    let width = (label.len() as u32 * advance + 1) * scale;
    let height = (GLYPH_HEIGHT as u32 + 2) * scale;
    let x = art.width().checked_sub(width)?;
    let y = art.height().checked_sub(height)?;
    fill_rect(art, (x, y), (width, height), BADGE_COLOR);

    for (index, digit) in label.bytes().enumerate() {
        let glyph = if digit == b'+' {
            10
        } else {
            usize::from(digit - b'0')
        };
        let left = x + (1 + index as u32 * advance) * scale;
        for (row, bits) in GLYPHS[glyph].into_iter().enumerate() {
            for col in 0..GLYPH_WIDTH {
                if bits & (1 << (GLYPH_WIDTH - 1 - col)) != 0 {
                    let pixel = (left + col * scale, y + (1 + row as u32) * scale);
                    fill_rect(art, pixel, (scale, scale), TEXT_COLOR);
                }
            }
        }
    }
    Some(())
}

fn fill_rect(art: &mut RgbaImage, (x, y): (u32, u32), (width, height): (u32, u32), color: Rgba<u8>) {
    for row in y..y + height {
        for col in x..x + width {
            art.put_pixel(col, row, color);
        }
    }
}

fn create_icon(png: &[u8], width: i32, height: i32) -> Option<BadgeIcon> {
    let size = u32::try_from(png.len()).ok()?;
    let mut aligned = vec![0u32; png.len().div_ceil(std::mem::size_of::<u32>())];
    let bits = aligned.as_mut_ptr().cast::<u8>();
    // SAFETY: the separate allocation is DWORD-aligned, holds at least png.len() bytes,
    // and stays live for the call. Flags of zero request a non-shared icon.
    let handle = unsafe {
        std::ptr::copy_nonoverlapping(png.as_ptr(), bits, png.len());
        CreateIconFromResourceEx(bits, size, 1, ICON_RESOURCE_VERSION, width, height, 0)
    };
    NonZeroIsize::new(handle).map(BadgeIcon)
}
