//! `MenuItem::Submenu`, which plugin message actions copy for their submenus.

#[cfg(desktop_locators)]
use std::collections::{
   HashMap,
   HashSet,
};

#[cfg(desktop_locators)] use phoenix_hook::image::Image;

use crate::{
   Found,
   index::{
      Index,
      Op,
      Reg,
      Step,
      Value,
      flow,
   },
};
#[cfg(desktop_locators)] use crate::locate::vec_push::VecPush;
#[cfg(desktop_locators)]
use crate::{
   index::{
      Func,
      flow::{
         Regs,
         Val,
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
      arg_offset,
      clears,
      copies,
      regs_of,
      seeded_steps,
   },
   one,
   only,
};

/// `MenuItem::Submenu`, from the constructor Discord's own submenus ("Create
/// Reminder", "Apps") go through.
#[derive(
   Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct SubmenuLayout {
   pub tag:        u64,
   /// The `Rc<dyn Fn() -> Vec<MenuItem>>` that builds the items on opening,
   /// its vtable in the next word.
   pub builder:    usize,
   /// A word the constructor sets to `kind_value` past the builder.
   pub kind:       usize,
   pub kind_value: u64,
   /// `MenuItemProps`, `props_size` bytes.
   pub props:      usize,
   pub props_size: usize,
}

/// Instructions a constructor runs before its last store: its frame, the
/// label's conversion, the props copy and the variant's words.
const HEAD: usize = 40;

/// Every copy of `MenuItem::submenu(label, builder)` copies the props it built
/// to `out + props`, then stores the tag at `out`, the builder's `Rc` and
/// vtable, and the kind word. On x86-64:
///
/// ```text
/// lea rdi, [rbx + props]; ..; mov ecx, props_size; rep movsb
/// mov qword ptr [rbx], tag
/// mov [rbx + builder], rax
/// lea rax, [rip + vtable]; mov [rbx + builder + 8], rax
/// mov qword ptr [rbx + kind], kind_value
/// ```
///
/// arm64 copies through an outlined stub that loads the length before its
/// `b memcpy`. Tags 0 and 1 share this shape, and only tag 1's builders take
/// no arguments past `self`, as Sunbird's do. Every copy of the layout whose
/// builders never read one must agree.
pub fn submenu(ix: &Index<'_>) -> Found<SubmenuLayout> {
   let sp = ix.isa.sp();
   let len = ix.isa.arg(2).ok_or("ISA has no arg2 register")?;
   let shapes = ix
      .heads(HEAD, |head| shape(head, sp, |_| Some(0)).is_some())
      .iter()
      .filter_map(|func| {
         shape(&func.head(HEAD), sp, |target| {
            // The length goes to memcpy's third argument.
            ix.outlined(target, 4)?.iter().find_map(|step| {
               match step.op {
                  Op::Imm { reg, value } if reg == len => Some(value),
                  _ => None,
               }
            })
         })
      })
      .collect::<Vec<_>>();
   let builders = shapes
      .into_iter()
      .filter_map(|(layout, vtable)| Some((layout, takes_context(ix, vtable)?)))
      .collect::<Vec<_>>();
   let contextual = builders
      .iter()
      .filter(|(_, context)| *context)
      .map(|(layout, _)| *layout)
      .collect::<Vec<_>>();
   let mut found = builders
      .into_iter()
      .map(|(layout, _)| layout)
      .filter(|layout| !contextual.contains(layout))
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   match found.as_slice() {
      [layout] => Ok(*layout),
      [] => Err("no MenuItem::submenu constructor".to_owned()),
      layouts => {
         Err(format!(
            "MenuItem::submenu constructors disagree: {layouts:x?}"
         ))
      },
   }
}

/// `Fn::call` in an `Rc<dyn Fn>` vtable.
const CALL: usize = 0x28;

/// Whether the builder whose vtable is `vtable` reads through an argument past
/// `self` (Discord's `Fn(&mut Window, &mut App)` builders), `None` when it is
/// no closure vtable.
fn takes_context(ix: &Index<'_>, vtable: usize) -> Option<bool> {
   let size = ix.image.read_usize(vtable + 8)?;
   let align = ix.image.read_usize(vtable + 16)?;
   let call = ix.image.read_usize(vtable + CALL)?;
   if size > 0x400 || !align.is_power_of_two() || align > 16 || !ix.image.is_code(call) {
      return None;
   }
   let steps = ix.func(call).ok()?.flat_steps();
   let this = usize::from(ix.isa.arg(0) == Some(ix.isa.sret()));
   Some((this + 1..=this + 2).any(|index| {
      ix.isa.arg(index).is_some_and(|reg| flow::dereferenced(ix.isa, &steps, reg).is_some())
   }))
}

/// What a store wrote, with constants loaded into a register first (arm64
/// stores them from one) followed through.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
   Imm(u64),
   Addr(usize),
   Other,
}

struct Stored {
   /// Its place in the head.
   step:   usize,
   base:   Reg,
   offset: isize,
   word:   Word,
}

/// `(step, base, offset)`: a field's address.
type Field = (usize, Reg, isize);

const fn imm(op: Op) -> Option<u64> {
   match op {
      Op::Imm { value, .. } => Some(value),
      _ => None,
   }
}

/// The head's 8-byte stores and field addresses.
fn trace(head: &[Step]) -> (Vec<Stored>, Vec<Field>) {
   let mut regs = [Word::Other; 32];
   let mut fields: Vec<Field> = Vec::new();
   let mut stores = Vec::new();
   for (index, step) in head.iter().enumerate() {
      let word = |value: Value| {
         match value {
            Value::Imm(imm) => Word::Imm(imm),
            Value::Reg(reg) => regs.get(usize::from(reg)).copied().unwrap_or(Word::Other),
         }
      };
      match step.op {
         Op::Store {
            value,
            base,
            offset,
            size: 8,
         } => {
            stores.push(Stored {
               step: index,
               base,
               offset,
               word: word(value),
            });
         },
         Op::StorePair {
            values,
            base,
            offset,
            size: 8,
         } => {
            for (at, reg) in [offset, offset + 8].into_iter().zip(values) {
               stores.push(Stored {
                  step: index,
                  base,
                  offset: at,
                  word: word(Value::Reg(reg)),
               });
            }
         },
         _ => {},
      }
      for (reg, slot) in regs.iter_mut().enumerate() {
         if step.writes & (1 << reg) != 0 {
            *slot = Word::Other;
         }
      }
      match step.op {
         Op::Imm { reg, value } => {
            if let Some(slot) = regs.get_mut(usize::from(reg)) {
               *slot = Word::Imm(value);
            }
         },
         Op::Addr { reg, target } => {
            if let Some(slot) = regs.get_mut(usize::from(reg)) {
               *slot = Word::Addr(target);
            }
         },
         Op::Offset { base, offset, .. } => fields.push((index, base, offset)),
         _ => {},
      }
   }
   (stores, fields)
}

