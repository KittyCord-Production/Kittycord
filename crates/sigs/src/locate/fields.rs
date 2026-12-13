//! Mana's `FieldState` and the hosted `TextInput` and `TextArea` built on it,
//! which plugin modals use for URL entry and code editing.

use std::collections::{
   HashMap,
   HashSet,
};

use iced_x86::Mnemonic;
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
         Val,
         calls,
         imm_of,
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
      selectable::holders,
      x86_memory,
   },
   only,
};

const RICH_TEXT_STATE: &[u8] = b"mana_gpui::components::rich_text::state::RichTextState";

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct TextFields {
   pub cx_new_single:       usize,
   pub cx_new_multiline:    usize,
   pub entity_map_get:      usize,
   pub entity_downgrade:    usize,
   pub weak_drop:           usize,
   pub text_get:            usize,
   pub set_value:           usize,
   pub set_value_arg:       ValueArg,
   pub update_entity_dyn:   usize,
   pub arc_drop_slow:       usize,
   pub text_input_new:      usize,
   pub text_input_into_any: usize,
   pub text_area_new:       usize,
   pub text_area_into_any:  usize,
   pub layout:              FieldLayout,
}

impl TextFields {
   /// `self`, once each function the runtime calls still takes what it
   /// passes.
   fn checked(self, ix: &Index<'_>) -> Found<Self> {
      let set_value = match self.set_value_arg {
         ValueArg::Borrowed => Abi::plain(&[Ptr, Ptr, Ptr, Ptr]),
         ValueArg::Windowless => Abi::plain(&[Ptr, Ptr, Ptr]),
         ValueArg::Promoted => Abi::plain(&[Ptr, Ptr, Scalar, Ptr, Ptr]),
      };
      Abi::sret(&[Ptr, Ptr]).check(ix, "cx.new(single line)", self.cx_new_single)?;
      Abi::sret(&[Ptr, Ptr]).check(ix, "cx.new(multiline)", self.cx_new_multiline)?;
      Abi::plain(&[Ptr, Scalar, Scalar]).check(ix, "EntityMap::get", self.entity_map_get)?;
      Abi::sret(&[Ptr]).check(ix, "Entity::downgrade", self.entity_downgrade)?;
      Abi::sret(&[Ptr, Ptr]).check(ix, "text get", self.text_get)?;
      set_value.check(ix, "FieldState::set_value", self.set_value)?;
      Abi::sret(&[Ptr]).check(ix, "TextInput::new", self.text_input_new)?;
      Abi::sret(&[Ptr]).check(ix, "TextInput::into_any", self.text_input_into_any)?;
      Abi::sret(&[Ptr]).check(ix, "TextArea::new", self.text_area_new)?;
      Abi::sret(&[Ptr]).check(ix, "TextArea::into_any", self.text_area_into_any)?;
      Ok(self)
   }
}

/// How `FieldState::set_value` takes the `&String` it sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ValueArg {
   /// `(field, value: &String, window, cx)`.
   Borrowed,
   /// `(field, value: &String, cx)`: 101056 dropped the window.
   Windowless,
   /// `(field, data, len, window, cx)`: Windows arm64 2498 passes the
   /// string's data and length in place of the reference.
   Promoted,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct FieldLayout {
   pub text_input_size:   usize,
   pub text_input_entity: usize,
   pub text_area_size:    usize,
   pub text_area_entity:  usize,
   /// `TextArea`'s `min_rows: Option<u8>`, `max_rows` 2 bytes on.
   pub text_area_rows:    Option<usize>,
   pub placeholders:      Placeholders,
   pub pending_value:     usize,
   /// `App`'s `EntityMap`.
   pub app_entities:      usize,
   /// The `Weak` inside a `WeakEntity`, what `weak_drop` takes a pointer to.
   pub weak_ptr:          usize,
}

/// Where a field's placeholder `Option<SharedString>` lives.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Placeholders {
   /// The two slots in `FieldState`.
   Field([usize; 2]),
   /// The slots in the hosted `TextInput` and `TextArea`, from build 2383.
   Elements {
      text_input: usize,
      text_area:  usize,
   },
}

#[derive(Clone, Copy)]
struct CxNew {
   func:             usize,
   entity_clone:     usize,
   entity_downgrade: usize,
   weak_drop:        usize,
   weak_ptr:         usize,
}

#[derive(Clone, Copy)]
struct SetValue {
   func:              usize,
   pending_value:     usize,
   arc_drop_slow:     usize,
   update_entity_dyn: usize,
}

