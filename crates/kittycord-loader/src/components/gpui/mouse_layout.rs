use crate::plugin_api::surface_classes::{MouseData, PREVENT_DEFAULT, STOP_PROPAGATION};

#[derive(Debug)]
#[cfg_attr(test, derive(Default))]
pub(super) struct MouseEventLayout {
    pub(super) down_button: usize,
    pub(super) move_button: usize,
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) window_position: Option<usize>,
    pub(super) control: MouseControl,
}

#[derive(Debug, Default)]
pub(super) struct MouseControl {
    pub entry: usize,
    pub(super) prevent: usize,
    pub(super) propagate: usize,
}

impl MouseControl {
    pub(super) unsafe fn default_prevented(&self, window: usize) -> u8 {
        // SAFETY: the callback owns the live Window and locate verified its flag.
        if unsafe { (window as *const u8).add(self.prevent).read() } != 0 {
            PREVENT_DEFAULT
        } else {
            0
        }
    }

    pub(super) unsafe fn apply(&self, window: usize, app: usize, flags: u8) {
        // SAFETY: the capture callback has exclusive access to these live
        // native flags for the duration of the dispatch.
        unsafe {
            if flags & PREVENT_DEFAULT != 0 {
                (window as *mut u8).add(self.prevent).write(1);
            }
            if flags & STOP_PROPAGATION != 0 {
                (app as *mut u8).add(self.propagate).write(0);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum MouseInput {
    Down,
    Move,
    Exit,
}

impl MouseEventLayout {
    pub(super) unsafe fn read(&self, event: *const u8, kind: MouseInput) -> MouseData {
        let down = matches!(kind, MouseInput::Down);
        let button_at = if down { self.down_button } else { self.move_button };
        // SAFETY: the GPUI listener receives the typed payload validated by locate.
        let (position, native_button, keys, detail) = unsafe {
            (
                event.cast::<[f32; 2]>().read_unaligned(),
                event.add(button_at).read(),
                event.add(button_at + 1).cast::<[u8; 4]>().read_unaligned(),
                if down {
                    event.add(size_of::<[f32; 2]>()).cast::<usize>().read_unaligned()
                } else {
                    0
                },
            )
        };
        let modifiers = u8::from(keys[0] == 1)
            | (u8::from(keys[1] == 1) << 1)
            | (u8::from(keys[2] == 1) << 2)
            | (u8::from(keys[3] == 1) << 3);
        // GPUI encodes Navigate(Back/Forward) before Left, Right and Middle.
        let (button, buttons) = match native_button {
            0 => (3, 8),
            1 => (4, 16),
            2 => (0, 1),
            3 => (2, 2),
            4 => (1, 4),
            _ => (0, 0), // MouseMove/MouseExit with no button held.
        };
        MouseData {
            position,
            button: if down { button } else { 0 },
            buttons,
            detail: detail as u32,
            modifiers,
        }
    }
}
