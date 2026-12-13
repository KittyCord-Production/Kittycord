//! Discord's native modal overlay and GPUI's next-frame scheduler.

use std::collections::{
   BTreeSet,
   HashMap,
   HashSet,
   VecDeque,
};

use iced_x86::{
   Decoder,
   FlowControl,
   Mnemonic,
};
use phoenix_hook::arm64::Insn;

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
         walk,
      },
   },
   layout,
   locate::{
      abi::{
         Abi,
         Arg::{
            Ptr,
            Scalar,
         },
      },
      clear_winner,
      entry_hookable,
      gpui_layout::DivLayout,
      stack_arity,
      vec_push::VecPush,
   },
   one,
};

const BUTTON_TYPE: &[u8] = b"mana_gpui::components::button::Button";

/// What the native modal overlay builds and hooks.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Modal {
   pub overlay_render:      usize,
   /// How many arguments the overlay render takes, the window and its
   /// context last: five, four from build 2383.
   pub overlay_args:        usize,
   /// Set when the hooked render is the overlay list itself, which other
   /// windows call too, and only calls with this scope are the main window's.
   pub overlay_scope:       Option<Scope>,
   pub vec_push_any:        VecPush,
   pub modal_new:           usize,
   pub modal_into_any:      usize,
   pub modal_child_div:     usize,
   pub modal_footer_button: usize,
   pub div_id:              usize,
   pub dismiss:             Dismiss,
   pub layout:              ModalLayout,
}

/// `mana_html::hosted::modal::Modal`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ModalLayout {
   pub size:     usize,
   /// `Vec<AnyElement>` of body children and of footer buttons.
   pub children: usize,
   pub footer:   usize,
   /// `Option<SharedString>`.
   pub subtitle: usize,
   /// `Option<Rc<dyn Fn(&mut Window, &mut App)>>`.
   pub on_close: usize,
   /// The `ModalSize` byte.
   pub scale:    usize,
}

/// The scope argument the main window's overlay thunk passes the overlay list.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Scope {
   /// Position among the render's arguments, counting `sret` first.
   pub arg:   usize,
   pub value: u8,
}

/// What the overlay `backdrop` uses to close on a press outside the dialog.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Dismiss {
   /// `Interactivity` offset of the mouse-down listener `Vec`.
   pub mouse_down_listeners: usize,
   pub listener_push:        ListenerPush,
   /// `Hitbox::is_hovered(&Hitbox, &Window) -> bool`.
   pub hitbox_is_hovered:    usize,
   /// `App` offset of `propagate_event`.
   pub propagate_event:      usize,
}

/// How `on_mouse_down` appends its boxed listener to the `Vec<Box<dyn ..>>`.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum ListenerPush {
   /// `push(vec, data, vtable)`.
   Call(usize),
   /// `RawVec::grow_one(vec)` when the `Vec` is full, after which the builder
   /// writes the data and vtable words itself, as 2.0.101557 does.
   Grow(usize),
}

/// The bytes of one `Box<dyn ..>`.
const BOXED: usize = 0x10;

/// Locates [`Modal`].
pub fn modal(ix: &Index<'_>, div_into_any: usize, div: &DivLayout) -> Found<Modal> {
   let modal_new = modal_new(ix)?;
   let (modal_into_any, size) = into_any(ix, super::hosted_type(ix, "modal::Modal"), "Modal")?;
   let (button_into_any, _) = into_any(ix, ix.text(BUTTON_TYPE), "Button")?;
   // Crates that build their own copy of a modal's setters call it once or
   // twice, where dialogs call the shared one hundreds of times.
   let most_called = |what: &str, found: &[(usize, usize, usize)]| {
      let counts = found
         .iter()
         .enumerate()
         .map(|(at, &(func, ..))| (ix.call_sites(func).len(), at));
      clear_winner(what, counts, 4).map(|at| found[at])
   };
   let footers = pushers(ix, button_into_any, size);
   let (modal_footer_button, push, footer) = most_called("Modal::footer_button", &footers)?;
   let children = pushers(ix, div_into_any, size)
      .into_iter()
      .filter(|(func, child_push, vec)| {
         *func != modal_footer_button && *child_push == push && *vec != footer
      })
      .collect::<Vec<_>>();
   let (modal_child_div, _, children) = most_called("Modal::child<Div>", &children)?;
   let vec_push_any = VecPush::decode(ix, push)?;
   if vec_push_any.size() != layout::ANY_ELEMENT {
      return Err(format!(
         "Modal pushes {:#x}-byte elements, not AnyElements",
         vec_push_any.size()
      ));
   }
   let setters = ix
      .func(modal_new)?
      .callers()
      .into_iter()
      .flat_map(|caller| caller.calls())
      .filter(|&setter| setter != modal_new)
      .collect::<BTreeSet<_>>()
      .into_iter()
      .filter_map(|setter| ix.func(setter).ok())
      .filter(|func| func.size() <= 0x180 && copies(ix.isa, &func.flat_steps(), size))
      .collect::<Vec<_>>();
   let (overlay, overlay_args, overlay_scope) = overlay_render(ix)?;
   if !OVERLAY_ARGS.contains(&overlay_args) {
      return Err(format!(
         "Workspace::render_overlays takes {overlay_args} arguments"
      ));
   }
   let div_id = div_id(ix)?;
   Abi::sret(&[Ptr]).check(ix, "Modal::new", modal_new)?;
   Abi::sret(&[Ptr]).check(ix, "Modal::into_any", modal_into_any)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "Modal::child<Div>", modal_child_div)?;
   Abi::sret(&[Ptr, Ptr]).check(ix, "Modal::footer_button", modal_footer_button)?;
   Abi::sret(&[Ptr, Ptr, Scalar]).check(ix, "Div::id", div_id)?;
   Ok(Modal {
      overlay_render: overlay.start,
      overlay_args,
      overlay_scope,
      vec_push_any,
      modal_new,
      modal_into_any,
      modal_child_div,
      modal_footer_button,
      div_id,
      dismiss: dismiss(ix, div)?,
      layout: ModalLayout {
         size,
         children,
         footer,
         subtitle: subtitle(ix, &setters, size)?,
         on_close: on_close(ix, &setters, size)?,
         scale: scale(ix, modal_new, &setters, size)?,
      },
   })
}

