//! GPUI's `ScrollHandle` and an `Interactivity`'s mouse-move listeners, for a
//! scrolling box that follows a drag past its edge.
//!
//! The handle's layout comes from `Interactivity::clamp_scroll_position` and
//! `ScrollHandle::set_offset` in `elements/div.rs`. The listeners come from
//! `on_drag_move`'s wrapper, the one listener GPUI pushes that copies its
//! hitbox's bounds. x86-64 only, like [`super::selectable`].

use std::collections::HashMap;

use super::selectable::{
   accesses,
   allocations,
   holders,
};
use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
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
      modal::ListenerPush,
      vec_push::VecPush,
      x86_frame,
   },
};

const SOURCE: &str = "elements/div.rs";

/// Setters and pushes run this short.
const SHORT: usize = 0x100;

/// Where `Interactivity` keeps its listener `Vec`s.
const LISTENERS: std::ops::Range<isize> = 0x40..0x4000;

/// A `RefCell` borrow taken this many steps after the load of its `Rc`.
const BORROW_REACH: usize = 8;

/// `gpui::ScrollHandle`, an `Rc<RefCell<ScrollHandleState>>`, and where a
/// `Div` keeps one. Offsets into the handle count from its `Rc` allocation.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ScrollHandle {
   /// `fn() -> ScrollHandle`, the `Rc` pointer in the return register.
   pub new:           usize,
   /// `fn(&ScrollHandle, x: Pixels, y: Pixels)`, the point as two floats.
   pub set_offset:    usize,
   /// The `RefCell` borrow flag in each `Rc` allocation.
   pub borrow:        usize,
   /// `offset: Rc<RefCell<Point<Pixels>>>`, shared with the element's state.
   pub offset:        usize,
   /// The point in the `offset` allocation, `x` then `y`. GPUI keeps it in
   /// `-max_offset..=0`.
   pub point:         usize,
   /// `Bounds<Pixels>` of the box, `origin` then `size`, as last laid out.
   pub bounds:        usize,
   /// `Size<Pixels>` the box scrolls through.
   pub max_offset:    usize,
   /// `Interactivity::tracked_scroll_handle: Option<ScrollHandle>`.
   pub tracked:       usize,
   /// `Interactivity::scroll_offset: Option<Rc<RefCell<Point<Pixels>>>>`.
   pub scroll_offset: usize,
}

/// The mouse-move listeners a `Div` paints, and what they are called with:
/// `Fn(&self, &MouseMoveEvent, DispatchPhase, &Hitbox, &mut Window, &mut App)`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct MouseMove {
   /// `Interactivity` offset of the listener `Vec<Box<dyn Fn(..)>>`.
   pub listeners:      usize,
   /// How the listener `Vec` takes a boxed listener. Windows folds every
   /// boxed-listener `Vec`'s push into one.
   pub push:           ListenerPush,
   /// `MouseMoveEvent::position`, `x` then `y`.
   pub position:       usize,
   /// `MouseMoveEvent::pressed_button: Option<MouseButton>`, one byte.
   pub pressed_button: usize,
   /// `Some(MouseButton::Left)`, as Discord's own move listeners compare it.
   /// `None` where none compare it in place: ELF builds keep a `push` per
   /// codegen unit, so their listeners are not all reachable from this one.
   pub left:           Option<u8>,
   /// `Hitbox::bounds`, `origin` then `size`.
   pub hitbox_bounds:  usize,
}

fn arg(ix: &Index<'_>, index: usize) -> Found<Reg> {
   ix.isa
      .arg(index)
      .ok_or_else(|| format!("no argument register {index}"))
}

fn x86(ix: &Index<'_>) -> Found<()> {
   if matches!(ix.isa, Isa::X86_64 { .. }) {
      Ok(())
   } else {
      Err("scrolling reads x86-64 copies only".to_owned())
   }
}

