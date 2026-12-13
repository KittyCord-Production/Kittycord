//! The menu a GIF in the GIF picker opens on a right click, built on
//! mana-html's hosted `ContextMenu`, and the GIF it opens on.

use std::ops::Range;

use crate::{
   Found,
   index::{
      Index,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Regs,
         Val,
         imm_of,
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
      arg_offset,
      copies,
      regs_of,
      seeded_steps,
      serde_layout,
   },
   one,
   only,
};

/// Room the runtime reserves for a hosted menu item.
pub const ITEM_CAP: usize = 0x200;
/// Room the runtime reserves for a hosted `ContextMenu`.
pub const MENU_CAP: usize = 0x200;
/// Room the runtime reserves for an item's entry, which takes the handler.
pub const ENTRY_CAP: usize = 0x100;
/// Room the runtime reserves for the icon `with_icon` reads.
pub const ICON_CAP: usize = 0x20;

/// The id of the menu's own "Copy Link" row.
const COPY_LINK: &[u8] = b"gif-picker-copy-link";
/// The id of the menu's "Favorite" row, which a second, copy-only menu lacks.
const FAVORITE: &[u8] = b"gif-picker-favorite";
/// The id of the element a picker GIF's menu hangs on.
const RESULT_MENU: &[u8] = b"gif-result-menu";

/// The GIF picker's menu builder and the hosted item constructors its "Copy
/// Link" row goes through.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct GifMenu {
   /// `build(out, url: &String) -> out`, the `ContextMenu` built in `out`.
   pub build:      usize,
   /// `item_new(out, id, id_len, label: &SharedString) -> out`.
   pub item_new:   usize,
   /// `with_icon(out, item, &icon) -> out`.
   pub with_icon:  usize,
   /// The icon `with_icon` reads: this word first, the icon's `u16` at
   /// `icon`.
   pub icon_tag:   u64,
   pub icon:       usize,
   /// `on_click(out, entry, rc, vtable) -> out`, moving the item's entry at
   /// `entry`, `entry_size` bytes, with the `Rc<dyn Fn>` set.
   pub on_click:   usize,
   pub entry:      usize,
   pub entry_size: usize,
   /// `push(out, menu, item) -> out`, moving the menu and the item in and the
   /// menu out.
   pub push:       usize,
   pub item_size:  usize,
   pub menu_size:  usize,
}

/// `GifItem`, the picker's GIF, and its clone, which the tile render makes of
/// each GIF it draws.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct GifItem {
   /// `clone(out, item) -> out`.
   pub clone:   usize,
   pub url:     usize,
   pub src:     usize,
   pub gif_src: usize,
   pub width:   usize,
   pub height:  usize,
}

/// The four argument registers every function here takes.
fn args(ix: &Index<'_>) -> Found<[Reg; 4]> {
   match [0, 1, 2, 3].map(|n| ix.isa.arg(n)) {
      [Some(first), Some(second), Some(third), Some(fourth)] => Ok([first, second, third, fourth]),
      _ => Err(format!("no argument registers for {:?}", ix.isa)),
   }
}

fn val(regs: &Regs, reg: Reg) -> Val {
   regs[usize::from(reg)]
}

/// The stack slot `value` points at.
const fn slot(value: Val) -> Option<isize> {
   match value {
      Val::Stack(at) => Some(at),
      _ => None,
   }
}

/// The one function loading `text`, and the address it loads.
fn loaded_once(ix: &Index<'_>, text: &[u8], what: &str) -> Found<(usize, usize)> {
   only(
      ix.text(text)
         .into_iter()
         .flat_map(|hit| {
            ix.loads_of(hit..hit + 1)
               .into_iter()
               .filter_map(move |(site, _)| Some((hit, ix.function(site)?.start)))
         })
         .collect(),
      what,
   )
}

