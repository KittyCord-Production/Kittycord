use std::{
    collections::hash_map::DefaultHasher,
    ffi::c_void,
    hash::{Hash, Hasher},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::Duration,
};

use serde_json::{Value, json};

use crate::components::gpui::{self, Div, Gpui, interned_placeholder};
use crate::plugin_api::extensions::{self, ExtensionEntry};

pub(super) const SLOT: &str = "gif_picker";
const INPUT: &str = "gif-providers-query";
const SCROLL: &str = "gif-providers-results";
const HOME_SCROLL: &str = "gif-providers-home";
const HEIGHT: f32 = 360.0;
const GAP: f32 = 8.0;
const COLUMN_FRACTION: f32 = 0.49;
const TILE_REFERENCE_WIDTH: f32 = 228.0;
const TEXT: [f32; 4] = [0.0, 0.0, 0.98, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.73, 1.0];
const FIELD: [f32; 4] = [0.0, 0.0, 1.0, 0.08];
const SEARCH_FIELD: [f32; 4] = [0.66, 0.06, 0.13, 1.0];
const MENU: [f32; 4] = [0.66, 0.06, 0.20, 1.0];
const BORDER: [f32; 4] = [0.66, 0.06, 0.34, 1.0];
const BLURPLE: [f32; 4] = [0.6526, 0.8556, 0.6471, 1.0];
const PROVIDERS: [(&str, &str); 3] = [("tenor", "Tenor"), ("giphy", "Giphy"), ("klipy", "Klipy")];

static DRAFT: Mutex<String> = Mutex::new(String::new());
static VIEW: AtomicU64 = AtomicU64::new(0);
static SCROLL_REQUEST: AtomicU64 = AtomicU64::new(u64::MAX);
static TRACE_DRAW: AtomicBool = AtomicBool::new(false);
static TRACED_SCROLL: Mutex<Option<(u64, usize, i32)>> = Mutex::new(None);
static PROVIDERS_OPEN: AtomicBool = AtomicBool::new(false);
static NATIVE_FAVORITES: AtomicBool = AtomicBool::new(false);
static SELECT_FAVORITES: AtomicBool = AtomicBool::new(false);
static MODE_OFFSET: AtomicUsize = AtomicUsize::new(0);

fn current() -> Option<ExtensionEntry> {
    extensions::visible_for_slot(SLOT).into_iter().next()
}

pub(crate) fn redraw() {
    if VIEW.load(Relaxed) != 0 {
        let _ = crate::plugin_api::notifications::on_app(redraw_on_app);
    }
}

fn redraw_on_app(app: *mut c_void) {
    Gpui::notify_view(app, VIEW.load(Relaxed));
}

fn dispatch(entry: &ExtensionEntry, action: &str, value: Option<&str>) {
    let channel = extensions::live_context().channel_id;
    crate::bridge::dispatch_event(
        "equicord:extension-action",
        json!({
            "slot": SLOT,
            "owner": entry.owner,
            "id": entry.id,
            "action": action,
            "value": value,
            "channelId": channel.to_string(),
        }),
    );
}

fn edit_query(_: &'static str, value: &str) {
    if let Some(entry) = current() {
        set_draft(value);
        dispatch(&entry, "query", Some(value));
    }
}

fn set_draft(value: &str) {
    value.clone_into(&mut DRAFT.lock().unwrap_or_else(|error| error.into_inner()));
}

fn close_providers(app: *mut c_void) {
    PROVIDERS_OPEN.store(false, Relaxed);
    redraw_on_app(app);
}

fn click(action: &str, app: *mut c_void) {
    match action {
        "providers" => {
            PROVIDERS_OPEN.fetch_xor(true, Relaxed);
        }
        "favorites" | "browse" => {
            NATIVE_FAVORITES.store(action == "favorites", Relaxed);
            SELECT_FAVORITES.store(action == "favorites", Relaxed);
            PROVIDERS_OPEN.store(false, Relaxed);
        }
        _ => {
            if let Some(entry) = current() {
                if let Some(id) = action.strip_prefix("pick:") {
                    dispatch(&entry, "pick", Some(id));
                } else if action.starts_with("provider:") {
                    dispatch(&entry, action, None);
                } else {
                    let term = if let Some(index) = action
                        .strip_prefix("category:")
                        .and_then(|value| value.parse::<usize>().ok())
                    {
                        entry.meta["categories"][index]["name"].as_str()
                    } else if let Some(index) = action
                        .strip_prefix("suggestion:")
                        .and_then(|value| value.parse::<usize>().ok())
                    {
                        entry.meta["suggestions"][index].as_str()
                    } else if matches!(action, "home" | "trending" | "clear") {
                        Some("")
                    } else {
                        None
                    };
                    if let Some(term) = term {
                        set_draft(term);
                    }
                    dispatch(&entry, action, term);
                }
            }
        }
    }
    redraw_on_app(app);
}