/// [`Dismiss`] from the overlay's `backdrop`, or where arm64 outlines that
/// listener past recognizing, from the `on_mouse_down` most often called
/// right after `Div::interactivity`.
pub fn dismiss(ix: &Index<'_>, div: &DivLayout) -> Found<Dismiss> {
   let backdrop =
      |outlined| overlay_draw(ix).and_then(|draw| backdrop_dismiss(ix, &draw, div, outlined));
   backdrop(false)
      .or_else(|err| interactivity_dismiss(ix, div)?.ok_or(err))
      // Newer arm64 builds outline the listener's button read into a stub.
      .or_else(|err| backdrop(true).map_err(|_| err))
}

/// Votes by listener `Vec` over the `on_mouse_down` called right after each
/// call of the out-of-line `Div::interactivity`, which panics on a cleared
/// arena. `None` where no build of the accessor stands alone.
fn interactivity_dismiss(ix: &Index<'_>, div: &DivLayout) -> Found<Option<Dismiss>> {
   const ARENA_PANIC: &[u8] = b"attempted to dereference an ArenaRef after its Arena was cleared";
   const AFTER: usize = 5;
   let first = ix.isa.arg(0).ok_or("no argument registers")?;
   // PE arm64 keeps a frame record here, restored between the load and `ret`.
   let reads = |steps: &[Step]| {
      matches!(steps[0].op, Op::Load { reg, base, offset, size: 8 }
         if reg == ix.isa.ret()
            && base == first
            && usize::try_from(offset) == Ok(div.interactivity))
         && steps[1..]
            .iter()
            .find(|step| {
               !matches!(step.op, Op::LoadPair {
                  regs: [29, 30],
                  base: 31,
                  ..
               })
            })
            .is_some_and(|step| step.op == Op::Ret)
   };
   let accessors = ix
      .text(ARENA_PANIC)
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .filter(|func| {
         let steps = func.steps();
         steps.len() <= 24 && (0..steps.len()).any(|at| reads(&steps[at..]))
      })
      .map(|func| func.start)
      .collect::<BTreeSet<_>>();
   let mut by_vec = Vec::<(usize, Dismiss)>::new();
   for site in accessors
      .into_iter()
      .flat_map(|accessor| ix.call_sites(accessor))
   {
      let Some(parent) = ix.function(site) else {
         continue;
      };
      let steps = parent.steps();
      let Some(found) = steps
         .iter()
         .skip_while(|step| step.at != site)
         .skip(1)
         .take(AFTER)
         .find_map(|step| {
            match step.op {
               Op::Call(callee) => Some(callee),
               _ => None,
            }
         })
         .and_then(|callee| ix.func(callee).ok())
         .filter(|func| func.steps().len() <= 24)
         .and_then(|func| on_mouse_down(ix, &func, div.interactivity_size, false))
      else {
         continue;
      };
      match by_vec
         .iter_mut()
         .find(|(_, seen)| seen.mouse_down_listeners == found.mouse_down_listeners)
      {
         Some((count, _)) => *count += 1,
         None => by_vec.push((1, found)),
      }
   }
   by_vec.sort_by_key(|&(count, _)| std::cmp::Reverse(count));
   let Some(&(top, best)) = by_vec.first() else {
      return Ok(None);
   };
   if by_vec.iter().any(|(_, found)| {
      found.hitbox_is_hovered != best.hitbox_is_hovered
         || found.propagate_event != best.propagate_event
   }) {
      return Err(format!("on_mouse_down helpers disagree: {by_vec:x?}"));
   }
   // `on_mouse_up` has the same shape and pushes to the `Vec` GPUI declares
   // right after the mouse down one.
   let lowest = by_vec
      .iter()
      .all(|(_, found)| found.mouse_down_listeners >= best.mouse_down_listeners);
   if by_vec
      .get(1)
      .is_some_and(|&(next, _)| top < 3 * next && !(lowest && top > next))
   {
      return Err(format!("on_mouse_down is ambiguous: {by_vec:x?}"));
   }
   Ok(Some(best))
}

