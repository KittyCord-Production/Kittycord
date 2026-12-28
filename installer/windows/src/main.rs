/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#![windows_subsystem = "windows"]

mod cat;
mod core;
mod http;
mod paint;
mod text;

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::cat::{Cat, Mood, Scene};
use crate::core::{Core, Event, Install, Missing, Problem, State};
use crate::http::wide;
use crate::paint::{Canvas, Font, Rect};
use crate::text::{TEXTS, Text};

const WIDTH: i32 = 880;
const HEIGHT: i32 = 640;
const LEFT: i32 = 44;
const COLUMN: i32 = 430;
const CAT_CELLS: i32 = 78;
const CELL: i32 = 4;

/// Same number as IDOK, so Enter presses it.
const ID_PRIMARY: i32 = 1;
const ID_SECONDARY: i32 = 10;
const ID_CODE: i32 = 11;
const ID_LANGUAGE: i32 = 20;
const ID_ROW: i32 = 40;

const WM_WORK_EVENT: u32 = WM_APP + 1;
const WM_WORK_DONE: u32 = WM_APP + 2;
const TIMER: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Install,
    Uninstall,
}

enum Phase {
    Idle,
    /// Idle with a hint, because the last click could not do anything.
    Hint(fn(&Text) -> &'static str),
    Busy(Action, Event),
    Done(Action),
    Failed(Action, Vec<Problem>),
}

struct Fonts {
    pixel: Font,
    title: Font,
    lead: Font,
    label: Font,
    button: Font,
    small: Font,
}

impl Fonts {
    fn new(scale: f32, title: &str) -> Self {
        let font = |face: &str, size: f32, line: f32, tracking: f32| Font::new(face, size * scale, line, tracking);
        let mut size = 46.0;
        while size > 30.0 && paint::measure(title, &font("Kittycord Display", size, 1.1, -0.04), 9999).0 > (COLUMN as f32 * scale) as i32 {
            size -= 1.0;
        }
        Self {
            pixel: font("Kittycord Pixel", 27.0, 1.0, 0.0),
            title: font("Kittycord Display", size, 1.1, -0.04),
            lead: font("Kittycord Text", 16.0, 1.5, 0.0),
            label: font("Kittycord Semi", 15.0, 1.4, 0.0),
            button: font("Kittycord Semi", 15.5, 1.2, 0.0),
            small: font("Kittycord Text", 13.0, 1.45, 0.0),
        }
    }
}

#[derive(Clone)]
struct Layout {
    title: Rect,
    lead: Rect,
    rows: Vec<Rect>,
    slot: Rect,
    field: Rect,
    primary: Rect,
    terms: Rect,
}

struct App {
    window: HWND,
    core: Core,
    scale: Cell<f32>,
    language: Cell<usize>,
    installs: RefCell<Vec<Install>>,
    ticked: RefCell<Vec<bool>>,
    phase: RefCell<Phase>,
    fonts: RefCell<Fonts>,
    layout: RefCell<Layout>,
    cat: RefCell<Cat>,
    canvas: RefCell<Canvas>,
    started: Instant,
    moving: bool,
    /// Button under the mouse and how far its colour wipe has come, by control id.
    hover: RefCell<Vec<(i32, bool, f32)>>,
    field_brush: HBRUSH,
}

thread_local! {
    static APP: OnceCell<&'static App> = const { OnceCell::new() };
}

fn app() -> Option<&'static App> {
    APP.with(|app| app.get().copied())
}

fn folder(name: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_default()
}

fn module() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

