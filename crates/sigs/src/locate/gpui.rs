//! [`Gpui`], Discord's GPUI and Mana builders, from the Developer Mode switch
//! row (`set-devmode`) and the `TesterUpdates` sign-in button, which call them
//! in a fixed order on every desktop build.

use std::collections::HashMap;

pub mod composer_input;

use phoenix_hook::{
   arm64::Insn,
   image::Format,
};

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Val,
      },
   },
   locate::{
      abi::{
         Abi,
         Arg::{
            Ptr,
            Scalar,
         },
      },
      ARG,
      regs_of,
      seeded_steps,
   },
};

/// Drop glue and clone thunks run this short. The builders run 88 bytes
/// and more.
const GLUE: usize = 32;

/// How far into a merged literal blob a function's other keys sit.
const BLOB: usize = 0x400;

/// Discord's own GPUI and Mana builders the settings page calls.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Gpui {
   /// The `Location` `div_new` takes, a static in `.rdata`.
   pub caller_loc:       usize,
   pub div_new:          usize,
   pub div_flex:         usize,
   pub div_flex_col:     usize,
   pub div_style_mut:    usize,
   pub div_child_div:    usize,
   pub div_child_button: usize,
   pub div_into_any:     usize,
   pub div_push_any:     Option<usize>,
   pub str_into_any:     Option<usize>,
   pub text_block:       usize,
   pub switch_new:       usize,
   pub switch_into_div:  usize,
   pub button_new:       usize,
   pub action_row:       usize,
   pub alloc_or_oom:     usize,
   /// Discord's `Switch` label, description and `on_change` setters, and a
   /// `Button::on_click`, which the layouts are read from.
   pub switch_label:     usize,
   pub switch_desc:      usize,
   pub switch_on_change: usize,
   pub button_on_click:  usize,
}

/// The hover refinement box in `Interactivity` and its style initializer.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct HoverStyle {
   pub slot:    usize,
   /// `StyleRefinement::default(out)`, which Linux builds and Windows builds
   /// since 2.0 inline into `Interactivity::default` instead.
   pub default: Option<usize>,
}

/// Finds the native hover refinement on x86-64.
///
/// `Interactivity::paint` registers a mouse-move listener if the hover box
/// is present or the base style has a cursor. `Div::style_mut` identifies the
/// base style box, and `Interactivity::default` identifies the style initializer.
pub fn hover_style(
   ix: &Index<'_>,
   gpui: &Gpui,
   layout: &crate::locate::gpui_layout::GpuiLayout,
) -> Found<HoverStyle> {
   if !matches!(ix.isa, Isa::X86_64 { .. }) {
      return Err("hover style needs x86-64 code".to_owned());
   }
   let arg0 = ix.isa.arg(0).ok_or("no first argument register")?;
   let div = isize::try_from(layout.div.interactivity).map_err(|err| err.to_string())?;
   let cursor = isize::try_from(layout.style.mouse_cursor).map_err(|err| err.to_string())?;
   let base = ix
      .func(gpui.div_style_mut)?
      .steps()
      .windows(2)
      .find_map(|pair| match (pair[0].op, pair[1].op) {
         (
            Op::Load { reg, base, offset, size: 8 },
            Op::Load { reg: 0, base: inter, offset: field, size: 8 },
         ) if base == arg0 && offset == div && reg == inter => Some(field),
         _ => None,
      })
      .ok_or("Div::style_mut no longer reads the base style box")?;
   let mut slots: Vec<_> = ix
      .source("div.rs")
      .iter()
      .flat_map(|func| {
         // Build 2383 schedules a spill reload between the test and its
         // branch; loads from the frame never set flags. macOS schedules a
         // register move there, which never sets them either.
         let steps = func.steps();
         let frame = super::message::frame(ix, &steps);
         steps
            .into_iter()
            .filter(|step| {
               !matches!(step.op, Op::Load { base, .. } if frame.contains(&base))
                  && !matches!(step.op, Op::Move { .. })
            })
            .collect::<Vec<_>>()
            .windows(6)
            .filter_map(|steps| hover_cursor_test(ix, steps, base, cursor))
            .collect::<Vec<_>>()
      })
      .filter(|&slot| slot.is_multiple_of(8) && slot + 8 <= layout.div.interactivity_size)
      .collect();
   slots.sort_unstable();
   slots.dedup();
   let [slot] = slots.as_slice() else {
      return Err(format!("hover style boxes: {slots:x?}"));
   };
   let init = boxed_init(ix, gpui.div_new, layout.div.interactivity_size)?;
   Ok(HoverStyle {
      slot:    *slot,
      default: boxed_init(ix, init, layout.style.bytes).ok(),
   })
}

fn hover_cursor_test(ix: &Index<'_>, steps: &[Step], style: isize, cursor: isize) -> Option<usize> {
   use iced_x86::{Decoder, DecoderOptions, Mnemonic};

   let [hover, test, present, base, absent_cursor, absent] = steps else {
      return None;
   };
   let Op::Load { reg: hover_reg, base: inter, offset: slot, size: 8 } = hover.op else {
      return None;
   };
   let Op::Load { reg, base: owner, offset, size: 8 } = base.op else {
      return None;
   };
   if offset != style || owner != inter || slot == style
      || !matches!(test.native, Native::X86(Mnemonic::Test))
      || !matches!(present.native, Native::X86(Mnemonic::Jne))
      || present.op != Op::Branch(absent.at + usize::from(absent.len))
      || absent_cursor.op != (Op::CmpMem { base: reg, offset: cursor, size: 1, value: 0xff })
      || !matches!(absent.native, Native::X86(Mnemonic::Je))
   {
      return None;
   }
   let code = ix.image.read(test.at, usize::from(test.len))?;
   let test = Decoder::new(64, code, DecoderOptions::NONE).decode();
   let reg = test.op0_register();
   (reg.is_gpr64() && reg.number() == usize::from(hover_reg) && test.op1_register() == reg)
      .then(|| usize::try_from(slot).ok())?
}

/// A boxed default is allocated with `(bytes, 8)`, initialized in a stack
/// slot and copied out with `memcpy` of the same size from that slot.
fn boxed_init(ix: &Index<'_>, ctor: usize, bytes: usize) -> Found<usize> {
   let [size, align, copy_len] = [0, 1, 2].map(|arg| ix.isa.arg(arg));
   let args = |reg: Option<Reg>, value| Op::Imm { reg: reg.unwrap_or(u8::MAX), value };
   let steps = ix.func(ctor)?.steps();
   let found: Vec<_> = steps
      .windows(3)
      .enumerate()
      .filter_map(|(at, alloc)| {
         if alloc[0].op != args(size, bytes as u64)
            || alloc[1].op != args(align, 8)
            || !matches!(alloc[2].op, Op::Call(_))
         {
            return None;
         }
         let next = &steps[at + 3..steps.len().min(at + 17)];
         let init = next.iter().position(|step| matches!(step.op, Op::Call(_)))?;
         let Op::Call(default) = next[init].op else {
            return None;
         };
         let Op::Offset { reg, base, offset } = next.get(init.checked_sub(1)?)?.op else {
            return None;
         };
         if Some(reg) != size {
            return None;
         }
         let source = Op::Offset { reg: align?, base, offset };
         // ELF builds call `memcpy` through an import slot the image leaves
         // unresolved.
         let copy = next[init + 1..].iter().position(|step| {
            matches!(step.op, Op::Call(_)) || matches!(step.native, Native::X86(iced_x86::Mnemonic::Call))
         })?;
         let setup = &next[init + 1..init + 1 + copy];
         (setup.iter().any(|step| step.op == source)
            && setup.iter().any(|step| step.op == args(copy_len, bytes as u64)))
         .then_some(default)
      })
      .collect();
   crate::one("boxed default initializer", &found)
}

/// The function loading `needle`'s literal, the load's site, and the literal.
pub(crate) fn anchored<'ix>(
   ix: &'ix Index<'ix>,
   needle: &[u8],
) -> Found<(Func<'ix>, usize, usize)> {
   let what = String::from_utf8_lossy(needle);
   let func = ix.literal(needle).one(&what)?;
   let hit = crate::one(&what, &ix.text(needle))?;
   let site = ix
      .loads_of(hit..hit + 1)
      .into_iter()
      .map(|(site, _)| site)
      .find(|site| (func.start..func.end).contains(site))
      .ok_or_else(|| format!("{what} load not found"))?;
   Ok((func, site, hit))
}