/// The layout and the builder's vtable. `copied` reads the length an
/// outlined copy stub at its address loads.
fn shape(
   head: &[Step],
   sp: Reg,
   copied: impl Fn(usize) -> Option<u64>,
) -> Option<(SubmenuLayout, usize)> {
   let (stores, fields) = trace(head);
   let small = |word| matches!(word, Word::Imm(imm) if imm < 0x10);
   let at = |base, offset| {
      stores
         .iter()
         .find(|store| store.base == base && store.offset == offset)
         .map(|store| store.word)
   };
   let tag = stores
      .iter()
      .find(|store| store.offset == 0 && store.base != sp && small(store.word))?;
   let base = tag.base;
   let (builder, vtable) = stores.iter().find_map(|store| {
      match at(base, store.offset + 8) {
         Some(Word::Addr(vtable))
            if store.base == base && store.offset > 0 && store.word == Word::Other =>
         {
            Some((store, vtable))
         },
         _ => None,
      }
   })?;
   let kind = stores
      .iter()
      .find(|store| store.base == base && store.offset > builder.offset + 8 && small(store.word))?;
   // The props are copied in before the variant's words go on.
   let &(field, _, props) = fields.iter().find(|&&(step, field_base, offset)| {
      step < tag.step && field_base == base && offset > kind.offset
   })?;
   let size = head.get(field + 1..tag.step)?.iter().find_map(|step| {
      match step.op {
         Op::Call(target) | Op::Jump(target) => Some(copied(target)),
         op => imm(op).map(Some),
      }
   })?;
   let word = |word| {
      match word {
         Word::Imm(imm) => Some(imm),
         Word::Addr(_) | Word::Other => None,
      }
   };
   let layout = SubmenuLayout {
      tag:        word(tag.word)?,
      builder:    usize::try_from(builder.offset).ok()?,
      kind:       usize::try_from(kind.offset).ok()?,
      kind_value: word(kind.word)?,
      props:      usize::try_from(props).ok()?,
      props_size: usize::try_from(size?).ok()?,
   };
   Some((layout, vtable))
}

/// `MenuItem` and its `Action` variant.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct MenuLayout {
   pub size:         usize,
   /// `MenuItemProps` inside `MenuItem::Action`.
   pub props:        usize,
   pub props_size:   usize,
   pub action_tag:   u64,
   /// The click handler `Rc<dyn Fn>`, and the word before it Discord zeroes.
   pub on_click:     usize,
   pub on_click_tag: usize,
}

/// What `phoenix.ui.addMessageAction` needs from `MessageContextMenu`: the
/// builder, where its input holds the message and its ids, and the
/// `MenuItem` constructors its items are made with.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct MessageMenu {
   /// Takes the input by value and returns `Vec<MenuItem>` through its
   /// return slot.
   pub build_fn:               usize,
   /// The input field holding `&Message`.
   pub message:                usize,
   pub message_id_offset:      usize,
   pub channel_id_offset:      usize,
   /// `Message::channel_id`, which the builder's permission check reads.
   pub message_channel_offset: usize,
   /// `props_new(out, &SharedString, ..)`.
   pub props_new:              usize,
   /// `with_id(out, item, ptr, len)`.
   pub with_id:                usize,
   /// `with_icon(out, item, icon)`.
   pub with_icon:              usize,
   /// `with_color(out, item, color)`, which Discord calls with 2 (danger) on
   /// destructive actions.
   pub with_color:             Option<usize>,
   pub vec_push:               VecPush,
   /// `MenuItem::Separator`'s tag, from a push of an item that is only a tag.
   pub separator_tag:          Option<u64>,
   pub layout:                 MenuLayout,
}

/// The most common value occurring at least `least` times.
#[cfg(desktop_locators)]
fn most_common(values: impl IntoIterator<Item = usize>, least: usize) -> Option<usize> {
   let mut counts = HashMap::<usize, usize>::new();
   for value in values {
      *counts.entry(value).or_default() += 1;
   }
   counts
      .into_iter()
      .filter(|&(_, count)| count >= least)
      .max_by_key(|&(value, count)| (count, std::cmp::Reverse(value)))
      .map(|(value, _)| value)
}

/// What a register or a store's value holds as a constant, the zero register
/// included.
#[cfg(desktop_locators)]
fn constant(ix: &Index<'_>, regs: &Regs, value: Value) -> Option<u64> {
   match value {
      Value::Imm(imm) => Some(imm),
      Value::Reg(reg) if Some(reg) == ix.isa.zero() => Some(0),
      Value::Reg(reg) => {
         match regs[usize::from(reg)] {
            Val::Imm(imm) => Some(imm),
            _ => None,
         }
      },
   }
}

/// Each 8-byte word a step stores, as `(base, offset, value)`.
#[cfg(desktop_locators)]
fn stored_words(ix: &Index<'_>, step: &Step) -> Vec<(Reg, isize, Value)> {
   match step.op {
      Op::Store {
         value,
         base,
         offset,
         size: 8,
      } => vec![(base, offset, value)],
      Op::StorePair {
         values: [first, second],
         base,
         offset,
         size: 8,
      } => {
         vec![
            (base, offset, Value::Reg(first)),
            (base, offset + 8, Value::Reg(second)),
         ]
      },
      _ => {
         clears(ix, step)
            .filter(|&(.., size)| size == 8)
            .map_or_else(Vec::new, |(base, offset, _)| {
               vec![(base, offset, Value::Imm(0))]
            })
      },
   }
}

/// A `MenuItem::Action` constructor's core, `(props_new, layout)` with the
/// layout's size left 0.
///
/// It builds the props into a stack slot (`props_new`), copies them to `out +
/// props`, zeroes the word before the click handler, stores the handler's
/// `Rc` and vtable, and writes the variant's tag at `out`:
///
/// ```text
/// lea rdi, [out + props]; lea rsi, [props]; mov ecx, props_size; rep movsb
/// and qword ptr [out + on_click - 8], 0
/// mov [out + on_click], rc; lea rax, [vtable]; mov [out + on_click + 8], rax
/// mov qword ptr [out], tag
/// ```
///
/// arm64 copies through `memcpy`, stores the handler with `stp rc, vtable`
/// and the tag with `stp tag, xzr`, which zeroes the same word.
#[cfg(desktop_locators)]
fn action_core(ix: &Index<'_>, core: &Func<'_>) -> Option<(usize, MenuLayout)> {
   let slot = ix.isa.slot()?;
   let steps = seeded_steps(ix, core.flat_steps(), &[(slot, 0)]);
   let regs = regs_of(ix, &steps);
   let props_new = steps.iter().enumerate().find_map(|(at, step)| {
      match (step.op, regs[at][usize::from(slot)]) {
         (Op::Call(callee), value @ Val::Stack(_)) if arg_offset(value).is_none() => Some(callee),
         _ => None,
      }
   })?;
   let (props, props_size) = copies(ix, &steps, &regs).into_iter().find_map(|copy| {
      let props = arg_offset(copy.dest).filter(|&props| props > 0)?;
      Some((usize::try_from(props).ok()?, copy.len))
   })?;
   let mut words = Vec::new();
   for (at, step) in steps.iter().enumerate() {
      for (base, offset, value) in stored_words(ix, step) {
         if let Some(into) = arg_offset(regs[at][usize::from(base)]) {
            words.push((at, into + offset, value));
         }
      }
   }
   let word = |field: isize| words.iter().find(|&&(_, at, _)| at == field);
   let &(tag_at, _, tag) = word(0)?;
   let action_tag = constant(ix, &regs[tag_at], tag).filter(|&tag| tag < 0x10)?;
   let on_click = words.iter().find_map(|&(_, field, value)| {
      let Value::Reg(_) = value else {
         return None;
      };
      let &(vtable_at, _, vtable) = word(field + 8)?;
      let Value::Reg(vtable) = vtable else {
         return None;
      };
      let &(zero_at, _, zero) = word(field - 8)?;
      let handler = field >= 0x10
         && matches!(regs[vtable_at][usize::from(vtable)], Val::Addr(_))
         && constant(ix, &regs[zero_at], zero) == Some(0);
      handler.then_some(field)
   })?;
   let on_click = usize::try_from(on_click).ok()?;
   (on_click + 16 <= props).then_some((props_new, MenuLayout {
      size: 0,
      props,
      props_size,
      action_tag,
      on_click,
      on_click_tag: on_click - 8,
   }))
}