/// How many arguments `Workspace::render_overlays` has taken, and the most its
/// detour forwards.
const OVERLAY_ARGS: std::ops::RangeInclusive<usize> = 4..=12;

/// The overlay render that runs every frame, how many arguments it takes, and
/// the scope that picks out the main window's calls when that render is shared.
/// Before 2383 that is [`overlay_draw`], which drew every overlay. From 2383 a
/// list render calls it per open overlay that is not a profile and returns the
/// `Vec<AnyElement>`, and the main window reaches the list through a thunk that
/// sets the scope argument, so the thunk takes one argument fewer. From 101321
/// the arm64 thunk is a 16-byte tail call too short for sunhook's jump, so the
/// list is hooked and told the main window's calls by the scope the thunk sets.
fn overlay_render<'ix>(ix: &'ix Index<'ix>) -> Found<(Func<'ix>, usize, Option<Scope>)> {
   const THUNK: usize = 0x40;
   let draw = overlay_draw(ix)?;
   let arity = |func: &Func<'_>| stack_arity(ix, func).unwrap_or(5);
   let dialogs = ix.text(b"overlay-dialog");
   let lists = draw
      .callers()
      .filter(|caller| caller.loads().iter().any(|target| dialogs.contains(target)));
   if lists.is_empty() {
      return Ok((draw, arity(&draw), None));
   }
   let list = lists.one("overlay list render")?;
   let thunk = list
      .callers()
      .filter(|caller| caller.size() <= THUNK)
      .one("main window overlay render")?;
   let args = stack_arity(ix, &list)
      .map_or_else(|| shifted_args(ix, &thunk), |arity| arity.checked_sub(1))
      .ok_or("overlay list render's arguments did not decode")?;
   if entry_hookable(ix, thunk.start).is_ok() {
      return Ok((thunk, args, None));
   }
   let scope = thunk_scope(ix, &thunk).ok_or("the main window overlay thunk sets no scope")?;
   entry_hookable(ix, list.start)?;
   Ok((list, args + 1, Some(scope)))
}

/// The constant a thunk passes in an argument register before it tails into
/// the list, as the list's argument counting `sret`.
fn thunk_scope(ix: &Index<'_>, thunk: &Func<'_>) -> Option<Scope> {
   let sret = usize::from(ix.isa == Isa::Aarch64);
   let steps = thunk.steps();
   let mut scopes = steps
      .iter()
      .take_while(|step| !matches!(step.op, Op::Call(_) | Op::Jump(_)))
      .filter_map(|step| {
         let Op::Imm { reg, value } = step.op else {
            return None;
         };
         let arg = (0..8).find(|&n| ix.isa.arg(n) == Some(reg))?;
         Some(Scope {
            arg:   arg + sret,
            value: u8::try_from(value).ok()?,
         })
      });
   let scope = scopes.next()?;
   scopes.next().is_none().then_some(scope)
}