/// The builders, read off the order of calls.
///
/// - `div_new`, `flex` and `flex_col` come from the upload-logs row
///   ([`div_builders`]).
/// - `Switch::new` and its setters come from a settings row ([`switch_row`]).
/// - `ActionRow` opens with `div_new` and `flex`. Its two blocks each end in
///   `div_child_div`, the first with the text column three calls before.
/// - `div_style_mut` is the first call most style setters make.
/// - `<SharedString as IntoElement>::into_any_element`, a callee of a neighbour
///   of `div_child_div`, drops its string by comparing the tag with 0xff
///   (`None`) and then 0x19 (`Arc`).
#[expect(clippy::too_many_lines, reason = "one block per builder")]
pub fn gpui(ix: &Index<'_>) -> Found<Gpui> {
   let (logs, logs_anchor, _) = anchored(ix, b"phoenix-upload-logs")?;
   let (caller_loc, div_new, div_flex, div_flex_col) = div_builders(ix, &logs)?;

   let SwitchRow {
      switch_new,
      switch_label,
      switch_desc,
      switch_on_change,
      switch_into_div,
      alloc_or_oom,
   } = first_switch_row(ix)?;

   let after_btn = logs
      .calls_at()
      .into_iter()
      .filter(|&(site, _)| site > logs_anchor)
      .map(|(_, callee)| callee)
      .collect::<Vec<usize>>();
   let button_new = *after_btn.first().ok_or("Button::new not found")?;
   let opens_row = |callee: usize| {
      ix.func(callee).is_ok_and(|func| {
         let inner = func.calls();
         inner.first() == Some(&div_new) && inner.iter().take(4).any(|&call| call == div_flex)
      })
   };
   let row_at = after_btn
      .iter()
      .skip(1)
      .position(|&callee| opens_row(callee))
      .ok_or("ActionRow no longer calls div_new and flex first")?
      + 1;
   let action_row = after_btn[row_at];
   let alloc = ix.func(alloc_or_oom)?;
   let alloc_calls = alloc.calls();
   // macOS arm64 2233 boxes the handler through an outlined stub that jumps
   // to a byte-identical copy of `alloc_or_oom`.
   let allocates = |callee: usize| {
      callee == alloc_or_oom
         || ix
            .func(callee)
            .is_ok_and(|func| func.size() == alloc.size() && func.calls() == alloc_calls)
   };
   // 2.0.101557 boxes the click handler through an `Rc::new` that no longer
   // calls `alloc_or_oom`, so the handler's store is what's left to find.
   let button_on_click = *after_btn[1..row_at]
      .iter()
      .find(|&&callee| {
         super::gpui_layout::handler_store(ix, callee).is_some()
            || ix.func(callee).is_ok_and(|func| {
               func
                  .flat_steps()
                  .iter()
                  .filter_map(|step| {
                     match step.op {
                        Op::Call(target) => Some(target),
                        _ => None,
                     }
                  })
                  .take(3)
                  .any(allocates)
            })
      })
      .ok_or("Button::on_click not found before ActionRow")?;
   // The logs row goes into `div_child_div`, other rows into
   // `into_any_element`, so the callee most `ActionRow` calls lead into wins.
   // macOS 2.0.100825 reaches the row through outlined stubs, and the
   // conversion through a stub ending in its `b` island, so islands count as
   // the function they jump to.
   let island = |callee: usize| {
      if ix.isa == Isa::Aarch64
         && let Ok(func) = ix.func(callee)
         && let [step] = func.steps()[..]
         && let Op::Jump(tail) = step.op
      {
         tail
      } else {
         callee
      }
   };
   let mut next = HashMap::<usize, usize>::new();
   for site in ix.func(action_row)?.flat_call_sites() {
      let follows = ix.function(site).and_then(|func| {
         func
            .calls_at()
            .into_iter()
            .find(|&(at, _)| at > site)
            .map(|(_, callee)| island(callee))
      });
      if let Some(callee) = follows {
         *next.entry(callee).or_default() += 1;
      }
   }
   let mut ranked = next
      .into_iter()
      .map(|(callee, count)| (count, callee))
      .collect::<Vec<(usize, usize)>>();
   ranked.sort_unstable_by(|a, b| b.cmp(a));
   let div_into_any = match ranked[..] {
      [(top, callee), (next, _), ..] if top > next => callee,
      [(_, callee)] => callee,
      _ => {
         return Err(format!(
            "Div::into_any_element has no clear winner in {ranked:x?}"
         ));
      },
   };

   let row = ix.func(action_row)?.calls();
   let second = row[1..]
      .iter()
      .position(|&callee| callee == div_new)
      .ok_or("ActionRow builds one Div")?
      + 1;
   if second < 4 {
      return Err("ActionRow's text column moved".to_owned());
   }
   let div_child_div = row[second - 1];
   let text_block = row[second - 4];
   let last_child = row
      .iter()
      .rposition(|&callee| callee == div_child_div)
      .filter(|&at| at > second + 1)
      .ok_or("ActionRow no longer adds its children with div_child_div")?;
   let div_child_button = row[last_child - 1];

   let mut firsts = HashMap::<usize, usize>::new();
   for &callee in row[..second].iter().filter(|&&callee| callee != div_new) {
      if let Some(&first) = ix.func(callee)?.calls().first() {
         *firsts.entry(first).or_default() += 1;
      }
   }
   let mut ranked = firsts
      .into_iter()
      .map(|(first, count)| (count, first))
      .collect::<Vec<(usize, usize)>>();
   ranked.sort_unstable_by(|a, b| b.cmp(a));
   let div_style_mut = match ranked[..] {
      [(top, first), (next, _), ..] if top >= 2 && top > next => first,
      [(top, first)] if top >= 2 => first,
      _ => return Err(format!("div_style_mut has no clear winner in {ranked:x?}")),
   };

   let child = ix.func(div_child_div)?;
   // The children `SmallVec`'s push takes the parent's field as its first
   // argument; the memcpy and `into_any_element` calls around it take frame
   // slots or moved registers. Build 2383 copies the child first, so the
   // push's position among the calls moved.
   let arg0 = ix.isa.arg(0).ok_or("no first argument register")?;
   let steps = child.steps();
   let frame = super::message::frame(ix, &steps);
   let div_push_any = child.calls_at().into_iter().find_map(|(site, callee)| {
      let set = steps
         .iter()
         .take_while(|step| step.at < site)
         .filter(|step| step.writes & (1 << arg0) != 0)
         .last()?;
      matches!(set.op, Op::Offset { reg, base, offset } if reg == arg0 && !frame.contains(&base) && offset > 0)
         .then_some(callee)
   });
   let drops_string = |callee: usize| {
      ix.func(callee).is_ok_and(|func| {
         let steps = func.steps();
         steps.iter().enumerate().any(|(at, step)| {
            matches!(step.op, Op::Cmp { value: 0xFF, .. })
               && steps[at + 1..]
                  .iter()
                  .take(2)
                  .any(|next| matches!(next.op, Op::Cmp { value: 0x19, .. }))
         })
      })
   };
   // `Div::child::<SharedString>` makes one call, a string-dropping
   // `into_any_element`, before pushing onto the children list. Build 2383 on
   // macOS no longer links it next to `div_child_div`.
   let mut str_into_any = div_push_any
      .into_iter()
      .flat_map(|push| ix.call_sites(push))
      .filter_map(|site| {
         let before = ix
            .function(site)?
            .calls_at()
            .into_iter()
            .take_while(|&(at, _)| at < site)
            .map(|(_, callee)| callee)
            .collect::<Vec<usize>>();
         match before[..] {
            [callee] if drops_string(callee) => Some(callee),
            _ => None,
         }
      })
      .collect::<Vec<usize>>();
   str_into_any.sort_unstable();
   str_into_any.dedup();
   let str_into_any = match str_into_any[..] {
      [callee] => Some(callee),
      _ => None,
   };

   Abi::sret(&[Ptr]).check(ix, "Div::new", div_new)?;
   Abi::sret(&[Ptr]).check(ix, "Div::flex", div_flex)?;
   Abi::sret(&[Ptr]).check(ix, "Div::flex_col", div_flex_col)?;
   Abi::plain(&[Ptr]).check(ix, "Div::style_mut", div_style_mut)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "Div::child<Div>", div_child_div)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "Div::child<Button>", div_child_button)?;
   Abi::sret(&[Ptr]).check(ix, "Div::into_any", div_into_any)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "text block", text_block)?;
   Abi::sret(&[Ptr, Scalar, Scalar]).check(ix, "Switch::new", switch_new)?;
   Abi::sret(&[Ptr]).check(ix, "Switch into Div", switch_into_div)?;
   Abi::sret(&[Ptr, Scalar, Ptr]).check(ix, "Button::new", button_new)?;
   Abi::sret(&[Ptr, Ptr, Ptr]).check(ix, "action row", action_row)?;
   Abi::plain(&[Scalar, Scalar]).check(ix, "alloc_or_oom", alloc_or_oom)?;
   if let Some(func) = div_push_any {
      Abi::plain(&[Ptr, Ptr]).check(ix, "Vec<AnyElement>::push", func)?;
   }
   if let Some(func) = str_into_any {
      Abi::sret(&[Ptr]).check(ix, "SharedString::into_any", func)?;
   }

   Ok(Gpui {
      caller_loc,
      div_new,
      div_flex,
      div_flex_col,
      div_style_mut,
      div_child_div,
      div_child_button,
      div_into_any,
      div_push_any,
      str_into_any,
      text_block,
      switch_new,
      switch_into_div,
      button_new,
      action_row,
      alloc_or_oom,
      switch_label,
      switch_desc,
      switch_on_change,
      button_on_click,
   })
}

/// Settings rows that build a Mana `Switch` and then set its label,
/// description and `on_change` and turn it into a `Div`, in that order.
/// 2.0.101557 moved the Developer Mode row to a new component that builds no
/// `Switch`.
const SWITCH_ROWS: [&[u8]; 2] = [b"set-devmode", b"system-start-minimized"];

/// The first of [`SWITCH_ROWS`] that builds a `Switch`.
fn first_switch_row(ix: &Index<'_>) -> Found<SwitchRow> {
   let mut why = Vec::new();
   for needle in SWITCH_ROWS {
      match switch_row(ix, needle) {
         Ok(row) => return Ok(row),
         Err(err) => why.push(err),
      }
   }
   Err(why.join("; "))
}

/// `Switch::new`, its setters and the allocator `on_change` boxes its handler
/// with.
struct SwitchRow {
   switch_new:       usize,
   switch_label:     usize,
   switch_desc:      usize,
   switch_on_change: usize,
   switch_into_div:  usize,
   alloc_or_oom:     usize,
}

/// The `Switch` a settings row builds right after loading its id `needle`.
///
/// Past `Switch::new`, the i18n lookups pass keys from the row's literal blob
/// and glue is short. The four calls left are the setters, which a row that
/// builds no `Switch` repeats or shares with `Switch::new`.
fn switch_row(ix: &Index<'_>, needle: &[u8]) -> Found<SwitchRow> {
   let what = String::from_utf8_lossy(needle);
   let (page, anchor, hit) = anchored(ix, needle)?;
   let steps = page.steps();
   let calls = page.calls_at();
   let gap_loads = |at: usize| {
      let previous = calls
         .iter()
         .map(|&(site, _)| site)
         .take_while(|&site| site < at)
         .last()
         .unwrap_or(page.start);
      steps
         .iter()
         .filter(move |step| (previous..at).contains(&step.at))
         .filter_map(|step| pick_addr(step.op))
   };
   let after = &calls[calls.partition_point(|&(site, _)| site < anchor)..];
   let &[(_, switch_new), ref rest @ ..] = after else {
      return Err(format!("{what} row makes no calls"));
   };
   if !stores_id(ix, switch_new) {
      return Err(format!("the {what} row's first call {switch_new:#x} builds no Switch"));
   }
   let page_regs = regs_of(ix, &steps);
   let setters = rest
      .iter()
      .filter(|&&(site, callee)| {
         ix.function(callee).is_some_and(|func| func.size() > GLUE)
            && !ix.is_block_copy(callee)
            && !copies(ix, &steps, &page_regs, site)
            && !gap_loads(site).any(|target| (hit..hit + BLOB).contains(&target))
      })
      .map(|&(_, callee)| callee)
      .collect::<Vec<usize>>();
   // macOS x86-64 2.0.101557 sets the Switch's disabled flag through a call
   // that only copies the Switch, before `on_change`.
   let boxes = |setter: usize| {
      let func = ix.func(setter).ok()?;
      let steps = func.steps();
      let regs = regs_of(ix, &steps);
      func
         .calls_at()
         .into_iter()
         .find(|&(site, callee)| !ix.is_block_copy(callee) && !copies(ix, &steps, &regs, site))
         .map(|(_, callee)| callee)
   };
   let [switch_label, switch_desc, ref later @ ..] = setters[..] else {
      return Err(format!("{} {what} row setters", setters.len()));
   };
   let on = later
      .iter()
      .position(|&setter| boxes(setter).is_some())
      .ok_or_else(|| format!("the {what} row sets no Switch::on_change"))?;
   let [switch_on_change, switch_into_div, ..] = later[on..] else {
      return Err(format!("the {what} row turns no Switch into a Div"));
   };
   let alloc_or_oom = alloc_or_oom(ix, switch_on_change)?;
   let mut distinct = [switch_new, switch_label, switch_desc, switch_on_change, switch_into_div];
   distinct.sort_unstable();
   if distinct.windows(2).any(|pair| pair[0] == pair[1]) {
      return Err(format!("{what} row builds no Switch"));
   }
   Ok(SwitchRow {
      switch_new,
      switch_label,
      switch_desc,
      switch_on_change,
      switch_into_div,
      alloc_or_oom,
   })
}