impl App {
    fn text(&self) -> &'static Text {
        &TEXTS[self.language.get()]
    }

    fn px(&self, units: i32) -> i32 {
        (units as f32 * self.scale.get()).round() as i32
    }

    fn cell(&self) -> i32 {
        self.px(CELL).max(2)
    }

    fn time(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    fn control(&self, id: i32) -> HWND {
        unsafe { GetDlgItem(self.window, id) }
    }

    fn selected(&self) -> Vec<Install> {
        let ticked = self.ticked.borrow();
        self.installs.borrow().iter().zip(ticked.iter()).filter(|(_, on)| **on).map(|(install, _)| install.clone()).collect()
    }

    fn missing_text(&self) -> &'static str {
        let text = self.text();
        match self.core.why_missing() {
            Missing::StoreVersion => text.no_store,
            Missing::NotSetUp => text.no_setup,
            Missing::NoDiscord => text.no_discord,
        }
    }

    /// What stands in place of the creator code, if anything.
    fn status(&self) -> Option<String> {
        let text = self.text();
        Some(match &*self.phase.borrow() {
            Phase::Idle => return None,
            Phase::Hint(hint) => hint(text).to_owned(),
            Phase::Busy(_, Event::Downloading(percent)) => format!("{} · {percent} %", text.downloading),
            Phase::Busy(_, Event::Installing(name)) => text.installing.replace("{}", name),
            Phase::Busy(_, Event::Removing(name)) => text.removing.replace("{}", name),
            Phase::Done(Action::Install) => text.done_install.to_owned(),
            Phase::Done(Action::Uninstall) => text.done_uninstall.to_owned(),
            Phase::Failed(_, problems) => {
                problems.iter().map(|problem| text.problem(problem)).collect::<Vec<_>>().join(" ")
            }
        })
    }

    fn code_visible(&self) -> bool {
        !self.installs.borrow().is_empty() && matches!(*self.phase.borrow(), Phase::Idle | Phase::Hint(_))
    }

    fn labels(&self) -> (&'static str, Option<&'static str>) {
        let text = self.text();
        if self.installs.borrow().is_empty() {
            return (text.check_again, None);
        }
        let selected = self.selected();
        match &*self.phase.borrow() {
            Phase::Done(_) => (text.close, None),
            Phase::Failed(..) => (text.retry, None),
            Phase::Busy(Action::Uninstall, _) => (text.uninstall, None),
            phase => {
                let installed = !selected.is_empty() && selected.iter().all(|install| install.state == State::Kittycord);
                let removable = selected.iter().any(|install| install.state != State::NotPatched);
                let idle = !matches!(phase, Phase::Busy(..));
                (if installed { text.repair } else { text.install }, (removable && idle).then_some(text.uninstall))
            }
        }
    }

    fn arrange(&self) {
        let fonts = self.fonts.borrow();
        let text = self.text();
        let count = self.installs.borrow().len() as i32;
        let (x, w) = (self.px(LEFT), self.px(COLUMN));
        let height = |content: &str, font: &Font| paint::measure(content, font, w).1;

        let title = fonts.title.line;
        let empty = count == 0;
        let lead = height(if empty { self.missing_text() } else { text.lead }, &fonts.lead);
        let (row, gap) = (self.px(46), self.px(6));
        let rows = count * (row + gap) - if empty { 0 } else { gap };
        let hint = matches!(*self.phase.borrow(), Phase::Hint(_));
        let code = self.px(66);
        let status = self.status().map_or(0, |status| height(&status, &fonts.lead));
        let slot = if empty {
            0
        } else if hint {
            code + self.px(10) + status
        } else {
            code.max(status)
        };
        let button = self.px(50);
        let spacing = [self.px(10), self.px(24), self.px(20), self.px(22)];
        let total = title + lead + rows + slot + button + spacing.iter().sum::<i32>();
        let mut y = ((self.px(HEIGHT) - total) / 2 + self.px(4)).max(self.px(72));

        let mut next = |h: i32, space: i32| {
            let rect = Rect::new(x, y, w, h);
            y += h + space;
            rect
        };
        let title = next(title, spacing[0]);
        let lead = next(lead, spacing[1]);
        let list = next(rows, if empty { 0 } else { spacing[2] });
        let slot = next(slot, if empty { 0 } else { spacing[3] });
        let buttons = next(button, 0);

        let labels = self.labels();
        let width = |label: &str| (paint::measure(label, &fonts.button, 9999).0 + self.px(48)).max(self.px(132));
        let primary = Rect::new(x, buttons.y, width(labels.0), button);
        let secondary = Rect::new(x + primary.w + self.px(10), buttons.y, width(labels.1.unwrap_or_default()), button);
        let field = Rect::new(x, slot.y + self.px(24), w, self.px(42));
        let layout = Layout {
            title,
            lead,
            rows: (0..count).map(|index| Rect::new(x, list.y + index * (row + gap), w, row)).collect(),
            slot,
            field,
            primary,
            terms: Rect::new(x, self.px(HEIGHT - 44), self.px(WIDTH - LEFT * 2), self.px(20)),
        };
        drop(fonts);

        let busy = matches!(*self.phase.borrow(), Phase::Busy(..));
        self.place(ID_PRIMARY, primary, labels.0, true, !busy);
        self.place(ID_SECONDARY, secondary, labels.1.unwrap_or_default(), labels.1.is_some(), true);
        for (index, rect) in layout.rows.iter().enumerate() {
            let install = &self.installs.borrow()[index];
            let state = self.state_text(install.state);
            let name = if state.is_empty() { install.name.to_owned() } else { format!("{}, {state}", install.name) };
            self.place(ID_ROW + index as i32, *rect, &name, true, !busy);
        }
        let (pad_x, line) = (self.px(14), self.fonts.borrow().label.line);
        let edit = Rect::new(field.x + pad_x, field.y + (field.h - line) / 2, field.w - pad_x * 2, line);
        let shown = self.code_visible();
        unsafe {
            SetWindowPos(self.control(ID_CODE), null_mut(), edit.x, edit.y, edit.w, edit.h, SWP_NOZORDER | SWP_NOACTIVATE);
            ShowWindow(self.control(ID_CODE), if shown { SW_SHOWNA } else { SW_HIDE });
        }
        for index in 0..TEXTS.len() as i32 {
            let from_right = TEXTS.len() as i32 - index;
            let rect = Rect::new(self.px(WIDTH - LEFT + 6 - from_right * 36), self.px(24), self.px(36), self.px(30));
            self.place(ID_LANGUAGE + index, rect, TEXTS[index as usize].language, true, true);
        }
        *self.layout.borrow_mut() = layout;
        self.repaint();
    }

    fn place(&self, id: i32, rect: Rect, name: &str, shown: bool, enabled: bool) {
        unsafe {
            let control = self.control(id);
            SetWindowTextW(control, wide(name).as_ptr());
            SetWindowPos(control, null_mut(), rect.x, rect.y, rect.w, rect.h, SWP_NOZORDER | SWP_NOACTIVATE);
            EnableWindow(control, enabled.into());
            ShowWindow(control, if shown { SW_SHOWNA } else { SW_HIDE });
        }
    }

    fn state_text(&self, state: State) -> &'static str {
        match state {
            State::NotPatched => "",
            State::Kittycord => self.text().installed,
            State::OtherMod => self.text().other_mod,
        }
    }

    fn repaint(&self) {
        unsafe { RedrawWindow(self.window, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_NOERASE) };
    }

    fn set_phase(&self, phase: Phase) {
        let mood = match &phase {
            Phase::Done(Action::Install) => Mood::Happy,
            Phase::Done(Action::Uninstall) | Phase::Failed(..) => Mood::Sad,
            _ => Mood::Normal,
        };
        self.cat.borrow_mut().set_mood(mood, self.time());
        // the percentage changes often and never moves anything
        let only_progress = matches!(
            (&*self.phase.borrow(), &phase),
            (Phase::Busy(_, Event::Downloading(_)), Phase::Busy(_, Event::Downloading(_)))
        );
        self.phase.replace(phase);
        if !only_progress {
            self.arrange();
        }
    }

    /// Looks for Discord again and keeps the ticks people already set.
    fn find_installs(&self) {
        let before: Vec<_> =
            self.installs.borrow().iter().map(|install| install.name).zip(self.ticked.borrow().iter().copied()).collect();
        let found = self.core.find_installs();
        let only_phoenix = found.iter().all(|install| install.phoenix);
        let ticked = found
            .iter()
            .map(|install| {
                before.iter().find(|(name, _)| *name == install.name).map_or(!install.phoenix || only_phoenix, |(_, on)| *on)
            })
            .collect();
        unsafe {
            for index in 0..before.len() as i32 {
                DestroyWindow(self.control(ID_ROW + index));
            }
        }
        self.installs.replace(found);
        self.ticked.replace(ticked);
        let mut after = HWND_TOP;
        for (index, on) in self.ticked.borrow().iter().enumerate() {
            let id = ID_ROW + index as i32;
            let row = create(self.window, "BUTTON", BS_AUTOCHECKBOX as u32 | WS_TABSTOP, id);
            unsafe {
                CheckDlgButton(self.window, id, if *on { BST_CHECKED } else { BST_UNCHECKED });
                // rows come first when moving through the window with Tab
                SetWindowPos(row, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            after = row;
        }
    }

    fn creator_code(&self) -> String {
        let mut buffer = [0u16; 64];
        let length = unsafe { GetWindowTextW(self.control(ID_CODE), buffer.as_mut_ptr(), buffer.len() as i32) };
        String::from_utf16_lossy(&buffer[..length as usize]).trim().to_lowercase()
    }

    fn start(&self, action: Action) {
        let mut selected = self.selected();
        if action == Action::Uninstall {
            selected.retain(|install| install.state != State::NotPatched);
        }
        if selected.is_empty() {
            return self.set_phase(Phase::Hint(|text| text.select_first));
        }
        let code = self.creator_code();
        if action == Action::Install && !code.is_empty() {
            if !core::valid_creator_code(&code) {
                return self.set_phase(Phase::Hint(|text| text.code_invalid));
            }
            if let Err(error) = self.core.save_creator_code(&code) {
                return self.set_phase(Phase::Failed(action, vec![Problem::Files("Kittycord", error.to_string())]));
            }
        }

        let first = if action == Action::Install { Event::Downloading(0) } else { Event::Removing(selected[0].name) };
        self.set_phase(Phase::Busy(action, first));
        let window = self.window as usize;
        let core = Core { local_app_data: self.core.local_app_data.clone(), app_data: self.core.app_data.clone() };
        std::thread::spawn(move || {
            let last = Cell::new(u32::MAX);
            let report = |event: Event| {
                if let Event::Downloading(percent) = event
                    && last.replace(percent) == percent
                {
                    return;
                }
                post(window, WM_WORK_EVENT, event);
            };
            let problems = match action {
                Action::Install => core.install(&selected, &report),
                Action::Uninstall => core.uninstall(&selected, &report),
            };
            post(window, WM_WORK_DONE, problems);
        });
    }

    fn click(&self, id: i32) {
        match id {
            ID_PRIMARY => {
                if self.installs.borrow().is_empty() {
                    self.find_installs();
                    return self.arrange();
                }
                let action = match &*self.phase.borrow() {
                    Phase::Busy(..) => return,
                    Phase::Done(_) => None,
                    Phase::Failed(action, _) => Some(*action),
                    _ => Some(Action::Install),
                };
                match action {
                    Some(action) => self.start(action),
                    None => unsafe { _ = PostMessageW(self.window, WM_CLOSE, 0, 0) },
                }
            }
            ID_SECONDARY => self.start(Action::Uninstall),
            _ if id >= ID_ROW => {
                let on = unsafe { IsDlgButtonChecked(self.window, id) } == BST_CHECKED;
                self.ticked.borrow_mut()[(id - ID_ROW) as usize] = on;
                self.set_phase(Phase::Idle);
            }
            _ if (ID_LANGUAGE..ID_LANGUAGE + TEXTS.len() as i32).contains(&id) => {
                self.language.set((id - ID_LANGUAGE) as usize);
                self.rebuild_fonts();
                self.arrange();
            }
            _ => {}
        }
    }

    fn rebuild_fonts(&self) {
        self.fonts.replace(Fonts::new(self.scale.get(), self.text().title));
        unsafe { SendMessageW(self.control(ID_CODE), WM_SETFONT, self.fonts.borrow().label.handle as usize, 1) };
        // keeps the title of the taskbar in the chosen language too
        unsafe { SetWindowTextW(self.window, wide(self.text().title).as_ptr()) };
    }

    fn rescale(&self, scale: f32) {
        self.scale.set(scale);
        self.canvas.replace(Canvas::new(self.px(WIDTH), self.px(HEIGHT)));
        self.rebuild_fonts();
        self.arrange();
    }

    fn compose(&self) {
        let layout = self.layout.borrow().clone();
        let (fonts, text) = (self.fonts.borrow(), self.text());
        let mut canvas = self.canvas.borrow_mut();
        let (width, height, cell) = (canvas.width, canvas.height, self.cell());
        canvas.fill(Rect::new(0, 0, width, height), paint::BG);

        let columns = (width + cell - 1) / cell;
        let lines = (height + cell - 1) / cell;
        let right = self.px(LEFT + COLUMN) / cell;
        let quiet = [
            [0, layout.title.y / cell, right, layout.primary.bottom() / cell],
            [0, self.px(20) / cell, self.px(150) / cell, self.px(56) / cell],
            [self.px(WIDTH - LEFT - 180) / cell, self.px(20) / cell, columns, self.px(56) / cell],
            [0, layout.terms.y / cell, columns, lines],
        ];
        let pointer = unsafe {
            let mut point = POINT { x: 0, y: 0 };
            (GetCursorPos(&mut point) != 0 && ScreenToClient(self.window, &mut point) != 0)
                .then(|| (point.x as f32 / cell as f32, point.y as f32 / cell as f32))
        };
        let fill = match &*self.phase.borrow() {
            Phase::Busy(Action::Install, Event::Downloading(percent)) => *percent as f32 / 100.0,
            _ => 1.0,
        };
        let free = self.px(LEFT + COLUMN)..width - self.px(20);
        let scene = Scene {
            width: columns,
            height: lines,
            cat: (((free.start + free.end) / 2) / cell - CAT_CELLS / 2, (height / 2 + self.px(2)) / cell - CAT_CELLS / 2),
            quiet: &quiet,
            pointer: pointer.filter(|_| self.moving),
            time: self.time(),
            fill,
            moving: self.moving,
        };
        let mut cells = Vec::new();
        self.cat.borrow_mut().paint(&scene, &mut cells);
        canvas.cells(&cells, columns, cell);

        let single = DT_SINGLELINE | DT_VCENTER;
        let brand = Rect::new(self.px(LEFT), self.px(24), self.px(200), self.px(30));
        canvas.text("Kittycord", &fonts.pixel, brand, paint::INK, single);
        canvas.text(text.title, &fonts.title, layout.title, paint::INK, single);
        let lead = if layout.rows.is_empty() { self.missing_text() } else { text.lead };
        canvas.text(lead, &fonts.lead, layout.lead, paint::MUTED, 0);
        canvas.text(text.terms, &fonts.small, layout.terms, paint::FAINT, single);

        let mut status = Rect { h: 0, ..layout.slot };
        if self.code_visible() {
            canvas.text(text.code, &fonts.small, Rect { h: self.px(18), ..layout.slot }, paint::MUTED, single);
            canvas.panel(layout.field, self.px(3), paint::PANEL);
            status.y = layout.field.bottom() + self.px(10);
        }
        if let Some(message) = self.status().filter(|_| !layout.rows.is_empty()) {
            let phase = self.phase.borrow();
            let color = if matches!(*phase, Phase::Hint(_) | Phase::Failed(..)) { paint::PINK_HOVER } else { paint::INK };
            canvas.text(&message, &fonts.lead, status, color, 0);
            if let Phase::Busy(_, Event::Downloading(percent)) = *phase {
                let bar = Rect::new(status.x, status.y + self.px(38), status.w / cell * cell, cell * 3);
                canvas.fill(bar, paint::PANEL);
                canvas.wipe(bar, cell, percent as f32 / 100.0, paint::PANEL, paint::PINK);
            }
        }
    }

    fn tick(&self) {
        if unsafe { IsIconic(self.window) } != 0 {
            return;
        }
        for (id, hot, amount) in self.hover.borrow_mut().iter_mut() {
            let target = if *hot { 1.0 } else { 0.0 };
            if *amount != target {
                *amount = if self.moving { (*amount + if *hot { 0.14 } else { -0.2 }).clamp(0.0, 1.0) } else { target };
                unsafe { InvalidateRect(GetDlgItem(self.window, *id), null(), 0) };
            }
        }
        // without animations only the progress still has to move
        if self.moving || matches!(*self.phase.borrow(), Phase::Busy(..)) {
            unsafe { InvalidateRect(self.window, null(), 0) };
        }
    }

    fn hover_amount(&self, id: i32, hot: bool) -> f32 {
        let mut hover = self.hover.borrow_mut();
        if let Some(entry) = hover.iter_mut().find(|entry| entry.0 == id) {
            entry.1 = hot;
            return entry.2;
        }
        hover.push((id, hot, 0.0));
        0.0
    }

    fn draw_control(&self, draw: &NMCUSTOMDRAW) {
        let id = draw.hdr.idFrom as i32;
        let state = draw.uItemState;
        let hot = state & CDIS_HOT != 0;
        let pressed = state & CDIS_SELECTED != 0;
        let disabled = state & CDIS_DISABLED != 0;
        let focus = state & CDIS_FOCUS != 0
            && unsafe { SendMessageW(draw.hdr.hwndFrom, WM_QUERYUISTATE, 0, 0) } as u32 & UISF_HIDEFOCUS == 0;
        let (w, h) = (draw.rc.right - draw.rc.left, draw.rc.bottom - draw.rc.top);
        let area = Rect::new(0, 0, w, h);
        let mut canvas = Canvas::new(w, h);
        canvas.fill(area, paint::BG);
        let fonts = self.fonts.borrow();
        let cut = self.px(4);
        let single = DT_SINGLELINE | DT_VCENTER;
        let ring = if focus { self.px(3) } else { 0 };
        let inner = Rect::new(ring, ring, w - ring * 2, h - ring * 2);
        if focus {
            canvas.panel(area, cut, paint::INK);
        }

        if id >= ID_ROW {
            let index = (id - ID_ROW) as usize;
            let (installs, ticked) = (self.installs.borrow(), self.ticked.borrow());
            let (install, on) = (&installs[index], ticked[index]);
            canvas.panel(inner, self.px(3), if hot && !disabled { paint::PANEL_HOVER } else { paint::PANEL });
            let side = self.px(20);
            let unit = side / 10;
            let mark = Rect::new(self.px(15), (h - unit * 10) / 2, unit * 10, unit * 10);
            canvas.panel(mark, unit, if on { paint::PINK } else { paint::LINE });
            if on {
                for (x, y) in [(2, 5), (3, 6), (4, 7), (5, 6), (6, 5), (7, 4), (2, 4), (3, 5), (4, 6), (5, 5), (6, 4), (7, 3)] {
                    canvas.fill(Rect::new(mark.x + x * unit, mark.y + y * unit, unit, unit), paint::PINK_INK);
                }
            }
            let left = mark.x + mark.w + self.px(13);
            let name = Rect::new(left, 0, w - left, h);
            canvas.text(install.name, &fonts.label, name, if on { paint::INK } else { paint::FAINT }, single);
            let state = Rect::new(left, 0, w - left - self.px(16), h);
            let color = if install.state == State::Kittycord { paint::PINK } else { paint::MUTED };
            canvas.text(self.state_text(install.state), &fonts.small, state, color, single | DT_RIGHT);
        } else if id >= ID_LANGUAGE {
            let index = (id - ID_LANGUAGE) as usize;
            let current = index == self.language.get();
            let flag = Rect::new((w - self.px(24)) / 2, (h - self.px(18)) / 2, self.px(24), self.px(18));
            if focus {
                canvas.panel(inner, cut, paint::BG);
            }
            canvas.flag(flag, index, if current || hot { 1.0 } else { 0.38 });
        } else {
            let primary = id == ID_PRIMARY && !disabled;
            let (base, over, ink) = if primary {
                (paint::PINK, paint::PINK_HOVER, paint::PINK_INK)
            } else {
                (paint::PANEL, paint::LINE, if disabled { paint::FAINT } else { paint::INK })
            };
            canvas.panel(inner, cut, base);
            canvas.wipe(inner, self.cell(), self.hover_amount(id, hot && !disabled), base, over);
            let labels = self.labels();
            let label = if id == ID_PRIMARY { labels.0 } else { labels.1.unwrap_or_default() };
            canvas.text(label, &fonts.button, Rect { y: i32::from(pressed), ..area }, ink, single | DT_CENTER);
        }

        canvas.show(draw.hdc, draw.rc.left, draw.rc.top);
    }
}

fn post<T>(window: usize, message: u32, value: T) {
    let value = Box::into_raw(Box::new(value));
    unsafe { PostMessageW(window as HWND, message, 0, value as LPARAM) };
}

fn create(parent: HWND, class: &str, style: u32, id: i32) -> HWND {
    unsafe {
        CreateWindowExW(
            0,
            wide(class).as_ptr(),
            null(),
            WS_CHILD | WS_CLIPSIBLINGS | style,
            0,
            0,
            0,
            0,
            parent,
            id as usize as HMENU,
            module(),
            null(),
        )
    }
}

/// The window follows the display's scaling, but never gets bigger than the screen.
fn fitting_scale(window: HWND) -> f32 {
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info);
        let dpi = GetDpiForWindow(window);
        let frame = frame_size(dpi);
        let work = info.rcWork;
        let room = ((work.right - work.left - frame.0) as f32 / WIDTH as f32)
            .min((work.bottom - work.top - frame.1) as f32 / HEIGHT as f32);
        (dpi as f32 / 96.0).min(room)
    }
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;