fn button(g: &Gpui, label: Div, action: &str, background: [f32; 4]) -> Div {
    let row = g.style(g.flex(g.div()), |s| {
        s.px::<1>(s.layout.size + 8, 32.0);
        s.px::<1>(s.layout.padding + 8, 8.0);
        s.px::<1>(s.layout.padding + 24, 8.0);
        s.px::<4>(s.layout.corner_radii, 6.0);
        s.px::<2>(s.layout.gap, 5.0);
        s.put(s.layout.align_items, 4u8);
        s.flex_shrink(0.0);
        s.background(background);
    });
    let row = g.child(g.hover_background(row, [0.0, 0.0, 1.0, 0.14]), label);
    g.attach_left_click_owned(row, action, click)
}

fn source(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|url| url.starts_with("https://") && url.len() <= 4096)
}

fn tile(g: &Gpui, label: Div, src: Option<&str>, height: f32, action: &str, badge: bool) -> Div {
    let tile = g.style(g.div(), |s| {
        s.width(COLUMN_FRACTION);
        s.px::<1>(s.layout.size + 8, height);
        s.px::<4>(s.layout.corner_radii, 5.0);
        s.put(s.layout.overflow, [2u8; 2]);
        s.flex_shrink(0.0);
        s.background(FIELD);
    });
    let mut tile = g.hover_background(tile, [0.0, 0.0, 1.0, 0.14]);
    if let Some(src) = src {
        let mut hasher = DefaultHasher::new();
        ("equicord/gif-providers", action, src).hash(&mut hasher);
        tile = g.child(tile, g.animated_cover_fill_width(src, height, 5.0, hasher.finish()));
    }
    let label = g.style(g.child(g.flex(g.div()), label), |s| {
        s.put(s.layout.position, 1u8);
        s.put(s.layout.align_items, 4u8);
        s.put(s.layout.justify_content, 4u8);
        if badge {
            s.px::<1>(s.layout.inset, height - 23.0);
            s.px::<1>(s.layout.inset + 24, 6.0);
            s.px::<1>(s.layout.size + 8, 17.0);
            s.px::<1>(s.layout.padding + 8, 6.0);
            s.px::<1>(s.layout.padding + 24, 6.0);
            s.px::<4>(s.layout.corner_radii, 9.0);
            s.background(BLURPLE);
        } else {
            s.width(1.0);
            s.px::<1>(s.layout.size + 8, height);
            s.px::<1>(s.layout.inset, 0.0);
            s.px::<1>(s.layout.inset + 24, 0.0);
            s.background(if action == "favorites" {
                [BLURPLE[0], BLURPLE[1], BLURPLE[2], 0.64]
            } else if src.is_some() {
                [0.0, 0.0, 0.0, 0.48]
            } else {
                FIELD
            });
        }
    });
    g.attach_left_click_owned(g.child(tile, label), action, click)
}

fn home(g: &Gpui, data: &Value) -> Div {
    let mut grid = g.style(g.flex(g.div()), |s| {
        s.width(1.0);
        s.put(s.layout.flex_wrap, 1u8);
        s.put(s.layout.justify_content, 6u8);
        s.px::<1>(s.layout.gap + 8, GAP);
    });
    let favorites_cover = source(&data["categories"][1]["src"]);
    for (name, action, src) in [
        ("Favourites", "favorites", favorites_cover),
        ("Trending GIFs", "trending", source(&data["trendingPreview"])),
    ] {
        grid = g.child(grid, tile(g, g.text(name, 12.0, 600.0, TEXT), src, 88.0, action, false));
    }
    if let Some(categories) = data["categories"].as_array() {
        for (index, category) in categories.iter().take(50).enumerate() {
            let Some(name) = category["name"].as_str() else {
                continue;
            };
            let label = g.text(name, 12.0, 600.0, TEXT);
            let action = &format!("category:{index}");
            grid = g.child(grid, tile(g, label, source(&category["src"]), 86.0, action, false));
        }
    }
    grid
}