/// `alloc_or_oom(align, size)`, which `Switch::on_change` boxes its handler
/// with, its first call where x86 builds pass the constants through the stack.
/// Since 2.0.101557 the handler is a ZST and `on_change`, or the `Rc::new` it
/// calls, goes to `__rust_alloc(size, align)` directly, so the wrapper is the
/// most called small caller of it that swaps its two arguments (several
/// monomorphizations do, and the runtime needs one).
fn alloc_or_oom(ix: &Index<'_>, on_change: usize) -> Found<usize> {
   const ALIGN: u64 = 8;
   const WRAPPER: usize = 0x80;
   let (Some(arg0), Some(arg1)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Err("no argument registers".to_owned());
   };
   let const_call = |func: &Func<'_>| {
      let steps = func.steps();
      let regs = regs_of(ix, &steps);
      steps.iter().enumerate().find_map(|(at, step)| {
         let Op::Call(callee) = step.op else {
            return None;
         };
         match (regs[at][usize::from(arg0)], regs[at][usize::from(arg1)]) {
            (Val::Imm(first), Val::Imm(second)) => Some((callee, first, second)),
            _ => None,
         }
      })
   };
   let func = ix.func(on_change)?;
   let found = const_call(&func).or_else(|| {
      func.calls().into_iter().find_map(|callee| const_call(&ix.func(callee).ok()?))
   });
   let rust_alloc = match found {
      Some((alloc, size, ALIGN)) if size > ALIGN => alloc,
      Some((alloc, ALIGN, _)) => return Ok(alloc),
      _ => {
         return func
            .calls()
            .first()
            .copied()
            .ok_or_else(|| "alloc_or_oom not found in Switch::on_change".to_owned());
      },
   };
   let swaps = |func: &Func<'_>| {
      let steps = seeded_steps(ix, func.steps(), &[(arg0, 0), (arg1, 1)]);
      let regs = regs_of(ix, &steps);
      steps.iter().enumerate().any(|(at, step)| {
         step.op == Op::Call(rust_alloc)
            && regs[at][usize::from(arg0)] == Val::Stack(ARG + 1)
            && regs[at][usize::from(arg1)] == Val::Stack(ARG)
      })
   };
   let mut wrappers = ix
      .funcs(ix.call_sites(rust_alloc))
      .into_iter()
      .filter(|func| func.size() <= WRAPPER && swaps(func))
      .map(|func| (ix.call_sites(func.start).len(), func.start))
      .collect::<Vec<(usize, usize)>>();
   wrappers.sort_unstable_by(|a, b| b.cmp(a));
   match wrappers[..] {
      [(top, wrapper), (next, _), ..] if top > next => Ok(wrapper),
      [(_, wrapper)] => Ok(wrapper),
      _ => Err(format!("alloc_or_oom has no clear winner among {wrappers:x?}")),
   }
}

/// Whether `ctor` keeps its id, the string it takes after its return slot, as
/// `Switch::new` does when it builds the `ElementId` inline.
fn stores_id(ix: &Index<'_>, ctor: usize) -> bool {
   const HEAD: usize = 16;
   // arm64 returns through x8, so the id comes first there.
   let first = usize::from(ix.isa != Isa::Aarch64);
   let (Some(ptr), Some(len)) = (ix.isa.arg(first), ix.isa.arg(first + 1)) else {
      return false;
   };
   let Ok(func) = ix.func(ctor) else {
      return false;
   };
   let mut kept = [false; 2];
   for step in func.flat_steps().iter().take(HEAD) {
      let stored: &[Reg] = match &step.op {
         Op::Store { value: Value::Reg(reg), size: 8, .. } => std::slice::from_ref(reg),
         Op::StorePair { values, size: 8, .. } => values,
         _ => continue,
      };
      for (at, arg) in [ptr, len].into_iter().enumerate() {
         kept[at] |= stored.contains(&arg);
      }
   }
   kept == [true; 2]
}

/// Whether the call at `site` passes a constant third argument, the length of
/// a `memcpy` that Windows x86-64 links statically and Mach-O reaches through
/// a stub. Setters take a pointer there.
fn copies(ix: &Index<'_>, steps: &[Step], regs: &[flow::Regs], site: usize) -> bool {
   let Some(len) = ix.isa.arg(2) else {
      return false;
   };
   steps
      .iter()
      .position(|step| step.at == site)
      .is_some_and(|at| matches!(regs[at][usize::from(len)], Val::Imm(_)))
}

/// `div_new`, `flex` and `flex_col` with the `Location` `div_new` takes, read
/// off the upload-logs row, which opens both of its columns with them.
///
/// `div_new` is `#[track_caller]`, so its call loads a `Location`. The three
/// calls repeat as a run there, where the Developer Mode row stopped building
/// its own `Div` in 2.0.101557.
fn div_builders(ix: &Index<'_>, logs: &Func<'_>) -> Found<(usize, usize, usize, usize)> {
   let steps = logs.steps();
   let calls = logs.calls_at();
   let mut runs = HashMap::<[usize; 3], (usize, usize)>::new();
   for (at, window) in calls.windows(3).enumerate() {
      let previous = at.checked_sub(1).map_or(logs.start, |before| calls[before].0);
      let Some(loc) = steps
         .iter()
         .filter(|step| (previous..window[0].0).contains(&step.at))
         .filter_map(|step| pick_addr(step.op))
         .find(|&target| ix.location_at(target).is_some())
      else {
         continue;
      };
      let run = [window[0].1, window[1].1, window[2].1];
      runs.entry(run).or_insert((0, loc)).0 += 1;
   }
   let mut ranked = runs
      .into_iter()
      .filter(|&(_, (count, _))| count >= 2)
      .collect::<Vec<([usize; 3], (usize, usize))>>();
   match ranked[..] {
      [([div_new, div_flex, div_flex_col], (_, loc))] => Ok((loc, div_new, div_flex, div_flex_col)),
      [] => Err("upload-logs row repeats no Div::new, flex, flex_col run".to_owned()),
      _ => {
         ranked.sort_unstable();
         Err(format!("upload-logs row repeats {} Div::new runs: {ranked:x?}", ranked.len()))
      },
   }
}

const fn pick_addr(op: Op) -> Option<usize> {
   match op {
      Op::Addr { target, .. } => Some(target),
      _ => None,
   }
}

/// The field GPUI's `Zed::Window` `WndProc` checks `wParam` against, as
/// `wParam == *(rc + disp32)`. Only Windows builds have the window procedure.
///
/// Its messages from `WM_USER+1`, `WM_GPUI_FORCE_UPDATE_WINDOW` (`0x405`) among
/// them, share one check: `msg - 0x401`, bounded, picked out of a bit mask by
/// `bt`, then `cmp wparam, [rc + disp32]`.
pub fn window_validation(ix: &Index<'_>) -> Found<usize> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Instruction,
      Mnemonic,
      OpKind,
      Register,
   };

   const BIAS: isize = -0x401;
   const FORCE_UPDATE: u64 = 0x405 - 0x401;
   // The `bt` and the compare follow the bias within this many steps.
   const REACH: usize = 8;
   if ix.isa == Isa::Aarch64 && ix.image.format == Format::Pe {
      return window_validation_arm64(ix);
   }
   if ix.isa != (Isa::X86_64 { win64: true }) {
      return Err("GPUI's window procedure is Windows only".to_owned());
   }
   let decode = |at: usize| -> Option<Instruction> {
      let code = ix.image.read(at, 15)?;
      let insn = Decoder::with_ip(64, code, at as u64, DecoderOptions::NONE).decode();
      (!insn.is_invalid()).then_some(insn)
   };
   let gpr = |reg: Register| {
      let full = reg.full_register();
      full.is_gpr64().then(|| full.number())
   };
   let steps = window_proc(ix)?.steps();
   let mut found = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let Op::Offset {
         reg: index,
         offset: BIAS,
         ..
      } = step.op
      else {
         continue;
      };
      let near = &steps[at + 1..steps.len().min(at + 1 + REACH)];
      let Some(bt) = near
         .iter()
         .position(|step| matches!(step.native, Native::X86(Mnemonic::Bt)))
      else {
         continue;
      };
      let Some(bt_insn) = decode(near[bt].at) else {
         continue;
      };
      let bound = near[..bt].iter().find_map(|step| {
         match step.op {
            Op::Cmp { reg, value } if reg == index => Some(value),
            _ => None,
         }
      });
      // `bt mask, index`, the mask's register loaded last before it.
      let mask = near[..bt].iter().rev().find_map(|step| {
         match step.op {
            Op::Imm { reg, value } if gpr(bt_insn.op0_register()) == Some(usize::from(reg)) => {
               Some(value)
            },
            _ => None,
         }
      });
      let (Some(bound), Some(mask)) = (bound, mask) else {
         continue;
      };
      // Every bit of the mask is a message the bound lets through.
      if gpr(bt_insn.op1_register()) != Some(usize::from(index))
         || !(FORCE_UPDATE..64).contains(&bound)
         || mask >> FORCE_UPDATE & 1 == 0
         || mask >> bound > 1
      {
         continue;
      }
      // The first instruction past the `bt` and its branch, and past the
      // reload of the window's state from the frame that build 2383 puts there.
      let Some(check) = near[bt + 1..]
         .iter()
         .find(|step| {
            !matches!(step.op, Op::Branch(_))
               && !matches!(step.op, Op::Load { base, .. } if base == 4 || base == 5)
         })
         .and_then(|step| decode(step.at))
      else {
         continue;
      };
      let base = check.memory_base();
      if check.mnemonic() == Mnemonic::Cmp
         && check.op_count() == 2
         && check.op0_kind() == OpKind::Register
         && gpr(check.op0_register()).is_some()
         && check.op1_kind() == OpKind::Memory
         && check.memory_size().size() == 8
         && check.memory_index() == Register::None
         && gpr(base).is_some()
         && !matches!(base, Register::RSP | Register::RBP)
      {
         found.push(usize::try_from(check.memory_displacement64()).unwrap_or(usize::MAX));
      }
   }
   validation_offset(&found)
}

fn validation_offset(found: &[usize]) -> Found<usize> {
   let offset = crate::one("GPUI window validation check", found)?;
   if !(0x400..=0x4000).contains(&offset) {
      return Err(format!(
         "GPUI window validation offset out of range ({offset:#x})"
      ));
   }
   Ok(offset)
}