pub fn scroll_handle(ix: &Index<'_>) -> Found<ScrollHandle> {
   x86(ix)?;
   let source = ix.source(SOURCE);
   let clamps = source
      .iter()
      .filter_map(|func| clamp_layout(ix, func))
      .collect::<Vec<Clamp>>();
   let [clamp] = clamps[..] else {
      return Err(format!(
         "clamp_scroll_position matched {} times",
         clamps.len()
      ));
   };
   let setters = source
      .iter()
      .filter(|func| func.size() <= SHORT)
      .filter_map(|func| setter_layout(ix, func, clamp.borrow).map(|found| (func.start, found)))
      .collect::<Vec<(usize, (usize, usize))>>();
   let [(set_offset, (offset, point))] = setters[..] else {
      return Err(format!(
         "ScrollHandle::set_offset matched {} times",
         setters.len()
      ));
   };
   let new = handle_new(ix, offset)?;
   Ok(ScrollHandle {
      new,
      set_offset,
      borrow: clamp.borrow,
      offset,
      point,
      bounds: clamp.bounds,
      max_offset: clamp.max_offset,
      tracked: clamp.tracked,
      scroll_offset: clamp.scroll_offset,
   })
}

#[derive(Clone, Copy)]
struct Clamp {
   tracked:       usize,
   scroll_offset: usize,
   borrow:        usize,
   bounds:        usize,
   max_offset:    usize,
}