#[derive(Clone, Copy)]
struct TileSlot {
    right_column: bool,
    top: f32,
    height: f32,
}

impl TileSlot {
    fn near(self, scroll: f32, viewport_height: f32) -> bool {
        self.top + self.height >= scroll - viewport_height && self.top <= scroll + viewport_height * 2.0
    }
}

fn masonry(heights: impl IntoIterator<Item = f32>) -> (Vec<TileSlot>, f32) {
    let mut bottoms = [0.0, 0.0];
    let slots = heights
        .into_iter()
        .map(|height| {
            let column = usize::from(bottoms[1] < bottoms[0]);
            let top = bottoms[column];
            bottoms[column] += height + GAP;
            TileSlot {
                right_column: column == 1,
                top,
                height,
            }
        })
        .collect();
    (slots, (bottoms[0].max(bottoms[1]) - GAP).max(0.0))
}

fn refresh_results() {
    static REFRESH: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let tx = REFRESH.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("equicord-gif-preview-refresh".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(50));
                    let _ = rx.try_recv();
                    redraw();
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(tx) = tx {
        let _ = tx.try_send(());
    }
}

fn results(g: &Gpui, data: &Value, viewport_height: f32) -> (Div, f32, f32) {
    let items = data["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let (slots, content_height) = masonry(items.iter().map(|item| {
        let width = item["width"].as_f64().unwrap_or(1.0).max(1.0);
        let height = item["height"].as_f64().unwrap_or(1.0).max(1.0);
        (TILE_REFERENCE_WIDTH * (height / width) as f32).clamp(72.0, 240.0)
    }));
    let scroll = (-g.menu_scroll_offset(SCROLL)).clamp(0.0, (content_height - viewport_height).max(0.0));
    let windowed = g.tracks_scroll_offsets();
    let mut canvas = g.style(g.div(), |s| {
        s.width(1.0);
        s.px::<1>(s.layout.size + 8, content_height);
        s.flex_shrink(0.0);
    });
    let mut mounted = 0;
    for (item, slot) in items
        .iter()
        .zip(slots)
        .filter(|(_, slot)| !windowed || slot.near(scroll, viewport_height))
    {
        let Some(id) = item["id"].as_str() else { continue };
        let Some((_, label)) = PROVIDERS.iter().find(|(key, _)| item["provider"] == *key) else {
            continue;
        };
        let preview = tile(
            g,
            g.text(label, 10.0, 600.0, TEXT),
            source(&item["preview"]),
            slot.height,
            &format!("pick:{id}"),
            true,
        );
        canvas = g.child(
            canvas,
            g.style(preview, |s| {
                s.put(s.layout.position, 1u8);
                s.px::<1>(s.layout.inset, slot.top);
                let side = if slot.right_column { 8 } else { 24 };
                s.px::<1>(s.layout.inset + side, 0.0);
            }),
        );
        mounted += 1;
    }
    if windowed && content_height > viewport_height {
        refresh_results();
    }
    if TRACE_DRAW.load(Relaxed) {
        let state = (
            SCROLL_REQUEST.load(Relaxed),
            mounted,
            (scroll / viewport_height).floor() as i32,
        );
        let mut last = TRACED_SCROLL.lock().unwrap_or_else(|error| error.into_inner());
        if last.replace(state) != Some(state) {
            crate::log(&format!(
                "gif_picker: {} results, {mounted} mounted, offset {scroll:.0}/{:.0}, native scroll {windowed}",
                items.len(),
                (content_height - viewport_height).max(0.0)
            ));
        }
    }
    (canvas, content_height, scroll)
}