/// The function loading Copy Link's id, and that id. Builds from 101557 also
/// build a copy-only menu, so the picker's is the one loading Favorite's id
/// too, or called by the one that does.
fn builder(ix: &Index<'_>) -> Found<(usize, usize)> {
   let loads = ix
      .text(COPY_LINK)
      .into_iter()
      .flat_map(|hit| {
         ix.loads_of(hit..hit + 1)
            .into_iter()
            .filter_map(move |(site, _)| Some((hit, ix.function(site)?.start)))
      })
      .collect::<Vec<_>>();
   if loads.len() <= 1 {
      return only(loads, "GIF picker menu builder");
   }
   // Windows pools the ids without a NUL, where `literal` finds no start.
   let favorites = ix
      .text(FAVORITE)
      .into_iter()
      .flat_map(|hit| ix.loaders(hit..hit + 1))
      .chain(ix.literal(FAVORITE).iter().copied())
      .map(|func| func.start)
      .collect::<Vec<_>>();
   // Windows x64 builds the Copy Link menu in a helper the picker's builder
   // calls before adding Favorite.
   let picks = |build: usize| {
      favorites.contains(&build)
         || ix.func(build).is_ok_and(|func| {
            func
               .callers()
               .iter()
               .any(|caller| favorites.contains(&caller.start))
         })
   };
   only(
      loads
         .into_iter()
         .filter(|&(_, build)| picks(build))
         .collect(),
      "GIF picker menu builder",
   )
}

/// Each call's step and target.
fn calls(steps: &[Step]) -> Vec<(usize, usize)> {
   steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         match step.op {
            Op::Call(target) => Some((at, target)),
            _ => None,
         }
      })
      .collect()
}

/// A store into a stack slot: the field, its size, and what it wrote.
struct Stored {
   field: isize,
   size:  u8,
   held:  Val,
   imm:   Option<u64>,
}

/// The stores into the stack slot `base` in `steps[range]`.
fn stores_into(steps: &[Step], regs: &[Regs], range: Range<usize>, base: isize) -> Vec<Stored> {
   range
      .filter_map(|at| {
         let Op::Store {
            value,
            base: reg,
            offset,
            size,
         } = steps.get(at)?.op
         else {
            return None;
         };
         let held = match value {
            Value::Reg(reg) => val(&regs[at], reg),
            Value::Imm(imm) => Val::Imm(imm),
         };
         Some(Stored {
            field: slot(val(&regs[at], reg))? + offset - base,
            size,
            held,
            imm: imm_of(value, &regs[at]),
         })
      })
      .collect()
}