/// The tag of the payload-less `MenuItem` other menus push: the only word
/// stored into the item's stack slot right before the call. Every such push
/// must agree.
#[cfg(desktop_locators)]
fn separator_tag(ix: &Index<'_>, vec_push: &Func<'_>, layout: &MenuLayout) -> Option<u64> {
   const BEFORE: usize = 12;
   let item = ix.isa.arg(1)?;
   let mut tags = Vec::new();
   for caller in vec_push.flat_callers() {
      let steps = caller.flat_steps();
      for (at, step) in steps.iter().enumerate() {
         if step.op != Op::Call(vec_push.start) {
            continue;
         }
         let window = &steps[at.saturating_sub(BEFORE)..=at];
         let regs = regs_of(ix, window);
         let Some(Val::Stack(slot)) = regs.last().map(|regs| regs[usize::from(item)]) else {
            continue;
         };
         let size = isize::try_from(layout.size).unwrap_or(isize::MAX);
         let stores = window
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
               let (base, offset, size_of, value) = match step.op {
                  Op::Store {
                     value,
                     base,
                     offset,
                     size,
                  } => (base, offset, size, value),
                  Op::StorePair {
                     values: [first, _],
                     base,
                     offset,
                     size,
                  } => (base, offset, size * 2, Value::Reg(first)),
                  _ => return None,
               };
               let Val::Stack(from) = regs[index][usize::from(base)] else {
                  return None;
               };
               let field = from + offset - slot;
               (0..size)
                  .contains(&field)
                  .then_some((index, field, size_of, value))
            })
            .collect::<Vec<_>>();
         if let [(index, 0, 8, value)] = stores[..]
            && let Some(tag) = constant(ix, &regs[index], value)
            && tag < 0x10
            && tag != layout.action_tag
         {
            tags.push(tag);
         }
      }
   }
   tags.sort_unstable();
   tags.dedup();
   match tags[..] {
      [tag] => Some(tag),
      _ => None,
   }
}

/// [`MessageMenu`], from the one builder that loads the bare
/// `MessageContextMenu` name.
///
/// - The builder clones the message out of its input (`&input.message` into the
///   first argument, then a call), and reads the input's channel and message
///   ids as adjacent words.
/// - A permission check the clone is passed to looks the channel up by
///   `&message.channel_id` in its second argument (100825 moved it a call
///   deeper and well past the name).
/// - Its items are built `label -> MenuItem::new::<F> -> with_id(ptr, len) ->
///   [with_icon(icon)] -> [with_color(2)] -> push`, and each
///   `MenuItem::new::<F>` reaches an `Action` core a few small calls down.
#[cfg(desktop_locators)]
pub fn message_context_menu(ix: &Index<'_>) -> Found<MessageMenu> {
   let sites = ix
      .text(b"MessageContextMenu")
      .into_iter()
      .flat_map(|hit| ix.loads_of(hit..hit + 1))
      .map(|(site, _)| site)
      .collect::<Vec<_>>();
   let mut builders = sites
      .iter()
      .filter_map(|&site| ix.function(site))
      .map(|func| func.start)
      .collect::<Vec<_>>();
   builders.sort_unstable();
   builders.dedup();
   // 2.0.3 also loads the name from enum name tables, whose functions decode
   // no menu, so the builder is the one candidate that decodes.
   let menus = builders
      .iter()
      .filter_map(|&build| menu_from(ix, ix.func(build).ok()?).ok())
      .collect::<Vec<_>>();
   match <[MessageMenu; 1]>::try_from(menus) {
      Ok([menu]) => Ok(menu),
      Err(menus) if menus.is_empty() => {
         // The builder is the biggest loader, so its error is the one to tell.
         let biggest = builders
            .iter()
            .filter_map(|&build| ix.func(build).ok())
            .max_by_key(Func::size)
            .ok_or("MessageContextMenu builder not found")?;
         menu_from(ix, biggest)
      },
      Err(menus) => {
         Err(format!(
            "{} MessageContextMenu builders decode",
            menus.len()
         ))
      },
   }
}