fn result_viewport(g: &Gpui, data: &Value, viewport_height: f32) -> Div {
    let (canvas, content_height, scroll) = results(g, data, viewport_height);
    let mut contents = g.child(g.stack(0.0), canvas);
    if let Some(suggestions) = suggestion_row(g, data) {
        contents = g.child(contents, suggestions);
    }
    let viewport = g.scroll_box(SCROLL, Some(viewport_height), None, None, false, contents);
    if content_height <= viewport_height {
        return viewport;
    }
    let track = viewport_height - 4.0;
    let height = (track * viewport_height / content_height).max(24.0);
    let top = 2.0 + scroll / (content_height - viewport_height) * (track - height);
    let thumb = g.style(g.div(), |s| {
        s.put(s.layout.position, 1u8);
        s.px::<1>(s.layout.inset, top);
        s.px::<1>(s.layout.inset + 8, -6.0);
        s.px::<1>(s.layout.size, 3.0);
        s.px::<1>(s.layout.size + 8, height);
        s.px::<4>(s.layout.corner_radii, 2.0);
        s.background([0.0, 0.0, 1.0, 0.24]);
    });
    g.child(g.child(g.div(), viewport), thumb)
}

fn provider_menu(g: &Gpui, chosen: &[(&str, &str)]) -> Div {
    let mut menu = g.style(g.stack(2.0), |s| {
        s.px::<1>(s.layout.size, 104.0);
        s.px::<4>(s.layout.padding, 4.0);
        s.px::<4>(s.layout.corner_radii, 7.0);
        s.background(MENU);
    });
    for (provider, label) in PROVIDERS {
        let selected = chosen.iter().any(|(key, _)| *key == provider);
        let row = g.style(g.flex(g.div()), |s| {
            s.px::<1>(s.layout.size, 86.0);
            s.put(s.layout.justify_content, 6u8);
            s.put(s.layout.align_items, 4u8);
        });
        let row = g.child(row, g.text(label, 12.0, 500.0, TEXT));
        let mark = g.style(g.flex(g.div()), |s| {
            s.px::<2>(s.layout.size, 15.0);
            s.px::<4>(s.layout.corner_radii, 8.0);
            s.put(s.layout.align_items, 4u8);
            s.put(s.layout.justify_content, 4u8);
            s.background(if selected { BLURPLE } else { FIELD });
        });
        let mark = if selected {
            g.child(mark, g.hover_icon("icons/CheckmarkSmall.svg", 11.0, TEXT, TEXT))
        } else {
            mark
        };
        menu = g.child(
            menu,
            button(g, g.child(row, mark), &format!("provider:{provider}"), MENU),
        );
    }
    menu
}