/// Every function naming `RichTextState` forms one set: `text_get` is the
/// member most others call, and `set_value` the one calling
/// `SharedString::from` and then `text_get`.
pub fn text_fields(ix: &Index<'_>) -> Found<TextFields> {
   let (ctor_single, ctor_multi, inner, slots) = field_state_new(ix)?;
   let single = cx_new(ix, ctor_single, inner, "cx.new(FieldState::new)")?;
   let multi = cx_new(ix, ctor_multi, inner, "cx.new(FieldState::new_multiline)")?;
   let helpers = |found: CxNew| (found.entity_clone, found.entity_downgrade, found.weak_drop);
   if helpers(single) != helpers(multi) {
      return Err("cx.new single/multiline helpers disagree".to_owned());
   }

   let mut rich = ix
      .text(RICH_TEXT_STATE)
      .into_iter()
      .flat_map(|hit| ix.flat_loaders(hit..hit + 1))
      .collect::<Vec<Func<'_>>>();
   rich.sort_unstable_by_key(|func| func.start);
   rich.dedup_by_key(|func| func.start);
   let text_get = pick_text_get(ix, &rich, |text_get| {
      entity_map_call(ix, text_get)
         .is_some_and(|(_, get)| pick_set_value(ix, &rich, text_get, get).is_ok())
   })?;
   let (app_entities, entity_map_get) =
      entity_map_call(ix, text_get).ok_or("App entity map offset not found in text_get")?;
   let set_value = pick_set_value(ix, &rich, text_get, entity_map_get)?;
   let set_value_arg = value_arg(ix, &ix.func(set_value.func)?).ok_or_else(|| {
      format!(
         "FieldState::set_value {:#x} takes none of (field, &String, window, cx), (field, \
          &String, cx) and (field, data, len, window, cx)",
         set_value.func
      )
   })?;

   let (text_input_into_any, text_input_size) = into_any(ix, "text_input::TextInput")?;
   let (text_area_into_any, text_area_size) = into_any(ix, "text_area::TextArea")?;
   let placeholders = placeholders(
      ix,
      slots,
      set_value.pending_value,
      text_input_size,
      text_area_size,
   )?;
   let hosted = hosted_news(ix, single.entity_clone);
   let hosted_new = |size: usize, name: &str| {
      let hits = hosted
         .iter()
         .filter(|&&(_, entity, extent)| {
            extent <= size && size - extent < 8 && entity + 0x20 <= size
         })
         .map(|&(func, entity, _)| (func, entity))
         .collect::<Vec<_>>();
      only(hits, name)
   };
   let (text_input_new, text_input_entity) = hosted_new(text_input_size, "hosted TextInput::new")?;
   let (text_area_new, text_area_entity) = hosted_new(text_area_size, "hosted TextArea::new")?;

   // `TextArea::new` sets `min_rows` and `max_rows` to `None` as the one pair
   // of zero byte stores 2 bytes apart.
   let zeroed = ix
      .func(text_area_new)?
      .steps()
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Store {
               value,
               base,
               offset,
               size: 1,
            } if base != ix.isa.sp() && ix.isa.is_zero(value) => usize::try_from(offset).ok(),
            _ => None,
         }
      })
      .collect::<HashSet<usize>>();
   let rows = zeroed
      .iter()
      .copied()
      .filter(|&rows| zeroed.contains(&(rows + 2)) && rows + 4 <= text_area_size)
      .collect::<Vec<_>>();

   TextFields {
      cx_new_single: single.func,
      cx_new_multiline: multi.func,
      entity_map_get,
      entity_downgrade: single.entity_downgrade,
      weak_drop: single.weak_drop,
      text_get,
      set_value: set_value.func,
      set_value_arg,
      update_entity_dyn: set_value.update_entity_dyn,
      arc_drop_slow: set_value.arc_drop_slow,
      text_input_new,
      text_input_into_any,
      text_area_new,
      text_area_into_any,
      layout: FieldLayout {
         text_input_size,
         text_input_entity,
         text_area_size,
         text_area_entity,
         text_area_rows: (rows.len() == 1).then(|| rows[0]),
         placeholders,
         pending_value: set_value.pending_value,
         app_entities,
         weak_ptr: single.weak_ptr,
      },
   }
   .checked(ix)
}