#[cfg(desktop_locators)]
#[expect(clippy::too_many_lines, reason = "one pass per located part")]
fn menu_from(ix: &Index<'_>, build: Func<'_>) -> Found<MessageMenu> {
   const HEAD: usize = 64;
   const SMALL: usize = 0x400;
   const DEPTH: usize = 3;
   let input = ix.isa.slot_arg(0).ok_or("ISA has no input register")?;
   let (Some(first), Some(second)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Err("ISA has no argument registers".to_owned());
   };
   let (Some(value), Some(len)) = (ix.isa.slot_arg(1), ix.isa.slot_arg(2)) else {
      return Err("ISA has no setter argument registers".to_owned());
   };
   // The message's address goes to the clone after its return slot, which
   // arm64 passes in `x8`.
   let by_ref = if ix.isa.arg(0) == Some(ix.isa.sret()) {
      second
   } else {
      first
   };
   let steps = build.flat_steps();

   let head = &steps[..steps.len().min(HEAD)];
   let mut message = None;
   let mut cloned = None;
   // From build 101557 the field holds the message's address, which the
   // builder clones into a slot of its own.
   let mut into_slot = false;
   let mut loaded = Vec::new();
   let mut index = 0;
   flow::follow(ix.isa, head, input, |step, holds| {
      let at = index;
      index += 1;
      let fields = 0x20..0x400;
      let by_address = matches!(step.op, Op::Load { .. });
      match step.op {
         Op::Offset { reg, base, offset }
         | Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } if reg == (if by_address { by_ref } else { first })
            && holds(base)
            && fields.contains(&offset)
            && message.is_none() =>
         {
            cloned = head[at + 1..]
               .iter()
               .take(3)
               .position(flow::calls)
               .map(|call| at + 1 + call);
            message = cloned.map(|_| offset);
            into_slot = by_address;
         },
         Op::Load {
            base,
            offset,
            size: 8,
            ..
         } if holds(base) && fields.contains(&offset) => loaded.push(offset),
         Op::LoadPair {
            base,
            offset,
            size: 8,
            ..
         } if holds(base) && fields.contains(&offset) => loaded.extend([offset, offset + 8]),
         _ => {},
      }
   });
   let message = message.ok_or("MessageContextMenu message field not found")?;
   let channel_id_offset = loaded
      .iter()
      .find_map(|&offset| {
         loaded
            .iter()
            .find(|&&other| other.abs_diff(offset) == 8)
            .map(|&other| other.min(offset))
      })
      .ok_or("MessageContextMenu id loads not found")?;

   let cloned = cloned.ok_or("MessageContextMenu message clone not found")?;
   let regs = regs_of(ix, &steps);
   let (from, holder) = if into_slot {
      moved_clone(ix, &steps, &regs, cloned)
         .ok_or("MessageContextMenu message clone's copy not found")?
   } else {
      (cloned + 1, ix.isa.ret())
   };
   let message_channel_offset = message_channel_offset(ix, &steps[from..], holder)
      .ok_or("MessageContextMenu channel_id offset not found")?;

   let calls = call_steps(&steps);
   let id_calls = calls.iter().filter_map(|&(at, callee)| {
      let named = matches!(regs[at][usize::from(value)], Val::Addr(_))
         && matches!(regs[at][usize::from(len)], Val::Imm(1..64));
      named.then_some(callee)
   });
   let with_id = most_common(id_calls, 3).ok_or("MenuItem::with_id not found")?;
   // `with_icon` keeps the icon as a `u16` first thing, from build 101557
   // after picking the item variant's slot for it, 17 steps in on macOS
   // x86-64 behind its frame pointer.
   let stores_icon = |callee: usize| {
      ix.func(callee).is_ok_and(|func| {
         func.flat_steps().iter().take(24).any(|step| {
            matches!(step.op, Op::Store {
               value: Value::Reg(stored),
               size: 2,
               ..
            } if stored == value)
         })
      })
   };
   let icon_calls = calls.iter().filter_map(|&(at, callee)| {
      matches!(regs[at][usize::from(value)], Val::Imm(_)).then_some(callee)
   });
   let mut icon_targets = icon_calls.collect::<Vec<_>>();
   icon_targets.retain(|&callee| stores_icon(callee));
   let with_icon = most_common(icon_targets, 2).ok_or("MenuItem::with_icon not found")?;
   let after_icon = calls
      .windows(2)
      .filter_map(|pair| (pair[0].1 == with_icon).then_some(pair[1].1));
   let pushed = most_common(after_icon, 3).ok_or("Vec<MenuItem>::push not found")?;
   let vec_push = VecPush::decode(ix, pushed)?;
   let size = vec_push.size();

   let with_color = with_color(ix, &build, &calls, &regs, [with_icon, with_id, pushed], value);

   let mut decoded = Vec::new();
   let mut seen = HashSet::new();
   let mut frontier = calls.iter().map(|&(_, callee)| callee).collect::<Vec<_>>();
   for _ in 0..DEPTH {
      let mut next = Vec::new();
      for callee in frontier {
         let Some(func) = ix
            .func(callee)
            .ok()
            .filter(|func| func.size() <= SMALL && seen.insert(func.start))
         else {
            continue;
         };
         match action_core(ix, &func) {
            Some(core) => decoded.push(core),
            None => next.extend(func.calls()),
         }
      }
      frontier = next;
   }
   // A constructor of another shape may decode too, so most must agree.
   let key = |(props_new, core): &(usize, MenuLayout)| {
      (
         *props_new,
         core.props,
         core.props_size,
         core.action_tag,
         core.on_click,
      )
   };
   let mut votes = HashMap::<_, usize>::new();
   for found in &decoded {
      *votes.entry(key(found)).or_default() += 1;
   }
   let winner = votes
      .iter()
      .max_by_key(|&(_, &count)| count)
      .filter(|&(_, &count)| count >= 2 && 2 * count > decoded.len())
      .map(|(&winner, _)| winner)
      .ok_or_else(|| {
         format!(
            "{} MenuItem::new cores decode, no majority agrees",
            decoded.len()
         )
      })?;
   let &(props_new, core) = decoded
      .iter()
      .find(|found| key(found) == winner)
      .ok_or("no MenuItem::new core won")?;
   let layout = MenuLayout { size, ..core };
   let overflows = layout
      .props
      .checked_add(layout.props_size)
      .is_none_or(|end| end > layout.size);
   if overflows || layout.size > layout::SCRATCH_CAP {
      return Err(format!("MenuItem layout doesn't fit: {layout:x?}"));
   }
   Abi::plain(&[Ptr, Ptr, Scalar, Scalar]).check(ix, "MenuItem props", props_new)?;
   Abi::plain(&[Ptr, Ptr, Ptr, Scalar]).check(ix, "MenuItem::with_id", with_id)?;
   Abi::plain(&[Ptr, Ptr, Scalar]).check(ix, "MenuItem::with_icon", with_icon)?;
   if let Some(func) = with_color {
      Abi::plain(&[Ptr, Ptr, Scalar]).check(ix, "MenuItem::with_color", func)?;
   }
   Ok(MessageMenu {
      build_fn: build.start,
      message: usize::try_from(message).map_err(|err| err.to_string())?,
      message_id_offset: usize::try_from(channel_id_offset + 8).map_err(|err| err.to_string())?,
      channel_id_offset: usize::try_from(channel_id_offset).map_err(|err| err.to_string())?,
      message_channel_offset: usize::try_from(message_channel_offset)
         .map_err(|err| err.to_string())?,
      props_new,
      with_id,
      with_icon,
      with_color,
      vec_push,
      separator_tag: match vec_push {
         VecPush::Function { push, .. } => separator_tag(ix, &ix.func(push)?, &layout),
         VecPush::Inline { .. } => None,
      },
      layout,
   })
}

/// `MenuItem::with_color`, the small setter called with 2 (danger) within
/// two calls after `with_icon`, and with nothing else. Up to 2.0.2 the builder
/// calls it right before the push; 2.0.100825 builds the message's own
/// actions (Delete Message among them) in a helper the builder calls, and
/// runs another setter between the two there.
#[cfg(desktop_locators)]
fn with_color(
   ix: &Index<'_>,
   build: &Func<'_>,
   calls: &[(usize, usize)],
   regs: &[Regs],
   [with_icon, with_id, vec_push]: [usize; 3],
   value: Reg,
) -> Option<usize> {
   // The 2.0.2 setter is 33 bytes, a wrapper around the store.
   const SETTER: usize = 0x80;
   const AFTER: usize = 2;
   let mut setters = HashMap::<usize, bool>::new();
   let mut scan = |calls: &[(usize, usize)], regs: &[Regs]| {
      for (index, &(_, callee)) in calls.iter().enumerate() {
         if callee != with_icon {
            continue;
         }
         for &(at, setter) in calls.iter().skip(index + 1).take(AFTER) {
            if [with_icon, with_id, vec_push].contains(&setter) {
               break;
            }
            if !ix.func(setter).is_ok_and(|func| func.size() <= SETTER) {
               continue;
            }
            let danger = regs[at][usize::from(value)] == Val::Imm(2);
            *setters.entry(setter).or_insert(true) &= danger;
         }
      }
   };
   scan(calls, regs);
   let mut helpers = calls
      .iter()
      .map(|&(_, callee)| callee)
      .filter(|&callee| callee != build.start)
      .collect::<Vec<_>>();
   helpers.sort_unstable();
   helpers.dedup();
   for helper in helpers {
      let Ok(func) = ix.func(helper) else {
         continue;
      };
      if !func.calls().contains(&with_icon) {
         continue;
      }
      let steps = func.flat_steps();
      let regs = regs_of(ix, &steps);
      scan(&call_steps(&steps), &regs);
   }
   match setters
      .into_iter()
      .filter_map(|(setter, danger)| danger.then_some(setter))
      .collect::<Vec<_>>()[..]
   {
      [only] => Some(only),
      _ => None,
   }
}

