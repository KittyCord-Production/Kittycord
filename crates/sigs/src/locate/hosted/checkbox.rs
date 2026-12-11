//! Discord's `hosted::Checkbox`, the box with its label beside it.
//!
//! Read off a dialog that builds one by `new(id, label, checked)`, sets a
//! flag byte in place, then `on_change`, and hands it to a `div.child`
//! wrapper that calls `into_any_element`.

use crate::{
   Found,
   index::{
      Func,
      Index,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         Regs,
         Val,
      },
   },
   locate::{
      gpui::anchored,
      gpui_layout::handler_store,
      hosted::{
         Call,
         inlined,
         into_any,
         is_addr,
      },
      regs_of,
   },
};

/// Dialogs building a checked `Checkbox`. 101056 inlines the leave group DM
/// one.
const ANCHORS: [&[u8]; 3] = [
   b"leave-group-dm-silently",
   b"suppressed-dont-show-again",
   b"ptt-permission-dont-show-again",
];
/// The type names `into_any_element` gives the component.
const NAMES: [&[u8]; 2] = [b"leyline::hosted::Checkbox", b"mana_html::hosted::Checkbox"];

/// Discord's `Checkbox` builders. Each takes its return slot first.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Checkbox {
   /// `Checkbox::new(sret, id ptr, id len, &label, checked)`, keeping the id
   /// as a `&'static str`, moving the label `SharedString` and taking
   /// `checked` as a bool.
   pub new:       usize,
   /// `into_any_element(sret, &self, &Location)`.
   pub into_any:  usize,
   /// `Option<Rc<dyn Fn(bool, &mut Window, &mut App)>>`, data pointer and
   /// then vtable. The bool is the one the host's `CheckboxMsg` carries.
   pub on_change: usize,
   /// The bool the leave group DM and "don't show again" checkboxes set to
   /// true in place right after `new`.
   pub flag:      usize,
   pub size:      usize,
}

/// The builders, or `None` on a build that inlines `new`, which then has
/// none to call.
pub fn checkbox(ix: &Index<'_>) -> Found<Option<Checkbox>> {
   let mut misses = Vec::new();
   let mut inlines = false;
   for anchor in ANCHORS {
      match read(ix, anchor) {
         Ok(Some(found)) => return Ok(Some(found)),
         Ok(None) => inlines = true,
         Err(err) => misses.push(format!("{}: {err}", String::from_utf8_lossy(anchor))),
      }
   }
   if inlines {
      return Ok(None);
   }
   Err(misses.join("; "))
}