/// The builder is the one function naming "Copy Link"'s id. It builds that
/// row `item_new(id) -> with_icon(icon) -> on_click(closure)` and pushes it
/// into the menu it returns:
///
/// ```text
/// lea rsi, [id]; push 0x14; pop rdx; lea rcx, [label]; call item_new
/// mov word ptr [icon + 8], 0x177; mov qword ptr [icon], 6
/// lea rdi, [b]; lea rsi, [item]; lea rdx, [icon]; call with_icon
/// lea rdi, [item]; lea rsi, [b]; mov rdx, rsp; call on_click::<F>
/// mov rdi, rbx; lea rsi, [menu]; lea rdx, [item]; call push
/// ```
///
/// `on_click::<F>` is the closure's own copy, so [`setter`] finds the
/// handler setter it ends in.
pub fn gif_menu(ix: &Index<'_>) -> Found<GifMenu> {
   let [out, first, second, _] = args(ix)?;
   let (id, build) = builder(ix)?;
   let steps = seeded_steps(ix, ix.func(build)?.flat_steps(), &[(out, 0)]);
   let regs = regs_of(ix, &steps);
   let calls = calls(&steps);
   let id_len = u64::try_from(COPY_LINK.len()).map_err(|err| err.to_string())?;
   let named = calls
      .iter()
      .position(|&(at, _)| {
         val(&regs[at], first) == Val::Addr(id) && val(&regs[at], second) == Val::Imm(id_len)
      })
      .ok_or("GIF picker menu: no item named Copy Link's id")?;
   let (new_at, item_new) = calls[named];
   let item = slot(val(&regs[new_at], out)).ok_or("GIF picker menu: the item is not a local")?;
   // 2.0.101321 pushes into a local menu and extends it into the return slot
   // after.
   let &[(icon_at, with_icon), (click_at, wrapper), (push_at, push), ..] = &calls[named + 1..]
   else {
      return Err("GIF picker menu: fewer than 3 calls after the item".to_owned());
   };
   if slot(val(&regs[icon_at], first)) != Some(item)
      || val(&regs[click_at], first) != val(&regs[icon_at], out)
      || val(&regs[push_at], second) != val(&regs[click_at], out)
   {
      return Err("GIF picker menu: the item does not go icon, click, push".to_owned());
   }

   let spec =
      slot(val(&regs[icon_at], second)).ok_or("GIF picker menu: the icon is not a local")?;
   let words = stores_into(&steps, &regs, new_at + 1..icon_at, spec);
   let icon_tag = words
      .iter()
      .find(|word| word.field == 0 && word.size == 8)
      .and_then(|word| word.imm)
      .ok_or("GIF picker menu: no icon tag")?;
   let icon = words
      .iter()
      .find(|word| word.field > 0 && word.size == 2 && word.imm.is_some())
      .and_then(|word| usize::try_from(word.field).ok())
      .filter(|&icon| (8..=ICON_CAP - 2).contains(&icon))
      .ok_or("GIF picker menu: no icon id")?;

   let (on_click, entry, entry_size) = setter(ix, wrapper)?;
   let (item_size, menu_size) = push_sizes(ix, push)?;
   if item_size > ITEM_CAP
      || menu_size > MENU_CAP
      || entry_size > ENTRY_CAP
      || entry
         .checked_add(entry_size)
         .is_none_or(|end| end > item_size)
   {
      return Err(format!(
         "GIF picker menu: item {item_size:#x}, menu {menu_size:#x}, entry \
          {entry:#x}+{entry_size:#x}"
      ));
   }
   Abi::plain(&[Ptr, Ptr]).check(ix, "GIF menu build", build)?;
   Abi::plain(&[Ptr, Ptr, Scalar, Ptr]).check(ix, "MenuItem::new", item_new)?;
   Abi::plain(&[Ptr, Ptr, Ptr]).check(ix, "MenuItem::with_icon", with_icon)?;
   Ok(GifMenu {
      build,
      item_new,
      with_icon,
      icon_tag,
      icon,
      on_click,
      entry,
      entry_size,
      push,
      item_size,
      menu_size,
   })
}

/// The handler setter behind the closure's `on_click::<F>`, with the entry it
/// moves, as `(setter, entry, size)`. The wrapper copies the item's entry to
/// a local, its last word through a register, and hands it to a callee that
/// boxes the closure and calls the setter with its `Rc` and vtable:
///
/// ```text
/// mov rax, [item + entry + size - 8]; lea rsi, [local]; mov [rsi + size - 8], rax
/// call box::<F>
///    lea rcx, [vtable]; call on_click
/// ```
fn setter(ix: &Index<'_>, wrapper: usize) -> Found<(usize, usize, usize)> {
   let [_, first, _, fourth] = args(ix)?;
   let steps = seeded_steps(ix, ix.func(wrapper)?.flat_steps(), &[(first, 0)]);
   let regs = regs_of(ix, &steps);
   let copied = copies(ix, &steps, &regs);
   let (entry, size, boxer) = calls(&steps)
      .into_iter()
      .find_map(|(at, callee)| {
         let local = val(&regs[at], first);
         let local = slot(local).filter(|_| arg_offset(local).is_none())?;
         let last = stores_into(&steps, &regs, 0..at, local)
            .into_iter()
            .filter_map(|word| {
               let Val::Spilled { slot, bias: 0 } = word.held else {
                  return None;
               };
               let from = arg_offset(Val::Stack(slot))?;
               (word.size == 8 && word.field >= 0).then_some((word.field, from))
            })
            .max();
         if let Some((field, from)) = last {
            let entry = usize::try_from(from - field).ok()?;
            return Some((entry, usize::try_from(field).ok()? + 8, callee));
         }
         // macOS x64 copies the whole entry with `rep movsb`.
         copied
            .iter()
            .filter(|copy| copy.step < at && slot(copy.dest) == Some(local))
            .find_map(|copy| {
               let entry = usize::try_from(arg_offset(copy.src)?).ok()?;
               Some((entry, copy.len, callee))
            })
      })
      .ok_or("GIF picker menu: on_click copies no entry")?;
   let steps = ix.func(boxer)?.flat_steps();
   let regs = regs_of(ix, &steps);
   let setters = calls(&steps)
      .into_iter()
      .filter(|&(at, _)| {
         matches!(val(&regs[at], fourth), Val::Addr(_)) && slot(val(&regs[at], first)).is_some()
      })
      .map(|(_, callee)| callee)
      .collect::<Vec<_>>();
   let setter = one("GIF picker menu handler setter", &setters)?;
   Ok((setter, entry, size))
}