/// Each call in `steps` with its step index.
#[cfg(desktop_locators)]
fn call_steps(steps: &[Step]) -> Vec<(usize, usize)> {
   steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         match step.op {
            Op::Call(callee) => Some((at, callee)),
            _ => None,
         }
      })
      .collect()
}

/// `&message.channel_id`'s offset in the message the builder cloned, which
/// `after` starts out holding in the return register: from the first call
/// passed the clone that, within a call or two, takes the field's address
/// into its second argument right at its head and calls with it, as the
/// permission check's channel lookup does.
#[cfg(desktop_locators)]
fn message_channel_offset(ix: &Index<'_>, after: &[Step], holder: Reg) -> Option<isize> {
   let mut passed = Vec::new();
   flow::follow(ix.isa, after, holder, |step, holds| {
      if let Op::Call(callee) = step.op {
         passed.extend(holding_args(ix, holds).into_iter().map(|arg| (callee, arg)));
      }
   });
   passed
      .into_iter()
      .find_map(|(callee, arg)| channel_lookup(ix, callee, arg, 2))
}

/// Where the builder copies the message it cloned into the stack slot its
/// call at `steps[cloned]` was handed: `(step, register)` with the register
/// holding the copy's address from that step on, the first argument of the
/// next call reading the slot, moved there from a callee-saved register.
#[cfg(desktop_locators)]
fn moved_clone(
   ix: &Index<'_>,
   steps: &[Step],
   regs: &[Regs],
   cloned: usize,
) -> Option<(usize, Reg)> {
   const MOVE: usize = 4;
   let (first, second) = (ix.isa.arg(0)?, ix.isa.arg(1)?);
   let Val::Stack(slot) = regs[cloned][usize::from(ix.isa.sret())] else {
      return None;
   };
   let copy = (cloned + 1..steps.len())
      .find(|&at| flow::calls(&steps[at]) && regs[at][usize::from(second)] == Val::Stack(slot))?;
   (copy.saturating_sub(MOVE)..copy).rev().find_map(|at| {
      match steps[at].op {
         Op::Move { dst, src } if dst == first && ix.isa.caller_saved() & 1 << src == 0 => {
            Some((at, src))
         },
         _ => None,
      }
   })
}

/// The argument registers `holds` says carry the value.
#[cfg(desktop_locators)]
fn holding_args(ix: &Index<'_>, holds: &dyn Fn(Reg) -> bool) -> Vec<Reg> {
   (0..4)
      .filter_map(|index| ix.isa.arg(index))
      .filter(|&arg| holds(arg))
      .collect()
}

/// The field offset `func`'s head takes from the message in `entry` into its
/// second argument, looking `depth - 1` calls deeper through the calls it
/// passes the message on to.
#[cfg(desktop_locators)]
fn channel_lookup(ix: &Index<'_>, func: usize, entry: Reg, depth: usize) -> Option<isize> {
   const CHECK: usize = 32;
   let second = ix.isa.arg(1)?;
   let mut head = ix.func(func).ok()?.flat_steps();
   head.truncate(CHECK);
   // The address goes straight into the lookup, not into a compare.
   let passed_on = |at: usize| {
      head[at + 1..]
         .iter()
         .take(3)
         .take_while(|step| step.writes & 1 << second == 0 || flow::calls(step))
         .any(flow::calls)
   };
   let moved_on = |at: usize, reg: Reg| {
      (at + 1..head.len().min(at + 4)).find(|&next| {
         head[next].op
            == Op::Move {
               dst: second,
               src: reg,
            }
      })
   };
   let mut found = None;
   let mut deeper = Vec::new();
   let mut index = 0;
   flow::follow(ix.isa, &head, entry, |step, holds| {
      let at = index;
      index += 1;
      match step.op {
         // From build 101557 one branch forms the address in another register
         // and moves it into the second argument.
         Op::Offset { reg, base, offset }
            if found.is_none()
               && base != ix.isa.sp()
               && holds(base)
               && (0x100..=0x300).contains(&offset)
               && (reg == second && passed_on(at)
                  || moved_on(at, reg).is_some_and(passed_on)) =>
         {
            found = Some(offset);
         },
         Op::Call(callee) => {
            deeper.extend(holding_args(ix, holds).into_iter().map(|arg| (callee, arg)));
         },
         _ => {},
      }
   });
   found.or_else(|| {
      (depth > 1)
         .then(|| {
            deeper
               .into_iter()
               .find_map(|(callee, arg)| channel_lookup(ix, callee, arg, depth - 1))
         })
         .flatten()
   })
}

/// A menu Discord builds for one thing, a person, a channel or a server,
/// and the step that turns its items into the menu it draws.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct TargetMenu {
   /// Takes the thing's id in the first argument after the return slot, by
   /// value.
   pub build: usize,
   /// `fn(out, &Vec<MenuItem>)`. Unlike the message menu, which hands its
   /// `Vec<MenuItem>` back to its caller, these convert it themselves, so a
   /// row has to be in the vec before the step runs. Windows compiles one
   /// step for all three menus and Linux one per menu, so the addresses
   /// repeat with the build.
   pub rows:  usize,
   /// Which argument after the return slot holds the id.
   pub id_arg: usize,
   /// `None` when the menu is built from the message menu's `MenuItem`s.
   pub items: Option<ItemMenu>,
}

/// The items 101056 rebuilt the server menu on. Each one carries a string id,
/// and the menu asks `select` for a row's click handler by that id.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ItemMenu {
   pub size:   usize,
   pub push:   VecPush,
   /// `fn(out, id: *const u8, len, label: &Text) -> out`.
   pub new:    usize,
   /// `fn(out: &mut Text, *const u8, len)`, the string type ids and labels
   /// are kept as.
   pub text:   usize,
   /// `fn(out, handler, id: &Text) -> out`, writing `action_tag` then an
   /// `Rc<dyn Fn>` to the click handler.
   pub select: usize,
   pub action_tag: u64,
}

/// The person, channel and server menus. Each is hooked on its own, since
/// 101056 rebuilt the server menu on items of another type.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TargetMenus {
   pub user:    Found<TargetMenu>,
   pub channel: Found<TargetMenu>,
   pub guild:   Found<TargetMenu>,
}

/// The one builder that loads every one of `ids`, the ids Discord gives its
/// own rows through `with_id`. Those are the client's own analytics names, so
/// they outlive a menu being renamed.
#[cfg(desktop_locators)]
fn builder_of(ix: &Index<'_>, what: &str, ids: &[&[u8]]) -> Found<usize> {
   // 101321 on arm64 returns some ids from leaf functions that only load
   // the string and its hash, so their callers count as loading it.
   const THUNK: usize = 0x20;
   let loaders = |needle: &[u8]| {
      let mut found = ix
         .text(needle)
         .into_iter()
         .flat_map(|hit| ix.loads_of(hit..hit + 1))
         .filter_map(|(site, _)| ix.function(site))
         .flat_map(|func| {
            if func.end - func.start <= THUNK && func.calls().is_empty() {
               func.callers().iter().map(|caller| caller.start).collect()
            } else {
               vec![func.start]
            }
         })
         .collect::<Vec<_>>();
      found.sort_unstable();
      found.dedup();
      found
   };
   let (first, rest) = ids.split_first().ok_or("no ids to look for")?;
   let mut found = loaders(first);
   for needle in rest {
      let also = loaders(needle);
      found.retain(|start| also.contains(start));
   }
   if found.is_empty() {
      found = builder_through_helpers(ix, &ids.iter().map(|id| loaders(id)).collect::<Vec<_>>());
   }
   one(&format!("the {what} menu builder"), &found)
}

