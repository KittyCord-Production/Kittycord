use std::collections::BTreeSet;
use std::ops::ControlFlow;

use super::surface_resolver::AncestrySites;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::Op;

pub(super) struct Sites {
    pub(super) draw: usize,
    pub(super) prepaint: usize,
    pub(super) div_field: usize,
}

pub(super) fn locate(image: &Image, drawable: &AncestrySites, div_field: usize) -> Result<Sites, String> {
    Ok(Sites {
        draw: draw(image)?,
        prepaint: prepaint(image, drawable, div_field)?,
        div_field,
    })
}

fn draw(image: &Image) -> Result<usize, String> {
    let entries = image
        .find("window root".as_bytes())
        .into_iter()
        .flat_map(|label| image.lea_refs(label))
        .filter_map(|reference| image.function_start(reference))
        .collect::<std::collections::BTreeSet<_>>();
    let [entry] = entries
        .into_iter()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "GPUI window root draw is unavailable or ambiguous")?;
    crate::utils::arguments::forwards(image, entry, 2).map_err(|error| error.describe("GPUI Window::draw"))?;
    Ok(entry)
}

fn prepaint(image: &Image, drawable: &AncestrySites, div_field: usize) -> Result<usize, String> {
    let div = drawable
        .interactivity
        .checked_sub(div_field)
        .ok_or("GPUI embedded Div unavailable")?;
    let abi = crate::utils::arguments::abi(image).map_err(|error| error.describe("GPUI Div prepaint"))?;
    let (start, end) = image
        .function_bounds(drawable.prepaint)
        .filter(|&(start, _)| start == drawable.prepaint)
        .ok_or("GPUI Drawable<Div> prepaint unavailable")?;
    // GPUI copies the four coordinates into the stack slot passed as
    // argument five. Window and App occupy the two outgoing stack slots.
    let first = usize::from(!image.arm64);
    let (mut spilled, mut entries) = (BTreeSet::new(), Vec::new());
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Store { mem, size: 16, .. } => {
                if let Value::Stack(at) = state.address(mem, 0) {
                    spilled.insert(at);
                }
            }
            Op::Call(_) => {
                if let Some(entry) = super::real_target(image, insn)
                    && let Value::Stack(_) = state.value(flow::output_register(abi))
                    && let Value::Stack(bounds) = state.argument(first + 3)
                    && spilled.contains(&bounds)
                    && let Value::Stack(_) = state.argument(first + 4)
                    && state.argument(first + 5) == Value::Argument(1)
                    && state.argument(first + 6) == Value::Argument(2)
                    && let Value::Offset { offset, .. } = state.argument(first)
                    && offset == div as i64
                {
                    entries.push(entry);
                }
                spilled.clear();
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    let entry = entries
        .pop()
        .filter(|_| entries.is_empty())
        .ok_or("GPUI Div prepaint bounds argument unavailable")?;
    crate::utils::arguments::forwards(image, entry, 8).map_err(|error| error.describe("GPUI Div prepaint"))?;
    Ok(entry)
}