fn read(ix: &Index<'_>, anchor: &[u8]) -> Found<Option<Checkbox>> {
   let (page, _, hit) = anchored(ix, anchor)?;
   if inlined(ix, &page, hit) {
      return Ok(None);
   }
   let steps = page.flat_steps();
   let regs = regs_of(ix, &steps);
   let from = steps
      .iter()
      .position(|step| matches!(step.op, Op::Addr { target, .. } if target == hit))
      .ok_or_else(|| format!("{page:?} doesn't load {hit:#x}"))?;
   let calls = slotted(ix, &steps, &regs, from);

   let len = u64::try_from(anchor.len()).map_err(|err| err.to_string())?;
   let made = calls
      .iter()
      .position(|at| is_addr(at.call.args[0], hit) && at.call.args[1] == Val::Imm(len))
      .ok_or_else(|| format!("{page:?} doesn't make a Checkbox"))?;
   let new = &calls[made];
   let Val::Stack(built) = new.slot else {
      return Err("Checkbox::new doesn't return into the frame".to_owned());
   };
   let (set, (on_change, size)) = calls
      .iter()
      .enumerate()
      .skip(made + 1)
      .find_map(|(at, call)| handler_store(ix, call.call.callee).map(|found| (at, found)))
      .ok_or("Checkbox::on_change not found")?;
   let set = &calls[set];

   // The flag's byte goes straight into the frame in between, beside drop
   // flags Windows keeps past the Checkbox.
   let flag = steps
      .iter()
      .zip(&regs)
      .filter(|(step, _)| (new.at..set.at).contains(&step.at))
      .filter_map(|(step, regs)| {
         let Op::Store {
            value,
            base,
            offset,
            size: 1,
         } = step.op
         else {
            return None;
         };
         let one = match value {
            Value::Imm(imm) => imm == 1,
            Value::Reg(reg) => regs[usize::from(reg)] == Val::Imm(1),
         };
         let Val::Stack(at) = regs[usize::from(base)] else {
            return None;
         };
         let field = usize::try_from(at + offset - built).ok()?;
         (one && field < size).then_some(field)
      })
      .collect::<Vec<_>>();
   let [flag] = flag[..] else {
      return Err(format!("{} flag bytes between new and on_change", flag.len()));
   };

   // The wrapper takes what `on_change` returned as the child. macOS arm64
   // 2498 copies the Checkbox with `memcpy` first, which takes it too.
   let into_any = calls
      .iter()
      .skip_while(|call| call.at <= set.at)
      .filter(|call| call.call.args[1] == set.slot && set.slot != Val::Unknown)
      .find_map(|call| {
         let wrapper = ix.func(call.call.callee).ok()?;
         let inner = wrapper.flat_steps();
         let inner_regs = regs_of(ix, &inner);
         let inner = slotted(ix, &inner, &inner_regs, 0)
            .into_iter()
            .map(|at| at.call)
            .collect::<Vec<_>>();
         let (_, into_any) = into_any(ix, &inner).ok()?;
         names_checkbox(ix, &ix.func(into_any).ok()?).then_some(into_any)
      })
      .ok_or("no div.child wrapper hands the Checkbox to its into_any_element")?;
   if on_change + 16 > size {
      return Err(format!("on_change at {on_change:#x} past a {size:#x}-byte Checkbox"));
   }
   Ok(Some(Checkbox {
      new: new.call.callee,
      into_any,
      on_change,
      flag,
      size,
   }))
}

/// The calls in `steps` from `from` on, with their return slots.
fn slotted(ix: &Index<'_>, steps: &[Step], regs: &[Regs], from: usize) -> Vec<Site> {
   let slot = ix.isa.slot();
   steps
      .iter()
      .zip(regs)
      .skip(from)
      .filter_map(|(step, regs)| {
         let Op::Call(callee) = step.op else {
            return None;
         };
         let arg = |reg: Option<Reg>| reg.map_or(Val::Unknown, |reg| regs[usize::from(reg)]);
         Some(Site {
            at:   step.at,
            slot: arg(slot),
            call: Call {
               callee,
               args: std::array::from_fn(|at| arg(ix.isa.slot_arg(at))),
            },
         })
      })
      .collect()
}

/// Whether `func` loads one of [`NAMES`] and its length, rather than the
/// `CheckboxGroup` or `CheckboxMsg` names that share the prefix.
fn names_checkbox(ix: &Index<'_>, func: &Func<'_>) -> bool {
   let steps = func.flat_steps();
   let regs = regs_of(ix, &steps);
   NAMES.iter().any(|name| {
      let loads = steps.iter().any(|step| {
         matches!(step.op, Op::Addr { target, .. }
            if ix.image.read(target, name.len()) == Some(*name))
      });
      let len = u64::try_from(name.len()).unwrap_or(u64::MAX);
      let stores_len = steps.iter().zip(&regs).any(|(step, regs)| {
         match step.op {
            Op::Store { value: Value::Imm(imm), .. } => imm == len,
            Op::Store { value: Value::Reg(reg), .. } => regs[usize::from(reg)] == Val::Imm(len),
            Op::StorePair { values, .. } => {
               values.iter().any(|&reg| regs[usize::from(reg)] == Val::Imm(len))
            },
            _ => false,
         }
      });
      loads && stores_len
   })
}

/// A call with the return slot it passes and where it sits.
struct Site {
   at:   usize,
   slot: Val,
   call: Call,
}
