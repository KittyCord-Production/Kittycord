/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::cat::{Rgb, threshold};
use crate::http::wide;

pub const BG: Rgb = 0x0c090b;
pub const PANEL: Rgb = 0x171216;
pub const PANEL_HOVER: Rgb = 0x261d23;
pub const LINE: Rgb = 0x40313a;
pub const INK: Rgb = 0xf7f0f3;
pub const MUTED: Rgb = 0xb3a2ab;
pub const FAINT: Rgb = 0x9b8993;
pub const PINK: Rgb = 0xff6aac;
pub const PINK_HOVER: Rgb = 0xffa3cb;
pub const PINK_INK: Rgb = 0x1f0a14;

const FLAGS: &[u8] = include_bytes!("../assets/flags.rgb");
const FLAG_WIDTH: usize = 64;
const FLAG_HEIGHT: usize = 48;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }
}

pub fn colorref(color: Rgb) -> u32 {
    (color & 0xff) << 16 | color & 0xff00 | color >> 16
}

fn mix(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    let part = |shift: u32| {
        let (a, b) = ((a >> shift & 0xff) as f32, (b >> shift & 0xff) as f32);
        ((a + (b - a) * amount).round() as u32) << shift
    };
    part(16) | part(8) | part(0)
}

pub fn load_fonts() {
    for font in [
        &include_bytes!("../assets/text.ttf")[..],
        include_bytes!("../assets/semi.ttf"),
        include_bytes!("../assets/display.ttf"),
        include_bytes!("../assets/pixel.ttf"),
    ] {
        let count = 0u32;
        unsafe { AddFontMemResourceEx(font.as_ptr().cast(), font.len() as u32, null_mut(), &count) };
    }
}

pub struct Font {
    pub handle: HFONT,
    pub line: i32,
    tracking: i32,
}

impl Font {
    pub fn new(face: &str, size: f32, line: f32, tracking: f32) -> Self {
        let handle = unsafe {
            CreateFontW(
                -(size.round() as i32),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                OUT_TT_PRECIS.into(),
                CLIP_DEFAULT_PRECIS.into(),
                ANTIALIASED_QUALITY.into(),
                0,
                wide(face).as_ptr(),
            )
        };
        Self { handle, line: (size * line).round() as i32, tracking: (size * tracking).round() as i32 }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.handle) };
    }
}