/// The item and menu sizes from `push`'s copies, as `(item, menu)`: the
/// menu's is the one into the return slot, every other one an item's.
fn push_sizes(ix: &Index<'_>, push: usize) -> Found<(usize, usize)> {
   let [out, ..] = args(ix)?;
   let steps = seeded_steps(ix, ix.func(push)?.flat_steps(), &[(out, 0)]);
   let regs = regs_of(ix, &steps);
   let copied = copies(ix, &steps, &regs);
   let lens = |into_out: bool| {
      copied
         .iter()
         .filter(|copy| (arg_offset(copy.dest) == Some(0)) == into_out)
         .map(|copy| copy.len)
         .collect()
   };
   let menu = only(lens(true), "GIF picker menu push's menu copy")?;
   let item = only(lens(false), "GIF picker menu push's item copy")?;
   Ok((item, menu))
}

/// `GifItem`'s field offsets.
struct Fields {
   url:     usize,
   src:     usize,
   gif_src: usize,
   width:   usize,
   height:  usize,
}

/// `GifItem`'s fields from its serializer.
fn serde_fields(ix: &Index<'_>) -> Found<Fields> {
   let names: [&[u8]; 6] = [b"url", b"src", b"gif_src", b"width", b"height", b"video"];
   let fields = serde_layout::serializer(ix, b"GifItem", &names)?.steps();
   let field = |name: &[u8]| serde_layout::offset(ix, &fields, name);
   let found = Fields {
      url:     field(b"url")?,
      src:     field(b"src")?,
      gif_src: field(b"gif_src")?,
      width:   field(b"width")?,
      height:  field(b"height")?,
   };
   let string = serde_layout::field_serializer(ix, &fields, b"url")?;
   if serde_layout::field_serializer(ix, &fields, b"src")? != string
      || serde_layout::field_serializer(ix, &fields, b"gif_src")? != string
      || !serde_layout::serializes_string(ix, string)?
   {
      return Err("GifItem's url, src and gif_src are not one String layout".to_owned());
   }
   Ok(found)
}