fn content(g: &Gpui, data: &Value, viewport_height: f32) -> Div {
    let chosen: Vec<_> = PROVIDERS
        .into_iter()
        .filter(|(key, _)| {
            data["providers"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value == key))
        })
        .collect();
    let title = match chosen[..] {
        [(_, label)] => label,
        [_, _] => "2 providers",
        _ => "3 providers",
    };
    let names = chosen.iter().map(|(_, label)| *label).collect::<Vec<_>>().join(", ");
    let placeholder = format!("Search {names}");
    let query = DRAFT.lock().unwrap_or_else(|error| error.into_inner()).clone();
    let mode = data["mode"].as_str().unwrap_or("home");
    let request = data["request"].as_u64().unwrap_or(0);
    if SCROLL_REQUEST.swap(request, Relaxed) != request {
        g.reset_menu_scroll(SCROLL);
        g.reset_menu_scroll(HOME_SCROLL);
    }
    let panel = g.style(g.stack(GAP), |s| {
        s.width(1.0);
        s.px::<4>(s.layout.padding, 10.0);
        s.px::<1>(s.layout.min_size + 8, 0.0);
    });
    let mut header = g.style(g.flex(g.div()), |s| {
        s.px::<2>(s.layout.gap, GAP);
        s.put(s.layout.align_items, 4u8);
        s.flex_shrink(0.0);
    });
    if mode != "home" {
        header = g.child(
            header,
            button(
                g,
                g.hover_icon("icons/ArrowSmallLeft.svg", 14.0, MUTED, TEXT),
                "home",
                [0.0; 4],
            ),
        );
    }
    let input = g
        .text_input(
            || g.div(),
            INPUT,
            &query,
            interned_placeholder(&placeholder).unwrap_or("Search GIFs"),
            edit_query,
        )
        .map(|input| {
            // Center the native text line in the clip that hides Mana's standalone border.
            g.style(input, |s| {
                s.put(s.layout.position, 1u8);
                s.px::<1>(s.layout.inset, -8.0);
                s.px::<1>(s.layout.inset + 8, -4.0);
                s.px::<1>(s.layout.inset + 24, -4.0);
            })
        })
        .unwrap_or_else(|| g.text("GIF search unavailable", 12.0, 400.0, MUTED));
    let editor = g.style(g.child(g.flex(g.div()), input), |s| {
        s.flex_grow(1.0);
        s.px::<1>(s.layout.min_size, 0.0);
        s.px::<1>(s.layout.size + 8, 24.0);
        s.put(s.layout.align_items, 4u8);
        s.put(s.layout.overflow, [2u8; 2]);
    });
    let field = g.style(g.flex(g.div()), |s| {
        s.flex_grow(1.0);
        s.px::<1>(s.layout.min_size, 0.0);
        s.px::<1>(s.layout.size + 8, 32.0);
        s.px::<1>(s.layout.padding + 8, 8.0);
        s.px::<1>(s.layout.padding + 24, 8.0);
        s.px::<4>(s.layout.corner_radii, 6.0);
        s.put(s.layout.align_items, 4u8);
        s.px::<2>(s.layout.gap, 4.0);
        s.background(SEARCH_FIELD);
        s.border_with_color(BORDER);
    });
    let search = g.style(g.hover_icon("icons/MagnifyingGlass.svg", 14.0, MUTED, MUTED), |s| {
        s.flex_shrink(0.0);
    });
    let mut field = g.child(g.child(field, search), editor);
    if !query.is_empty() {
        let clear = g.style(g.flex(g.div()), |s| {
            s.px::<2>(s.layout.size, 18.0);
            s.put(s.layout.align_items, 4u8);
            s.put(s.layout.justify_content, 4u8);
            s.flex_shrink(0.0);
        });
        let clear = g.child(clear, g.hover_icon("icons/XSmall.svg", 12.0, MUTED, TEXT));
        field = g.child(field, g.attach_left_click(clear, "clear", click));
    }
    header = g.child(header, field);
    let open = PROVIDERS_OPEN.load(Relaxed);
    let arrow = if open {
        "icons/ChevronSmallUp.svg"
    } else {
        "icons/ChevronSmallDown.svg"
    };
    let select = g.style(g.flex(g.div()), |s| {
        s.px::<1>(s.layout.size, 84.0);
        s.put(s.layout.justify_content, 6u8);
        s.put(s.layout.align_items, 4u8);
    });
    let select = g.child(select, g.text(title, 12.0, 600.0, TEXT));
    let select = g.child(select, g.hover_icon(arrow, 14.0, MUTED, TEXT));
    let select = button(g, select, "providers", FIELD);
    header = g.child(
        header,
        g.style(select, |s| {
            s.px::<4>(s.layout.border_widths, 1.0);
            s.put(s.layout.border_color, 1u32);
            s.put(s.layout.border_color + 4, BORDER);
        }),
    );
    let mut panel = g.child(panel, header);
    let body = match mode {
        "home" => g.scroll_box(
            HOME_SCROLL,
            Some(viewport_height),
            None,
            None,
            false,
            g.child(g.stack(0.0), g.style(home(g, data), |s| s.flex_shrink(0.0))),
        ),
        "results" => result_viewport(g, data, viewport_height),
        "loading" => g.child(g.stack(GAP), g.text("Searching GIFs…", 12.0, 400.0, MUTED)),
        "rate-limited" => g.child(
            g.stack(GAP),
            g.text("Klipy is rate limited. Try again shortly.", 12.0, 400.0, MUTED),
        ),
        "error" => g.child(g.stack(GAP), g.text("Could not load GIFs", 12.0, 400.0, MUTED)),
        _ => g.child(g.stack(GAP), g.text("No GIFs found", 12.0, 400.0, MUTED)),
    };
    panel = g.child(panel, body);
    if open {
        let menu = g.style(provider_menu(g, &chosen), |s| {
            s.put(s.layout.position, 1u8);
            s.px::<1>(s.layout.inset, 53.0);
            s.px::<1>(s.layout.inset + 8, 10.0);
        });
        panel = g.deferred_overlay(panel, menu, Some(close_providers));
    }
    panel
}