/// [`window_validation`] on Windows arm64: `sub index, msg, #0x401`, the
/// bound, `lsl bit, #1, index` tested against the mask, then `ldr field,
/// [rc, #offset]` and `cmp wparam, field`.
fn window_validation_arm64(ix: &Index<'_>) -> Found<usize> {
   const FORCE_UPDATE: u64 = 0x405 - 0x401;
   const REACH: usize = 10;
   let steps = window_proc(ix)?.steps();
   let mut found = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      let Native::Arm64(Insn::Other(word)) = step.native else {
         continue;
      };
      if word & 0x7FFF_FC00 != 0x5110_0400 {
         continue;
      }
      let index = (word & 0x1F) as Reg;
      let near = &steps[at + 1..steps.len().min(at + 1 + REACH)];
      let bounded = near.iter().any(|step| {
         matches!(
            step.op,
            Op::Cmp { reg, value } if reg == index && (FORCE_UPDATE..64).contains(&value)
         )
      });
      // `lslv` of one by the index, or `lsrv` of the mask by it.
      let Some(shift) = near.iter().position(|step| {
         matches!(step.native, Native::Arm64(Insn::Other(word))
            if word & 0x7FE0_F800 == 0x1AC0_2000 && ((word >> 16) & 0x1F) as Reg == index)
      }) else {
         continue;
      };
      // 2.0.101056 schedules frame address arithmetic between the two.
      let after = &near[shift + 1..];
      let check = after.iter().enumerate().find_map(|(load, step)| {
         let Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } = step.op
         else {
            return None;
         };
         after[load + 1..]
            .iter()
            .take(3)
            .take_while(|step| step.writes & 1 << reg == 0)
            .any(|step| {
               matches!(step.native,
                  Native::Arm64(Insn::CmpReg { rm, wide: true, .. }) if rm == reg)
            })
            .then_some((base, offset))
      });
      if let (true, Some((base, offset))) = (bounded, check)
         && base != 31
         && base != 29
      {
         found.push(usize::try_from(offset).unwrap_or(usize::MAX));
      }
   }
   validation_offset(&found)
}

/// The window procedure in GPUI's `WNDCLASSW { lpfnWndProc, ..,
/// lpszClassName: w!("Zed::Window") }`, stored 0x38 bytes below the class
/// name (`lpfnWndProc` at 8, `lpszClassName` at 0x40).
fn window_proc<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   const PROC_BELOW_NAME: isize = 0x40 - 8;
   let name = "Zed::Window\0"
      .encode_utf16()
      .flat_map(u16::to_le_bytes)
      .collect::<Vec<u8>>();
   let mut procs = Vec::new();
   for hit in ix.text(&name) {
      for func in ix.loaders(hit..hit + 1).iter() {
         let mut stores = Vec::new();
         flow::walk(ix.isa, &func.steps(), |_, step, regs| {
            if let Op::Store {
               value: Value::Reg(value),
               base,
               offset,
               size: 8,
            } = step.op
               && let Val::Stack(at) = regs[usize::from(base)]
            {
               stores.push((at + offset, regs[usize::from(value)]));
            }
            // arm64 fills the class two fields at a time.
            if let Op::StorePair {
               values,
               base,
               offset,
               size: 8,
            } = step.op
               && let Val::Stack(at) = regs[usize::from(base)]
            {
               for (field, value) in (0..).zip(values) {
                  stores.push((at + offset + field * 8, regs[usize::from(value)]));
               }
            }
         });
         for &(slot, _) in stores.iter().filter(|&&(_, value)| value == Val::Addr(hit)) {
            procs.extend(stores.iter().filter_map(|&(at, value)| {
               match value {
                  Val::Addr(proc) if at == slot - PROC_BELOW_NAME => {
                     ix.function(proc).filter(|func| func.start == proc)
                  },
                  _ => None,
               }
            }));
         }
      }
   }
   procs.sort_unstable_by_key(|func| func.start);
   procs.dedup_by_key(|func| func.start);
   crate::one("Zed::Window WndProc", &procs)
}

/// `PlatformInput::KeyDown` as each platform's synthetic keystroke builds it:
/// its tag, `keystroke.key` and `keystroke.key_char` as `(cap, ptr, len)`,
/// the modifier bytes, and `is_held`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct KeyDown {
   pub tag:      u32,
   pub key:      usize,
   pub key_char: usize,
   pub control:  usize,
   pub alt:      usize,
   pub shift:    usize,
   pub platform: usize,
   pub held:     usize,
}

/// The translated keyboard dispatcher, its owned `PlatformInput` destructor,
/// and the key-down layout the locators matched.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct KeystrokeDispatch {
   pub dispatch:   usize,
   pub drop_event: usize,
   pub key_down:   KeyDown,
}

pub fn keystroke_dispatch(ix: &Index<'_>) -> Found<KeystrokeDispatch> {
   let (dispatch, drop_event) = match (ix.isa, ix.image.format) {
      (Isa::X86_64 { win64: true }, Format::Pe) => windows_keystroke_dispatch(ix),
      (Isa::X86_64 { win64: false }, Format::Elf) => linux_keystroke_dispatch(ix),
      (Isa::X86_64 { win64: false } | Isa::Aarch64, Format::MachO) => {
         macos_keystroke_dispatch(ix)
      },
      _ => Err("GPUI shortcuts have no locator for this platform".to_owned()),
   }?;
   Ok(KeystrokeDispatch {
      dispatch,
      drop_event,
      key_down: KeyDown {
         tag:      7,
         key:      8,
         key_char: 32,
         control:  56,
         alt:      57,
         shift:    58,
         platform: 59,
         held:     64,
      },
   })
}

/// Win64's translated input dispatcher and its owned `PlatformInput` destructor.
fn windows_keystroke_dispatch(ix: &Index<'_>) -> Found<(usize, usize)> {
   let modifier_names = b"shiftcontrolaltplatformfunction";
   let names = ix.text(modifier_names);
   let [names] = names.as_slice() else {
      return Err("the GPUI modifier names are ambiguous".to_owned());
   };
   let names = *names;
   let dispatch = ix.loaders(names..names + 1).one("keystroke dispatcher")?;
   let mut drop_candidates = dispatch
      .calls()
      .into_iter()
      .filter(|&at| {
         // Reads PlatformInput's tag, then handles the key-down and key-up pair.
         ix.image.read(at, 25).is_some_and(|bytes| {
            bytes.starts_with(&[0x8B, 0x01, 0x41, 0x89, 0xC0, 0x41, 0x83, 0xE8, 7])
               && bytes[18..25] == [0x85, 0xD2, 0x74, bytes[21], 0x83, 0xFA, 1]
         })
      })
      .collect::<Vec<_>>();
   drop_candidates.sort_unstable();
   drop_candidates.dedup();
   let [drop_event] = drop_candidates.as_slice() else {
      return Err("the PlatformInput destructor is ambiguous".to_owned());
   };
   let verified = dispatch.callers().iter().any(|caller| {
      let Some(code) = ix.image.read(caller.start, caller.size()) else {
         return false;
      };
      code.windows(109).enumerate().any(|(at, bytes)| {
         // The synthetic keystroke caller copies both strings and the five modifier
         // booleans, clears the two key-down flags, and writes tag 7 before dispatch.
         if bytes[..3] != [0x0F, 0xB6, 0x8D]
            || bytes[7..13] != [0x88, 0x8D, 0x44, 0x01, 0, 0]
            || bytes[19..25] != [0x89, 0x8D, 0x40, 0x01, 0, 0]
            || bytes[29..36] != [0x0F, 0x11, 0x85, 0x10, 0x01, 0, 0]
            || bytes[40..47] != [0x48, 0x89, 0x8D, 0x20, 0x01, 0, 0]
            || bytes[65..84] != [
               0x66, 0xC7, 0x85, 0x48, 0x01, 0, 0, 0, 0,
               0xC7, 0x85, 0x08, 0x01, 0, 0, 7, 0, 0, 0,
            ]
         {
            return false;
         }
         let call = caller.start + at + 104;
         caller.calls_at().contains(&(call, dispatch.start))
      })
   });
   if !verified {
      return Err("could not verify Windows GPUI's key-down layout".to_owned());
   }
   Ok((dispatch.start, *drop_event))
}

/// Linux x64's translated input dispatcher and its `PlatformInput` destructor.
fn linux_keystroke_dispatch(ix: &Index<'_>) -> Found<(usize, usize)> {
   let mut matches = Vec::new();
   for text in ix.text(b"ArenaClearNeeded::clear called with a different ") {
      for caller in ix.loaders(text..text + 1).iter() {
         let Some(code) = ix.image.read(caller.start, caller.size()) else {
            continue;
         };
         for (offset, bytes) in code.windows(102).enumerate() {
            // The synthetic keystroke constructs tag 7, both strings, the
            // modifier bytes, and the zeroed repeat and IME flags.
            if bytes[..23] != [
               0x0F, 0xB6, 0x4C, 0x24, 0x4C, 0x88, 0x8C, 0x24, 0x8C, 0, 0, 0,
               0x8B, 0x4C, 0x24, 0x48, 0x89, 0x8C, 0x24, 0x88, 0, 0, 0,
            ] || bytes[67..96] != [
               0x66, 0xC7, 0x84, 0x24, 0x90, 0, 0, 0, 0, 0,
               0xC7, 0x44, 0x24, 0x50, 7, 0, 0, 0,
               0x48, 0x8D, 0x74, 0x24, 0x50, 0x4C, 0x89, 0xF7, 0x4C, 0x89, 0xFA,
            ] {
               continue;
            }
            let site = caller.start + offset + 96;
            let Some((_, dispatch)) = caller.calls_at().into_iter().find(|&(at, _)| at == site) else {
               continue;
            };
            let Ok(dispatch) = ix.func(dispatch) else { continue; };
            for drop_event in dispatch.calls() {
               if ix.image.read(drop_event, 8) == Some(&[0x8B, 0x07, 0x89, 0xC2, 0x83, 0xEA, 7, 0xB9]) {
                  matches.push((dispatch.start, drop_event));
               }
            }
         }
      }
   }
   matches.sort_unstable();
   matches.dedup();
   match matches.as_slice() {
      [found] => Ok(*found),
      _ => Err(format!("Linux key dispatch matched {} times", matches.len())),
   }
}