/// `FieldState::new(out, a, b)` and `new_multiline`, thunks forwarding to
/// `inner(out, multiline, a, b)`, that inner function, and the three
/// `Option<SharedString>` slots it (or a callee holding its tail) last clears.
/// macOS x86-64 from 2.0.101557 first builds a value from `a` and `b`, in a
/// call that holds the slots, and then calls `inner(out, &value, multiline,
/// a, b)`.
fn field_state_new(ix: &Index<'_>) -> Found<(usize, usize, usize, [usize; 3])> {
   // macOS opens with `push rbp; mov rbp, rsp; push rbx; push rax`, and the
   // 2.0.101557 shape reaches its second call at step 21.
   const THUNK: usize = 24;
   let isa = ix.isa;
   let (Some(from_a), Some(from_b)) = (isa.slot_arg(0), isa.slot_arg(1)) else {
      return Err("no FieldState::new argument registers".to_owned());
   };
   let layouts = [1, 2].map(|at| (isa.arg(at), isa.arg(at + 1), isa.arg(at + 2)));
   let thunk = |head: &[Step]| -> Option<(bool, usize, Option<usize>)> {
      // Each register's original argument and constant, if it holds either.
      let mut regs: [(Option<Reg>, Option<u64>); 32] =
         std::array::from_fn(|reg| (Reg::try_from(reg).ok(), None));
      let forget = |regs: &mut [(Option<Reg>, Option<u64>); 32], mask: u32| {
         for (reg, held) in regs.iter_mut().enumerate() {
            if mask & 1 << reg != 0 {
               *held = (None, None);
            }
         }
      };
      let mut first = None;
      for step in head {
         match step.op {
            Op::Call(target) | Op::Jump(target) => {
               let found = layouts.iter().find_map(|&layout| {
                  let (Some(flag), Some(a), Some(b)) = layout else {
                     return None;
                  };
                  let multiline = match regs[usize::from(flag)].1? {
                     0 => false,
                     1 => true,
                     _ => return None,
                  };
                  (regs[usize::from(a)].0 == Some(from_a) && regs[usize::from(b)].0 == Some(from_b))
                     .then_some((multiline, target, first))
               });
               if found.is_some() || matches!(step.op, Op::Jump(_)) || first.is_some() {
                  return found;
               }
               first = Some(target);
               forget(&mut regs, isa.caller_saved());
            },
            Op::Move { dst, src } => regs[usize::from(dst)] = regs[usize::from(src)],
            Op::Imm { reg, value } => regs[usize::from(reg)] = (None, Some(value)),
            _ => forget(&mut regs, step.writes),
         }
      }
      None
   };
   let before_ret = |func: &Func<'_>| {
      let mut steps = func.steps();
      truncate_at_ret(&mut steps);
      steps
   };
   let last3 = |func: &Func<'_>| -> Option<[usize; 3]> {
      let stores = none_stores(ix, &before_ret(func));
      let [
         ..,
         (base, first),
         (second_base, second),
         (third_base, third),
      ] = stores[..]
      else {
         return None;
      };
      (base == second_base && base == third_base).then_some([first, second, third])
   };
   let slots = |inner: usize| -> Option<[usize; 3]> {
      let func = ix.func(inner).ok()?;
      last3(&func).or_else(|| {
         before_ret(&func).iter().rev().find_map(|step| {
            let Op::Call(callee) = step.op else {
               return None;
            };
            last3(&ix.func(callee).ok()?)
         })
      })
   };

   let mut by_inner = HashMap::<usize, ([Option<usize>; 2], Option<usize>)>::new();
   for func in ix.heads(THUNK, |head| thunk(head).is_some()) {
      if let Some((multiline, inner, value)) = thunk(&func.head(THUNK)) {
         let (pair, built) = by_inner.entry(inner).or_default();
         pair[usize::from(multiline)].get_or_insert(func.start);
         *built = built.or(value);
      }
   }
   let pairs = by_inner
      .into_iter()
      .filter_map(|(inner, (pair, value))| {
         let [Some(single), Some(multi)] = pair else {
            return None;
         };
         Some((single, multi, inner, slots(inner).or_else(|| slots(value?))?))
      })
      .collect::<Vec<_>>();
   only(pairs, "FieldState::new thunks")
}

/// `(base, offset)` of each `0xFF` byte store, an `Option<SharedString>`'s
/// `None`, at a field off a register other than the stack pointer. A store
/// through a register holding a field's address counts at that field, and
/// one through any other pointer (unwind paths repeat them) at none.
fn none_stores(ix: &Index<'_>, steps: &[Step]) -> Vec<(Reg, usize)> {
   let sp = ix.isa.sp();
   let mut fields = [None::<(Reg, isize)>; 32];
   let mut found = Vec::new();
   walk(ix.isa, steps, |_, step, regs| {
      if let Op::Store {
         value,
         base,
         offset,
         size: 1,
      } = step.op
         && imm_of(value, regs) == Some(0xFF)
      {
         let at = match fields[usize::from(base)] {
            Some((field_base, field)) => Some((field_base, field + offset)),
            None if base != sp && offset != 0 => Some((base, offset)),
            None => None,
         };
         if let Some((at_base, at)) = at
            && let Ok(at) = usize::try_from(at)
         {
            found.push((at_base, at));
         }
      }
      for (reg, field) in fields.iter_mut().enumerate() {
         if step.writes & 1 << reg != 0
            || field.is_some_and(|(base, _)| step.writes & 1 << base != 0)
         {
            *field = None;
         }
      }
      if let Op::Offset { reg, base, offset } = step.op
         && base != sp
         && reg != base
      {
         fields[usize::from(reg)] = Some((base, offset));
      }
   });
   found
}

