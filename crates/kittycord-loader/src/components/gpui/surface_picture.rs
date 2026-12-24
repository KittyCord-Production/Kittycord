use std::ffi::c_void;

use super::surface_css::{self, State};
use super::surface_style::Value;
use super::{Div, Gpui, locate, render_with_app, surface_layers, surface_refs};

pub(super) unsafe fn add(div: *mut Div, div_field: usize, id: &str, app: usize) {
    // SAFETY: the caller owns the live Div and located its Interactivity.
    let identity = unsafe { div.cast::<u8>().add(div_field).cast::<usize>().read_unaligned() };
    let mut background = None;
    let mut content = None;
    let mut text = None;
    let mut cover = true;
    let mut radius = 0.0;
    surface_css::apply(identity, id, State::default(), |property, value| {
        match (property, value) {
            ("background-image" | "background", Value::Picture(picture)) => background = picture,
            ("content", Value::Picture(picture)) => {
                content = picture;
                text = None;
            }
            ("content", Value::Text(value)) if id == "mana-node" => {
                text = Some(value);
                content = None;
            }
            ("background-size" | "object-fit", Value::Enum(fit)) => cover = fit == 2,
            ("border-top-left-radius", Value::Scalar(0, value)) => radius = value / locate::zoom(),
            _ => {}
        }
    });
    if (background.is_none() && content.is_none() && text.is_none())
        || !super::is_ready()
        || !surface_layers::children_ready()
        || !surface_refs::drawing()
    {
        return;
    }
    let g = Gpui;
    render_with_app(app as *mut c_void, || {
        if content.is_some() || text.is_some() {
            let hidden = g.style(g.div(), |style| style.put(style.layout.display, 3u8));
            // SAFETY: the children move from this Div into the hidden one.
            let hidden = unsafe { surface_layers::take_children(div) }
                .into_iter()
                .fold(hidden, |hidden, child| g.push_any(hidden, child));
            // SAFETY: as above.
            unsafe { push(div, hidden) };
        }
        if let Some(label) = text {
            let line = g.text(&label, 12.0, 400.0, [0.0, 0.0, 0.8, 1.0]);
            // SAFETY: the parent is live and has not laid out its children yet.
            unsafe { push(div, line) };
        }
        for picture in [content, background].into_iter().flatten() {
            let layer = g.fill_image(&picture.url, radius, cover, picture.tint);
            // SAFETY: the new Div has the layout of the one the caller passed.
            let own = unsafe { layer.0.as_ptr().add(div_field).cast::<usize>().read_unaligned() };
            surface_refs::adopt(own);
            // SAFETY: the Div is live and GPUI has not started on its children.
            unsafe {
                push(div, layer);
                surface_layers::last_child_first(div);
            }
        }
    });
}

unsafe fn push(div: *mut Div, child: Div) {
    let mut element = [0u64; 4];
    Gpui.into_any(child, element.as_mut_ptr().cast());
    // SAFETY: the Div moves through push_any and back into its place.
    unsafe { div.write(Gpui.push_any(div.read(), element)) };
}