/// The simulated keystroke builds the same owned event as the `AppKit` input path.
/// Match its tag, field stores and call, then check the dispatcher's drop glue.
fn macos_keystroke_dispatch(ix: &Index<'_>) -> Found<(usize, usize)> {
   let arena = b"ArenaClearNeeded::clear called with a different ";
   let arm64 = ix.isa == Isa::Aarch64;
   let mut found = Vec::new();
   for text in ix.text(arena) {
      for caller in ix.loaders(text..text + 1).iter() {
         let Some(code) = ix.image.read(caller.start, caller.size()) else {
            continue;
         };
         for (site, dispatch) in caller.calls_at() {
            let Some(offset) = site.checked_sub(caller.start) else { continue };
            let constructs_key = if arm64 {
               macos_arm64_key_input(code, offset)
            } else {
               macos_x64_key_input(code, offset)
            };
            if !constructs_key {
               continue;
            }
            let Ok(dispatch) = ix.func(dispatch) else { continue };
            for drop_event in dispatch.calls() {
               let signature: &[u8] = if arm64 {
                  // ldr w8,[x0]; sub w9,w8,#7; mov w10,#13; cmp w8,#6
                  &[0x08, 0x00, 0x40, 0xB9, 0x09, 0x1D, 0x00, 0x51, 0xAA, 0x01, 0x80, 0x52,
                    0x1F, 0x19, 0x00, 0x71]
               } else {
                  // push rbp; mov rbp,rsp; mov eax,[rdi]; mov edx,eax; sub edx,7
                  &[0x55, 0x48, 0x89, 0xE5, 0x8B, 0x07, 0x89, 0xC2, 0x83, 0xEA, 7]
               };
               if ix.image.read(drop_event, signature.len()) == Some(signature) {
                  found.push((dispatch.start, drop_event));
               }
            }
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   match found.as_slice() {
      [found] => Ok(*found),
      _ => Err(format!("macOS key dispatch matched {} times", found.len())),
   }
}

fn macos_arm64_key_input(code: &[u8], call: usize) -> bool {
   // The event starts at fp-0xf0. The two string stores land at +8 and +32,
   // modifiers at +56, and the repeat and IME flags at +64.
   const WORDS: [u32; 15] = [
      0xB814_83A9, 0x3940_F3E9, 0x3814_C3A9, 0x3DC0_2EE0, 0x3C80_82C0,
      0xF940_93E9, 0x3DC0_1BE0, 0x3C82_82C0, 0xA932_A3A9, 0x7815_03BF,
      0x5280_00E8, 0xB811_03A8, 0xD103_C3A1, 0xAA14_03E0, 0xAA15_03E2,
   ];
   call.checked_sub(WORDS.len() * 4)
      .and_then(|start| code.get(start..call))
      .is_some_and(|bytes| {
         bytes.as_chunks::<4>().0.iter().zip(WORDS).all(|(bytes, word)| *bytes == word.to_le_bytes())
      })
}

fn macos_x64_key_input(code: &[u8], call: usize) -> bool {
   // The event starts at rbp-0x120 and uses the same field layout.
   const FLAGS_TAG_ARGS: &[u8] = &[
      0x66, 0xC7, 0x85, 0x20, 0xFF, 0xFF, 0xFF, 0, 0,
      0xC7, 0x85, 0xE0, 0xFE, 0xFF, 0xFF, 7, 0, 0, 0,
      0x48, 0x8D, 0xB5, 0xE0, 0xFE, 0xFF, 0xFF, 0x4C, 0x89, 0xF7, 0x4C, 0x89, 0xFA,
   ];
   const MODIFIERS: &[u8] = &[0x0F, 0xB6, 0x4D, 0xBC, 0x88, 0x8D, 0x1C, 0xFF, 0xFF, 0xFF,
      0x8B, 0x4D, 0xB8, 0x89, 0x8D, 0x18, 0xFF, 0xFF, 0xFF];
   call.checked_sub(128)
      .and_then(|start| code.get(start..call))
      .is_some_and(|bytes| {
         bytes.ends_with(FLAGS_TAG_ARGS)
            && bytes.windows(MODIFIERS.len()).any(|window| window == MODIFIERS)
      })
}

/// GPUI's entity notification and live Window render stack.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ViewNotify {
   pub notify:           usize,
   pub entity_stack_ptr: usize,
   pub entity_stack_len: usize,
   /// The composer render's Window argument, its Context the next.
   pub composer_window:  usize,
}

/// The entity stack and notification closure used by `request_animation_frame`.
pub fn view_notify(ix: &Index<'_>) -> Found<ViewNotify> {
   let frame = ix.func(super::modal::animation_frame(ix)?)?;
   let calls = frame.calls();
   let (current_view, entity_stack_ptr, entity_stack_len) = current_view_in(ix, &calls)?;
   let composer_window = composer_window(ix, current_view)?;
   let scheduler = unique(
      calls
         .into_iter()
         .filter(|&callee| super::modal::notifies(ix, callee)),
      "next-frame notification scheduler",
   )?;
   let notify = unique(
      ix.func(scheduler)?.loads().into_iter().filter_map(|table| {
         // Rust's FnOnce vtable starts with drop, size, alignment and call_once.
         if ix.image.read_usize(table.checked_add(8)?)? != 12
            || ix.image.read_usize(table.checked_add(16)?)? != 4
         {
            return None;
         }
         closure_notify(ix, ix.image.read_usize(table.checked_add(24)?)?)
      }),
      "next-frame FnOnce App::notify",
   )?;
   Ok(ViewNotify {
      notify,
      entity_stack_ptr,
      entity_stack_len,
      composer_window,
   })
}

pub(super) fn current_view(ix: &Index<'_>) -> Found<usize> {
   let frame = ix.func(super::modal::animation_frame(ix)?)?;
   current_view_in(ix, &frame.calls()).map(|(func, ..)| func)
}

fn current_view_in(ix: &Index<'_>, calls: &[usize]) -> Found<(usize, usize, usize)> {
   unique(
      calls.iter().filter_map(|&callee| {
         let (ptr, len) = view_stack(ix, callee)?;
         Some((callee, ptr, len))
      }),
      "Window::current_view",
   )
}

/// Integer argument indexes for direct Window and App references. The x86
/// return slot counts as an argument, the arm64 x8 slot does not.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct RenderArgs {
   pub window: usize,
   pub app:    Option<usize>,
}

pub(super) fn render_args(ix: &Index<'_>, render: &Func<'_>) -> Option<RenderArgs> {
   let view = current_view(ix).ok()?;
   let steps = render.flat_steps();
   let window = direct_arg(ix, &steps, view)?;
   let app = super::rows::dm_app_accessor(ix)
      .and_then(|accessor| direct_arg(ix, &steps, accessor))
      .filter(|&slot| window.checked_add(1) == Some(slot));
   Some(RenderArgs { window, app })
}

/// Traces the receiver of a known method back to an incoming integer argument.
pub(super) fn direct_arg(ix: &Index<'_>, steps: &[Step], callee: usize) -> Option<usize> {
   let receiver = ix.isa.arg(0)?;
   let end = steps.iter().rposition(|step| step.op == Op::Call(callee))?;
   let mut found = Vec::new();
   trace(ix, &steps[..=end], |step, regs| {
      if step.op == Op::Call(callee)
         && let Some(slot) = entry_arg(ix.isa, regs.get(receiver))
      {
         found.push(slot);
      }
   });
   unique(found, "render argument").ok()
}

fn entry_arg(isa: Isa, expr: Expr) -> Option<usize> {
   let mut regs = (0..).map_while(|slot| isa.arg(slot));
   match expr {
      Expr::Arg(reg) => regs.position(|arg| arg == reg),
      Expr::Field(base, 0, 8) => {
         let Expr::Stack(offset) = *base else { return None };
         let first = match isa {
            Isa::X86_64 { win64: true } => 0x28,
            Isa::X86_64 { win64: false } => 8,
            Isa::Aarch64 => 0,
            Isa::Thumb2 => return None,
         };
         let bytes = usize::try_from(offset.checked_sub(first)?).ok()?;
         bytes.is_multiple_of(8).then(|| regs.count() + bytes / 8)
      },
      _ => None,
   }
}

/// The DM renderer first consults the theme through the App at the start of
/// its Context. The same accessor independently identifies direct App refs.
pub(super) fn context_app_accessor(ix: &Index<'_>, row: &Func<'_>) -> Option<usize> {
   let context = match ix.isa {
      Isa::X86_64 { win64: true } => Expr::Stack(0x28).field(0, 8),
      isa => Expr::Arg(isa.slot_arg(3)?),
   };
   let receiver = ix.isa.arg(0)?;
   let app = context.field(0, 8);
   let steps = row.flat_steps();
   let mut found = None;
   trace(ix, &steps[..steps.len().min(64)], |step, regs| {
      if let Op::Call(callee) = step.op
         && regs.get(receiver) == app
      {
         found.get_or_insert(callee);
      }
   });
   found
}

/// Finds the spill of an incoming register at the call site, relative to
/// the same frame pointer passed by the call hook.
pub(super) fn argument_spill(
   ix: &Index<'_>,
   steps: &[Step],
   at: usize,
   frame: Reg,
   incoming: Reg,
) -> Option<usize> {
   let mut found = None;
   trace(ix, steps.get(..=at)?, |step, regs| {
      if step.at == steps[at].at
         && let Expr::Stack(base) = regs.get(frame)
      {
         found = unique(
            regs.spills
               .iter()
               .filter(|&(_, value)| *value == Expr::Arg(incoming))
               .filter_map(|(&slot, _)| usize::try_from(slot.checked_sub(base)?).ok()),
            "render argument spill",
         )
         .ok();
      }
   });
   found
}

fn view_stack(ix: &Index<'_>, func: usize) -> Option<(usize, usize)> {
   let steps = ix.func(func).ok()?.steps();
   let window = Expr::Arg(ix.isa.arg(0)?);
   let mut guard = None;
   let mut returns = None;
   trace(ix, &steps, |step, regs| {
      if let Some((Expr::Field(base, len, 8), 0, target)) = reg_guard(ix, step, regs)
         && *base == window
         && target > step.at
      {
         guard = Some((len, target));
      }
      let Some((len, target)) = guard else { return };
      if step.op != Op::Ret || step.at >= target {
         return;
      }
      let Some(ptr) = len.checked_sub(8) else {
         return;
      };
      let end = window
         .clone()
         .field(ptr, 8)
         .add(window.clone().field(len, 8).scale(8));
      let second = if ix.isa == Isa::Aarch64 { 1 } else { 2 };
      if regs.get(0) == end.clone().field(-8, 4) && regs.get(second) == end.field(-4, 4) {
         returns = Some((ptr, len));
      }
   });
   let (ptr, len) = returns?;
   Some((usize::try_from(ptr).ok()?, usize::try_from(len).ok()?))
}

/// The integer argument index of the composer render's Window, with its
/// Context right after. Build 101321 dropped an argument ahead of the two, and
/// its render reaches the current view only through a callee taking the
/// Window and the App, so either proves the slot.
pub(super) fn composer_window(ix: &Index<'_>, current_view: usize) -> Found<usize> {
   render_window(ix, super::composer::composer_buttons(ix)?, current_view)
}

/// [`composer_window`] for any render taking the composer's arguments.
pub(super) fn render_window(ix: &Index<'_>, render: usize, current_view: usize) -> Found<usize> {
   let render = ix.func(render)?;
   let receiver = ix.isa.arg(0).ok_or("composer window ABI")?;
   let second = ix.isa.arg(1).ok_or("composer window ABI")?;
   let steps = render.flat_steps();
   let steps = &steps[..steps.len().min(160)];
   let slots = [3, 2].into_iter().filter(|&slot| {
      let (Some(window_in), Some(context_in)) = (slot_expr(ix.isa, slot), slot_expr(ix.isa, slot + 1))
      else {
         return false;
      };
      let app = context_in.clone().field(0, 8);
      let mut reaches_window = false;
      let mut reads_context = false;
      trace(ix, steps, |step, regs| {
         if let Op::Call(callee) = step.op
            && regs.get(receiver) == window_in
         {
            reaches_window |= callee == current_view || regs.get(second) == app;
         }
         reads_context |= matches!(step.op, Op::Load { base, offset: 0, size: 8, .. }
            if regs.get(base) == context_in);
      });
      reaches_window && reads_context
   });
   unique(slots, "composer Window/Context arguments")
}

/// What an incoming integer argument reads as at entry, counting the x86
/// return slot as `entry_arg` does.
fn slot_expr(isa: Isa, slot: usize) -> Option<Expr> {
   if let Some(reg) = isa.slot_arg(slot) {
      return Some(Expr::Arg(reg));
   }
   let index = if isa == Isa::Aarch64 { slot } else { slot + 1 };
   let first: usize = match isa {
      Isa::X86_64 { win64: true } => 0x28,
      Isa::X86_64 { win64: false } => 8,
      Isa::Aarch64 => 0,
      Isa::Thumb2 => return None,
   };
   let spilled = index.checked_sub((0..).map_while(|arg| isa.arg(arg)).count())?;
   let offset = isize::try_from(first + 8 * spilled).ok()?;
   Some(Expr::Stack(offset).field(0, 8))
}

fn closure_notify(ix: &Index<'_>, callback: usize) -> Option<usize> {
   let steps = ix.func(callback).ok()?.flat_steps();
   let [arg, generation, idx] = [ix.isa.arg(0)?, ix.isa.arg(1)?, ix.isa.arg(2)?];
   let capture = Expr::Arg(arg);
   let mut targets = Vec::new();
   trace(ix, &steps, |step, regs| {
      if let Op::Call(target) | Op::Jump(target) = step.op
         && regs.get(arg) == Expr::Arg(idx)
         && regs.get(generation) == capture.clone().field(0, 4)
         && regs.get(idx) == capture.clone().field(4, 4)
         && ix.func(target).is_ok()
      {
         targets.push(target);
      }
   });
   unique(targets, "FnOnce App::notify call").ok()
}

/// Read-only slot check, decoded from `EntityMap`'s read path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntitySlots {
   pub app_entities: usize,
   pub ptr:          usize,
   pub len:          usize,
   pub stride:       usize,
   pub vacant:       usize,
   pub vacant_mask:  u8,
   pub generation:   usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PostUpdateArg {
   App,
   AppThis,
}

/// `AppCell`'s Rc state and the two halves of `App::update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AppBorrow {
   pub app_this:        usize,
   pub borrow_flag:     usize,
   pub app_ptr:         usize,
   pub quitting:        usize,
   pub update_depth:    usize,
   pub finish_update:   usize,
   pub post_update:     usize,
   pub post_update_arg: PostUpdateArg,
   pub strong_drop:     usize,
   pub entities:        EntitySlots,
}