fn suggestion_row(g: &Gpui, data: &Value) -> Option<Div> {
    let items = data["suggestions"].as_array().filter(|items| !items.is_empty())?;
    let mut row = g.style(g.flex(g.div()), |s| {
        s.px::<2>(s.layout.gap, 4.0);
        s.put(s.layout.flex_wrap, 1u8);
        s.flex_shrink(0.0);
    });
    for (index, term) in items.iter().take(5).enumerate() {
        let Some(label) = term.as_str().map(|term| g.text(term, 11.0, 400.0, TEXT)) else {
            continue;
        };
        row = g.child(row, button(g, label, &format!("suggestion:{index}"), FIELD));
    }
    Some(row)
}

type Render = unsafe extern "C-unwind" fn(*mut [u64; 4], *mut c_void, *mut c_void, *const *mut c_void) -> *mut [u64; 4];

static ORIGINAL: std::sync::OnceLock<Render> = std::sync::OnceLock::new();

unsafe extern "C-unwind" fn render(
    out: *mut [u64; 4],
    view: *mut c_void,
    window: *mut c_void,
    context: *const *mut c_void,
) -> *mut [u64; 4] {
    let original = ORIGINAL.get().expect("GIF picker renderer installed before use");
    let Some(entry) = current().filter(|_| gpui::controls_ready()) else {
        VIEW.store(0, Relaxed);
        // SAFETY: forward all arguments to the native renderer.
        return unsafe { original(out, view, window, context) };
    };
    // SAFETY: the validated renderer reads its GPUI app from the first context word.
    let app = unsafe { context.read() };
    let view_id = Gpui::rendered_view_id(window);
    if app.is_null() || view_id == 0 {
        static NO_RENDER_CONTEXT: std::sync::Once = std::sync::Once::new();
        NO_RENDER_CONTEXT.call_once(|| crate::log("gif_picker: no live GPUI render context"));
        // SAFETY: the original handles contexts that cannot host the custom controls.
        return unsafe { original(out, view, window, context) };
    }
    static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
    FIRST_RENDER.call_once(|| crate::log("gif_picker: rendering provider picker"));
    if VIEW.swap(view_id, Relaxed) != view_id {
        NATIVE_FAVORITES.store(false, Relaxed);
        SELECT_FAVORITES.store(false, Relaxed);
        PROVIDERS_OPEN.store(false, Relaxed);
        SCROLL_REQUEST.store(u64::MAX, Relaxed);
        set_draft("");
        dispatch(&entry, "open", None);
    }
    let g = Gpui;
    let favorites = NATIVE_FAVORITES.load(Relaxed);
    let body = gpui::render_with_app(app, || {
        gpui::with_window(app, window, || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if favorites {
                    let back = button(&g, g.text("← Browse GIFs", 12.0, 500.0, TEXT), "browse", FIELD);
                    g.child(g.stack(GAP), back)
                } else {
                    // SAFETY: the native picker borrows Window for this render.
                    let height = unsafe { Gpui::layout_viewport(window) }
                        .map_or(HEIGHT, |[_, height]| (height - 120.0).clamp(64.0, HEIGHT));
                    content(&g, &entry.meta, height)
                }
            }))
        })
    });
    let Ok(mut body) = body else {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| crate::log("gif_picker: custom render failed, using Phoenix's picker"));
        // SAFETY: fall back before writing to the native return slot.
        return unsafe { original(out, view, window, context) };
    };
    if favorites {
        let mode_offset = MODE_OFFSET.load(Relaxed);
        if SELECT_FAVORITES.swap(false, Relaxed) && mode_offset != 0 {
            // SAFETY: view is the live GifPicker. The native favourites locator
            // verified the mode field used by the BetterGifPicker hook.
            unsafe { crate::patches::better_gif_picker::set_favorites_mode(view.cast(), mode_offset) };
        }
        let mut stock = [0; 4];
        // SAFETY: Phoenix writes the same AnyElement as at the original call site.
        unsafe { original(&mut stock, view, window, context) };
        body = g.push_any(body, stock);
    }
    g.into_any(body, out.cast());
    out
}

