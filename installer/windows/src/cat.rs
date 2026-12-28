/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The pixel cat and the dotted background of kittycord.dev, drawn into a grid of cells.

pub type Rgb = u32;

const SOURCE: usize = 128;
const EYES: [(f32, f32); 2] = [(40.5, 70.5), (86.5, 70.5)];
const EYE_WIDTH: f32 = 6.0;
const EYE_HEIGHT: f32 = 7.0;

const DARK: Rgb = 0x140d11;
const OUTLINE: Rgb = 0x683e52;
const FIELD: Rgb = 0x2b2027;
const FIELD_PINK: Rgb = 0x7a3052;
const PINK: Rgb = 0xff6aac;
const TEAR: Rgb = 0x9fd8ff;
/// Light and shaded colour of fur, bow, blush and nose.
const TONES: [(Rgb, Rgb); 4] = [(0xfaf3f0, 0xceb8be), (PINK, 0xd63e82), (0xffb2c8, 0xf092b2), (0xfac454, 0xd69630)];

const BAYER: [u8; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54, 22, 3, 35,
    11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
];

const DROP: [&str; 5] = [".#.", ".#.", "###", "###", ".#."];
const HEART: [&str; 6] = [".##.##.", "#######", "#######", ".#####.", "..###..", "...#..."];

pub fn threshold(x: i32, y: i32) -> f32 {
    (f32::from(BAYER[((y & 7) * 8 + (x & 7)) as usize]) + 0.5) / 64.0
}

pub fn hash(x: f32, y: f32) -> f32 {
    let n = (f64::from(x) * 127.1 + f64::from(y) * 311.7).sin() * 43758.5453;
    (n - n.floor()) as f32
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    Normal,
    Happy,
    Sad,
}

pub struct Cat {
    size: i32,
    cells: Vec<u8>,
    look: (f32, f32),
    /// How much of the cat is there. It fills up from the bottom while downloading.
    fill: f32,
    next_blink: f32,
    mood: Mood,
    mood_since: f32,
}

/// Everything about one frame that the cat doesn't keep itself. Lengths are in cells, times in seconds.
pub struct Scene<'a> {
    pub width: i32,
    pub height: i32,
    pub cat: (i32, i32),
    pub quiet: &'a [[i32; 4]],
    pub pointer: Option<(f32, f32)>,
    pub time: f32,
    pub fill: f32,
    pub moving: bool,
}

fn face(x: f32, y: f32, step: f32) -> Option<u8> {
    if !(54.0..=74.0).contains(&x) || !(72.0..=88.0).contains(&y) {
        return None;
    }
    if ((x - 64.0) / 4.0).powi(2) + ((y - 76.5) / 2.8).powi(2) <= 1.0 {
        return Some(5);
    }
    let arc = (((x - 64.0).abs() - 4.4).hypot(y - 81.5) - 4.4).abs();
    Some(if y >= 81.0 && arc <= step * 0.55 { 1 } else { 2 })
}

fn decode() -> Vec<u8> {
    let mut cells = Vec::with_capacity(SOURCE * SOURCE);
    let mut count = 0;
    for byte in include_str!("../assets/cat.txt").bytes() {
        if byte.is_ascii_digit() {
            count = count * 10 + usize::from(byte - b'0');
        } else {
            cells.resize(cells.len() + count.max(1), byte - b'a');
            count = 0;
        }
    }
    cells.resize(SOURCE * SOURCE, 0);
    cells
}

