//! Discord's `hosted::tabs::SegmentedControl`.
//!
//! Read off the Go Live quality upsell, which builds one by `new(id)`, two
//! `SegmentedOption::new(value, label)`, `options`, `value`, `on_change` and
//! `into_any_element`.

use crate::{
   Found,
   index::{
      Index,
      flow::Val,
   },
   locate::{
      gpui_layout::handler_store,
      hosted::{
         anchored_calls,
         empty_vec,
         extent,
         inlined,
         into_any,
         is_addr,
      },
   },
};

const ANCHOR: &[u8] = b"go-live-quality-upsell";
/// A `Vec`'s dangling pointer before it allocates, its element's alignment.
const OPTION_ALIGN: u64 = 8;

/// Discord's `SegmentedControl` builders. Each takes its return slot first
/// and moves the control in from its next argument.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Segmented {
   /// `SegmentedControl::new(sret, id ptr, id len)`, keeping the id as a
   /// `&'static str`.
   pub new:         usize,
   /// `SegmentedOption::new(sret, value ptr, value len, label ptr, label
   /// len)`, both `&'static str`.
   pub option_new:  usize,
   /// `SegmentedControl::value(sret, self, ptr, len)`, the picked option's
   /// value as a `&'static str`.
   pub value:       usize,
   /// `into_any_element(sret, &self, &Location)`.
   pub into_any:    usize,
   /// The `Vec<SegmentedOption>` `new` leaves empty.
   pub options:     usize,
   pub option_size: usize,
   /// `Option<Rc<dyn Fn(&SharedString, &mut Window, &mut App)>>`, data
   /// pointer and then vtable.
   pub on_change:   usize,
   pub size:        usize,
}

/// The builders, or `None` on a build that inlines `new`, which then has
/// none to call.
pub fn segmented(ix: &Index<'_>) -> Found<Option<Segmented>> {
   let (page, hit, calls) = anchored_calls(ix, ANCHOR)?;
   if inlined(ix, &page, hit) {
      return Ok(None);
   }
   let (end, into_any) = into_any(ix, &calls)?;
   let calls = &calls[..end];
   let len = u64::try_from(ANCHOR.len()).map_err(|err| err.to_string())?;
   let new = calls
      .iter()
      .position(|call| is_addr(call.args[0], hit) && call.args[1] == Val::Imm(len))
      .ok_or_else(|| format!("{page:?} doesn't make a SegmentedControl"))?;
   let calls = &calls[new..];
   let new = calls[0].callee;

   // Each option takes its value and label as literals.
   let options = calls
      .iter()
      .enumerate()
      .filter(|(_, call)| {
         matches!((call.args[0], call.args[2]), (Val::Addr(_), Val::Addr(_)))
      })
      .collect::<Vec<_>>();
   let [(_, first), .., (last, _)] = options[..] else {
      return Err(format!("{} SegmentedOptions", options.len()));
   };
   let option_new = first.callee;
   if options.iter().any(|(_, call)| call.callee != option_new) {
      return Err("the SegmentedOptions come from different builders".to_owned());
   }
   let Val::Addr(picked) = first.args[0] else {
      return Err("no option value".to_owned());
   };

   // `value` picks the first option by the same literal.
   let (value_at, value) = calls
      .iter()
      .enumerate()
      .skip(last + 1)
      .find(|(_, call)| is_addr(call.args[1], picked))
      .map(|(at, call)| (at, call.callee))
      .ok_or("SegmentedControl::value not found")?;
   let (on_change, size) = calls[value_at + 1..]
      .iter()
      .find_map(|call| handler_store(ix, call.callee))
      .ok_or("SegmentedControl::on_change not found")?;
   let options = empty_vec(ix, new, OPTION_ALIGN)?;
   let option_size = extent(ix, option_new, 8)?;
   if options + 24 > size || on_change + 16 > size {
      return Err(format!(
         "fields at {options:#x} and {on_change:#x} past a {size:#x}-byte SegmentedControl"
      ));
   }
   Ok(Some(Segmented {
      new,
      option_new,
      value,
      into_any,
      options,
      option_size,
      on_change,
      size,
   }))
}