/// Finds the borrow protocol used by the next-frame callback runner.
pub fn app_borrow(ix: &Index<'_>) -> Found<AppBorrow> {
   let runner = ix
      .literal(b"running next-frame callbacks for window")
      .one("next-frame runner")?;
   let entities = entity_slots(ix)?;
   unique(
      runner
         .calls()
         .into_iter()
         .filter_map(|target| borrow_helper(ix, target, entities)),
      "AsyncApp next-frame borrow protocol",
   )
}

fn borrow_helper(ix: &Index<'_>, target: usize, entities: EntitySlots) -> Option<AppBorrow> {
   let steps = ix.func(target).ok()?.flat_steps();
   let arg = ix.isa.arg(0)?;
   let cell = Expr::Arg(ix.isa.arg(1)?).field(0, 8);
   let mut unborrowed = None;
   let mut flag = None;
   let mut app_ptr = None;
   let mut quitting = None;
   let mut calls = Vec::new();
   let mut released = false;
   let mut drops = Vec::new();
   if !upgrades(ix, &steps, &cell) {
      return None;
   }
   trace(ix, &steps, |step, regs| {
      if let Some((Expr::Field(base, offset, 8), 0, target)) = reg_guard(ix, step, regs)
         && *base == cell
         && target > step.at
      {
         unborrowed = Some((offset, target));
      }
      if let Op::Store {
         base,
         offset,
         size: 8,
         value,
      } = step.op
         && regs.get(base) == cell
         && regs.value(ix, value) == Expr::Imm(u64::MAX)
         && offset > 8
         && unborrowed.is_some_and(|(flag, target)| flag == offset && target <= step.at)
      {
         flag = Some(offset);
      }
      let Some(flag) = flag else { return };
      if let Some((owner, offset, 8, 1)) = mutation(ix, step, regs)
         && owner == cell
         && offset == flag
      {
         released = true;
      }
      if released {
         if let Op::Call(to) = step.op
            && regs.load(regs.get(arg), 0, 8) == cell
         {
            drops.push(to);
         }
         return;
      }
      if let Some((Expr::Field(base, offset, 1), 1, _)) = reg_guard(ix, step, regs)
         && *base == cell
      {
         quitting = Some(offset);
      }
      if let Op::Call(callee) = step.op {
         let input = regs.get(arg);
         if input == cell.clone().offset(flag + 8) {
            app_ptr = Some(flag + 8);
         }
         calls.push((callee, input));
      }
   });
   let app_ptr = app_ptr?;
   let app = cell.clone().offset(app_ptr);
   let (post_update, post_update_arg, app_this) = post_update(ix, &calls, &cell, app_ptr, arg)?;
   let strong_drop = unique(
      drops
         .into_iter()
         .filter(|&to| weak_count(ix, to, app_ptr + app_this)),
      "Rc<AppCell>::drop_slow",
   )
   .ok()?;
   let (update_depth, finish_update) = unique(
      calls.iter().filter_map(|(to, input)| {
         (*input == app && *to != post_update)
            .then(|| update_pair(ix, *to))
            .flatten()
      }),
      "App::update depth and finish",
   )
   .ok()?;
   Some(AppBorrow {
      app_this: usize::try_from(app_this).ok()?,
      borrow_flag: usize::try_from(flag?).ok()?,
      app_ptr: usize::try_from(app_ptr).ok()?,
      quitting: usize::try_from(quitting?).ok()?,
      update_depth,
      finish_update,
      post_update,
      post_update_arg,
      strong_drop,
      entities,
   })
}

fn post_update(
   ix: &Index<'_>,
   calls: &[(usize, Expr)],
   cell: &Expr,
   app_ptr: isize,
   arg: Reg,
) -> Option<(usize, PostUpdateArg, isize)> {
   let app = cell.clone().offset(app_ptr);
   let entry = Expr::Arg(arg);
   unique(
      calls.iter().filter_map(|&(to, ref input)| {
         let steps = ix.func(to).ok()?.head(44);
         if *input == app {
            let this = upgraded_field(ix, &steps, &entry)?;
            Some((to, PostUpdateArg::App, this))
         } else if let Expr::Field(owner, offset, 8) = input
            && **owner == *cell
            && *offset >= app_ptr
            && upgrades(ix, &steps, &entry)
         {
            Some((to, PostUpdateArg::AppThis, offset - app_ptr))
         } else {
            None
         }
      }),
      "post-update weak upgrade",
   )
   .ok()
}

fn upgraded_field(ix: &Index<'_>, steps: &[Step], owner: &Expr) -> Option<isize> {
   let mut fields = Vec::new();
   trace(ix, steps, |step, regs| {
      if let Some((Expr::Field(base, field, 8), u64::MAX, _)) = reg_guard(ix, step, regs)
         && *base == *owner
         && upgrades(ix, steps, &owner.clone().field(field, 8))
      {
         fields.push(field);
      }
   });
   unique(fields, "App::this").ok()
}

fn upgrades(ix: &Index<'_>, steps: &[Step], cell: &Expr) -> bool {
   let mut missing = None;
   let mut live = false;
   let mut increments = false;
   trace(ix, steps, |step, regs| {
      if let Some((value, imm, target)) = reg_guard(ix, step, regs) {
         if target != 0 && value == *cell && imm == u64::MAX {
            missing = Some(target);
         }
         live |= missing == Some(target) && imm == 0 && value == cell.clone().field(0, 8);
      }
      increments |= live && mutation(ix, step, regs) == Some((cell.clone(), 0, 8, 1));
   });
   increments
}

fn weak_count(ix: &Index<'_>, drop: usize, this_in_cell: isize) -> bool {
   let Ok(func) = ix.func(drop) else {
      return false;
   };
   let Some(arg) = ix.isa.arg(0) else {
      return false;
   };
   let weak = Expr::Arg(arg).field(0, 8).field(this_in_cell, 8);
   let mut checked = false;
   let mut decrements = false;
   trace(ix, &func.head(45), |step, regs| {
      checked |=
         reg_guard(ix, step, regs).is_some_and(|(value, imm, _)| value == weak && imm == u64::MAX);
      decrements |= checked && mutation(ix, step, regs) == Some((weak.clone(), 8, 8, -1));
   });
   decrements
}

fn update_pair(ix: &Index<'_>, entry: usize) -> Option<(usize, usize)> {
   let arg = ix.isa.arg(0)?;
   let app = Expr::Arg(arg);
   let root = ix.func(entry).ok()?;
   let mut pairs = Vec::new();
   for child in std::iter::once(entry).chain(app_calls(ix, &root, &app, arg)) {
      let Ok(child) = ix.func(child) else { continue };
      let mut depth = None;
      trace(ix, &child.head(40), |step, regs| {
         if let Some((base, offset, 8, 1)) = mutation(ix, step, regs)
            && base == app
            && offset > 0
         {
            depth = Some(offset);
         }
      });
      if let Some(depth) = depth {
         for finish in app_calls(ix, &child, &app, arg) {
            if finishes_update(ix, finish, &app, depth) {
               pairs.push((usize::try_from(depth).ok()?, finish));
            }
         }
      }
   }
   unique(pairs, "App::finish_update").ok()
}

fn app_calls(ix: &Index<'_>, func: &Func<'_>, app: &Expr, arg: Reg) -> Vec<usize> {
   let mut calls = Vec::new();
   trace(ix, &func.flat_steps(), |step, regs| {
      if let Op::Call(target) | Op::Jump(target) = step.op
         && !(func.start..func.end).contains(&target)
         && regs.get(arg) == *app
      {
         calls.push(target);
      }
   });
   calls
}

fn finishes_update(ix: &Index<'_>, finish: usize, app: &Expr, depth: isize) -> bool {
   let Ok(func) = ix.func(finish) else {
      return false;
   };
   let field = app.clone().field(depth, 8);
   let mut loads = false;
   let mut decrements = false;
   trace(ix, &func.flat_steps(), |step, regs| {
      loads |= matches!(step.op, Op::Cmp { reg, value: 1 } if regs.get(reg) == field);
      decrements |= mutation(ix, step, regs) == Some((app.clone(), depth, 8, -1));
   });
   loads && decrements
}