/// The `cx.new(app, window)` builder calling `ctor` or `inner`. It bumps
/// `app`'s pending updates as it opens, never reads a third argument (the
/// runtime can't call closures capturing one), clones and downgrades the
/// entity in the third and first calls before the constructor, and drops the
/// weak handle right after. The one making the fewest calls sets no props.
fn cx_new(ix: &Index<'_>, ctor: usize, inner: usize, name: &str) -> Found<CxNew> {
   const HEAD: usize = 24;
   // x86 builders run to 0x211 bytes before their first `ret`, macOS arm64
   // ones to 0x19c on 2.0.101557. Windows arm64 ones are measured whole, 0x1a0
   // bytes, addressing their locals through a copy of `sp`.
   let pe_arm64 = ix.isa == Isa::Aarch64 && ix.image.format == Format::Pe;
   let most = match ix.isa {
      Isa::Aarch64 if pe_arm64 => 0x200,
      Isa::Aarch64 => 0x1c0,
      _ => 0x260,
   };
   let (Some(app), Some(window), Some(third)) =
      (ix.isa.slot_arg(0), ix.isa.slot_arg(1), ix.isa.slot_arg(2))
   else {
      return Err("no cx.new argument registers".to_owned());
   };
   let reads_third = |steps: &[Step]| {
      steps
         .iter()
         .take_while(|step| {
            step.writes & 1 << third == 0
               && !(matches!(step.op, Op::Call(_)) && ix.isa.caller_saved() & 1 << third != 0)
         })
         .any(|step| {
            match step.op {
               Op::Move { src, .. } => src == third,
               Op::Offset { base, .. } | Op::Load { base, .. } | Op::LoadPair { base, .. } => {
                  base == third
               },
               Op::Store { value, base, .. } => base == third || value == Value::Reg(third),
               Op::StorePair { values, base, .. } => base == third || values.contains(&third),
               _ => false,
            }
         })
   };
   let mut found = ix
      .func(ctor)?
      .flat_callers()
      .iter()
      .filter_map(|func| {
         let end = if pe_arm64 {
            func.end
         } else {
            func
               .steps()
               .iter()
               .find(|step| step.op == Op::Ret)
               .map_or(func.end, |ret| ret.at + usize::from(ret.len))
         };
         if end - func.start > most {
            return None;
         }
         let mut steps = func.flat_steps();
         truncate_at_ret(&mut steps);
         let head = &steps[..steps.len().min(HEAD)];
         let keeps_window = head
            .iter()
            .any(|step| matches!(step.op, Op::Move { src, .. } if src == window));
         if !keeps_window || !bumps(ix, head, app) || reads_third(&steps) {
            return None;
         }
         let calls = steps
            .iter()
            .filter_map(|step| {
               match step.op {
                  Op::Call(target) => Some(target),
                  Op::Jump(target) if !(func.start..func.end).contains(&target) => Some(target),
                  _ => None,
               }
            })
            .collect::<Vec<_>>();
         let at = calls
            .iter()
            .position(|&callee| callee == ctor || callee == inner)?;
         let entity_downgrade = calls[at.checked_sub(1)?];
         Some((calls.len(), CxNew {
            func: func.start,
            entity_clone: calls[at.checked_sub(3)?],
            entity_downgrade,
            weak_drop: *calls.get(at + 1)?,
            weak_ptr: weak_offset(ix, entity_downgrade)?,
         }))
      })
      .collect::<Vec<_>>();
   found.sort_unstable_by_key(|&(calls, found)| (calls, found.func));
   found
      .first()
      .map(|&(_, found)| found)
      .ok_or_else(|| format!("{name} not found"))
}

/// Whether `steps`, or the small function their first call reaches (Linux
/// arm64), add one to a counter at `[app + 0x100..]`: x86's `inc qword ptr`,
/// or a load, add and store back.
pub(crate) fn bumps(ix: &Index<'_>, steps: &[Step], app: Reg) -> bool {
   const COUNTER: isize = 0x100;
   let increments = |steps: &[Step]| {
      steps.iter().enumerate().any(|(at, step)| {
         if matches!(step.native, Native::X86(Mnemonic::Inc)) {
            return x86_memory(ix, step)
               .is_some_and(|(base, offset, size)| base == app && offset >= COUNTER && size == 8);
         }
         let Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } = step.op
         else {
            return false;
         };
         let rest = &steps[at + 1..];
         let Some(add) = rest
            .iter()
            .take(6)
            .position(|next| next.writes & 1 << reg != 0)
         else {
            return false;
         };
         let store = Op::Store {
            value: Value::Reg(reg),
            base: app,
            offset,
            size: 8,
         };
         base == app
            && offset >= COUNTER
            && rest[add].op
               == (Op::Offset {
                  reg,
                  base: reg,
                  offset: 1,
               })
            && rest.get(add + 1).map(|next| next.op) == Some(store)
            && !rest[..add].iter().any(|next| next.writes & 1 << app != 0)
      })
   };
   increments(steps)
      || steps
         .iter()
         .find_map(callee)
         .and_then(|target| ix.func(target).ok())
         .is_some_and(|callee| callee.size() <= 12 * 4 && increments(&callee.steps()))
}

/// The `Weak` offset `entity_downgrade` loads off its argument and compares
/// with the dangling `usize::MAX` before bumping the weak count.
fn weak_offset(ix: &Index<'_>, entity_downgrade: usize) -> Option<usize> {
   const HEAD: usize = 8;
   const CHECK: usize = 5;
   let entity = ix.isa.slot_arg(0)?;
   let head = ix.func(entity_downgrade).ok()?.head(HEAD + CHECK);
   head.iter().take(HEAD).enumerate().find_map(|(at, step)| {
      let Op::Load {
         reg,
         base,
         offset,
         size: 8,
      } = step.op
      else {
         return None;
      };
      let checked = head[at + 1..]
         .iter()
         .take(CHECK)
         .take_while(|next| next.writes & 1 << reg == 0)
         .any(|next| {
            // arm64 tests with `cmn x, #1`, a compare with `u64::MAX` too.
            matches!(next.op, Op::Cmp { reg: tested, value } if tested == reg && value == u64::MAX)
         });
      let weak = usize::try_from(offset).ok()?;
      (base == entity && checked && weak + 8 <= layout::ENTITY).then_some(weak)
   })
}