/// `GifItem`'s fields from what the tile render hands its menu, on builds
/// from 101321, which dropped `GifItem`'s serde impl. `pick(out, &gif)`
/// clones the url, tests src's text, takes `gif_src` unless it is empty, and
/// copies width and height as one word.
fn picked_fields(ix: &Index<'_>, render: usize, menu_name: usize) -> Found<Fields> {
   let [_, second, _, fourth] = args(ix)?;
   let steps = seeded_steps(ix, ix.func(render)?.flat_steps(), &[(fourth, 0)]);
   let regs = regs_of(ix, &steps);
   let lea = steps
      .iter()
      .position(|step| matches!(step.op, Op::Addr { target, .. } if target == menu_name))
      .ok_or("GIF tile render: the menu's name load not decoded")?;
   let pick = calls(&steps[..lea])
      .into_iter()
      .rev()
      .find(|&(at, _)| arg_offset(unspilled(&steps, &regs, at, val(&regs[at], second))) == Some(0))
      .map(|(_, callee)| callee)
      .ok_or("GIF tile render lends the GIF to no call before its menu")?;

   let steps = seeded_steps(ix, ix.func(pick)?.flat_steps(), &[(second, 0)]);
   let regs = regs_of(ix, &steps);
   let mut loads = Vec::new();
   let mut lent = Vec::new();
   for (step, regs) in steps.iter().zip(&regs) {
      match step.op {
         Op::Load {
            base, offset, size, ..
         } => loads.extend(arg_offset(val(regs, base)).map(|field| (field + offset, size))),
         Op::Call(_) => lent.extend(arg_offset(val(regs, second)).filter(|&field| field > 0)),
         _ => {},
      }
   }
   let word = |at: isize| loads.contains(&(at, 8));
   let mut strings = Vec::new();
   for &(at, _) in &loads {
      let string = at - 8;
      if word(string + 8) && word(string + 16) && !strings.contains(&string) {
         strings.push(string);
      }
   }
   lent.retain(|field| !strings.contains(field));
   lent.dedup();
   let url = one("GIF menu pick's url clones", &lent)?;
   let [src, gif_src] = <[isize; 2]>::try_from(strings)
      .map_err(|strings| format!("GIF menu pick reads Strings at {strings:x?}"))?;
   let in_string = |at: isize| {
      [url, src, gif_src]
         .iter()
         .any(|&field| (field..field + 24).contains(&at))
   };
   let size = loads
      .iter()
      .find(|&&(at, size)| size == 8 && !in_string(at))
      .map(|&(at, _)| at)
      .ok_or("GIF menu pick copies no width and height")?;
   let field = |at: isize| usize::try_from(at).map_err(|err| err.to_string());
   Ok(Fields {
      url:     field(url)?,
      src:     field(src)?,
      gif_src: field(gif_src)?,
      width:   field(size)?,
      height:  field(size + 4)?,
   })
}

/// `GifItem`'s fields from its serializer, and its clone from the tile render.
///
/// The render hangs the menu on each GIF. It clones the GIF into a local, then
/// clones that local's url for the menu just before naming it:
///
/// ```text
/// lea rdi, [gif]; mov rsi, item; call GifItem::clone
/// lea rdi, [url]; lea rsi, [gif + url]; call String::clone
/// lea rax, ["gif-result-menu"]
/// ```
///
/// From build 100825 the render borrows the GIF as its fourth argument, and
/// each caller clones it into a local and moves that into the slot it passes.
pub fn gif_item(ix: &Index<'_>) -> Found<GifItem> {
   let [out, first, _, fourth] = args(ix)?;
   let (menu_name, render) = loaded_once(ix, RESULT_MENU, "GIF tile render")?;
   let serde = serde_fields(ix);
   let from_serde = serde.is_ok();
   let Fields {
      url,
      src,
      gif_src,
      width,
      height,
   } = match serde {
      Ok(fields) => fields,
      Err(err) => {
         picked_fields(ix, render, menu_name).map_err(|picked| format!("{err}; {picked}"))?
      },
   };
   let is_clone = |clone| copies_size(ix, clone, width, height);
   let clone = if from_serde {
      let steps = seeded_steps(ix, ix.func(render)?.flat_steps(), &[(fourth, 0)]);
      let regs = regs_of(ix, &steps);
      let lea = steps
         .iter()
         .position(|step| matches!(step.op, Op::Addr { target, .. } if target == menu_name))
         .ok_or("GIF tile render: the menu's name load not decoded")?;
      let url_clone = steps[..lea]
         .iter()
         .rposition(flow::calls)
         .ok_or("GIF tile render: no url clone before the menu")?;
      let url_val = unspilled(&steps, &regs, url_clone, val(&regs[url_clone], first));
      let url_offset = isize::try_from(url).map_err(|err| err.to_string())?;
      if arg_offset(url_val) == Some(url_offset) {
         borrowed_clone(ix, render, is_clone)?
      } else {
         let url_at = slot(url_val)
            .filter(|&at| arg_offset(Val::Stack(at)).is_none())
            .ok_or("GIF tile render: the url is not a local")?;
         let gif = url_at - url_offset;
         calls(&steps[..url_clone])
            .into_iter()
            .find(|&(at, _)| slot(val(&regs[at], out)) == Some(gif))
            .map(|(_, callee)| callee)
            .ok_or("GIF tile render: no GifItem clone")?
      }
   } else {
      borrowed_clone(ix, render, is_clone)?
   };

   if !is_clone(clone)? {
      return Err(format!(
         "GifItem clone {clone:#x} does not copy width and height"
      ));
   }
   Ok(GifItem {
      clone,
      url,
      src,
      gif_src,
      width,
      height,
   })
}