fn locate(image: &crate::utils::image::Image) -> Result<(usize, usize), String> {
    use iced_x86::{Code, Decoder, DecoderOptions, Mnemonic, Register};

    let renderers: std::collections::BTreeSet<_> = image
        .find(b"gif-picker-page")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter_map(|site| image.function_start(site))
        .collect();
    let mut candidates = Vec::new();
    for &renderer in &renderers {
        let Some((_, end)) = image.function_bounds(renderer) else {
            continue;
        };
        if renderers.len() > 1
            && !image
                .calls_in(renderer, end)
                .iter()
                .any(|&(_, target)| renderers.contains(&target) && target != renderer)
        {
            continue;
        }
        for site in image.call_refs(renderer) {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let Some(bytes) = image.read(start, end - start) else {
                continue;
            };
            let body: Vec<_> = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
                .into_iter()
                .collect();
            let Some(index) = body.iter().position(|ins| ins.ip() as usize == site) else {
                continue;
            };
            let Some(setup) = index.checked_sub(4).and_then(|start| body.get(start..index)) else {
                continue;
            };
            // The GPUI view adapter passes an AnyElement return slot, live view,
            // window and a context record whose first word points to the app.
            if setup[0].mnemonic() == Mnemonic::Lea
                && setup[0].op0_register() == Register::RCX
                && setup[0].memory_base() == Register::RBP
                && setup[1].mnemonic() == Mnemonic::Lea
                && setup[1].op0_register() == Register::R9
                && setup[1].memory_base() == Register::RBP
                && setup[2].code() == Code::Mov_rm64_r64
                && setup[2].op0_register() == Register::RDX
                && setup[3].code() == Code::Mov_rm64_r64
                && setup[3].op0_register() == Register::R8
            {
                candidates.push((site, renderer));
            }
        }
    }
    let [(site, renderer)] = candidates.as_slice() else {
        return Err(format!(
            "GIF picker view adapter not unique ({} matches)",
            candidates.len()
        ));
    };
    crate::utils::arguments::forwards(image, *renderer, 4).map_err(|error| error.describe("GIF picker renderer"))?;
    Ok((*site, *renderer))
}

pub(crate) fn prepare(image: &crate::utils::image::Image) {
    TRACE_DRAW.store(std::env::var_os("KITTYCORD_TRACE_GIF_PICKER").is_some(), Relaxed);
    if ORIGINAL.get().is_none() {
        return;
    }
    match gpui::prepare_for_gif_picker(image) {
        Ok(()) => crate::log("gif_picker: controls and search input ready"),
        Err(error) => crate::log(&format!("gif_picker: could not prepare search controls: {error}")),
    }
}

pub(crate) fn install(image: &crate::utils::image::Image) -> String {
    let result = locate(image).and_then(|(site, renderer)| {
        if let Ok(targets) = crate::patches::better_gif_picker::locate_better_gif_picker(image) {
            MODE_OFFSET.store(targets.mode_off, Relaxed);
        }
        crate::utils::hook::replace_direct_call(image, site, renderer, render as *const () as usize, || {
            // SAFETY: locate verified the four-argument view adapter and return buffer.
            ORIGINAL
                .set(unsafe { std::mem::transmute::<usize, Render>(renderer) })
                .map_err(|_| "GIF picker renderer already installed")
        })?;
        Ok(site)
    });
    match result {
        Ok(site) => format!("gif_picker: view adapter hooked at {:#x}", site - image.base),
        Err(error) => format!("gif_picker: {error}"),
    }
}

#[cfg(test)]
#[test]
fn locates_the_native_gif_picker_view_adapter() {
    let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
        return;
    };
    let (site, renderer) = locate(&image).expect("GIF picker view adapter");
    assert!(image.call_refs(renderer).contains(&site));
}

#[cfg(test)]
#[test]
fn masonry_keeps_later_tiles_reachable_without_mounting_the_whole_grid() {
    let (tiles, extent) = masonry([100.0; 90]);
    assert_eq!(tiles.len(), 90);
    assert!(!tiles[0].right_column);
    assert!(tiles[1].right_column);
    assert_eq!(tiles[2].top, 108.0);
    assert_eq!(extent, 4852.0);
    assert_eq!(tiles.iter().filter(|tile| tile.near(0.0, HEIGHT)).count(), 14);
    let end = extent - HEIGHT;
    assert!(!tiles[0].near(end, HEIGHT));
    assert!(tiles[89].near(end, HEIGHT));
}