/// An off-screen picture that GDI and plain pixel writes share.
pub struct Canvas {
    pub dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    pixels: *mut u32,
    pub width: i32,
    pub height: i32,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bits.is_null(), "no memory for the window picture");
            let before = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT as i32);
            Self { dc, bitmap, before, pixels: bits.cast(), width, height }
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.pixels, (self.width * self.height) as usize)
        }
    }

    pub fn fill(&mut self, rect: Rect, color: Rgb) {
        let width = self.width;
        let (left, right) = (rect.x.clamp(0, width), (rect.x + rect.w).clamp(0, width));
        let (top, bottom) = (rect.y.clamp(0, self.height), rect.bottom().clamp(0, self.height));
        let pixels = self.pixels();
        for y in top..bottom {
            pixels[(y * width + left) as usize..(y * width + right) as usize].fill(color);
        }
    }

    /// A rectangle with the stepped pixel corners of the website's buttons.
    pub fn panel(&mut self, rect: Rect, cut: i32, color: Rgb) {
        let Rect { x, y, w, h } = rect;
        self.fill(Rect::new(x + cut * 2, y, w - cut * 4, cut), color);
        self.fill(Rect::new(x + cut, y + cut, w - cut * 2, cut), color);
        self.fill(Rect::new(x, y + cut * 2, w, h - cut * 4), color);
        self.fill(Rect::new(x + cut, y + h - cut * 2, w - cut * 2, cut), color);
        self.fill(Rect::new(x + cut * 2, y + h - cut, w - cut * 4, cut), color);
    }

    /// Recolours `from` to `to` from the left, with a dithered edge.
    pub fn wipe(&mut self, rect: Rect, cell: i32, amount: f32, from: Rgb, to: Rgb) {
        if amount <= 0.0 {
            return;
        }
        let width = self.width;
        let edge = amount * (rect.w as f32 / cell as f32 + 16.0);
        let pixels = self.pixels();
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.x + rect.w {
                let (cx, cy) = ((x - rect.x) / cell, (y - rect.y) / cell);
                let pixel = &mut pixels[(y * width + x) as usize];
                if *pixel & 0xff_ffff == from && (edge - cx as f32) / 16.0 > threshold(cx, cy) {
                    *pixel = to;
                }
            }
        }
    }

    pub fn cells(&mut self, cells: &[Option<Rgb>], columns: i32, cell: i32) {
        let (width, height) = (self.width, self.height);
        let pixels = self.pixels();
        for (index, color) in cells.iter().enumerate() {
            let Some(color) = color else { continue };
            let (x, y) = (index as i32 % columns * cell, index as i32 / columns * cell);
            let right = (x + cell).min(width);
            for row in y..(y + cell).min(height) {
                if x < right {
                    pixels[(row * width + x) as usize..(row * width + right) as usize].fill(*color);
                }
            }
        }
    }

    pub fn flag(&mut self, rect: Rect, index: usize, strength: f32) {
        let width = self.width;
        let source = &FLAGS[index * FLAG_WIDTH * FLAG_HEIGHT * 3..];
        let pixels = self.pixels();
        let (sx, sy) = (FLAG_WIDTH as f32 / rect.w as f32, FLAG_HEIGHT as f32 / rect.h as f32);
        for y in 0..rect.h {
            for x in 0..rect.w {
                let mut sum = [0u32; 3];
                let mut count = 0;
                for fy in (y as f32 * sy) as usize..(((y + 1) as f32 * sy).ceil() as usize).min(FLAG_HEIGHT) {
                    for fx in (x as f32 * sx) as usize..(((x + 1) as f32 * sx).ceil() as usize).min(FLAG_WIDTH) {
                        let at = (fy * FLAG_WIDTH + fx) * 3;
                        (0..3).for_each(|i| sum[i] += u32::from(source[at + i]));
                        count += 1;
                    }
                }
                let color = (sum[0] / count) << 16 | (sum[1] / count) << 8 | (sum[2] / count);
                let pixel = &mut pixels[((rect.y + y) * width + rect.x + x) as usize];
                *pixel = mix(*pixel & 0xff_ffff, color, strength);
            }
        }
    }

    pub fn text(&mut self, text: &str, font: &Font, rect: Rect, color: Rgb, align: u32) {
        unsafe {
            SetTextColor(self.dc, colorref(color));
            draw(self.dc, text, font, rect, align | DT_NOPREFIX);
        }
    }

    pub fn show(&self, target: HDC, x: i32, y: i32) {
        unsafe { BitBlt(target, x, y, self.width, self.height, self.dc, 0, 0, SRCCOPY) };
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

/// Wrapped text gets the font's own line height, which GDI can't set by itself.
unsafe fn draw(dc: HDC, text: &str, font: &Font, rect: Rect, flags: u32) {
    unsafe {
        let before = SelectObject(dc, font.handle);
        SetTextCharacterExtra(dc, font.tracking);
        let lines = if flags & DT_SINGLELINE == 0 { wrap(dc, text, rect.w) } else { vec![text.to_owned()] };
        let height = if flags & DT_SINGLELINE == 0 { font.line } else { rect.h };
        // an empty string has no valid pointer to hand to GDI
        for (index, line) in lines.iter().enumerate().filter(|(_, line)| !line.is_empty()) {
            let top = rect.y + index as i32 * height;
            let mut area = RECT { left: rect.x, top, right: rect.x + rect.w, bottom: top + height };
            let line: Vec<u16> = line.encode_utf16().collect();
            DrawTextW(dc, line.as_ptr(), line.len() as i32, &mut area, flags | DT_SINGLELINE | DT_VCENTER | DT_NOCLIP);
        }
        SelectObject(dc, before);
    }
}

unsafe fn line_width(dc: HDC, text: &str) -> i32 {
    let text: Vec<u16> = text.encode_utf16().collect();
    let mut size = unsafe { std::mem::zeroed() };
    unsafe { GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size) };
    size.cx
}

unsafe fn wrap(dc: HDC, text: &str, width: i32) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().unwrap();
        let longer = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if line.is_empty() || unsafe { line_width(dc, &longer) } <= width {
            *line = longer;
        } else {
            lines.push(word.to_owned());
        }
    }
    lines
}

/// Width of a single line and height when wrapped to `width`.
pub fn measure(text: &str, font: &Font, width: i32) -> (i32, i32) {
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let before = SelectObject(dc, font.handle);
        SetTextCharacterExtra(dc, font.tracking);
        let size = (line_width(dc, text), wrap(dc, text, width).len() as i32 * font.line);
        SelectObject(dc, before);
        DeleteDC(dc);
        size
    }
}
