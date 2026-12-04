//! The pixels of one monitor: an image laid out by a mode over a colour, as `Xrgb8888`.

use std::borrow::Cow;

use image::imageops::{crop_imm, resize, FilterType};
use image::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Covers the monitor, keeps the aspect ratio, crops what overflows.
    Fill,
    /// Whole image inside the monitor, keeps the aspect ratio, colour around it.
    Fit,
    /// Covers the monitor, ignores the aspect ratio.
    Stretch,
    /// Native size in the middle, cropped or surrounded by the colour.
    Center,
    /// Native size, repeated from the top left.
    Tile,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Fill => "fill",
            Mode::Fit => "fit",
            Mode::Stretch => "stretch",
            Mode::Center => "center",
            Mode::Tile => "tile",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        Some(match s {
            "fill" => Mode::Fill,
            "fit" => Mode::Fit,
            "stretch" => Mode::Stretch,
            "center" => Mode::Center,
            "tile" => Mode::Tile,
            _ => return None,
        })
    }
}

/// B, G, R, X bytes per pixel: `wl_shm` `Xrgb8888` on a little endian machine.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Canvas {
    pub fn solid(width: u32, height: u32, [r, g, b]: [u8; 3]) -> Canvas {
        let data = [b, g, r, 255].repeat(width as usize * height as usize);
        Canvas {
            width,
            height,
            data,
        }
    }

    /// Draws `img` with its top left at (`x`, `y`), clipped, alpha blended over what is there.
    pub fn blit(&mut self, img: &RgbaImage, x: i64, y: i64) {
        let (iw, ih) = img.dimensions();
        let sx0 = (-x).max(0);
        let sx1 = (self.width as i64 - x).min(iw as i64);
        if sx1 <= sx0 {
            return;
        }
        for sy in 0..ih {
            let dy = y + sy as i64;
            if dy < 0 || dy >= self.height as i64 {
                continue;
            }
            for sx in sx0..sx1 {
                let [r, g, b, a] = img.get_pixel(sx as u32, sy).0;
                let i = (dy as usize * self.width as usize + (x + sx) as usize) * 4;
                let px = &mut self.data[i..i + 4];
                let a = a as u32;
                let mix = |s: u8, d: u8| ((s as u32 * a + d as u32 * (255 - a) + 127) / 255) as u8;
                px[0] = mix(b, px[0]);
                px[1] = mix(g, px[1]);
                px[2] = mix(r, px[2]);
                px[3] = 255;
            }
        }
    }
}

fn div_round(a: u64, b: u64) -> u64 {
    (a + b / 2) / b
}

/// The (x, y, w, h) part of an `iw`x`ih` image that, scaled up or down, exactly covers `tw`x`th`.
pub fn cover_crop(iw: u32, ih: u32, tw: u32, th: u32) -> (u32, u32, u32, u32) {
    let (iw64, ih64, tw64, th64) = (iw as u64, ih as u64, tw as u64, th as u64);
    if iw64 * th64 > ih64 * tw64 {
        let cw = div_round(ih64 * tw64, th64).clamp(1, iw64) as u32;
        ((iw - cw) / 2, 0, cw, ih)
    } else {
        let ch = div_round(iw64 * th64, tw64).clamp(1, ih64) as u32;
        (0, (ih - ch) / 2, iw, ch)
    }
}

/// An `iw`x`ih` image scaled to the largest size that still fits inside `tw`x`th`.
pub fn contain_size(iw: u32, ih: u32, tw: u32, th: u32) -> (u32, u32) {
    let (iw64, ih64, tw64, th64) = (iw as u64, ih as u64, tw as u64, th as u64);
    if iw64 * th64 > ih64 * tw64 {
        (tw, div_round(ih64 * tw64, iw64).clamp(1, th64) as u32)
    } else {
        (div_round(iw64 * th64, ih64).clamp(1, tw64) as u32, th)
    }
}

fn scaled(img: &RgbaImage, w: u32, h: u32) -> Cow<'_, RgbaImage> {
    if img.dimensions() == (w, h) {
        Cow::Borrowed(img)
    } else {
        Cow::Owned(resize(img, w, h, FilterType::Lanczos3))
    }
}

