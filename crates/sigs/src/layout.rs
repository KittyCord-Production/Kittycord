//! What the runtime fixes at compile time. Every Mana and GPUI struct it builds
//! is decoded from the binary instead, and must fit the scratch buffer it is
//! built in.

/// Bytes reserved for a `gpui::Div`, which is moved by value everywhere.
pub const DIV_CAP: usize = 0x100;
/// Bytes reserved for a `mana_gpui::components::motion::effects::ScaleFade`.
pub const SCALE_FADE_CAP: usize = 0x200;
/// Bytes reserved for each other Mana struct (`Switch`, `Button`, `Modal`,
/// `TextInput`, `TextArea`, `MenuItem`).
pub const SCRATCH_CAP: usize = 0x800;
/// Bytes reserved for a `gpui::Svg`: its `Interactivity`, paths and
/// transformation.
pub const SVG_CAP: usize = 0x800;
/// Bytes reserved for a `gpui::Img`: its `Interactivity`, source and
/// image style.
pub const IMG_CAP: usize = 0x800;
/// Bytes reserved for a `gpui::PaintQuad`.
pub const PAINT_QUAD_CAP: usize = 0xC0;
/// `gpui::Background`, `#[repr(C)]` for GPUI's shaders: a tag and a color
/// space word, the solid color, an angle, two color stops and padding.
pub const BACKGROUND: usize = 0x48;
/// `gpui::AnyElement`, a boxed element and its vtable.
pub const ANY_ELEMENT: usize = 0x20;
/// `gpui::Entity<T>`: id, `Weak` and `TypeId`.
pub const ENTITY: usize = 0x20;
/// `MenuItem::Separator`, a variant with no payload.
pub const MENU_ITEM_SEPARATOR_TAG: u64 = 4;