/// 100825 builds part of the channel menu's rows in a helper the builder
/// calls, so the builder is a function that loads each id itself or through
/// one of its direct callees. `loaders` holds each id's loaders.
#[cfg(desktop_locators)]
fn builder_through_helpers(ix: &Index<'_>, loaders: &[Vec<usize>]) -> Vec<usize> {
   let mut candidates = loaders
      .iter()
      .flatten()
      .filter_map(|&start| ix.func(start).ok())
      .flat_map(|func| {
         let callers = func
            .callers()
            .iter()
            .map(|caller| caller.start)
            .collect::<Vec<_>>();
         std::iter::once(func.start).chain(callers)
      })
      .collect::<Vec<_>>();
   candidates.sort_unstable();
   candidates.dedup();
   candidates.retain(|&start| {
      let Ok(func) = ix.func(start) else {
         return false;
      };
      let mut reach = func.calls();
      reach.push(start);
      loaders
         .iter()
         .all(|id| id.iter().any(|loader| reach.contains(loader)))
   });
   // The favorites menu embeds the channel menu, so it reaches every id too:
   // the builder is the candidate no other candidate is built around.
   let outer = candidates
      .iter()
      .copied()
      .filter(|&start| {
         ix.func(start).is_ok_and(|func| {
            func
               .calls()
               .iter()
               .any(|callee| *callee != start && candidates.contains(callee))
         })
      })
      .collect::<Vec<_>>();
   candidates.retain(|start| !outer.contains(start));
   candidates
}

/// Steps looked at before a builder starts on its items.
#[cfg(desktop_locators)]
const MENU_HEAD: usize = 64;

/// A menu built for one id, which comes in by value: nothing loads from that
/// argument, which is what tells a snowflake from a pointer.
#[cfg(desktop_locators)]
fn target_menu(ix: &Index<'_>, what: &str, ids: &[&[u8]]) -> Found<usize> {
   let id = ix.isa.slot_arg(0).ok_or("ISA has no first argument register")?;
   let build = builder_of(ix, what, ids)?;
   crate::locate::hookable(ix, build)?;
   let func = ix.func(build)?;
   if crate::locate::stack_arity(ix, &func).is_some_and(|args| args > 8) {
      return Err(format!("the {what} menu takes more than eight arguments"));
   }
   let steps = func.flat_steps();
   let head = &steps[..steps.len().min(MENU_HEAD)];
   let mut by_value = true;
   flow::follow(ix.isa, head, id, |step, holds| {
      match step.op {
         Op::Load { base, .. } | Op::LoadPair { base, .. } if holds(base) => by_value = false,
         _ => {},
      }
   });
   if by_value {
      Ok(build)
   } else {
      Err(format!("the {what} menu takes a pointer, not an id"))
   }
}

/// The step `build` ends on, reading the `Vec<MenuItem>` it filled: its
/// length at `+0x10`, over the pointer and capacity, and walking items
/// `item_size` apart. The `Vec`'s push reads the length too, and Windows on
/// arm64 calls it from the builders directly, but only the push stores it.
///
/// Windows compiles one step for all three menus. Linux compiles one per menu
/// and reaches two of them through a thunk, so a builder calling no step
/// itself is looked one call deeper, and no deeper than that, where a step
/// stops belonging to this menu alone.
#[cfg(desktop_locators)]
fn menu_rows(ix: &Index<'_>, build: usize, item_size: usize) -> Found<usize> {
   let vec = ix.isa.slot_arg(0).ok_or("ISA has no first argument register")?;
   let walks = |callee: usize| {
      crate::locate::hookable(ix, callee).is_ok()
         && ix.func(callee).is_ok_and(|func| {
            if crate::locate::stack_arity(ix, &func).is_some_and(|args| args > 8) {
               return false;
            }
            let head = func.head(MENU_HEAD);
            let reads_len = head.iter().any(|step| {
               matches!(
                  step.op,
                  Op::Load {
                     base,
                     offset: 0x10,
                     size: 8,
                     ..
                  } if base == vec
               )
            });
            // The stride reaches the decoder as the `lea` onto the next item, or
            // as the size an allocation is asked for, never as the `imul`.
            let strides = head.iter().any(|step| {
               match step.op {
                  Op::Offset { offset, .. } => {
                     usize::try_from(offset).is_ok_and(|at| at == item_size)
                  },
                  Op::Imm { value, .. } => {
                     usize::try_from(value).is_ok_and(|size| size == item_size)
                  },
                  _ => false,
               }
            });
            let mut grows = false;
            flow::follow(ix.isa, &head, vec, |step, holds| {
               if matches!(step.op, Op::Store { base, offset: 0x10, size: 8, .. } if holds(base)) {
                  grows = true;
               }
            });
            reads_len && strides && !grows
         })
   };
   let mut calls = ix.func(build)?.calls();
   calls.sort_unstable();
   calls.dedup();
   let direct = calls
      .iter()
      .copied()
      .filter(|&callee| walks(callee))
      .collect::<Vec<usize>>();
   if !direct.is_empty() {
      return only(direct, "the menu rows step");
   }
   let mut behind = Vec::new();
   for callee in calls {
      let Ok(func) = ix.func(callee) else {
         continue;
      };
      behind.extend(func.calls().into_iter().filter(|&step| walks(step)));
   }
   only(behind, "the menu rows step")
}

/// The menus on a person, a channel and a server.
///
/// One builder covers every place a person is right clicked (the member list,
/// a message's author, a voice channel, a DM) and names itself per place, so
/// the row ids are what it is found by. The server's rows are all shared with
/// a second menu drawing the same set elsewhere, which `MOVE_TO_MENU` is what
/// tells apart. `item_size` is the `MenuItem` stride from the message menu's
/// layout, which tells each menu's rows step from the other slice walks its
/// builder calls.
#[cfg(desktop_locators)]
pub fn target_menus(ix: &Index<'_>, item_size: usize) -> Found<TargetMenus> {
   if linux_arm64(ix) {
      return Err("target context menus are not on Linux arm64 yet".to_owned());
   }
   let menu = |what: &str, ids: &[&[u8]]| {
      let build = target_menu(ix, what, ids)?;
      match menu_rows(ix, build, item_size) {
         Ok(rows) => {
            Ok(TargetMenu {
               build,
               rows,
               id_arg: 0,
               items: None,
            })
         },
         Err(err) => item_menu(ix, build).map_err(|other| format!("{what} menu: {err}; {other}")),
      }
   };
   let menus = TargetMenus {
      user:    menu("user", &[b"GuildUserContextMenu", b"DMUserContextMenu"]),
      channel: menu("channel", &[
         b"COLLAPSE_ALL_CATEGORIES",
         b"EDIT_CHANNEL",
         b"COPY_ID_CHANNEL",
      ]),
      guild:   menu("server", &[
         b"GUILD_SERVER_LOCKDOWN_CONTEXT_MENU_LOCK",
         b"MOVE_TO_MENU",
         b"REPORT_SERVER_NO_NAME",
      ]),
   };
   match (&menus.user, &menus.channel, &menus.guild) {
      (Err(user), Err(channel), Err(guild)) => Err(format!("{user}; {channel}; {guild}")),
      _ => Ok(menus),
   }
}