/// How many arguments a register-only thunk takes, counting `sret`, when it
/// slides its last ones up a register to make room for the scope: one past
/// the highest argument register it fills from the one below, less the slot
/// x86-64 spends on `sret` where arm64 passes it in `x8`.
fn shifted_args(ix: &Index<'_>, thunk: &Func<'_>) -> Option<usize> {
   let index = |reg| (0..8).find(|&n| ix.isa.arg(n) == Some(reg));
   let mut shifted = thunk
      .steps()
      .iter()
      .take_while(|step| !matches!(step.op, Op::Call(_) | Op::Jump(_)))
      .filter_map(|step| {
         match step.op {
            Op::Move { dst, src } => {
               let (to, from) = (index(dst)?, index(src)?);
               (to == from + 1).then_some(to)
            },
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   shifted.sort_unstable();
   let (&low, &high) = (shifted.first()?, shifted.last()?);
   let sret = usize::from(ix.isa != Isa::Aarch64);
   (shifted.len() == high - low + 1).then_some(high + 1 - sret)
}

/// The one loader of `nav-overlay-popout-layer`, which draws an overlay and its
/// `backdrop`.
fn overlay_draw<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   let text = one(
      "nav-overlay-popout-layer",
      &ix.text(b"nav-overlay-popout-layer"),
   )?;
   ix.loaders(text..text + 1).one("overlay draw")
}

/// `Modal::new` shares `mana-modal` with the large `Modal::render`. ELF
/// builds keep a copy per codegen unit, so the most called one wins.
fn modal_new(ix: &Index<'_>) -> Found<usize> {
   const ID: &[u8] = b"mana-modal";
   let mut ranked = BTreeSet::new();
   for hit in ix.text(ID) {
      if ix.image.read(hit + ID.len(), 1) == Some(b"-") {
         continue;
      }
      let loaders = ix.loaders(hit..hit + 1);
      if loaders.iter().any(|func| func.size() > 0x1000) {
         ranked.extend(
            loaders
               .iter()
               .filter(|func| func.size() <= 0x800)
               .map(|func| (ix.call_sites(func.start).len(), func.start)),
         );
      }
   }
   clear_winner("Modal::new", ranked, 4)
}

/// Whether `steps` set a block copy's length to `size`: `memcpy`'s third
/// argument, or `rcx` of x86-64's `rep movsb`.
fn copies(isa: Isa, steps: &[Step], size: usize) -> bool {
   let movsb = matches!(isa, Isa::X86_64 { .. }).then_some(1);
   steps.iter().any(|step| {
      matches!(step.op, Op::Imm { reg, value }
         if (Some(reg) == isa.arg(2) || Some(reg) == movsb) && usize::try_from(value) == Ok(size))
   })
}

/// `<T as IntoElement>::into_any_element`, the one small loader of the type
/// name that copies `T` once, and `T`'s size.
fn into_any(ix: &Index<'_>, names: Vec<usize>, label: &str) -> Found<(usize, usize)> {
   let length = ix.isa.arg(2).ok_or("no argument registers")?;
   let mut found = Vec::new();
   for func in names.into_iter().flat_map(|hit| ix.loaders(hit..hit + 1)) {
      if func.size() >= 0x100 || found.iter().any(|&(start, _)| start == func.start) {
         continue;
      }
      let sizes = func
         .flat_steps()
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Imm { reg, value } if reg == length => usize::try_from(value).ok(),
               _ => None,
            }
         })
         .filter(|size| (0x40..0x2000).contains(size))
         .collect::<Vec<_>>();
      if let [size] = sizes[..] {
         found.push((func.start, size));
      }
   }
   let (func, size) = one(label, &found)?;
   if size > layout::SCRATCH_CAP {
      return Err(format!(
         "{label} is {size:#x} bytes, the runtime reserves {:#x}",
         layout::SCRATCH_CAP
      ));
   }
   Ok((func, size))
}

/// `(func, push, vec)` for each small `Modal` builder that calls
/// `push(&mut modal.vec, &element)` on an element `element_into_any` erases,
/// or from 2.0.101557 inlines that push around `grow_one(&mut modal.vec)`.
fn pushers(ix: &Index<'_>, element_into_any: usize, size: usize) -> Vec<(usize, usize, usize)> {
   let (Some(vec_arg), Some(element_arg)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Vec::new();
   };
   let mut entries = vec![element_into_any];
   // ELF arm64 places a veneer, `b Div::into_any`, before it.
   if let Ok(func) = ix.func(element_into_any)
      && let [step] = func.steps()[..]
      && let Op::Jump(target) = step.op
   {
      entries.push(target);
   }
   entries
      .iter()
      .filter_map(|&entry| ix.func(entry).ok())
      .flat_map(|entry| entry.flat_callers())
      .filter(|func| func.size() <= 0x180)
      .filter_map(|func| {
         let steps = func.flat_steps();
         if !copies(ix.isa, &steps, size) {
            return None;
         }
         let mut push = None;
         walk(ix.isa, &steps, |index, step, regs| {
            let (Op::Call(target) | Op::Jump(target)) = step.op else {
               return;
            };
            if push.is_some()
               || !matches!(regs[usize::from(element_arg)], Val::Stack(_))
                  && !matches!(VecPush::decode(ix, target), Ok(VecPush::Inline { .. }))
            {
               return;
            }
            let vec = steps[..index]
               .iter()
               .rev()
               .take(6)
               .find(|before| {
                  before.writes & 1 << vec_arg != 0
                     || matches!(before.writeback, Some((reg, _)) if reg == vec_arg)
               })
               .and_then(|before| {
                  // arm64 2.0.101557 loads `cap` with `ldr x8, [x0, #vec]!`.
                  let (base, offset) = match (before.op, before.writeback) {
                     (Op::Offset { reg, base, offset }, _) if reg == vec_arg => (base, offset),
                     (Op::Load { base, offset, .. }, Some((moved, by)))
                        if base == vec_arg && moved == vec_arg && by == offset =>
                     {
                        (base, offset)
                     },
                     _ => return None,
                  };
                  if base == ix.isa.sp() || matches!(regs[usize::from(base)], Val::Stack(_)) {
                     return None;
                  }
                  usize::try_from(offset)
                     .ok()
                     .filter(|vec| (1..0x100).contains(vec))
               });
            push = vec.map(|vec| (func.start, target, vec));
         });
         push
      })
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect()
}