fn frame_size(dpi: u32) -> (i32, i32) {
    let mut frame = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { AdjustWindowRectExForDpi(&mut frame, STYLE, 0, 0, dpi) };
    (frame.right - frame.left, frame.bottom - frame.top)
}

fn window_size(window: HWND, scale: f32) -> (i32, i32) {
    let frame = frame_size(unsafe { GetDpiForWindow(window) });
    let px = |units: i32| (units as f32 * scale).round() as i32;
    (px(WIDTH) + frame.0, px(HEIGHT) + frame.1)
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(app) = app() else {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    unsafe {
        match message {
            WM_PAINT => {
                app.compose();
                let mut paint = std::mem::zeroed();
                let dc = BeginPaint(window, &mut paint);
                app.canvas.borrow().show(dc, 0, 0);
                EndPaint(window, &paint);
                0
            }
            WM_ERASEBKGND => 1,
            WM_TIMER => {
                app.tick();
                0
            }
            WM_COMMAND => {
                let (id, code) = ((wparam & 0xffff) as i32, (wparam >> 16) as u32);
                if id == IDCANCEL {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                } else if id != ID_CODE && code == BN_CLICKED {
                    app.click(id);
                }
                0
            }
            WM_NOTIFY => {
                let header = &*(lparam as *const NMHDR);
                if header.code != NM_CUSTOMDRAW {
                    return 0;
                }
                let draw = &*(lparam as *const NMCUSTOMDRAW);
                if draw.dwDrawStage == CDDS_PREERASE || draw.dwDrawStage == CDDS_PREPAINT {
                    app.draw_control(draw);
                }
                CDRF_SKIPDEFAULT as LRESULT
            }
            WM_CTLCOLOREDIT => {
                let dc = wparam as HDC;
                SetTextColor(dc, paint::colorref(paint::INK));
                SetBkColor(dc, paint::colorref(paint::PANEL));
                app.field_brush as LRESULT
            }
            WM_SETCURSOR if wparam as HWND != window && GetDlgCtrlID(wparam as HWND) != ID_CODE => {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            }
            WM_LBUTTONDOWN => {
                // the box around the creator code is bigger than the text field in it
                let (x, y) = ((lparam & 0xffff) as i16 as i32, (lparam >> 16 & 0xffff) as i16 as i32);
                let field = app.layout.borrow().field;
                let inside = (field.x..field.x + field.w).contains(&x) && (field.y..field.bottom()).contains(&y);
                if inside && app.code_visible() {
                    SetFocus(app.control(ID_CODE));
                }
                0
            }
            WM_WORK_EVENT => {
                let event = *Box::from_raw(lparam as *mut Event);
                let action = match &*app.phase.borrow() {
                    Phase::Busy(action, _) => *action,
                    _ => return 0,
                };
                app.set_phase(Phase::Busy(action, event));
                0
            }
            WM_WORK_DONE => {
                let problems = *Box::from_raw(lparam as *mut Vec<Problem>);
                let action = match &*app.phase.borrow() {
                    Phase::Busy(action, _) => *action,
                    _ => return 0,
                };
                app.find_installs();
                app.set_phase(if problems.is_empty() { Phase::Done(action) } else { Phase::Failed(action, problems) });
                SetFocus(app.control(ID_PRIMARY));
                0
            }
            WM_DPICHANGED => {
                let target = &*(lparam as *const RECT);
                let scale = fitting_scale(window);
                let (w, h) = window_size(window, scale);
                SetWindowPos(window, null_mut(), target.left, target.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                app.rescale(scale);
                0
            }
            WM_CLOSE if matches!(*app.phase.borrow(), Phase::Busy(..)) => {
                let text = app.text();
                MessageBoxW(window, wide(text.busy).as_ptr(), wide(text.title).as_ptr(), MB_OK | MB_ICONINFORMATION);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

fn main() {
    let language = text::system_language();
    let text = &TEXTS[language];
    unsafe {
        if IsUserAnAdmin() != 0
            && MessageBoxW(null_mut(), wide(text.admin).as_ptr(), wide(text.title).as_ptr(), MB_YESNO | MB_ICONINFORMATION) == IDNO
        {
            return;
        }
        paint::load_fonts();

        let class = wide("KittycordInstaller");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module(),
            hIcon: LoadIconW(module(), 1 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        });
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide(text.title).as_ptr(),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            WIDTH,
            HEIGHT,
            null_mut(),
            null_mut(),
            module(),
            null(),
        );
        let (dark, caption) = (1i32, paint::colorref(paint::BG));
        DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&raw const dark).cast(), 4);
        DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR as u32, (&raw const caption).cast(), 4);

        let mut animations = 1i32;
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animations).cast(), 0);
        let scale = fitting_scale(window);
        let nothing = Rect::new(0, 0, 0, 0);
        let app: &'static App = Box::leak(Box::new(App {
            window,
            core: Core { local_app_data: folder("LOCALAPPDATA"), app_data: folder("APPDATA") },
            scale: Cell::new(scale),
            language: Cell::new(language),
            installs: RefCell::default(),
            ticked: RefCell::default(),
            phase: RefCell::new(Phase::Idle),
            fonts: RefCell::new(Fonts::new(scale, text.title)),
            layout: RefCell::new(Layout {
                title: nothing,
                lead: nothing,
                rows: Vec::new(),
                slot: nothing,
                field: nothing,
                primary: nothing,
                terms: nothing,
            }),
            cat: RefCell::new(Cat::new(CAT_CELLS)),
            canvas: RefCell::new(Canvas::new(1, 1)),
            started: Instant::now(),
            moving: animations != 0,
            hover: RefCell::default(),
            field_brush: CreateSolidBrush(paint::colorref(paint::PANEL)),
        }));

        let code = create(window, "EDIT", WS_TABSTOP | ES_AUTOHSCROLL as u32, ID_CODE);
        SendMessageW(code, EM_LIMITTEXT, 20, 0);
        create(window, "BUTTON", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, ID_PRIMARY);
        create(window, "BUTTON", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_SECONDARY);
        for index in 0..TEXTS.len() as i32 {
            create(window, "BUTTON", BS_PUSHBUTTON as u32 | WS_TABSTOP, ID_LANGUAGE + index);
        }
        APP.with(|cell| _ = cell.set(app));

        app.find_installs();
        app.rescale(scale);
        let (w, h) = window_size(window, scale);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info);
        let work = info.rcWork;
        let (x, y) = ((work.left + work.right - w) / 2, (work.top + work.bottom - h) / 2);
        SetWindowPos(window, null_mut(), x, y, w, h, SWP_NOZORDER);
        // focus rings appear once someone uses the keyboard
        SendMessageW(window, WM_CHANGEUISTATE, (UISF_HIDEFOCUS << 16 | UIS_SET) as usize, 0);
        ShowWindow(window, SW_SHOWNORMAL);
        SetTimer(window, TIMER, 40, None);

        let mut message = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(window, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}