/// Linux arm64 2498 loads the channel menu's row ids in helpers reached
/// through thunks, which [`builder_of`] does not follow.
#[cfg(desktop_locators)]
pub fn linux_arm64(ix: &Index<'_>) -> bool {
   ix.isa == crate::index::Isa::Aarch64 && ix.image.format == phoenix_hook::image::Format::Elf
}

/// The server menu since 101056: rows of another item type, pushed one call
/// at a time and found by the ids Discord's own rows use.
#[cfg(desktop_locators)]
fn item_menu(ix: &Index<'_>, build: usize) -> Found<TargetMenu> {
   let func = ix.func(build)?;
   let mut counts = HashMap::<usize, usize>::new();
   for callee in func.calls() {
      *counts.entry(callee).or_default() += 1;
   }
   let mut pushes = counts.into_iter().filter(|&(_, count)| count >= 8).collect::<Vec<_>>();
   pushes.sort_unstable_by_key(|&(callee, count)| (std::cmp::Reverse(count), callee));
   let push = pushes
      .iter()
      .find_map(|&(callee, _)| item_push(ix, callee))
      .ok_or("the server menu pushes no rows")?;
   let size = push.size();
   let rows = menu_rows(ix, build, size)?;
   let flat = func.flat_steps();
   let new = item_new(ix, &flat, b"privacy")?;
   let text = ix
      .func(new)?
      .flat_steps()
      .iter()
      .take(16)
      .find_map(|step| match step.op {
         Op::Call(target) => Some(target),
         _ => None,
      })
      .ok_or("the server menu item constructor makes no id")?;
   let id_arg = id_arg(ix, &flat[..flat.len().min(MENU_HEAD)])
      .ok_or_else(|| format!("the server menu {build:#x} takes no id"))?;
   let (select, action_tag) = item_select(ix, &func)?;
   Abi::sret(&[Ptr, Scalar, Ptr]).check(ix, "server menu item new", new)?;
   Abi::sret(&[Ptr, Scalar]).check(ix, "server menu text", text)?;
   Ok(TargetMenu {
      build,
      rows,
      id_arg,
      items: Some(ItemMenu {
         size,
         push,
         new,
         text,
         select,
         action_tag,
      }),
   })
}

/// The server menu's push when `callee` is one: `grow_one` where 2.0.101557
/// inlines it, else a push whose head copies a fixed item size. The builder's
/// most-called callee there is `_Unwind_Resume`, which neither matches.
#[cfg(desktop_locators)]
fn item_push(ix: &Index<'_>, callee: usize) -> Option<VecPush> {
   let fits = |size: &usize| (0x100..=layout::SCRATCH_CAP).contains(size);
   if let Ok(VecPush::Inline { grow, size }) = VecPush::decode(ix, callee) {
      return fits(&size).then_some(VecPush::Inline { grow, size });
   }
   let size = ix
      .func(callee)
      .ok()?
      .head(MENU_HEAD)
      .iter()
      .find_map(|step| {
         match step.op {
            Op::Imm { value, .. } => usize::try_from(value).ok(),
            _ => None,
         }
         .filter(fits)
      })?;
   Some(VecPush::Function { push: callee, size })
}

/// The constructor `steps` call with `id` and its length, the row id Discord
/// gives its own row.
#[cfg(desktop_locators)]
fn item_new(ix: &Index<'_>, steps: &[Step], id: &[u8]) -> Found<usize> {
   let (Some(ptr), Some(len)) = (ix.isa.slot_arg(0), ix.isa.slot_arg(1)) else {
      return Err("ISA has no argument registers".to_owned());
   };
   let mut addr = None;
   let mut size = None;
   let mut found = Vec::new();
   for step in steps {
      match step.op {
         Op::Addr { reg, target } if reg == ptr => addr = Some(target),
         Op::Imm { reg, value } if reg == len => size = Some(value),
         Op::Call(target) => {
            let named = addr.and_then(|at| ix.image.read(at, id.len())) == Some(id);
            if named && size == u64::try_from(id.len()).ok() {
               found.push(target);
            }
            addr = None;
            size = None;
         },
         _ => {
            if step.writes & (1 << ptr) != 0 {
               addr = None;
            }
            if step.writes & (1 << len) != 0 {
               size = None;
            }
         },
      }
   }
   found.sort_unstable();
   found.dedup();
   only(found, "the server menu item constructor")
}

/// The argument the builder spills first, which is the id: the store
/// lookups it runs take it from the stack, by reference on Linux and macOS
/// and by value on Windows, while the context stays in a register.
#[cfg(desktop_locators)]
fn id_arg(ix: &Index<'_>, head: &[Step]) -> Option<usize> {
   let sp = ix.isa.sp();
   let args = (0..3).map(|at| ix.isa.slot_arg(at)).collect::<Option<Vec<Reg>>>()?;
   let mut live = args.clone();
   let mut frames = HashSet::from([sp]);
   let mut sized = false;
   let probed = if ix.isa == crate::index::Isa::Aarch64 { 15 } else { 0 };
   for step in head {
      // Windows probes a large frame's stack with a call taking its size.
      let probe = std::mem::replace(
         &mut sized,
         matches!(step.op, Op::Imm { reg, .. } if reg == probed),
      );
      match step.op {
         Op::Offset { reg, base, .. }
         | Op::Move {
            dst: reg,
            src: base,
         } if frames.contains(&base) => {
            frames.insert(reg);
         },
         Op::Store {
            value: Value::Reg(value),
            base,
            size: 8,
            ..
         } if frames.contains(&base) => {
            if let Some(arg) = live.iter().position(|&reg| reg == value) {
               return Some(arg);
            }
         },
         Op::StorePair {
            values,
            base,
            size: 8,
            ..
         } if frames.contains(&base) => {
            if let Some(arg) = values
               .iter()
               .find_map(|&value| live.iter().position(|&reg| reg == value))
            {
               return Some(arg);
            }
         },
         Op::Call(_) if !probe => return None,
         _ => {},
      }
      for (arg, reg) in live.iter_mut().zip(&args) {
         if step.writes & (1 << *reg) != 0 {
            *arg = Reg::MAX;
         }
      }
   }
   None
}