/// `Div::id(out, div, id, len)`, called with `game-server-shop-carousel`.
fn div_id(ix: &Index<'_>) -> Found<usize> {
   const ID: &[u8] = b"game-server-shop-carousel";
   let (Some(id_arg), Some(len_arg)) = (ix.isa.slot_arg(1), ix.isa.slot_arg(2)) else {
      return Err("no argument registers".to_owned());
   };
   let mut calls = BTreeSet::new();
   for hit in ix.text(ID) {
      for func in ix.loaders(hit..hit + 1) {
         walk(ix.isa, &func.flat_steps(), |_, step, regs| {
            if let Op::Call(callee) = step.op
               && regs[usize::from(id_arg)] == Val::Addr(hit)
               && regs[usize::from(len_arg)] == Val::Imm(ID.len() as u64)
            {
               calls.insert(callee);
            }
         });
      }
   }
   let div_id = one(
      "Div::id call with the carousel id",
      &calls.into_iter().collect::<Vec<_>>(),
   )?;
   let checks_none = ix.func(div_id)?.steps().iter().any(|step| {
      matches!(
         step.op,
         Op::Cmp { value: 0xFF, .. }
            | Op::CmpMem {
               value: 0xFF,
               size: 1,
               ..
            }
      )
   });
   if !checks_none {
      return Err("Div::id element_id check failed".to_owned());
   }
   Ok(div_id)
}

/// `Modal::subtitle`, the most called setter that checks an old
/// `SharedString`'s tag for `None` (`0xFF`), inline or, on Linux, in a
/// shared helper taking the field's address.
fn subtitle(ix: &Index<'_>, setters: &[Func<'_>], size: usize) -> Found<usize> {
   let self_arg = ix.isa.arg(0).ok_or("no argument registers")?;
   let checks_tag = |steps: &[Step], at: usize| -> Option<(Reg, isize)> {
      match steps.get(at)?.op {
         // macOS x86-64 2.0.101557 compares the tag in memory.
         Op::CmpMem {
            base,
            offset,
            size: 1,
            value: 0xFF,
         } => Some((base, offset)),
         Op::Load {
            reg,
            base,
            offset,
            size: 1,
         } => {
            matches!(steps.get(at + 1)?.op, Op::Cmp { reg: tested, value: 0xFF } if tested == reg)
               .then_some((base, offset))
         },
         _ => None,
      }
   };
   let ranked = setters.iter().filter_map(|setter| {
      let steps = setter.flat_steps();
      let field = (0..steps.len()).find_map(|at| {
         if let Some((base, offset)) = checks_tag(&steps, at) {
            let moved = match at.checked_sub(1).map(|before| steps[before].op) {
               Some(Op::Offset {
                  reg,
                  base: from,
                  offset,
               }) if reg == base && from == base => offset,
               _ => 0,
            };
            return Some(offset + moved);
         }
         match (steps[at].op, steps.get(at + 1).map(|step| step.op)) {
            (Op::Offset { reg, base, offset }, Some(Op::Call(helper)))
               if reg == self_arg && base == self_arg =>
            {
               let head = ix.func(helper).ok()?.head(2);
               checks_tag(&head, 0)
                  .filter(|&(base, at)| base == self_arg && at == 0)
                  .map(|_| offset)
            },
            _ => None,
         }
      })?;
      let field = usize::try_from(field)
         .ok()
         .filter(|field| field + 24 <= size)?;
      Some((ix.call_sites(setter.start).len(), field))
   });
   clear_winner("Modal subtitle setter", ranked, 2)
}

/// `Modal::on_close`, the field most setters store an `Rc<dyn Fn>` in: data,
/// then a vtable 8 bytes on.
fn on_close(ix: &Index<'_>, setters: &[Func<'_>], size: usize) -> Found<usize> {
   let mut votes = HashMap::<usize, usize>::new();
   for setter in setters.iter().filter(|setter| setter.size() <= 0x140) {
      let mut stores = Vec::<(Reg, isize, Val)>::new();
      walk(ix.isa, &setter.flat_steps(), |_, step, regs| {
         match step.op {
            Op::Store {
               value: Value::Reg(value),
               base,
               offset,
               size: 8,
            } => stores.push((base, offset, regs[usize::from(value)])),
            Op::StorePair {
               values: [first, second],
               base,
               offset,
               size: 8,
            } => {
               stores.push((base, offset, regs[usize::from(first)]));
               stores.push((base, offset + 8, regs[usize::from(second)]));
            },
            _ => {},
         }
      });
      let fields = stores
         .iter()
         .filter(|&&(base, offset, _)| {
            base != ix.isa.sp()
               && stores.iter().any(|&(other, next, vtable)| {
                  other == base && next == offset + 8 && matches!(vtable, Val::Addr(_))
               })
         })
         .filter_map(|&(_, offset, _)| usize::try_from(offset).ok())
         .filter(|field| field + 16 <= size)
         .collect::<BTreeSet<_>>();
      for field in fields {
         *votes.entry(field).or_default() += 1;
      }
   }
   clear_winner(
      "Modal on_close store",
      votes.into_iter().map(|(field, count)| (count, field)),
      4,
   )
}