fn entity_slots(ix: &Index<'_>) -> Found<EntitySlots> {
   let fields = super::fields::text_fields(ix)?;
   let steps = ix.func(fields.entity_map_get)?.flat_steps();
   let arg = |i| ix.isa.arg(i).map(Expr::Arg).ok_or("EntityMap ABI");
   let map = arg(0)?;
   let (generation, idx) = (arg(1)?, arg(2)?);
   let mut bounds = None;
   let mut vacant = None;
   let mut candidates = Vec::new();
   trace(ix, &steps, |step, regs| {
      if let Some((lhs, rhs)) = comparison(ix, step, regs) {
         if let Expr::Field(base, len, 8) = &lhs
            && **base == map
            && rhs == idx
         {
            bounds = Some(*len);
         }
         if let (Expr::Field(base, offset, 4), Some((slot, byte, mask))) = (lhs, &vacant)
            && *base == *slot
            && rhs == generation
            && let Some((ptr, len, stride)) = slot_layout(slot, &map, &idx, bounds)
            && let (Ok(vacant), Ok(generation)) = (usize::try_from(*byte), usize::try_from(offset))
            && vacant < stride
            && generation.checked_add(4).is_some_and(|end| end <= stride)
         {
            candidates.push(EntitySlots {
               app_entities: fields.layout.app_entities,
               ptr,
               len,
               stride,
               vacant,
               vacant_mask: *mask,
               generation,
            });
         }
      }
      match (step.op, step.native) {
         (
            Op::CmpMem {
               base,
               offset,
               size: 1,
               value: 0,
            },
            _,
         ) => {
            vacant = Some((regs.get(base), offset, u8::MAX));
         },
         // An indexed `cmp byte [map + idx * stride], 0` lowers to no `CmpMem`.
         (_, Native::X86(iced_x86::Mnemonic::Cmp)) => {
            if let Some((Expr::Field(base, offset, 1), Expr::Imm(0))) = comparison(ix, step, regs) {
               vacant = Some((*base, offset, u8::MAX));
            }
         },
         (
            _,
            Native::Arm64(Insn::Tbz {
               rt,
               bit: 0,
               nonzero: true,
               ..
            }),
         ) => {
            if let Expr::Field(base, offset, 4 | 1) = regs.get(rt) {
               vacant = Some((*base, offset, 1));
            }
         },
         _ => (),
      }
   });
   unique(candidates, "read-only EntityMap slot layout")
}

fn slot_layout(
   slot: &Expr,
   map: &Expr,
   idx: &Expr,
   len: Option<isize>,
) -> Option<(usize, usize, usize)> {
   let Expr::Add(left, right) = slot else {
      return None;
   };
   let (ptr, index) = if matches!(&**left, Expr::Field(..)) {
      (left, right)
   } else {
      (right, left)
   };
   let Expr::Field(base, ptr, 8) = &**ptr else {
      return None;
   };
   let Expr::Scaled(index, stride) = &**index else {
      return None;
   };
   if **base != *map || **index != *idx {
      return None;
   }
   Some((
      usize::try_from(*ptr).ok()?,
      usize::try_from(len?).ok()?,
      *stride,
   ))
}