/// The click handler the menu asks for each row's action, from the vtables
/// the builder's caller hands the menu: its `call` clears or tags the first
/// word of its return slot and stores a vtable two words on.
#[cfg(desktop_locators)]
fn item_select(ix: &Index<'_>, build: &Func<'_>) -> Found<(usize, u64)> {
   let out = ix.isa.slot().ok_or("ISA has no return slot")?;
   let mut found = Vec::new();
   for caller in build.callers().iter() {
      for step in caller.flat_steps() {
         let Op::Addr { target, .. } = step.op else {
            continue;
         };
         let words = (0..6)
            .map(|slot| ix.image.read_usize(target + slot * 8))
            .collect::<Option<Vec<usize>>>();
         let Some([_, size, align, _, _, call]) = words.as_deref() else {
            continue;
         };
         if *size > 0x100 || !align.is_power_of_two() || ix.func(*call).is_err() {
            continue;
         }
         let Ok(handler) = ix.func(*call) else {
            continue;
         };
         let mut tag = None;
         let mut vtable = false;
         let flat = handler.flat_steps();
         let head = &flat[..flat.len().min(MENU_HEAD)];
         flow::follow(ix.isa, head, out, |step, holds| {
            if let Some((base, 0, 8)) = clears(ix, step)
               && holds(base)
            {
               tag = Some(0);
            }
            match step.op {
               Op::Store {
                  value: Value::Imm(value),
                  base,
                  offset: 0,
                  size: 8,
               } if holds(base) => tag = Some(value),
               Op::Store {
                  value,
                  base,
                  offset: 0,
                  size: 8,
               } if holds(base) && ix.isa.is_zero(value) => tag = Some(0),
               Op::Store {
                  base,
                  offset: 16,
                  size: 8,
                  ..
               } if holds(base) => vtable = true,
               Op::StorePair {
                  base,
                  offset: 8 | 16,
                  size: 8,
                  ..
               } if holds(base) => vtable = true,
               _ => {},
            }
         });
         if let Some(tag) = tag.filter(|_| vtable) {
            found.push((*call, tag));
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   only(found, "the server menu's click handler")
}

/// The server list menu's Mark As Read, run on `Context<Workspace>` with
/// neither an event nor a window.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum MarkRead {
   /// `(action, _, _, cx)`, which runs the menu's actions by name, so
   /// `mark-guild-read` among them, on the server id at `action + 24`.
   Action(usize),
   /// `call(&guild_id, _, _, cx)`, the row's own boxed handler.
   Row(usize),
}

impl std::fmt::Display for MarkRead {
   fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      match self {
         Self::Action(func) => write!(out, "action {func:#x}"),
         Self::Row(func) => write!(out, "row {func:#x}"),
      }
   }
}

/// The server list menu's Mark As Read handler.
///
/// Where builds name the menu's actions, it is the one caller of the function
/// in `guild_menu.rs` matching an action against both `mark-guild-read` and
/// `mute-guild-for-`. From 2.0.101557 it compares `mark-guild-read` as two
/// overlapping immediate words, so its last eight bytes are what is found.
///
/// Before that, the server list menu builder (one of those loading "Hide
/// Muted Channels") boxes the server id beside the handler's `Fn` vtable in
/// one of the calls after the row's constructor: drop, size 8, align 8, then
/// `call_once`, `call_mut` and `call`, the last two one function.
#[cfg(desktop_locators)]
pub fn mark_read(ix: &Index<'_>) -> Found<MarkRead> {
   const ID: &[u8] = b"MARK_AS_READ";
   /// Calls past the row's constructor the boxing may sit behind.
   const AFTER: usize = 4;
   /// The last word of `mark-guild-read`.
   const TAIL: u64 = u64::from_le_bytes(*b"ild-read");
   let named = ix.literal(b"mark-guild-read");
   let actions = ix
      .literal(b"mute-guild-for-")
      .and(&ix.source("channel-list-view/src/guild_menu.rs"))
      .filter(|func| {
         named.iter().any(|them| them.start == func.start)
            || func
               .flat_steps()
               .iter()
               .any(|step| matches!(step.op, Op::Imm { value, .. } if value == TAIL))
      });
   if actions.iter().next().is_some() {
      let dispatch = actions.one("the server menu's action dispatcher")?;
      let handler = dispatch.callers().one("the server menu's action handler")?;
      return Ok(MarkRead::Action(handler.start));
   }
   let (Some(ptr), Some(len)) = (ix.isa.slot_arg(0), ix.isa.slot_arg(1)) else {
      return Err("ISA has no argument registers".to_owned());
   };
   let mut found = Vec::new();
   for builder in ix.literal(b"Hide Muted Channels").iter() {
      let calls = builder
         .flat_steps()
         .into_iter()
         .scan((None, None), |(addr, size), step| {
            let call = match step.op {
               Op::Addr { reg, target } if reg == ptr => {
                  *addr = Some(target);
                  None
               },
               Op::Imm { reg, value } if reg == len => {
                  *size = Some(value);
                  None
               },
               Op::Call(target) => {
                  let named = addr.and_then(|at| ix.image.read(at, ID.len())) == Some(ID)
                     && *size == u64::try_from(ID.len()).ok();
                  *addr = None;
                  *size = None;
                  Some((target, named))
               },
               _ => None,
            };
            Some(call)
         })
         .flatten()
         .collect::<Vec<_>>();
      let Some(row) = calls.iter().position(|&(_, named)| named) else {
         continue;
      };
      found.extend(
         calls[row + 1..]
            .iter()
            .take(AFTER)
            .find_map(|&(boxing, _)| row_handler(ix, boxing)),
      );
   }
   found.sort_unstable();
   found.dedup();
   only(found, "the server list menu's Mark As Read handler").map(MarkRead::Row)
}

/// The `call` of the first boxed `Fn` over a `u64` that `boxing` or a
/// function it calls, two calls deep, loads the vtable of.
#[cfg(desktop_locators)]
fn row_handler(ix: &Index<'_>, boxing: usize) -> Option<usize> {
   let mut level = vec![boxing];
   for _ in 0..3 {
      let mut next = Vec::new();
      for start in level {
         let Ok(func) = ix.func(start) else {
            continue;
         };
         for step in func.flat_steps() {
            let Op::Addr { target, .. } = step.op else {
               continue;
            };
            let words = (0..6)
               .map(|slot| ix.image.read_usize(target + slot * 8))
               .collect::<Option<Vec<usize>>>();
            let Some([_, 8, 8, once, call_mut, call]) = words.as_deref() else {
               continue;
            };
            if call_mut == call && ix.func(*call).is_ok() && ix.func(*once).is_ok() {
               return Some(*call);
            }
         }
         next.extend(func.calls());
      }
      level = next;
   }
   None
}

/// Mana's icon names in id order: a `MenuItem`'s icon is the index of its
/// name in this list.
///
/// The icon table pairs each name with `icons/<Name>.svg`, and the ids are
/// the names sorted, which Discord's own menu icons (`Copy` 0x99, `Id` 0x15b,
/// `Link` 0x177, `Trash` 0x280 on 2026-11 builds) confirm. Linux builds share
/// 46 of the paths with other strings outside the table's run, so every path
/// in the image counts.
#[cfg(desktop_locators)]
pub fn icon_names(image: &Image<'_>) -> Found<Vec<String>> {
   /// The longest name read.
   const NAME: usize = 128;
   let mut names = image
      .find_bytes_iter(b"icons/")
      .filter_map(|at| {
         let rest = image.read(at + 6, NAME)?;
         let end = rest.iter().position(|byte| !byte.is_ascii_alphanumeric())?;
         // `Name.secondary.svg` is a second layer of `Name`, with no id.
         (end > 0 && rest[end..].starts_with(b".svg"))
            .then(|| String::from_utf8_lossy(&rest[..end]).into_owned())
      })
      .collect::<Vec<_>>();
   names.sort_unstable();
   names.dedup();
   let has = |name: &str| {
      names
         .binary_search_by(|probe| probe.as_str().cmp(name))
         .is_ok()
   };
   if names.len() < 100 || !["Copy", "Id", "Link", "Trash"].into_iter().all(has) {
      return Err(format!("icon table holds {} names", names.len()));
   }
   Ok(names)
}