/// `Modal::size`, the byte most often stored into the `Modal` right after
/// `Modal::new` returns it, or where no caller inlines it (macOS x86-64
/// 2.0.101557), the most called setter storing its value byte.
fn scale(ix: &Index<'_>, modal_new: usize, setters: &[Func<'_>], size: usize) -> Found<usize> {
   const AFTER: usize = 12;
   let mut counts = HashMap::<usize, usize>::new();
   for caller in ix.func(modal_new)?.callers() {
      let steps = caller.steps();
      let mut regs = Vec::with_capacity(steps.len());
      walk(ix.isa, &steps, |_, _, before| regs.push(*before));
      for (at, step) in steps.iter().enumerate() {
         if step.op != Op::Call(modal_new) {
            continue;
         }
         let Val::Stack(out) = regs[at][usize::from(ix.isa.sret())] else {
            continue;
         };
         let mut seen = HashSet::new();
         for (index, after) in steps.iter().enumerate().skip(at + 1).take(AFTER) {
            match after.op {
               Op::Call(_) | Op::Jump(_) => break,
               Op::Store {
                  base,
                  offset,
                  size: 1,
                  ..
               } => {
                  if let Val::Stack(stored) = regs[index][usize::from(base)]
                     && let Ok(field) = usize::try_from(stored + offset - out)
                     && field < size
                     && seen.insert(field)
                  {
                     *counts.entry(field).or_default() += 1;
                  }
               },
               _ => {},
            }
         }
      }
   }
   if !counts.is_empty() {
      return clear_winner(
         "Modal size store",
         counts.into_iter().map(|(field, count)| (count, field)),
         4,
      );
   }
   let (Some(modal), Some(value)) = (ix.isa.arg(1), ix.isa.arg(2)) else {
      return Err("no argument registers".to_owned());
   };
   let stores = setters.iter().filter_map(|setter| {
      let fields = setter
         .steps()
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Store {
                  value: Value::Reg(stored),
                  base,
                  offset,
                  size: 1,
               } if stored == value && base == modal => usize::try_from(offset).ok(),
               _ => None,
            }
         })
         .collect::<Vec<_>>();
      match fields[..] {
         [field] if field < size => Some((ix.call_sites(setter.start).len(), field)),
         _ => None,
      }
   });
   clear_winner("Modal size setter", stores, 4)
}