/// `value` at `steps[at]`, following each reload of a spilled word back to
/// the last store into its slot before it.
fn unspilled(steps: &[Step], regs: &[Regs], mut at: usize, mut value: Val) -> Val {
   for _ in 0..4 {
      let Val::Spilled { slot: spill, bias } = value else {
         return value;
      };
      let Some((store, held)) = steps[..at].iter().enumerate().rev().find_map(|(j, step)| {
         let Op::Store {
            value: Value::Reg(reg),
            base,
            offset,
            size: 8,
         } = step.op
         else {
            return None;
         };
         (slot(val(&regs[j], base)).map(|b| b + offset) == Some(spill))
            .then(|| (j, val(&regs[j], reg)))
      }) else {
         return Val::Unknown;
      };
      value = match held {
         Val::Stack(held) => Val::Stack(held + bias),
         Val::Spilled { slot, bias: inner } => {
            Val::Spilled {
               slot,
               bias: inner + bias,
            }
         },
         _ => return Val::Unknown,
      };
      at = store;
   }
   Val::Unknown
}

/// The clone each caller of the tile render makes of the GIF it lends it:
/// `clone(local)`, then that local, or a copy of it, passed as the render's
/// fourth argument.
fn borrowed_clone(
   ix: &Index<'_>,
   render: usize,
   is_clone: impl Fn(usize) -> Found<bool>,
) -> Found<usize> {
   let [out, _, _, fourth] = args(ix)?;
   let mut found = Vec::new();
   for site in ix.call_sites(render) {
      let Some(caller) = ix.function(site) else {
         continue;
      };
      let steps = caller.flat_steps();
      let regs = regs_of(ix, &steps);
      let Some(call) = steps.iter().position(|step| step.at == site) else {
         continue;
      };
      let Some(lent) = slot(unspilled(&steps, &regs, call, val(&regs[call], fourth))) else {
         continue;
      };
      // The local the GIF was cloned into: the lent slot, or the source of a
      // copy into it.
      let mut cloned = vec![lent];
      let copied = copies(ix, &steps[..call], &regs[..call]);
      while let Some(src) = copied.iter().find_map(|copy| {
         slot(copy.src).filter(|src| {
            slot(copy.dest).is_some_and(|dest| cloned.contains(&dest)) && !cloned.contains(src)
         })
      }) {
         cloned.push(src);
      }
      for (at, callee) in calls(&steps[..call]).into_iter().rev() {
         if !slot(val(&regs[at], out)).is_some_and(|at| cloned.contains(&at)) {
            continue;
         }
         // From 101321 some callers clone through `Option<&GifItem>::cloned`.
         let inner = ix.func(callee).map_or_else(|_| Vec::new(), |func| func.calls());
         if let Some(clone) = std::iter::once(callee)
            .chain(inner)
            .map(|candidate| is_clone(candidate).map(|yes| yes.then_some(candidate)))
            .find_map(Result::transpose)
         {
            found.push(clone?);
            break;
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   only(found, "GIF tile render callers' GifItem clone")
}

/// Whether `clone(out, item)` stores the `u32` width and height into `out`.
fn copies_size(ix: &Index<'_>, clone: usize, width: usize, height: usize) -> Found<bool> {
   let [out, ..] = args(ix)?;
   let steps = seeded_steps(ix, ix.func(clone)?.flat_steps(), &[(out, 0)]);
   let regs = regs_of(ix, &steps);
   let stored = steps
      .iter()
      .zip(&regs)
      .filter_map(|(step, regs)| {
         let Op::Store {
            base, offset, size, ..
         } = step.op
         else {
            return None;
         };
         Some((arg_offset(val(regs, base))? + offset, size))
      })
      .collect::<Vec<_>>();
   let copies_u32 =
      |field: usize| isize::try_from(field).is_ok_and(|field| stored.contains(&(field, 4)));
   Ok(copies_u32(width) && copies_u32(height))
}
