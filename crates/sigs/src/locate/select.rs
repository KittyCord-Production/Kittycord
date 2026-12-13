//! Mana's hosted `Select` (`mana_html::hosted::select::Select`).
//!
//! Read off the devtools Krisp model picker, which builds one by `new`,
//! `label`, `options`, `value`, `on_change` and `into_any_element`, with its
//! options made just before by `SelectOption::new` and `Vec::push`.

use std::collections::HashMap;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Op,
   },
   locate::{
      abi::{
         Abi,
         Arg::{
            Ptr,
            Scalar,
         },
      },
      copies,
      gpui::anchored,
      gpui_layout::handler_store,
      regs_of,
      vec_push::VecPush,
   },
};

const ANCHOR: &[u8] = b"devtools-krisp-model-override";
/// The picker builds three options.
const OPTIONS: usize = 3;
/// How far into the literal blob the picker's i18n keys sit.
const BLOB: usize = 0x400;

/// Discord's `Select` builders. Each builder takes its return slot first and
/// moves `self` in from the second argument.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Select {
   /// `Select::new(sret, id ptr, id len)`, keeping the id as a `&'static str`.
   pub new:         usize,
   /// `Select::options(sret, self, &Vec<SelectOption>)`, moving the `Vec`.
   pub options:     usize,
   /// `Select::value(sret, self, &Option<String>)`, moving the `String`.
   pub value:       usize,
   /// `Select::into_any_element(sret, &self, &Location)`.
   pub into_any:    usize,
   /// `SelectOption::new(sret, value ptr, value len, &label)`, moving the
   /// label `SharedString`.
   pub option_new:  usize,
   /// How the picker appends each option to its `Vec<SelectOption>`.
   pub option_push: VecPush,
   pub size:        usize,
   pub option_size: usize,
   /// The `Option<Rc<dyn Fn(&SharedString, &mut Window, &mut App)>>`
   /// `on_change` writes, its data pointer and then its vtable.
   pub on_change:   usize,
}

impl Select {
   /// `self`, once each function the runtime calls still takes what it
   /// passes.
   fn checked(self, ix: &Index<'_>) -> Found<Self> {
      Abi::sret(&[Ptr, Scalar]).check(ix, "Select::new", self.new)?;
      Abi::sret(&[Ptr, Ptr]).check(ix, "Select::into_any", self.into_any)?;
      Abi::sret(&[Ptr, Scalar, Ptr]).check(ix, "SelectOption::new", self.option_new)?;
      Ok(self)
   }
}

pub fn select(ix: &Index<'_>) -> Found<Select> {
   builders(ix)?.checked(ix)
}

fn builders(ix: &Index<'_>) -> Found<Select> {
   let (page, anchor, hit) = anchored(ix, ANCHOR)?;
   let steps = page.steps();
   let calls = page.calls_at();
   let loads_between = |from: usize, to: usize| {
      steps
         .iter()
         .filter(move |step| (from..to).contains(&step.at))
         .filter_map(|step| {
            match step.op {
               Op::Addr { target, .. } => Some(target),
               _ => None,
            }
         })
   };
   let split = calls.partition_point(|&(site, _)| site < anchor);
   let (before, after) = calls.split_at(split);

   let &[(new_site, new), ref rest @ ..] = after else {
      return Err("the Krisp model picker makes no calls".to_owned());
   };
   // `into_any_element` is `#[track_caller]`, so its call loads a `Location`.
   let mut previous = new_site;
   let mut built = Vec::new();
   let mut into_any = None;
   for &(site, callee) in rest {
      let loads = loads_between(previous, site).collect::<Vec<_>>();
      previous = site;
      if loads.iter().any(|&target| ix.location_at(target).is_some()) {
         into_any = Some(callee);
         break;
      }
      // The i18n lookups take keys from the picker's literal blob.
      if !loads
         .iter()
         .any(|target| (hit..hit + BLOB).contains(target))
      {
         built.push(callee);
      }
   }
   let into_any = into_any.ok_or("Select::into_any_element not found")?;
   let (_, size) = built
      .iter()
      .find_map(|&callee| handler_store(ix, callee))
      .ok_or("Select::on_change not found")?;
   let moves = moves(ix, &page, size);
   built.retain(|callee| !moves.contains(callee));
   let (change_at, (on_change, _)) = built
      .iter()
      .enumerate()
      .find_map(|(at, &callee)| Some((at, handler_store(ix, callee)?)))
      .ok_or("Select::on_change not found")?;
   let [label, options, ..] = built[..] else {
      return Err("Select's label and options setters not found".to_owned());
   };
   // Each setter moves the whole `Select` through.
   let moves_select = |setter: usize| -> Found<bool> {
      let steps = ix.func(setter)?.flat_steps();
      let regs = regs_of(ix, &steps);
      Ok(copies(ix, &steps, &regs)
         .iter()
         .any(|copy| copy.len == size))
   };
   // Other calls, like a `String` clone, can sit between `value` and
   // `on_change`.
   let value = *built[..change_at]
      .iter()
      .rev()
      .find(|&&callee| moves_select(callee).is_ok_and(|moved| moved))
      .ok_or("Select::value not found")?;
   for (what, setter) in [("label", label), ("options", options)] {
      if !moves_select(setter)? {
         return Err(format!(
            "Select::{what} doesn't move a {size:#x}-byte Select"
         ));
      }
   }

   let (option_new, option_push) = option_builders(ix, before)?;
   Ok(Select {
      new,
      options,
      value,
      into_any,
      option_new,
      option_push,
      size,
      option_size: option_push.size(),
      on_change,
   })
}

/// `SelectOption::new` and how the picker appends each option, from the
/// calls it makes before its anchor.
fn option_builders(ix: &Index<'_>, before: &[(usize, usize)]) -> Found<(usize, VecPush)> {
   // Each option is `SelectOption::new` then `Vec::push`, which copies the
   // option in.
   let mut pairs = HashMap::<(usize, usize), usize>::new();
   for pair in before.windows(2) {
      *pairs.entry((pair[0].1, pair[1].1)).or_default() += 1;
   }
   let found = pairs
      .into_iter()
      .filter(|&(_, count)| count >= OPTIONS)
      .filter_map(|((option_new, push), _)| {
         if let Ok(push @ VecPush::Inline { .. }) = VecPush::decode(ix, push) {
            return Some((option_new, push));
         }
         let steps = ix.func(push).ok()?.flat_steps();
         let regs = regs_of(ix, &steps);
         let [copy] = copies(ix, &steps, &regs)[..] else {
            return None;
         };
         Some((option_new, VecPush::Function { push, size: copy.len }))
      })
      .collect::<Vec<_>>();
   let &[found] = &found[..] else {
      return Err(format!("{} SelectOption builders", found.len()));
   };
   Ok(found)
}

/// What `page` calls to copy `size` bytes. arm64 builds move the `Select`
/// between builders through `memcpy`, often from an outlined stub, which is
/// no builder.
fn moves(ix: &Index<'_>, page: &Func<'_>, size: usize) -> Vec<usize> {
   let flat = page.flat_steps();
   let regs = regs_of(ix, &flat);
   copies(ix, &flat, &regs)
      .iter()
      .filter(|copy| copy.len == size)
      .filter_map(|copy| {
         match flat[copy.step].op {
            Op::Call(target) | Op::Jump(target) => Some(target),
            _ => None,
         }
      })
      .collect()
}