fn unique<T: PartialEq>(values: impl IntoIterator<Item = T>, name: &str) -> Found<T> {
   let mut values = values.into_iter();
   let first = values.next().ok_or_else(|| format!("no {name}"))?;
   if values.any(|value| value != first) {
      return Err(format!("multiple matches for {name}"));
   }
   Ok(first)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Expr {
   Unknown,
   Arg(Reg),
   Stack(isize),
   Imm(u64),
   Field(Box<Self>, isize, u8),
   Offset(Box<Self>, isize),
   Add(Box<Self>, Box<Self>),
   Scaled(Box<Self>, usize),
}

impl Expr {
   fn field(self, offset: isize, size: u8) -> Self {
      match self {
         Self::Unknown => Self::Unknown,
         Self::Offset(base, bias) => base.field(bias.wrapping_add(offset), size),
         value => Self::Field(Box::new(value), offset, size),
      }
   }

   fn add(self, other: Self) -> Self {
      match (self, other) {
         (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
         (left, Self::Imm(n)) | (Self::Imm(n), left) => {
            isize::try_from(n.cast_signed()).map_or(Self::Unknown, |n| left.offset(n))
         },
         (left, right) if left == right => left.scale(2),
         (left, Self::Scaled(right, n)) | (Self::Scaled(right, n), left) if left == *right => {
            left.scale(n + 1)
         },
         (left, right) => Self::Add(Box::new(left), Box::new(right)),
      }
   }

   fn offset(self, offset: isize) -> Self {
      match self {
         Self::Unknown => Self::Unknown,
         Self::Stack(at) => Self::Stack(at.wrapping_add(offset)),
         Self::Imm(value) => Self::Imm(value.wrapping_add_signed(offset as i64)),
         Self::Offset(base, bias) => base.offset(bias.wrapping_add(offset)),
         value if offset == 0 => value,
         value => Self::Offset(Box::new(value), offset),
      }
   }

   fn scale(self, factor: usize) -> Self {
      match self {
         Self::Unknown => Self::Unknown,
         value if factor == 1 => value,
         Self::Imm(value) => Self::Imm(value.wrapping_mul(factor as u64)),
         Self::Scaled(base, scale) => base.scale(scale.saturating_mul(factor)),
         value => Self::Scaled(Box::new(value), factor),
      }
   }
}

#[derive(Clone)]
struct Trace {
   regs:   [Expr; 32],
   spills: HashMap<isize, Expr>,
   cmp:    Option<(Expr, Expr)>,
}

impl Trace {
   fn meet(&mut self, other: &Self) {
      for (reg, other) in self.regs.iter_mut().zip(&other.regs) {
         if reg != other {
            *reg = Expr::Unknown;
         }
      }
      self
         .spills
         .retain(|slot, value| other.spills.get(slot) == Some(value));
      if self.cmp != other.cmp {
         self.cmp = None;
      }
   }

   fn get(&self, reg: Reg) -> Expr {
      self.regs[usize::from(reg)].clone()
   }

   fn value(&self, ix: &Index<'_>, value: Value) -> Expr {
      match value {
         Value::Imm(imm) => Expr::Imm(imm),
         Value::Reg(reg) if ix.isa.zero() == Some(reg) => Expr::Imm(0),
         Value::Reg(reg) => self.get(reg),
      }
   }

   fn load(&self, base: Expr, offset: isize, size: u8) -> Expr {
      if let Expr::Stack(at) = base {
         let at = at.wrapping_add(offset);
         self.spills.get(&at).cloned().unwrap_or_else(|| {
            if at >= 0 {
               Expr::Stack(at).field(0, size)
            } else {
               Expr::Unknown
            }
         })
      } else {
         base.field(offset, size)
      }
   }

   fn execute(&mut self, ix: &Index<'_>, step: &Step, clobbers_args: bool) {
      let mut writes = Vec::new();
      match step.op {
         Op::Addr { reg, target } => writes.push((reg, Expr::Imm(target as u64))),
         Op::Move { dst, src } => writes.push((dst, self.get(src))),
         Op::Imm { reg, value } => writes.push((reg, Expr::Imm(value))),
         Op::Offset { reg, base, offset } => writes.push((reg, self.get(base).offset(offset))),
         Op::Load {
            reg,
            base,
            offset,
            size,
         } => {
            writes.push((reg, self.load(self.get(base), offset, size)));
         },
         Op::LoadIndexed {
            reg,
            base,
            index,
            scale,
            offset,
            size,
         } => {
            let addr = self
               .get(base)
               .add(self.get(index).scale(usize::from(scale)));
            writes.push((reg, self.load(addr, offset, size)));
         },
         Op::LoadPair {
            regs,
            base,
            offset,
            size,
         } => {
            writes.push((regs[0], self.load(self.get(base), offset, size)));
            writes.push((
               regs[1],
               self.load(self.get(base), offset + isize::from(size), size),
            ));
         },
         Op::Store {
            base,
            offset,
            size,
            value,
         } => {
            if let Expr::Stack(at) = self.get(base) {
               let at = at.wrapping_add(offset);
               self.spills.retain(|&slot, _| {
                  slot < at.saturating_sub(7) || slot >= at.saturating_add(isize::from(size))
               });
               self.spills.insert(at, self.value(ix, value));
            }
         },
         Op::StorePair {
            base,
            offset,
            size,
            values,
         } => {
            if let Expr::Stack(at) = self.get(base) {
               for (index, reg) in values.into_iter().enumerate() {
                  let at = at + offset + if index == 0 { 0 } else { isize::from(size) };
                  self.spills.insert(at, self.value(ix, Value::Reg(reg)));
               }
            }
         },
         _ => writes.extend(arithmetic(ix, step, self)),
      }
      let clobbered = if clobbers_args {
         step.writes | ix.isa.caller_saved()
      } else {
         step.writes
      };
      for (i, value) in self.regs.iter_mut().enumerate() {
         if clobbered & (1 << i) != 0 {
            *value = Expr::Unknown;
         }
      }
      for (reg, value) in writes {
         self.regs[usize::from(reg)] = value;
      }
   }
}

/// Tracks operand origins through moves, spills and forward branches. A join
/// keeps only the origins agreed on by every incoming path.
fn trace(ix: &Index<'_>, steps: &[Step], mut visit: impl FnMut(&Step, &Trace)) {
   let mut state = Trace {
      regs:   std::array::from_fn(|reg| Reg::try_from(reg).map_or(Expr::Unknown, Expr::Arg)),
      spills: HashMap::new(),
      cmp:    None,
   };
   let mut incoming = HashMap::<usize, Trace>::new();
   let mut reachable = true;
   flow::walk(ix.isa, steps, |index, step, stack| {
      if let Some(join) = incoming.remove(&step.at) {
         if reachable {
            state.meet(&join);
         } else {
            state = join;
            reachable = true;
         }
      }
      if !reachable {
         return;
      }
      for (reg, value) in stack.iter().enumerate() {
         if let Val::Stack(at) = value {
            state.regs[reg] = Expr::Stack(*at);
         }
      }
      visit(step, &state);
      if let Some(cmp) = comparison(ix, step, &state) {
         state.cmp = Some(cmp);
      } else if changes_flags(ix, step) || matches!(step.op, Op::Branch(_) | Op::Jump(_) | Op::Ret)
      {
         state.cmp = None;
      }
      let clobbers_args = flow::calls(step) && !flow::probes_stack(ix.isa, steps, index);
      state.execute(ix, step, clobbers_args);
      if let Op::Branch(target) | Op::Jump(target) = step.op
         && target > step.at
      {
         incoming
            .entry(target)
            .and_modify(|join| join.meet(&state))
            .or_insert_with(|| state.clone());
      }
      reachable = !matches!(step.op, Op::Jump(_) | Op::Ret)
         && !matches!(
            step.native,
            Native::X86(iced_x86::Mnemonic::Jmp) | Native::Arm64(Insn::Br { .. })
         );
   });
}

fn x86_insn(ix: &Index<'_>, step: &Step) -> Option<iced_x86::Instruction> {
   if !matches!(step.native, Native::X86(_)) {
      return None;
   }
   let code = ix.image.read(step.at, usize::from(step.len))?;
   Some(iced_x86::Decoder::with_ip(64, code, step.at as u64, 0).decode())
}

fn gpr(reg: iced_x86::Register) -> Option<Reg> {
   let reg = reg.full_register();
   reg.is_gpr64().then(|| Reg::try_from(reg.number()).ok())?
}

fn x86_operand(insn: &iced_x86::Instruction, at: u32, regs: &Trace) -> Expr {
   use iced_x86::OpKind::{
      Memory,
      Register,
   };
   match insn.op_kind(at) {
      Register => gpr(insn.op_register(at)).map_or(Expr::Unknown, |reg| regs.get(reg)),
      Memory => {
         x86_address(insn, regs).field(0, u8::try_from(insn.memory_size().size()).unwrap_or(0))
      },
      _ => insn.try_immediate(at).map_or(Expr::Unknown, Expr::Imm),
   }
}

fn x86_address(insn: &iced_x86::Instruction, regs: &Trace) -> Expr {
   let Some(base) = gpr(insn.memory_base()) else {
      return Expr::Unknown;
   };
   let base = regs.get(base);
   let addr = gpr(insn.memory_index()).map_or_else(
      || base.clone(),
      |index| {
         base
            .clone()
            .add(regs.get(index).scale(insn.memory_index_scale() as usize))
      },
   );
   isize::try_from(insn.memory_displacement64().cast_signed())
      .map_or(Expr::Unknown, |offset| addr.offset(offset))
}

fn arithmetic(ix: &Index<'_>, step: &Step, regs: &Trace) -> Option<(Reg, Expr)> {
   use iced_x86::Mnemonic::{
      Add,
      Dec,
      Inc,
      Lea,
      Shl,
      Sub,
   };
   if let Native::Arm64(Insn::Other(word)) = step.native {
      let dst = (word & 31) as Reg;
      let lhs = regs.get(((word >> 5) & 31) as Reg);
      let rhs = regs.get(((word >> 16) & 31) as Reg);
      let value = match word {
         _ if word & 0x9F40_0000 == 0x9100_0000 && dst != 31 => {
            let delta = isize::try_from((word >> 10) & 0xFFF).ok()?;
            lhs.offset(if word & (1 << 30) == 0 { delta } else { -delta })
         },
         _ if word & 0xFFE0_0000 == 0x8B00_0000 => {
            lhs.add(rhs.scale(1_usize.checked_shl((word >> 10) & 63)?))
         },
         _ if word & 0xFFE0_8000 == 0x9BA0_0000 => {
            // UMADDL multiplies the two u32 operands, then adds the x register.
            let Expr::Imm(scale) = rhs else { return None };
            regs
               .get(((word >> 10) & 31) as Reg)
               .add(lhs.scale(usize::try_from(scale).ok()?))
         },
         _ => return None,
      };
      return Some((dst, value));
   }
   let insn = x86_insn(ix, step)?;
   let dst = gpr(insn.op0_register())?;
   let lhs = regs.get(dst);
   let value = match insn.mnemonic() {
      Lea => x86_address(&insn, regs),
      Inc => lhs.offset(1),
      Dec => lhs.offset(-1),
      Shl => lhs.scale(1_usize.checked_shl(u32::from(insn.immediate8()))?),
      Add => lhs.add(x86_operand(&insn, 1, regs)),
      Sub => {
         lhs.offset(isize::try_from(insn.try_immediate(1).ok()?.cast_signed().checked_neg()?).ok()?)
      },
      _ => return None,
   };
   Some((dst, value))
}

fn comparison(ix: &Index<'_>, step: &Step, regs: &Trace) -> Option<(Expr, Expr)> {
   use iced_x86::Mnemonic::{
      Cmp,
      Test,
   };
   match step.op {
      Op::Cmp { reg, value } => return Some((regs.get(reg), Expr::Imm(value))),
      Op::CmpMem {
         base,
         offset,
         size,
         value,
      } => {
         return Some((regs.get(base).field(offset, size), Expr::Imm(value)));
      },
      _ => (),
   }
   match step.native {
      Native::Arm64(Insn::CmpReg { rn, rm, .. }) => Some((regs.get(rn), regs.get(rm))),
      Native::Arm64(Insn::Other(word)) if word & 0xFFC0_001F == 0xB100_001F => {
         Some((
            regs.get(((word >> 5) & 31) as Reg),
            Expr::Imm(u64::from((word >> 10) & 0xFFF).wrapping_neg()),
         ))
      },
      Native::Arm64(Insn::Other(word)) if word & 0xFFE0_FC1F == 0xEB20_401F => {
         // SUBS xzr, Xn, Wm, UXTW (used for the EntityMap bounds check).
         Some((
            regs.get(((word >> 5) & 31) as Reg),
            regs.get(((word >> 16) & 31) as Reg),
         ))
      },
      Native::X86(Cmp | Test) => {
         let insn = x86_insn(ix, step)?;
         let lhs = x86_operand(&insn, 0, regs);
         let rhs = x86_operand(&insn, 1, regs);
         if insn.mnemonic() == Test {
            (lhs == rhs).then_some((lhs, Expr::Imm(0)))
         } else {
            Some((lhs, rhs))
         }
      },
      _ => None,
   }
}

fn changes_flags(ix: &Index<'_>, step: &Step) -> bool {
   if flow::calls(step) {
      return true;
   }
   match step.native {
      Native::Arm64(Insn::Other(word)) => word & 0x3F00_0000 == 0x3100_0000,
      Native::X86(_) => x86_insn(ix, step).is_some_and(|insn| insn.rflags_modified() != 0),
      _ => false,
   }
}

fn reg_guard(ix: &Index<'_>, step: &Step, regs: &Trace) -> Option<(Expr, u64, usize)> {
   match step.native {
      Native::Arm64(Insn::Cbz {
         rt,
         nonzero: false,
         target,
      }) => Some((regs.get(rt), 0, target)),
      // `cbnz` on a loaded `bool`, which x86 tests as `cmp byte, 1; je`.
      Native::Arm64(Insn::Cbz {
         rt,
         nonzero: true,
         target,
      }) if matches!(regs.get(rt), Expr::Field(_, _, 1)) => Some((regs.get(rt), 1, target)),
      Native::X86(iced_x86::Mnemonic::Je) | Native::Arm64(Insn::BCond { cond: 0, .. }) => {
         let (left, Expr::Imm(value)) = regs.cmp.clone()? else {
            return None;
         };
         let Op::Branch(target) = step.op else {
            return None;
         };
         Some((left, value, target))
      },
      _ => {
         let (left, Expr::Imm(value)) = comparison(ix, step, regs)? else {
            return None;
         };
         // A caller looking for a guarded path also checks the branch target.
         Some((left, value, 0))
      },
   }
}

fn mutation(ix: &Index<'_>, step: &Step, regs: &Trace) -> Option<(Expr, isize, u8, isize)> {
   use iced_x86::Mnemonic::{
      Dec,
      Inc,
   };
   if let Op::Store {
      base,
      offset,
      size,
      value,
   } = step.op
   {
      let base = regs.get(base);
      let Expr::Offset(field, delta) = regs.value(ix, value) else {
         return None;
      };
      return (*field == base.clone().field(offset, size)).then_some((base, offset, size, delta));
   }
   let delta = match step.native {
      Native::X86(Inc) => 1,
      Native::X86(Dec) => -1,
      _ => return None,
   };
   let (base, offset, size) = super::x86_memory(ix, step)?;
   Some((regs.get(base), offset, u8::try_from(size).ok()?, delta))
}

/// The shared calloop dispatch and the path from its second argument to the
/// polling backend's epoll descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LinuxEventLoop {
   pub dispatch_events: usize,
   pub loop_inner:      usize,
   pub poller_rc:       usize,
   pub epoll_fd:        usize,
}

pub fn linux_event_loop(ix: &Index<'_>) -> Found<LinuxEventLoop> {
   use iced_x86::Mnemonic::Syscall;

   if ix.image.format != Format::Elf || !matches!(ix.isa, Isa::X86_64 { win64: false }) {
      return Err("requires Linux x86-64".to_owned());
   }
   let dispatch = ix
      .literal(b"Dispatching events for source")
      .one("calloop dispatch_events")?;
   let [first, second] = [7, 6];
   let mut fds = Vec::new();
   trace(ix, &dispatch.steps(), |step, regs| {
      let Op::Call(wait) = step.op else { return };
      let Expr::Offset(inner, poller) = regs.get(second) else {
         return;
      };
      let Expr::Field(owner, loop_inner, 8) = *inner else {
         return;
      };
      if *owner != Expr::Arg(second) {
         return;
      }
      let Ok(wait) = ix.func(wait) else { return };
      trace(ix, &wait.steps(), |step, regs| {
         let Op::Call(poll) = step.op else { return };
         let Expr::Offset(rc, backend) = regs.get(first) else {
            return;
         };
         let Expr::Field(owner, poller_rc, 8) = *rc else {
            return;
         };
         if *owner != Expr::Arg(second) {
            return;
         }
         let Ok(poll) = ix.func(poll) else { return };
         for callee in poll.calls() {
            if !passes_first(ix, &poll, callee, first) {
               continue;
            }
            let Ok(callee) = ix.func(callee) else {
               continue;
            };
            trace(ix, &callee.steps(), |step, regs| {
               // Linux x86-64 __NR_epoll_pwait and __NR_epoll_pwait2.
               if matches!(step.native, Native::X86(Syscall))
                  && matches!(regs.get(0), Expr::Imm(281 | 441))
                  && let Expr::Field(base, fd, 4) = regs.get(first)
                  && *base == Expr::Arg(first)
                  && let (Ok(loop_inner), Some(poller_rc), Some(epoll_fd)) = (
                     usize::try_from(loop_inner),
                     poller
                        .checked_add(poller_rc)
                        .and_then(|n| usize::try_from(n).ok()),
                     backend
                        .checked_add(fd)
                        .and_then(|n| usize::try_from(n).ok()),
                  )
               {
                  fds.push(LinuxEventLoop {
                     dispatch_events: dispatch.start,
                     loop_inner,
                     poller_rc,
                     epoll_fd,
                  });
               }
            });
         }
      });
   });
   unique(fds, "calloop epoll descriptor path")
}

fn passes_first(ix: &Index<'_>, func: &Func<'_>, callee: usize, arg: Reg) -> bool {
   let mut matched = false;
   flow::follow(ix.isa, &func.steps(), arg, |step, holds| {
      matched |= step.op == Op::Call(callee) && holds(arg);
   });
   matched
}