/// `Interactivity::clamp_scroll_position(&self, bounds, style, window, cx)`:
/// it loads `self.scroll_offset`, then borrows `self.tracked_scroll_handle`
/// mutably, and writes the box's bounds (16 bytes) and the scroll range (8
/// bytes) into the handle.
fn clamp_layout(ix: &Index<'_>, func: &Func<'_>) -> Option<Clamp> {
   let this = ix.isa.arg(0)?;
   let steps = func.steps();
   let masks = holders(ix.isa, &steps, this);
   let loads = steps
      .iter()
      .zip(&masks)
      .enumerate()
      .filter_map(|(at, (step, mask))| {
         match step.op {
            Op::Load {
               reg,
               base,
               offset,
               size: 8,
            } if mask & 1 << base != 0 && LISTENERS.contains(&offset) => Some((at, reg, offset)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (handle_at, handle, tracked, borrow) = loads.iter().find_map(|&(at, reg, offset)| {
      borrows_mut(&steps[at + 1..steps.len().min(at + 1 + BORROW_REACH)], reg)
         .map(|flag| (at, reg, offset, flag))
   })?;
   let scroll_offset = loads
      .iter()
      .find(|&&(at, _, offset)| at < handle_at && offset != tracked)?
      .2;
   let writes = biased_writes(ix, &steps[handle_at..], handle);
   let sized = |size: usize| {
      let found = writes
         .iter()
         .filter(|&&(at, len)| len == size && at != borrow)
         .map(|&(at, _)| at)
         .collect::<Vec<isize>>();
      match found[..] {
         [only] => usize::try_from(only).ok(),
         _ => None,
      }
   };
   Some(Clamp {
      tracked:       usize::try_from(tracked).ok()?,
      scroll_offset: usize::try_from(scroll_offset).ok()?,
      borrow:        usize::try_from(borrow).ok()?,
      bounds:        sized(16)?,
      max_offset:    sized(8)?,
   })
}

/// The borrow flag of `RefCell::borrow_mut` on what `reg` points at: `cmp
/// qword [reg + flag], 0`, then `-1` stored there.
fn borrows_mut(steps: &[Step], reg: Reg) -> Option<isize> {
   steps.iter().enumerate().find_map(|(at, step)| {
      let Op::CmpMem {
         base,
         offset,
         size: 8,
         value: 0,
      } = step.op
      else {
         return None;
      };
      (base == reg
         && steps[at + 1..].iter().any(|next| {
            next.op
               == Op::Store {
                  value: Value::Imm(u64::MAX),
                  base: reg,
                  offset,
                  size: 8,
               }
         }))
      .then_some(offset)
   })
}

/// `(offset, size)` of each write through `base` or a register set from it
/// plus a constant, as offsets from `base`.
///
/// A register or stack slot keeps such a value until another one replaces
/// it: a branch that clears it to null can come before the writes in address
/// order. ELF builds spill the field's address and reload it.
fn biased_writes(ix: &Index<'_>, steps: &[Step], base: Reg) -> Vec<(isize, usize)> {
   let mut bias = HashMap::from([(base, 0_isize)]);
   let mut spills = HashMap::<(Reg, isize), isize>::new();
   let mut writes = Vec::new();
   let mut half = None;
   for step in steps {
      let here = accesses(ix, step)
         .into_iter()
         .filter_map(|access| {
            let at = bias.get(&access.base)?;
            access.write.then_some((at + access.offset, access.size))
         })
         .collect::<Vec<(isize, usize)>>();
      // macOS copies 16 bytes as two 8-byte stores in a row.
      match (half, &here[..]) {
         (Some(low), &[(high, 8)]) if high == low + 8 => {
            writes.pop();
            writes.push((low, 16));
            half = None;
         },
         (_, &[(at, 8)]) => {
            writes.push((at, 8));
            half = Some(at);
         },
         _ => {
            writes.extend(here);
            half = None;
         },
      }
      match step.op {
         Op::Offset {
            reg,
            base: from,
            offset,
         } if reg != from => {
            if let Some(&at) = bias.get(&from) {
               bias.insert(reg, at + offset);
            }
         },
         Op::Move { dst, src } => {
            if let Some(&at) = bias.get(&src) {
               bias.insert(dst, at);
            }
         },
         Op::Store {
            value: Value::Reg(value),
            base: slot,
            offset,
            size: 8,
         } if slot == ix.isa.sp() => {
            if let Some(&at) = bias.get(&value) {
               spills.insert((slot, offset), at);
            }
         },
         Op::Load {
            reg,
            base: slot,
            offset,
            size: 8,
         } => {
            if let Some(&at) = spills.get(&(slot, offset)) {
               bias.insert(reg, at);
            }
         },
         _ => {},
      }
   }
   writes.sort_unstable();
   writes.dedup();
   writes
}

/// `ScrollHandle::set_offset(&self, point)`: loads the handle's `Rc`, then
/// its `offset` `Rc`, checks that one is not borrowed and writes the two
/// floats.
/// `(offset, point)`.
fn setter_layout(ix: &Index<'_>, func: &Func<'_>, borrow: usize) -> Option<(usize, usize)> {
   let this = ix.isa.arg(0)?;
   let borrow = isize::try_from(borrow).ok()?;
   let steps = func.steps();
   let masks = holders(ix.isa, &steps, this);
   let handle = steps.iter().zip(&masks).find_map(|(step, mask)| {
      match step.op {
         Op::Load {
            reg,
            base,
            offset: 0,
            size: 8,
         } if mask & 1 << base != 0 => Some(reg),
         _ => None,
      }
   })?;
   let (at, cell, field) = steps.iter().enumerate().find_map(|(at, step)| {
      match step.op {
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } if base == handle && offset > borrow => Some((at, reg, offset)),
         _ => None,
      }
   })?;
   let tail = &steps[at + 1..];
   // The write needs no other borrow, so the flag is only tested.
   let unborrowed = Op::CmpMem {
      base:   cell,
      offset: borrow,
      size:   8,
      value:  0,
   };
   if !tail
      .iter()
      .take(BORROW_REACH)
      .any(|step| step.op == unborrowed)
   {
      return None;
   }
   let floats = biased_writes(ix, tail, cell)
      .into_iter()
      .filter(|&(at, size)| size == 4 && at != borrow)
      .map(|(at, _)| at)
      .collect::<Vec<isize>>();
   let [x, y] = floats[..] else {
      return None;
   };
   (y == x + 4).then_some((usize::try_from(field).ok()?, usize::try_from(x).ok()?))
}

/// `ScrollHandle::new`: a short function of no arguments that opens with an
/// allocation of alignment 8, makes three, stores one into another at the
/// `offset` field, and writes a strong count of 1.
fn handle_new(ix: &Index<'_>, offset: usize) -> Found<usize> {
   const HEAD: usize = 12;
   let offset = isize::try_from(offset).map_err(|err| err.to_string())?;
   let align = arg(ix, 1)?;
   let found = ix
      .heads(HEAD, |head| {
         head
            .iter()
            .any(|step| matches!(step.op, Op::Imm { reg, value: 8 } if reg == align))
      })
      .filter(|func| func.size() <= SHORT * 4 && allocations(ix, func) >= 3)
      .filter(|func| {
         let steps = func.steps();
         // macOS x86-64 101557 has a lookalike filling its handles from statics.
         if reads_args(ix, &steps) || steps.iter().any(|step| matches!(step.op, Op::Global { .. })) {
            return false;
         }
         let stores = |want: fn(&Op, isize) -> bool| steps.iter().any(|step| want(&step.op, offset));
         stores(|op, field| {
            matches!(op, Op::Store { value: Value::Reg(_), offset, size: 8, .. } if *offset == field)
         }) && stores(|op, _| {
            matches!(op, Op::Store { value: Value::Imm(1), offset: 0, size: 8, .. })
         })
      })
      .iter()
      .map(|func| func.start)
      .collect::<Vec<usize>>();
   crate::one("ScrollHandle::new", &found)
}

/// Whether `steps` read an argument register before their first call.
fn reads_args(ix: &Index<'_>, steps: &[Step]) -> bool {
   let args = (0..4)
      .filter_map(|index| ix.isa.arg(index))
      .collect::<Vec<Reg>>();
   steps
      .iter()
      .take_while(|step| !matches!(step.op, Op::Call(_)))
      .any(|step| {
         match step.op {
            Op::Move { src, .. } => args.contains(&src),
            Op::Load { base, .. } | Op::Offset { base, .. } => args.contains(&base),
            Op::Store { value, base, .. } => {
               args.contains(&base) || matches!(value, Value::Reg(reg) if args.contains(&reg))
            },
            _ => false,
         }
      })
}

/// One push of a listener into an `Interactivity` `Vec`: `vec = this +
/// listeners; push(vec, data, vtable)`, in a function of its own when the
/// listener captures nothing.
#[derive(Clone, Copy)]
struct Pushed {
   push:      usize,
   listeners: isize,
   wrapper:   usize,
   /// Whether `push` is the `grow_one` of a push inlined into its caller.
   inline:    bool,
}

/// The listener pushes in functions of their own: `this + listeners` and the
/// vtable set up before the jump to `push(vec, data, vtable)`.
fn head_pushes(ix: &Index<'_>) -> Found<Vec<Pushed>> {
   // `add`, `lea`, `push 1; pop` and the jump on ELF builds, after macOS's
   // `push rbp; mov rbp, rsp`.
   const HEAD: usize = 8;
   const CALL_SLOT: usize = 5;
   let (vec, vtable) = (arg(ix, 0)?, arg(ix, 2)?);
   let width = ix.image.pointer_width;
   let opens = |step: &Step| {
      matches!(step.op, Op::Offset { reg, base, offset }
         if reg == vec && base == vec && LISTENERS.contains(&offset))
   };
   Ok(ix
      .heads(HEAD, |head| {
         head[x86_frame(ix, head)..].iter().take(2).any(opens)
      })
      .into_iter()
      .filter_map(|func| {
         let head = func.head(HEAD);
         let listeners = head.iter().find_map(|step| {
            match step.op {
               Op::Offset { reg, base, offset } if reg == vec && base == vec => Some(offset),
               _ => None,
            }
         })?;
         let table = head.iter().find_map(|step| {
            match step.op {
               Op::Addr { reg, target } if reg == vtable => Some(target),
               _ => None,
            }
         })?;
         let push = head.iter().find_map(|step| {
            match step.op {
               Op::Jump(target) | Op::Call(target) => Some(target),
               _ => None,
            }
         })?;
         let wrapper = ix
            .image
            .read_usize(table + CALL_SLOT * width)
            .filter(|&wrapper| ix.image.is_code(wrapper))?;
         Some(Pushed {
            push,
            listeners,
            wrapper,
            inline: false,
         })
      })
      .collect())
}

pub fn mouse_move(ix: &Index<'_>) -> Found<MouseMove> {
   x86(ix)?;
   let pushes = head_pushes(ix)?;
   let drags_of = |pushes: &[Pushed]| {
      let mut drags = pushes
         .iter()
         .filter_map(|found| {
            let wrapper = ix.func(found.wrapper).ok()?;
            drag_wrapper(ix, &wrapper).map(|layout| (found.listeners, layout))
         })
         .collect::<Vec<(isize, (usize, usize, usize))>>();
      drags.sort_unstable();
      drags.dedup();
      drags
   };
   let mut drags = drags_of(&pushes);
   let pushes = if drags.is_empty() {
      let inline = inline_pushes(ix);
      drags = drags_of(&inline);
      inline
   } else {
      pushes
   };
   let [(listeners, (hitbox_bounds, position, pressed_button))] = drags[..] else {
      return Err(format!("on_drag_move wrappers disagree: {drags:x?}"));
   };
   // ELF builds keep a `push` per `Vec` element type, and Windows a few
   // identical copies, so take the move listeners' most common.
   let mut counts = HashMap::<usize, usize>::new();
   for found in pushes.iter().filter(|found| found.listeners == listeners) {
      *counts.entry(found.push).or_default() += 1;
   }
   let push = counts
      .into_iter()
      .max_by_key(|&(push, count)| (count, std::cmp::Reverse(push)))
      .map(|(push, _)| push)
      .ok_or("no mouse-move listener push")?;
   let mut wrappers = pushed_wrappers(ix, push, listeners);
   wrappers.extend(
      pushes
         .iter()
         .filter(|found| found.listeners == listeners)
         .map(|found| found.wrapper),
   );
   wrappers.sort_unstable();
   wrappers.dedup();
   let inline = pushes.iter().any(|found| found.inline);
   let mut left = left_button(ix, &wrappers, pressed_button)?;
   if left.is_none() && !inline {
      // Intel macOS keeps a `push` copy per crate, and the drag wrappers
      // pushed through this one never compare the button themselves.
      let mut copied = push_copies(ix, push)
         .into_iter()
         .flat_map(|copy| pushed_wrappers(ix, copy, listeners))
         .collect::<Vec<usize>>();
      copied.sort_unstable();
      copied.dedup();
      left = left_button(ix, &copied, pressed_button)?;
   }
   Ok(MouseMove {
      listeners: usize::try_from(listeners).map_err(|err| err.to_string())?,
      push: if inline {
         ListenerPush::Grow(push)
      } else {
         ListenerPush::Call(push)
      },
      position,
      pressed_button,
      left,
      hitbox_bounds,
   })
}

/// The listener pushes 2.0.101557 inlines: `grow_one(this + listeners)` of a
/// `Vec<Box<dyn ..>>` when full, after loading the listener's vtable.
fn inline_pushes(ix: &Index<'_>) -> Vec<Pushed> {
   const CALL_SLOT: usize = 5;
   const REACH: usize = 40;
   let (Some(raw), Some(cap)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Vec::new();
   };
   let width = ix.image.pointer_width;
   let grows = ix
      .heads(6, |head| {
         head.iter().any(|step| {
            matches!(step.op, Op::Load { reg, base, offset: 0, size: 8 }
               if reg == cap && base == raw)
         })
      })
      .iter()
      .map(|func| func.start)
      .filter(|&grow| VecPush::decode(ix, grow) == Ok(VecPush::Inline { grow, size: 0x10 }))
      .collect::<Vec<_>>();
   let mut found = Vec::new();
   for &grow in &grows {
      let Ok(func) = ix.func(grow) else { continue };
      for parent in func.callers().iter() {
         let steps = parent.steps();
         for (at, step) in steps.iter().enumerate() {
            if step.op != Op::Call(grow) {
               continue;
            }
            let before = &steps[at.saturating_sub(REACH)..at];
            let listeners = before.iter().rev().take(3).find_map(|prev| {
               match prev.op {
                  Op::Offset { reg, offset, .. } if reg == raw && LISTENERS.contains(&offset) => {
                     Some(offset)
                  },
                  _ => None,
               }
            });
            let wrapper = before.iter().rev().find_map(|prev| {
               match prev.op {
                  Op::Addr { target, .. } => ix.image.read_usize(target + CALL_SLOT * width),
                  _ => None,
               }
            });
            if let (Some(listeners), Some(wrapper)) = (listeners, wrapper)
               && ix.image.is_code(wrapper)
            {
               found.push(Pushed {
                  push: grow,
                  listeners,
                  wrapper,
                  inline: true,
               });
            }
         }
      }
   }
   found
}

/// `on_drag_move`'s wrapper builds a `DragMoveEvent` from a copy of the event
/// and `hitbox.bounds`: `(hitbox_bounds, position, pressed_button)`.
///
/// The event's one-byte read is the button, and the position its lowest field
/// read as floats, here or in a short callee given the event.
fn drag_wrapper(ix: &Index<'_>, wrapper: &Func<'_>) -> Option<(usize, usize, usize)> {
   const GETTER: usize = 0x20;
   let (event, hitbox, first) = (ix.isa.arg(1)?, ix.isa.arg(3)?, ix.isa.arg(0)?);
   let steps = wrapper.steps();
   let hitboxes = holders(ix.isa, &steps, hitbox);
   let events = holders(ix.isa, &steps, event);
   let mut bounds = Vec::new();
   let mut bytes = Vec::new();
   let mut floats = Vec::new();
   // macOS reads the 16 bytes as two 8-byte loads in a row.
   let mut half = None;
   for ((step, hitboxes), events) in steps.iter().zip(hitboxes).zip(events) {
      let low = half.take();
      for access in accesses(ix, step)
         .into_iter()
         .filter(|access| !access.write)
      {
         let Ok(at) = usize::try_from(access.offset) else {
            continue;
         };
         let hitbox = hitboxes & 1 << access.base != 0;
         if hitbox && access.size == 16 {
            bounds.push(at);
         } else if hitbox && access.size == 8 {
            match low {
               Some(low) if low + 8 == at => bounds.push(low),
               _ => half = Some(at),
            }
         } else if events & 1 << access.base != 0 {
            match access.size {
               1 => bytes.push(at),
               4 | 8 => floats.push(at),
               _ => {},
            }
         }
      }
      if let Op::Call(callee) = step.op
         && events & 1 << first != 0
         && let Ok(getter) = ix.func(callee)
         && getter.size() <= GETTER
      {
         floats.extend(getter.steps().iter().flat_map(|inner| {
            accesses(ix, inner)
               .into_iter()
               .filter(|access| !access.write && access.base == first && access.size == 4)
               .filter_map(|access| usize::try_from(access.offset).ok())
         }));
      }
   }
   bounds.sort_unstable();
   bounds.dedup();
   let (&[hitbox_bounds], Some(&pressed_button)) = (bounds.as_slice(), bytes.first()) else {
      return None;
   };
   let position = floats.into_iter().filter(|&at| at < pressed_button).min()?;
   Some((hitbox_bounds, position, pressed_button))
}

/// The listeners pushed into `this + listeners` at each call of `push`: the
/// vector's address is set last before the call and the vtable is a constant.
fn pushed_wrappers(ix: &Index<'_>, push: usize, listeners: isize) -> Vec<usize> {
   const CALL_SLOT: usize = 5;
   const REACH: usize = 12;
   let (Some(vec), Some(vtable)) = (ix.isa.arg(0), ix.isa.arg(2)) else {
      return Vec::new();
   };
   let width = ix.image.pointer_width;
   let Ok(target) = ix.func(push) else {
      return Vec::new();
   };
   let mut found = Vec::new();
   for parent in target.callers().iter() {
      let steps = parent.steps();
      flow::walk(ix.isa, &steps, |at, step, regs| {
         if !matches!(step.op, Op::Call(callee) | Op::Jump(callee) if callee == push) {
            return;
         }
         let Val::Addr(table) = regs[usize::from(vtable)] else {
            return;
         };
         // A zero-sized listener's box allocation can sit between the
         // vector's address and the call, leaving `vec` a copy of it.
         let mut held = vec;
         let field = steps[at.saturating_sub(REACH)..at]
            .iter()
            .rev()
            .find_map(|prev| {
               match prev.op {
                  Op::Offset { reg, offset, .. } if reg == held => Some(offset),
                  Op::Move { dst, src } if dst == held => {
                     held = src;
                     None
                  },
                  _ if prev.writes & 1 << held != 0 => Some(isize::MIN),
                  _ => None,
               }
            });
         if field == Some(listeners)
            && let Some(wrapper) = ix
               .image
               .read_usize(table + CALL_SLOT * width)
               .filter(|&wrapper| ix.image.is_code(wrapper))
         {
            found.push(wrapper);
         }
      });
   }
   found
}

/// Functions as long as `push` making the same calls, its identical copies,
/// found through the growth routine it calls first.
fn push_copies(ix: &Index<'_>, push: usize) -> Vec<usize> {
   let Ok(func) = ix.func(push) else {
      return Vec::new();
   };
   let calls = func.calls();
   let Some(grow) = calls.first().and_then(|&grow| ix.func(grow).ok()) else {
      return Vec::new();
   };
   grow
      .callers()
      .iter()
      .filter(|copy| copy.size() == func.size() && copy.calls() == calls)
      .map(|copy| copy.start)
      .collect()
}

/// The value move listeners compare `pressed_button` with most: Discord's drag
/// handlers only follow the left button.
fn left_button(ix: &Index<'_>, wrappers: &[usize], pressed_button: usize) -> Found<Option<u8>> {
   let event = arg(ix, 1)?;
   let button = isize::try_from(pressed_button).map_err(|err| err.to_string())?;
   let mut counts = HashMap::<u64, usize>::new();
   for &wrapper in wrappers {
      let Ok(wrapper) = ix.func(wrapper) else {
         continue;
      };
      let steps = wrapper.steps();
      let events = holders(ix.isa, &steps, event);
      for (step, events) in steps.iter().zip(events) {
         // 0xFF is `None`: a listener that only checks some button is down
         // compares with it before matching the button another way.
         if let Op::CmpMem {
            base,
            offset,
            size: 1,
            value,
         } = step.op
            && offset == button
            && value != 0xFF
            && events & 1 << base != 0
         {
            *counts.entry(value).or_default() += 1;
         }
      }
   }
   let mut ranked = counts
      .into_iter()
      .map(|(value, count)| (count, value))
      .collect::<Vec<(usize, u64)>>();
   ranked.sort_unstable_by(|a, b| b.cmp(a));
   let value = match ranked[..] {
      [] => return Ok(None),
      [(_, value)] => value,
      [(top, value), (next, _), ..] if top > next => value,
      _ => return Err(format!("pressed_button comparisons: {ranked:x?}")),
   };
   u8::try_from(value).map(Some).map_err(|err| err.to_string())
}