/// `w`x`h` pixels of `color`, with `image` laid out on it by `mode`. Both sides at least 1.
pub fn render(image: Option<&RgbaImage>, mode: Mode, color: [u8; 3], w: u32, h: u32) -> Canvas {
    let mut canvas = Canvas::solid(w, h, color);
    let Some(img) = image else {
        return canvas;
    };
    let (iw, ih) = img.dimensions();
    match mode {
        Mode::Stretch => canvas.blit(&scaled(img, w, h), 0, 0),
        Mode::Fill => {
            let (cx, cy, cw, ch) = cover_crop(iw, ih, w, h);
            let part = crop_imm(img, cx, cy, cw, ch).to_image();
            canvas.blit(&scaled(&part, w, h), 0, 0);
        }
        Mode::Fit => {
            let (fw, fh) = contain_size(iw, ih, w, h);
            canvas.blit(
                &scaled(img, fw, fh),
                (w - fw) as i64 / 2,
                (h - fh) as i64 / 2,
            );
        }
        Mode::Center => canvas.blit(
            img,
            (w as i64 - iw as i64).div_euclid(2),
            (h as i64 - ih as i64).div_euclid(2),
        ),
        Mode::Tile => {
            for y in (0..h).step_by(ih as usize) {
                for x in (0..w).step_by(iw as usize) {
                    canvas.blit(img, x as i64, y as i64);
                }
            }
        }
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn cover_crop_cuts_the_long_side() {
        assert_eq!(cover_crop(4000, 3000, 1920, 1080), (0, 375, 4000, 2250));
        assert_eq!(cover_crop(3000, 4000, 1920, 1080), (0, 1156, 3000, 1688));
        assert_eq!(cover_crop(4000, 1000, 1000, 1000), (1500, 0, 1000, 1000));
        assert_eq!(cover_crop(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
    }

    #[test]
    fn contain_size_keeps_the_aspect_ratio() {
        assert_eq!(contain_size(4000, 3000, 1920, 1080), (1440, 1080));
        assert_eq!(contain_size(4000, 1000, 1000, 1000), (1000, 250));
        assert_eq!(contain_size(1, 1000, 100, 100), (1, 100));
    }

    #[test]
    fn solid_is_bgrx() {
        let c = Canvas::solid(2, 1, [1, 2, 3]);
        assert_eq!(c.data, vec![3, 2, 1, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn blit_blends_alpha_over_the_colour() {
        let mut c = Canvas::solid(1, 1, [0, 0, 0]);
        c.blit(&RgbaImage::from_pixel(1, 1, Rgba([255, 0, 0, 128])), 0, 0);
        assert_eq!(c.data, vec![0, 0, 128, 255]);
    }

    #[test]
    fn center_crops_what_overflows() {
        let mut img = RgbaImage::from_pixel(3, 3, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 1, Rgba([0, 255, 0, 255]));
        let c = render(Some(&img), Mode::Center, [0, 0, 0], 1, 1);
        assert_eq!(c.data, vec![0, 255, 0, 255]);
    }

    #[test]
    fn fit_leaves_the_colour_around_the_image() {
        let img = RgbaImage::from_pixel(2, 1, Rgba([255, 255, 255, 255]));
        let c = render(Some(&img), Mode::Fit, [10, 20, 30], 2, 4);
        assert_eq!(&c.data[0..4], &[30, 20, 10, 255]);
        assert_eq!(&c.data[8..12], &[255, 255, 255, 255]);
    }

    #[test]
    fn tile_repeats_from_the_top_left() {
        let mut img = RgbaImage::new(2, 1);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, Rgba([0, 0, 255, 255]));
        let c = render(Some(&img), Mode::Tile, [0, 0, 0], 5, 1);
        let blue_first: Vec<u8> = c.data.chunks(4).map(|p| p[0]).collect();
        assert_eq!(blue_first, vec![0, 255, 0, 255, 0]);
    }

    #[test]
    fn mode_names_parse_back() {
        for mode in [
            Mode::Fill,
            Mode::Fit,
            Mode::Stretch,
            Mode::Center,
            Mode::Tile,
        ] {
            assert_eq!(Mode::parse(mode.name()), Some(mode));
        }
    }

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse("fill"), Some(Mode::Fill));
        assert_eq!(Mode::parse("tile"), Some(Mode::Tile));
        assert_eq!(Mode::parse("cover"), None);
    }
}