impl Cat {
    pub fn new(size: i32) -> Self {
        let source = decode();
        let step = SOURCE as f32 / size as f32;
        let mut cells = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                if let Some(kind) = face((x as f32 + 0.5) * step, (y as f32 + 0.5) * step, step) {
                    cells.push(kind);
                    continue;
                }
                let range = |at: i32| (at as f32 * step) as usize..(((at + 1) as f32 * step).ceil() as usize).min(SOURCE);
                let mut votes = [0usize; 6];
                for sy in range(y) {
                    for sx in range(x) {
                        votes[usize::from(source[sy * SOURCE + sx])] += 1;
                    }
                }
                let total: usize = votes.iter().sum();
                let most = votes.iter().max().copied().unwrap_or(0);
                let winner = votes.iter().position(|v| *v == most).unwrap_or(0) as u8;
                cells.push(if votes[1] * 100 >= total * 34 { 1 } else { winner });
            }
        }
        Self { size, cells, look: (0.0, 0.0), fill: 0.0, next_blink: 2.6, mood: Mood::Normal, mood_since: 0.0 }
    }

    pub fn set_mood(&mut self, mood: Mood, time: f32) {
        if self.mood != mood {
            self.mood = mood;
            self.mood_since = time;
        }
    }

    /// Paints one frame; `None` cells stay background.
    pub fn paint(&mut self, scene: &Scene, out: &mut Vec<Option<Rgb>>) {
        out.clear();
        out.resize((scene.width * scene.height) as usize, None);

        let half = self.size as f32 / 2.0;
        let center = (scene.cat.0 as f32 + half, scene.cat.1 as f32 + half);
        let aim = match (self.mood, scene.pointer) {
            (Mood::Sad, _) => (0.0, 1.0),
            (_, Some(p)) => (((p.0 - center.0) / 60.0).clamp(-1.0, 1.0), ((p.1 - center.1) / 50.0).clamp(-1.0, 1.0)),
            _ => (0.0, 0.0),
        };
        let since = scene.time - self.mood_since;
        let mut lid = 1.0;
        let mut hop = 0;
        if scene.moving {
            self.look.0 += (aim.0 - self.look.0) * 0.18;
            self.look.1 += (aim.1 - self.look.1) * 0.18;
            self.fill += (scene.fill - self.fill) * 0.2;
            if (scene.fill - self.fill).abs() < 0.01 {
                self.fill = scene.fill;
            }
            if scene.time > self.next_blink {
                lid = 0.12;
                if scene.time > self.next_blink + 0.16 {
                    self.next_blink = scene.time + 2.2 + hash(scene.time, 1.0) * 3.6;
                }
            }
            if self.mood == Mood::Happy {
                hop = match since {
                    s if s < 0.42 => ((s / 0.42 * std::f32::consts::PI).sin() * 10.0) as i32,
                    s if s < 0.74 => (((s - 0.42) / 0.32 * std::f32::consts::PI).sin() * 5.0) as i32,
                    _ => 0,
                };
            }
        } else {
            self.look = (0.0, 0.0);
            self.fill = scene.fill;
        }

        self.paint_field(scene, out);
        for y in 0..self.size {
            for x in 0..self.size {
                let (sx, sy) = (scene.cat.0 + x, scene.cat.1 + y - hop);
                if sx < 0 || sy < 0 || sx >= scene.width || sy >= scene.height {
                    continue;
                }
                let kind = self.cells[(y * self.size + x) as usize];
                if kind == 0 {
                    continue;
                }
                let from_bottom = 1.0 - y as f32 / self.size as f32;
                let there = from_bottom * 0.9 + hash(x as f32, y as f32) * 0.1 < self.fill;
                let shade = threshold(sx, sy);
                out[(sy * scene.width + sx) as usize] = if there || self.fill >= 1.0 {
                    Some(self.pixel(x, y, kind, lid, shade))
                } else if kind == 1 {
                    Some(FIELD_PINK)
                } else {
                    (shade < 0.25).then_some(FIELD)
                };
            }
        }
        match self.mood {
            Mood::Happy if scene.moving => self.paint_hearts(scene, since, out),
            Mood::Sad if scene.moving => {
                let fall = since % 1.8;
                let left = scene.cat.0 + (self.size as f32 * 0.29) as i32;
                let top = scene.cat.1 + (self.size as f32 * 0.62 + fall * fall * 9.0) as i32;
                paint_shape(&DROP, (left, top), ((1.5 - fall) / 0.4).min(1.0), TEAR, scene, out);
            }
            _ => {}
        }
    }

    fn pixel(&self, x: i32, y: i32, kind: u8, lid: f32, shade: f32) -> Rgb {
        let step = SOURCE as f32 / self.size as f32;
        let (mx, my) = ((x as f32 + 0.5) * step, (y as f32 + 0.5) * step);
        let (lx, ly) = self.look;
        for (ex, ey) in EYES {
            if self.mood == Mood::Happy {
                let arc = (mx - ex).hypot(my - ey - 3.0);
                if (arc - 6.6).abs() <= step * 0.75 && my < ey + 2.0 {
                    return DARK;
                }
                continue;
            }
            let dx = (mx - ex - lx * 3.2) / EYE_WIDTH;
            let dy = (my - ey - ly * 2.6) / (EYE_HEIGHT * lid).max(step / 2.0);
            if dx * dx + dy * dy <= 1.0 {
                let gx = mx - ex - lx * 4.0;
                let gy = my - ey - ly * 3.2 + EYE_HEIGHT * 0.42;
                let glint = lid == 1.0 && gx * gx + gy * gy < (step * step * 0.25).max(2.6);
                return if glint { TONES[0].0 } else { DARK };
            }
        }
        if kind == 1 {
            return OUTLINE;
        }
        let nx = mx / SOURCE as f32 - 0.42 - lx * 0.1;
        let ny = my / SOURCE as f32 - 0.36 - ly * 0.1;
        let (light, dark) = TONES[usize::from(kind) - 2];
        if 1.24 - (nx * nx + ny * ny) * 3.6 > shade { light } else { dark }
    }

    fn paint_field(&self, scene: &Scene, out: &mut [Option<Rgb>]) {
        let t = if scene.moving { scene.time } else { 4.0 };
        let reveal = if scene.moving { (scene.time / 1.5).min(1.0) } else { 1.0 };
        let columns: Vec<_> =
            (0..scene.width).map(|x| ((x as f32 * 0.034 + t * 0.21).sin(), (x as f32 * 0.019 - t * 0.13).cos())).collect();
        for y in 0..scene.height {
            let rows = ((y as f32 * 0.041 - t * 0.17).sin(), (y as f32 * 0.027 + t * 0.11).cos());
            for x in 0..scene.width {
                let wave = (columns[x as usize].0 * rows.0 + columns[x as usize].1 * rows.1) * 0.5;
                let near = scene.pointer.map_or(0.0, |p| {
                    (1.0 - ((x as f32 - p.0).powi(2) + (y as f32 - p.1).powi(2)) / 620.0).max(0.0)
                });
                let calm = scene.quiet.iter().fold(1.0f32, |calm, [left, top, right, bottom]| {
                    let away = ((left - x).max(x - right).max(0) as f32).hypot((top - y).max(y - bottom).max(0) as f32);
                    calm.min(away / 16.0)
                });
                let level = ((wave - 0.08).max(0.0) * 0.62 + near * 0.42) * reveal * calm;
                if level > threshold(x, y) {
                    let pink = near > 0.25 && hash(x as f32, y as f32) > 0.72;
                    out[(y * scene.width + x) as usize] = Some(if pink { FIELD_PINK } else { FIELD });
                }
            }
        }
    }

    fn paint_hearts(&self, scene: &Scene, since: f32, out: &mut [Option<Rgb>]) {
        for (index, (at, side)) in [(0.06, -1.0), (0.9, 1.0), (0.2, -1.0), (0.78, 1.0), (0.5, 1.0)].into_iter().enumerate() {
            let age = since - 0.15 - index as f32 * 0.22;
            if !(0.0..1.7).contains(&age) {
                continue;
            }
            let left = scene.cat.0 + (self.size as f32 * at + side * age * 3.0) as i32;
            let top = scene.cat.1 + (self.size as f32 * 0.16 - age * 14.0) as i32;
            let strength = ((1.7 - age) / 0.6).min(1.0);
            paint_shape(&HEART, (left, top), strength, PINK, scene, out);
        }
    }
}

fn paint_shape(shape: &[&str], at: (i32, i32), strength: f32, color: Rgb, scene: &Scene, out: &mut [Option<Rgb>]) {
    for (dy, row) in shape.iter().enumerate() {
        for (dx, cell) in row.bytes().enumerate() {
            let (x, y) = (at.0 + dx as i32, at.1 + dy as i32);
            let inside = x >= 0 && y >= 0 && x < scene.width && y < scene.height;
            if cell == b'#' && inside && strength > threshold(x, y) {
                out[(y * scene.width + x) as usize] = Some(color);
            }
        }
    }
}
