#[cfg(windows)]
use core::ffi::c_void;
use std::sync::Mutex;

#[cfg(windows)]
use super::redraw_workspace;
use super::{CallbackVtable, Gpui};
fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

type Click = ([usize; 3], &'static CallbackVtable);
type Enter = (fn(&'static str), &'static str);

#[derive(Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct Item {
    pub id: &'static str,
    pub click: Option<Click>,
    pub enter: Option<Enter>,
}

#[derive(Default)]
struct Panel {
    items: Vec<Item>,
    scroll: Option<(&'static str, f32, f32)>,
    focus: Option<&'static str>,
}

#[derive(Default)]
struct Menu {
    panels: [Panel; 4],
    building: usize,
    level: Option<usize>,
    focus_first: bool,
}

static MENU: Mutex<Menu> = Mutex::new(Menu {
    panels: [const {
        Panel {
            items: Vec::new(),
            scroll: None,
            focus: None,
        }
    }; 4],
    building: 0,
    level: None,
    focus_first: false,
});

impl Gpui {
    #[cfg(windows)]
    pub(crate) fn reset_menu_navigation(&self) {
        *lock(&MENU) = Menu::default();
    }

    pub(crate) fn begin_menu_navigation(&self) {
        let mut menu = lock(&MENU);
        for panel in &mut menu.panels {
            panel.items.clear();
            panel.scroll = None;
        }
        menu.building = 0;
    }

    #[cfg(windows)]
    pub(crate) fn menu_navigation_panel(&self, level: usize, scroll: Option<(&'static str, f32, f32)>) {
        let mut menu = lock(&MENU);
        menu.building = level;
        menu.panels[level].scroll = scroll;
    }
}

pub(super) fn record(item: Item) -> bool {
    let mut menu = lock(&MENU);
    let level = menu.building;
    let active = menu.level == Some(level);
    if active && menu.focus_first {
        menu.focus_first = false;
        menu.panels[level].focus = Some(item.id);
    }
    let panel = &mut menu.panels[level];
    panel.items.push(item);
    active && panel.focus == Some(item.id)
}

pub(super) fn mouse_navigation() {
    let mut menu = lock(&MENU);
    menu.level = None;
    menu.focus_first = false;
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn key(key: &str, window: *mut c_void, app: *mut c_void, back: fn(usize)) -> bool {
    enum Action {
        Noop,
        Scroll(Option<(&'static str, f32, f32)>, usize, usize),
        Back(usize),
        Enter(Enter),
        Click(Click),
    }

    let action = {
        let mut menu = lock(&MENU);
        let Some(level) = menu
            .level
            .filter(|&level| !menu.panels[level].items.is_empty())
            .or_else(|| menu.panels.iter().rposition(|panel| !panel.items.is_empty()))
        else {
            return false;
        };
        let panel = &menu.panels[level];
        let focused = panel.items.iter().position(|item| Some(item.id) == panel.focus);
        match key {
            "up" | "down" => {
                let count = panel.items.len();
                let index = match (key, focused) {
                    ("up", Some(index)) => (index + count - 1) % count,
                    ("up", None) => count - 1,
                    (_, Some(index)) => (index + 1) % count,
                    (_, None) => 0,
                };
                let item = panel.items[index];
                let scroll = panel.scroll;
                menu.panels[level].focus = Some(item.id);
                menu.level = Some(level);
                menu.focus_first = false;
                Action::Scroll(scroll, index, level)
            }
            "left" if menu.level.is_some() && level > 0 => {
                menu.level = Some(level - 1);
                menu.focus_first = false;
                Action::Back(level - 1)
            }
            "right" | "enter" if menu.level.is_some() => {
                let Some(item) = focused.map(|index| panel.items[index]) else {
                    return false;
                };
                if let Some(enter) = item.enter {
                    menu.level = Some(level + 1);
                    menu.focus_first = true;
                    Action::Enter(enter)
                } else if let ("enter", Some(click)) = (key, item.click) {
                    Action::Click(click)
                } else {
                    Action::Noop
                }
            }
            _ => Action::Noop,
        }
    };

    match action {
        Action::Noop => return false,
        Action::Scroll(Some((key, height, row_height)), index, level) => {
            Gpui.reveal_menu_row(key, height, row_height, index);
            back(level);
        }
        Action::Scroll(None, _, level) => back(level),
        Action::Back(level) => back(level),
        Action::Enter((enter, arg)) => enter(arg),
        Action::Click((action, callback)) => {
            // SAFETY: record receives the same three-word capture and callback
            // used by the rendered row. Both supported callbacks ignore the event pointer.
            let call: extern "C" fn(*const [usize; 3], *const c_void, *mut c_void, *mut c_void) =
                unsafe { core::mem::transmute(callback.call) };
            call(&action, core::ptr::null(), window, app);
        }
    }
    redraw_workspace();
    true
}