/// Follows the `backdrop` element in `Workspace::render_overlays` a few small
/// helpers deep (`when(..)`, `|div| ..`) to its `on_mouse_down`.
fn backdrop_dismiss(
   ix: &Index<'_>,
   overlay: &Func<'_>,
   div: &DivLayout,
   outlined: bool,
) -> Found<Dismiss> {
   const REACH: usize = 0x400;
   const LEVELS: usize = 3;
   let steps = overlay.steps();
   let backdrops = steps
      .iter()
      .filter(|step| {
         matches!(step.op, Op::Addr { target, .. }
            if ix.image.read(target, 8) == Some(b"backdrop"))
      })
      .map(|step| step.at)
      .collect::<Vec<_>>();
   let backdrop = one("backdrop load in render_overlays", &backdrops)?;
   let mut frontier = steps
      .iter()
      .filter(|step| (backdrop..backdrop + REACH).contains(&step.at))
      .filter_map(|step| {
         match step.op {
            Op::Call(callee) => Some(callee),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let mut seen = HashSet::new();
   for _ in 0..LEVELS {
      let mut next = Vec::new();
      for callee in frontier {
         let Ok(func) = ix.func(callee) else {
            continue;
         };
         if func.size() > REACH || !seen.insert(callee) {
            continue;
         }
         if let Some(found) = on_mouse_down(ix, &func, div.interactivity_size, outlined) {
            return Ok(found);
         }
         next.extend(func.calls());
      }
      frontier = next;
   }
   Err("backdrop on_mouse_down not found".to_owned())
}

/// `Interactivity::on_mouse_down(self, ..)`, adding the listener `Vec` to
/// `self` and pushing a vtable whose `call(self, event, phase, hitbox, ..)`
/// skips all but the bubble phase, reads the button, and clears
/// `propagate_event` when `Hitbox::is_hovered`.
fn on_mouse_down(
   ix: &Index<'_>,
   func: &Func<'_>,
   interactivity_size: usize,
   outlined: bool,
) -> Option<Dismiss> {
   let isa = ix.isa;
   let [first, event, phase, hitbox] = [0, 1, 2, 3].map(|index| isa.arg(index));
   let (first, event, phase, hitbox) = (first?, event?, phase?, hitbox?);
   let steps = func.flat_steps();
   let (vtable, listener_push) = boxed_listener(ix, func, &steps, phase)?;
   let mut listeners = None;
   flow::follow(isa, &steps, first, |step, holds| {
      if let Op::Offset { base, offset, .. } = step.op
         && holds(base)
         && listeners.is_none()
      {
         listeners = usize::try_from(offset)
            .ok()
            .filter(|&vec| vec > 0 && vec + 0x18 <= interactivity_size);
      }
   });

   let wrapper = ix.func(ix.image.read_usize(vtable + 0x28)?).ok()?;
   let wrapper = if outlined { wrapper.flat_steps() } else { wrapper.steps() };
   let tests_phase = |step: &Step| {
      match step.native {
         Native::X86(Mnemonic::Test) => {
            ix.image
               .read(step.at, usize::from(step.len))
               .is_some_and(|code| {
                  let insn = Decoder::with_ip(64, code, step.at as u64, 0).decode();
                  let tested = insn.op0_register().full_register();
                  insn.op1_register().full_register() == tested
                     && tested.is_gpr64()
                     && usize::from(phase) == tested.number()
               })
         },
         Native::Arm64(Insn::Cbz { rt, .. } | Insn::Tbz { rt, bit: 0, .. }) => rt == phase,
         _ => false,
      }
   };
   // Windows 2.0.101557 tests the phase after its six-register prologue.
   if !wrapper.iter().take(10).any(tests_phase) {
      return None;
   }
   let hovered = wrapper
      .iter()
      .position(|step| matches!(step.op, Op::Move { dst, src } if dst == first && src == hitbox))?;
   let (at, hitbox_is_hovered) =
      wrapper
         .iter()
         .enumerate()
         .skip(hovered)
         .take(3)
         .find_map(|(at, step)| {
            match step.op {
               Op::Call(target) => Some((at, target)),
               _ => None,
            }
         })?;
   let reads_button = wrapper[..at]
      .iter()
      .any(|step| matches!(step.op, Op::Load { base, size: 1, .. } if base == event));
   if !reads_button || !ix.image.is_code(hitbox_is_hovered) {
      return None;
   }
   // Windows arm64 2.0.101557 sets up the next call's arguments first.
   let after = &wrapper[at + 1..wrapper.len().min(at + 12)];
   let branch = after
      .iter()
      .position(|step| matches!(step.op, Op::Branch(_)))?;
   // 2.0.101557 zeroes a register for the store.
   let mut zeroed = isa.zero().map(Value::Reg);
   let propagate_event = after[branch + 1..].iter().find_map(|step| {
      match step.op {
         Op::Imm { reg, value: 0 } => {
            zeroed = Some(Value::Reg(reg));
            None
         },
         Op::Store {
            value,
            offset,
            size: 1,
            ..
         } if value == Value::Imm(0) || Some(value) == zeroed => {
            usize::try_from(offset)
               .ok()
               .filter(|&offset| offset < 0x10000)
         },
         _ => None,
      }
   })?;
   Some(Dismiss {
      mouse_down_listeners: listeners?,
      listener_push,
      hitbox_is_hovered,
      propagate_event,
   })
}

/// The vtable `on_mouse_down` boxes its listener with and how it appends the
/// box: loaded into the push's `phase` register before `push(vec, data,
/// vtable)`, or from 2.0.101557 the last address loaded before an inlined
/// push's `grow_one`.
fn boxed_listener(
   ix: &Index<'_>,
   func: &Func<'_>,
   steps: &[Step],
   phase: Reg,
) -> Option<(usize, ListenerPush)> {
   let grow = steps.iter().enumerate().find_map(|(at, step)| {
      match step.op {
         Op::Call(target)
            if VecPush::decode(ix, target) == Ok(VecPush::Inline { grow: target, size: BOXED }) =>
         {
            Some((at, target))
         },
         _ => None,
      }
   });
   if let Some((at, grow)) = grow {
      let vtable = steps[..at].iter().rev().find_map(|step| {
         match step.op {
            Op::Addr { target, .. } => Some(target),
            _ => None,
         }
      })?;
      return Some((vtable, ListenerPush::Grow(grow)));
   }
   let lea = steps
      .iter()
      .rposition(|step| matches!(step.op, Op::Addr { reg, .. } if reg == phase))?;
   let Op::Addr { target: vtable, .. } = steps[lea].op else {
      return None;
   };
   let push = steps[lea + 1..].iter().find_map(|step| {
      match step.op {
         Op::Call(target) => Some(target),
         Op::Jump(target) if !(func.start..func.end).contains(&target) => Some(target),
         _ => None,
      }
   })?;
   ix.image
      .is_code(push)
      .then_some((vtable, ListenerPush::Call(push)))
}

/// GPUI's next-frame scheduler, `fn(window, app)`: the short caller of
/// `on_next_frame_notify` (which boxes a 12-byte closure) reached from the
/// `modal-layer-scrim` calls.
pub fn animation_frame(ix: &Index<'_>) -> Found<usize> {
   const ROOT_STEPS: usize = 56;
   const DEPTH: usize = 4;
   const VISITS: usize = 96;
   let scrim = one("modal-layer-scrim", &ix.text(b"modal-layer-scrim"))?;
   let roots = ix
      .loads_of(scrim..scrim + 1)
      .into_iter()
      .filter_map(|(site, _)| Some((ix.function(site)?.steps(), site)))
      .flat_map(|(steps, site)| {
         let after = steps
            .into_iter()
            .skip_while(move |step| step.at != site)
            .skip(1);
         after.take(ROOT_STEPS).filter_map(|step| {
            match step.op {
               Op::Call(callee) => Some(callee),
               _ => None,
            }
         })
      })
      .filter(|&callee| ix.func(callee).is_ok())
      .collect::<BTreeSet<usize>>();
   let targets = |start: usize| {
      let mut calls = ix
         .func(start)
         .map_or_else(|_| Vec::new(), |func| func.calls());
      calls.retain(|&callee| callee != start && ix.func(callee).is_ok());
      calls.sort_unstable();
      calls.dedup();
      calls
   };

   let mut queue = roots.iter().map(|&root| (root, 0)).collect::<VecDeque<_>>();
   let mut visited = roots.into_iter().collect::<HashSet<usize>>();
   let mut edges = Vec::new();
   while let Some((func, depth)) = queue.pop_front() {
      if depth >= DEPTH || visited.len() > VISITS {
         continue;
      }
      for callee in targets(func) {
         if notifies(ix, callee) {
            edges.push((func, callee));
         } else if visited.insert(callee) {
            queue.push_back((callee, depth + 1));
         }
      }
   }
   let notifiers = edges
      .iter()
      .map(|&(_, callee)| callee)
      .collect::<BTreeSet<_>>();
   let notify = one(
      "on_next_frame_notify",
      &notifiers.into_iter().collect::<Vec<_>>(),
   )?;
   let parents = edges
      .iter()
      .filter(|&&(_, callee)| callee == notify)
      .map(|&(parent, _)| parent)
      .collect::<HashSet<usize>>();
   let siblings = parents
      .iter()
      .flat_map(|&parent| targets(parent))
      .collect::<HashSet<usize>>();
   let frames = ix
      .func(notify)?
      .callers()
      .filter(|caller| {
         let calls = targets(caller.start);
         !parents.contains(&caller.start)
            && caller.size() <= 260
            && (3..=5).contains(&calls.len())
            && calls.contains(&notify)
            && calls.iter().all(|callee| siblings.contains(callee))
            && passes_window(ix, caller, notify)
      })
      .into_iter()
      .map(|caller| caller.start)
      .collect::<Vec<_>>();
   one("animation_frame", &frames)
}

/// Whether `func` hands its own first argument, the window, on to `notify`.
/// Build 2383 adds a sibling taking the entity id first and the window third.
fn passes_window(ix: &Index<'_>, func: &Func<'_>, notify: usize) -> bool {
   let Some(window) = ix.isa.arg(0) else {
      return false;
   };
   let mut passes = false;
   flow::follow(ix.isa, &func.steps(), window, |step, holds| {
      passes |= matches!(step.op, Op::Call(to) | Op::Jump(to) if to == notify) && holds(window);
   });
   passes
}

/// Whether `start` is `on_next_frame_notify`: it boxes a 12-byte closure
/// (`alloc(12, 4)`) and calls through a pointer.
pub(super) fn notifies(ix: &Index<'_>, start: usize) -> bool {
   let (Some(size_arg), Some(align_arg)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return false;
   };
   let Ok(func) = ix.func(start) else {
      return false;
   };
   if !(80..=640).contains(&func.size()) {
      return false;
   }
   let steps = func.flat_steps();
   let mut boxes = false;
   walk(ix.isa, &steps, |_, step, regs| {
      boxes |= matches!(step.op, Op::Call(_))
         && regs[usize::from(size_arg)] == Val::Imm(12)
         && regs[usize::from(align_arg)] == Val::Imm(4);
   });
   let indirect = |step: &Step| {
      match step.native {
         Native::X86(Mnemonic::Call) => {
            ix.image
               .read(step.at, usize::from(step.len))
               .is_some_and(|code| {
                  let insn = Decoder::with_ip(64, code, step.at as u64, 0).decode();
                  insn.flow_control() == FlowControl::IndirectCall
               })
         },
         Native::Arm64(Insn::Blr { .. }) => true,
         _ => false,
      }
   };
   boxes && steps.iter().any(indirect)
}