/// The member of `rich` that at least three, and twice as many as the
/// runner-up, other members call, among those opening like `text_get`. From
/// build 101557 a getter of another state comes close, so without a clear
/// winner it is the one candidate `set_value` calls as it reads the old text.
fn pick_text_get(
   ix: &Index<'_>,
   rich: &[Func<'_>],
   read_by_set_value: impl Fn(usize) -> bool,
) -> Found<usize> {
   let members = rich
      .iter()
      .map(|func| func.start)
      .collect::<HashSet<usize>>();
   let mut caller_counts = HashMap::<usize, usize>::new();
   for func in rich {
      let mut seen = HashSet::new();
      for callee in func.calls() {
         if callee != func.start
            && members.contains(&callee)
            && seen.insert(callee)
            && entity_map_call(ix, callee).is_some()
         {
            *caller_counts.entry(callee).or_default() += 1;
         }
      }
   }
   let ranked = caller_counts
      .into_iter()
      .filter(|&(_, count)| count >= 3)
      .map(|(func, count)| (count, func))
      .collect::<Vec<_>>();
   clear_winner("FieldState text_get", ranked.iter().copied(), 2).or_else(|err| {
      let read = ranked
         .iter()
         .map(|&(_, func)| func)
         .filter(|&func| read_by_set_value(func))
         .collect::<Vec<_>>();
      only(read, "FieldState text_get set_value reads").map_err(|_| err)
   })
}

/// `(entities, EntityMap::get)` when `func` opens like `text_get(out, field,
/// app)`: it keeps the return slot in a callee-saved register and calls
/// `EntityMap::get(app + entities, id)` next.
fn entity_map_call(ix: &Index<'_>, func: usize) -> Option<(usize, usize)> {
   const HEAD: usize = 16;
   const CALL: usize = 4;
   let isa = ix.isa;
   let (map, id, app, slot) = (isa.arg(0)?, isa.arg(1)?, isa.slot_arg(1)?, isa.slot()?);
   let steps = ix.func(func).ok()?.flat_steps();
   let head = &steps[..steps.len().min(HEAD)];
   let keeps_slot = head.iter().any(|step| {
      matches!(step.op, Op::Move { dst, src } if src == slot && isa.caller_saved() & 1 << dst == 0)
   });
   head.iter().enumerate().find_map(|(at, step)| {
      let Op::Offset { reg, base, offset } = step.op else {
         return None;
      };
      let entities = usize::try_from(offset).ok().filter(|&at| at < 0x100)?;
      let args = &head[at + 1..head.len().min(at + 1 + CALL)];
      let call = args
         .iter()
         .position(|next| matches!(next.op, Op::Call(_)) || next.writes & 1 << map != 0)?;
      let sets_id = args[..call]
         .iter()
         .any(|next| matches!(next.op, Op::Move { dst, .. } if dst == id));
      match args[call].op {
         Op::Call(target) if keeps_slot && sets_id && reg == map && base == app => {
            Some((entities, target))
         },
         _ => None,
      }
   })
}

/// The member of `rich` whose calls start `[SharedString::from, text_get]`,
/// that clears one `Option<SharedString>` and updates the `RichTextState`
/// entity by type name, its length in the fourth argument. Its
/// `Arc<str>::drop_slow` follows a count release (x86 `lock dec`, the arm64
/// acquire fence after it), or ends the tail jumps of an outlined drop,
/// whose second hop can keep its fence in an outlined stub of its own.
fn pick_set_value(
   ix: &Index<'_>,
   rich: &[Func<'_>],
   text_get: usize,
   entity_map_get: usize,
) -> Found<SetValue> {
   let name_len = ix.isa.arg(3).ok_or("no fourth argument register")?;
   let text_get_calls = ix.func(text_get)?.calls();
   let releases = |step: &Step| {
      match step.native {
         Native::X86(_) => matches!(step.op, Op::Atomic { .. }),
         Native::Arm64(insn) => insn == Insn::Other(0xD503_39BF),
         Native::Thumb(_) => false,
      }
   };
   let tail = |func: usize, flat: bool| -> Option<(Vec<Step>, usize)> {
      // An `Arc` decrement through an outline-atomics helper needs a frame,
      // 0x44 bytes.
      let most = if flat { 0x60 } else { 0x20 };
      let func = ix.func(func).ok().filter(|func| func.size() <= most)?;
      let steps = if flat { func.flat_steps() } else { func.steps() };
      let target = steps.iter().find_map(|step| {
         match step.op {
            Op::Jump(target) if !(func.start..func.end).contains(&target) => Some(target),
            _ => None,
         }
      })?;
      Some((steps, target))
   };
   // macOS x86-64 from 2.0.101557 decrements in the first helper.
   let outlined_drop = |drop: usize| {
      let (steps, target) = tail(drop, false)?;
      if steps.iter().any(releases) {
         return Some(target);
      }
      let (steps, target) = tail(target, true)?;
      steps.iter().any(releases).then_some(target)
   };
   let mut found = Vec::new();
   for func in rich {
      let calls = func.calls();
      if calls.len() < 4
         || calls[0] == entity_map_get
         || calls[1] != text_get
         || !text_get_calls.contains(&calls[0])
      {
         continue;
      }
      let steps = func.flat_steps();
      let mut cleared = none_stores(ix, &steps);
      cleared.sort_unstable();
      cleared.dedup();
      let [(_, pending_value)] = cleared[..] else {
         continue;
      };
      let mut update = None;
      walk(ix.isa, &steps, |_, step, regs| {
         if let Op::Call(target) = step.op
            && regs[usize::from(name_len)] == Val::Imm(RICH_TEXT_STATE.len() as u64)
         {
            update.get_or_insert(target);
         }
      });
      let inline = steps.iter().enumerate().find_map(|(at, step)| {
         if !releases(step) {
            return None;
         }
         steps[at + 1..].iter().take(5).find_map(callee)
      });
      let arc_drop_slow = inline.or_else(|| calls.iter().find_map(|&callee| outlined_drop(callee)));
      if let (Some(update_entity_dyn), Some(arc_drop_slow)) = (update, arc_drop_slow) {
         found.push((inline.is_none(), SetValue {
            func: func.start,
            pending_value,
            arc_drop_slow,
            update_entity_dyn,
         }));
      }
   }
   // ELF can keep two copies from different codegen units, one with its drops
   // outlined, each calling its own `Arc<str>::drop_slow`.
   found.sort_by_key(|&(outlined, _)| outlined);
   let &(_, first) = found
      .first()
      .ok_or("FieldState::set_value matched 0 functions")?;
   if found
      .iter()
      .any(|(_, other)| other.update_entity_dyn != first.update_entity_dyn)
   {
      return Err(format!(
         "FieldState::set_value matched {} functions that disagree",
         found.len()
      ));
   }
   Ok(first)
}

/// How `set_value` takes its value, as the runtime calls it, from how it
/// reads it before its first call, and the app it reads through the `Context`
/// its last argument points to, which a callee-saved register keeps across
/// that call.
///
/// [`ValueArg::Borrowed`] reads the data and length 8 and 16 bytes into its
/// second argument. [`ValueArg::Promoted`] hands its second and third
/// arguments, the data and length, straight to its first call.
fn value_arg(ix: &Index<'_>, func: &Func<'_>) -> Option<ValueArg> {
   /// The reads come within the opening instructions.
   const HEAD: usize = 32;
   let steps = func.flat_steps();
   let steps = &steps[..steps.len().min(HEAD)];
   let holds = |set: u32, reg: Reg| set & 1 << reg != 0;
   let app_read = |cx: u32, step: &Step| {
      let Op::Load {
         base,
         offset: 0,
         size: 8,
         ..
      } = step.op
      else {
         return false;
      };
      holds(cx, base)
   };

   // The value and `cx`.
   let reads_string = |cx: Reg| {
      let (mut data, mut len, mut app) = (false, false, false);
      track_args(ix, steps, [ix.isa.arg(1)?, cx], |step, [values, contexts]| {
         match step.op {
            Op::Load {
               base,
               offset,
               size: 8,
               ..
            } if holds(values, base) => {
               data |= offset == 8;
               len |= offset == 16;
            },
            Op::LoadPair {
               base,
               offset: 8,
               size: 8,
               ..
            } if holds(values, base) => (data, len) = (true, true),
            _ => {},
         }
         app |= app_read(contexts, step);
      });
      Some(data && len && app)
   };
   if reads_string(ix.isa.arg(3)?)? {
      return Some(ValueArg::Borrowed);
   }
   if reads_string(ix.isa.arg(2)?)? {
      return Some(ValueArg::Windowless);
   }

   // The data, the length and `cx`.
   let promoted = [ix.isa.arg(1)?, ix.isa.arg(2)?, ix.isa.arg(4)?];
   let (first, second) = (ix.isa.arg(0)?, ix.isa.arg(1)?);
   let (mut called, mut passed, mut app) = (false, false, false);
   track_args(ix, steps, promoted, |step, [data, len, contexts]| {
      if matches!(step.op, Op::Call(_)) && !called {
         called = true;
         passed = holds(data, first) && holds(len, second);
      }
      app |= app_read(contexts, step);
   });
   (passed && app).then_some(ValueArg::Promoted)
}

/// Runs `visit` on each of `steps` with, for each of `args`, the registers
/// still holding its value at entry: moves copy it, and writes and calls
/// clobber it.
fn track_args<const N: usize>(
   ix: &Index<'_>,
   steps: &[Step],
   args: [Reg; N],
   mut visit: impl FnMut(&Step, [u32; N]),
) {
   let mut held = args.map(|reg| 1u32 << reg);
   for step in steps {
      visit(step, held);
      let mut clobbered = step.writes;
      if matches!(step.op, Op::Call(_)) {
         clobbered |= ix.isa.caller_saved();
      }
      for set in &mut held {
         let moved = match step.op {
            Op::Move { dst, src } if *set & 1 << src != 0 => Some(dst),
            _ => None,
         };
         *set &= !clobbered;
         if let Some(dst) = moved {
            *set |= 1 << dst;
         }
      }
   }
}

/// `<T as IntoElement>::into_any_element`, the one small loader of the name
/// `T` that copies `T` once (its size in the third argument right before a
/// `memcpy` call, through the GOT on Linux), and that size.
pub(crate) fn into_any(ix: &Index<'_>, hosted: &str) -> Found<(usize, usize)> {
   let len = ix.isa.arg(2).ok_or("no third argument register")?;
   let found = super::hosted_type(ix, hosted)
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .filter(|func| func.size() <= 0x100)
      .filter_map(|func| {
         let steps = func.steps();
         let mut sizes = steps
            .iter()
            .enumerate()
            .filter_map(|(at, step)| {
               let Op::Imm { reg, value } = step.op else {
                  return None;
               };
               let size = usize::try_from(value).ok()?;
               // arm64 2.0.101321 sets up two more registers before the copy.
               let copies = steps[at + 1..].iter().take(3).any(calls);
               (reg == len && copies && (0x40..0x2000).contains(&size)).then_some(size)
            })
            .collect::<Vec<_>>();
         sizes.sort_unstable();
         sizes.dedup();
         (sizes.len() == 1).then(|| (func.start, sizes[0]))
      })
      .collect::<Vec<_>>();
   let (func, size) = only(found, hosted)?;
   if size > layout::SCRATCH_CAP {
      return Err(format!(
         "{hosted} is {size:#x} bytes, the runtime reserves {:#x}",
         layout::SCRATCH_CAP
      ));
   }
   Ok((func, size))
}

/// `FieldState`'s two placeholder slots besides `pending_value` among the
/// `slots` `FieldState::new` clears, or else the hosted elements' own.
///
/// Build 2383 moved them onto the elements, so `FieldState::new` clears
/// `pending_value` alone and `slots` are a callee's.
fn placeholders(
   ix: &Index<'_>,
   slots: [usize; 3],
   pending_value: usize,
   text_input_size: usize,
   text_area_size: usize,
) -> Found<Placeholders> {
   if let [first, second] = slots
      .into_iter()
      .filter(|&slot| slot != pending_value)
      .collect::<Vec<_>>()[..]
      && slots.contains(&pending_value)
   {
      return Ok(Placeholders::Field([first, second]));
   }
   let elements = [
      placeholder_slot(ix, text_input_size),
      placeholder_slot(ix, text_area_size),
   ];
   let [Some(text_input), Some(text_area)] = elements else {
      return Err(format!(
         "no placeholder slots: FieldState::new clears {slots:x?} besides pending_value \
          {pending_value:#x}, TextInput and TextArea {elements:x?}"
      ));
   };
   Ok(Placeholders::Elements {
      text_input,
      text_area,
   })
}

/// The `Option<SharedString>` a hosted element of `size` bytes shows while
/// empty.
///
/// It is the slot of the builder Discord most often hands a translated
/// `*_PLACEHOLDER` key. A builder is a small function that drops the old value
/// at `self + slot` and copies the `size`-byte element out (label, description
/// and error builders look the same and take other keys). Its size runs to its
/// first return or tail call, past which macOS keeps its landing pads. Each
/// `*_LABEL` key the builder takes counts against it, since some fields hand
/// the description builder a placeholder key.
fn placeholder_slot(ix: &Index<'_>, size: usize) -> Option<usize> {
   const KEYS: [(&[u8], isize); 2] = [(b"_PLACEHOLDER", 1), (b"_LABEL", -1)];
   // The translate call, then the builder taking its result.
   const CALLS: usize = 3;
   const BUILDER: usize = 0x100;
   const SHARED_STRING: usize = 0x18;
   let sp = ix.isa.sp();
   let mut builders = HashMap::<usize, Option<usize>>::new();
   let mut builder_slot = |func: usize| -> Option<usize> {
      *builders.entry(func).or_insert_with(|| {
         let func = ix.func(func).ok()?;
         let leaves = |step: &Step| {
            step.op == Op::Ret
               || matches!(step.op, Op::Jump(target) if !(func.start..func.end).contains(&target))
         };
         let end = func
            .steps()
            .iter()
            .find(|step| leaves(step))
            .map_or(func.end, |step| step.at);
         if end - func.start > BUILDER {
            return None;
         }
         let mut steps = func.flat_steps();
         if let Some(end) = steps.iter().position(leaves) {
            steps.truncate(end);
         }
         let copies = steps
            .iter()
            .any(|step| matches!(step.op, Op::Imm { value, .. } if value == size as u64));
         let slots = steps
            .iter()
            .filter_map(|step| {
               match step.op {
                  Op::Offset { base, offset, .. } if base != sp => {
                     usize::try_from(offset)
                        .ok()
                        .filter(|&slot| slot > 0 && slot + SHARED_STRING <= size)
                  },
                  _ => None,
               }
            })
            .collect::<Vec<_>>();
         only(slots, "placeholder builder slot")
            .ok()
            .filter(|_| copies)
      })
   };
   let mut votes = HashMap::<usize, isize>::new();
   let mut seen = HashSet::new();
   for (text, vote) in KEYS {
      for hit in ix.text(text) {
         // The key is the closest loaded literal, as in `Index::literal`.
         let loads = ix.loads_of(hit.saturating_sub(0x100)..hit + 1);
         let Some(key) = loads.iter().map(|&(_, target)| target).max() else {
            continue;
         };
         for &(site, _) in loads.iter().filter(|&&(_, target)| target == key) {
            let Some(func) = ix.function(site) else {
               continue;
            };
            let steps = func.flat_steps();
            let Some(at) = steps.iter().position(|step| step.at == site) else {
               continue;
            };
            let found = steps[at..]
               .iter()
               .filter_map(|step| callee(step).map(|target| (step.at, target)))
               .take(CALLS)
               .find_map(|(call, target)| Some((call, builder_slot(target)?)));
            if let Some((call, slot)) = found
               && seen.insert(call)
            {
               *votes.entry(slot).or_default() += vote;
            }
         }
      }
   }
   clear_winner(
      "placeholder slot",
      votes
         .into_iter()
         .filter_map(|(slot, count)| Some((usize::try_from(count).ok()?, slot))),
      2,
   )
   .ok()
}

/// `(func, entity, extent)` for each small function that opens by cloning an
/// entity into its return slot, straight to `slot + entity` or through a
/// stack temporary that vector stores move in. `extent` is how far its
/// stores through the slot reach.
fn hosted_news(ix: &Index<'_>, entity_clone: usize) -> Vec<(usize, usize, usize)> {
   const SETUP: usize = 3;
   let (Some(slot), sp) = (ix.isa.slot(), ix.isa.sp()) else {
      return Vec::new();
   };
   let vector_store = |step: &Step| -> Option<(Reg, isize, usize)> {
      match step.native {
         Native::X86(Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu | Mnemonic::Movdqa) => {
            x86_memory(ix, step)
         },
         // `stp q, q, [base, #imm]` and `str q, [base, #imm]`.
         Native::Arm64(Insn::Other(word)) => {
            let base = Reg::try_from((word >> 5) & 31).ok()?;
            if word & 0xFFC0_0000 == 0xAD00_0000 {
               let imm = isize::try_from((((word >> 15) & 0x7F) << 25).cast_signed() >> 25).ok()?;
               Some((base, imm * 16, 32))
            } else if word & 0xFFC0_0000 == 0x3D80_0000 {
               Some((base, isize::try_from((word >> 10) & 0xFFF).ok()? * 16, 16))
            } else {
               None
            }
         },
         _ => None,
      }
   };
   ix.call_sites(entity_clone)
      .into_iter()
      .filter_map(|site| {
         let func = ix.function(site)?;
         if site - func.start > 0x20 || func.size() > 80 * 4 {
            return None;
         }
         let mut steps = func.steps();
         truncate_at_ret(&mut steps);
         let at = steps.iter().position(|step| step.at == site)?;
         let held = holders(ix.isa, &steps, slot);
         let into = steps[at.saturating_sub(SETUP)..at]
            .iter()
            .rev()
            .find_map(|step| {
               match step.op {
                  Op::Offset { reg, base, offset } if reg == slot => Some((base, offset)),
                  Op::Move { dst, src } if dst == slot => Some((src, 0)),
                  _ => None,
               }
            })?;
         let entity = match into {
            (base, offset) if base == slot => usize::try_from(offset).ok()?,
            (base, _) if base == sp => {
               let mut moves = (at + 1..steps.len()).filter_map(|index| {
                  let (base, offset, _) = vector_store(&steps[index])?;
                  (held[index] & 1 << base != 0).then_some(offset)
               });
               let first = moves.next()?;
               let lower = moves
                  .next()
                  .filter(|&next| next + 16 == first)
                  .unwrap_or(first);
               usize::try_from(lower).ok()?
            },
            _ => return None,
         };
         let extent = slot_extent(&steps, &held, vector_store)?;
         Some((func.start, entity, extent))
      })
      .collect()
}

/// How far the stores through the slot reach: through registers in `holders`
/// and pointers into the slot (`slot + offset`), which arm64 makes for stores
/// past its immediate reach.
fn slot_extent(
   steps: &[Step],
   holders: &[u32],
   vector_store: impl Fn(&Step) -> Option<(Reg, isize, usize)>,
) -> Option<usize> {
   // `str s`/`str d`, which arm64 also fills fields with.
   let scalar_store = |step: &Step| -> Option<(Reg, isize, usize)> {
      let Native::Arm64(Insn::Other(word)) = step.native else {
         return None;
      };
      let size: usize = match word & 0xFFC0_0000 {
         0xBD00_0000 => 4,
         0xFD00_0000 => 8,
         _ => return None,
      };
      let base = Reg::try_from((word >> 5) & 31).ok()?;
      let offset = usize::try_from((word >> 10) & 0xFFF).ok()? * size;
      Some((base, isize::try_from(offset).ok()?, size))
   };
   let mut inner = [None::<isize>; 32];
   let mut extent = None;
   for (step, &held) in steps.iter().zip(holders) {
      let store = match step.op {
         Op::Store {
            base, offset, size, ..
         } => Some((base, offset, usize::from(size))),
         Op::StorePair {
            base, offset, size, ..
         } => Some((base, offset, 2 * usize::from(size))),
         _ => vector_store(step).or_else(|| scalar_store(step)),
      };
      if let Some((base, offset, size)) = store {
         let from = if held & 1 << base != 0 {
            Some(0)
         } else {
            inner.get(usize::from(base)).copied().flatten()
         };
         if let Some(end) = from
            .and_then(|from| usize::try_from(from + offset).ok())
            .map(|start| start + size)
         {
            extent = extent.max(Some(end));
         }
      }
      for (reg, slot) in inner.iter_mut().enumerate() {
         if step.writes & 1 << reg != 0 {
            *slot = None;
         }
      }
      if let Op::Offset { reg, base, offset } = step.op
         && held & 1 << base != 0
         && let Some(slot) = inner.get_mut(usize::from(reg))
      {
         *slot = Some(offset);
      }
   }
   extent
}

const fn callee(step: &Step) -> Option<usize> {
   if let Op::Call(target) = step.op {
      Some(target)
   } else {
      None
   }
}

/// Drops the steps from the first `ret` on, past which ELF keeps landing pads.
fn truncate_at_ret(steps: &mut Vec<Step>) {
   if let Some(ret) = steps.iter().position(|step| step.op == Op::Ret) {
      steps.truncate(ret);
   }
}
