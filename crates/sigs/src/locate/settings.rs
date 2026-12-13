//! Desktop User Settings: page 24, the sidebar and page changes the runtime
//! adds Sunbird's entry with, and the client's optimistic message delete.

use std::collections::HashMap;

use phoenix_hook::{
   arm64::Insn,
   image::Format,
};

use crate::{
   Found,
   index::{
      Func,
      Funcs,
      Index,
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
      CodePatch,
      abi::{
         Abi,
         Arg,
      },
      arm64_b,
      stack_arity,
      vec_push::{
         InlineSite,
         VecPush,
         inline_sites,
      },
      x86_frame,
   },
   one,
   only,
};

/// Page 24's sidebar name `Phoenix` (or `Phoenix Dev`) and its id, both
/// relabeled in place.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SettingsLabel {
   pub name:   usize,
   /// The id literal the code loads, `DESKTOP_PHOENIX`, `DESKTOP_PHOENIX_DEV`
   /// or `PHOENIX`.
   pub id:     usize,
   /// The `PHOENIX` that ends the id.
   pub suffix: usize,
   /// `fn(page) -> Text` through the return slot, every page's translated
   /// name.
   pub func:   usize,
}

/// The page-name function: it loads an id holding `PHOENIX`, a `Phoenix`
/// name, and Language & Time's id.
///
/// COFF and Mach-O builds pack them as `PhoenixDESKTOP_PHOENIX`, ELF
/// builds place them apart, and Linux builds after 2233 drop `DESKTOP_`.
/// Development builds (2.0.100825) name the page `Phoenix Dev`, id
/// `DESKTOP_PHOENIX_DEV`, while Windows and macOS System page names carry a
/// plain `PhoenixPHOENIX` that only lacks Language & Time. Stable 2.0.101321
/// names both a `Phoenix` page and the last gated one, `Phoenix Dev`, which
/// is the page the visibility guard shows.
pub fn settings_label(ix: &Index<'_>) -> Found<SettingsLabel> {
   const NAME: &[u8] = b"Phoenix";
   const DEV: &[u8] = b" Dev";
   const ID: &[u8] = b"PHOENIX";
   const PREFIX: &[u8] = b"DESKTOP_";
   const ID_DEV: &[u8] = b"_DEV";
   const SIBLING: &[u8] = b"LANGUAGE_AND_TIME";

   let dev_name = |name: usize| ix.image.read(name + NAME.len(), DEV.len()) == Some(DEV);
   let names_page = |name: usize| {
      let after = name + NAME.len() + if dev_name(name) { DEV.len() } else { 0 };
      ix.image.read(name, NAME.len()) == Some(NAME) && !continues_prose(ix, after)
   };
   let dev_id = |suffix: usize| ix.image.read(suffix + ID.len(), ID_DEV.len()) == Some(ID_DEV);
   let mut found = Vec::new();
   for suffix in ix.text(ID) {
      let prefixed = suffix
         .checked_sub(PREFIX.len())
         .filter(|&start| ix.image.read(start, PREFIX.len()) == Some(PREFIX));
      for id in prefixed.into_iter().chain([suffix]) {
         for func in ix.loaders(id..id + 1) {
            let loads = func.loads();
            if !loads
               .iter()
               .any(|&at| ix.image.read(at, SIBLING.len()) == Some(SIBLING))
            {
               continue;
            }
            let names = loads
               .into_iter()
               .filter(|&name| names_page(name) && dev_name(name) == dev_id(suffix));
            found.extend(names.map(|name| (name, id, suffix, func.start)));
         }
      }
   }
   if found.iter().any(|&(name, ..)| dev_name(name)) {
      found.retain(|&(name, ..)| dev_name(name));
   }
   let (name, id, suffix, func) = only(found, "settings label loader")?;
   Ok(SettingsLabel {
      name,
      id,
      suffix,
      func,
   })
}

/// Whether the byte at `at` carries on a sentence, as in 2.0.3's Phoenix page
/// blurb "Phoenix is the Discord app rebuilt in Rust", which its page body
/// loads beside `DESKTOP_PHOENIX`.
fn continues_prose(ix: &Index<'_>, at: usize) -> bool {
   ix.image
      .read(at, 1)
      .is_some_and(|byte| byte[0] == b' ' || byte[0].is_ascii_lowercase())
}

/// A `cmp page - 9, span` that sends pages outside 9 to `9 + span` to
/// "visible".
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct VisibilityGuard {
   pub cmp:  usize,
   pub len:  u8,
   /// 15 up to 2.0.100825, 16 on 2.0.101321, which added a page before it.
   pub span: u8,
}

impl VisibilityGuard {
   /// The last flag-gated page, Phoenix's own, which the lowered guard shows.
   #[must_use]
   pub const fn page(&self) -> u8 {
      FIRST_GATED + self.span
   }

   /// The x86-64 `cmp r32, imm8` immediate byte.
   #[must_use]
   pub const fn imm8(&self) -> usize {
      self.cmp + self.len as usize - 1
   }

   /// The arm64 guard's `cmp wN, #span`, with `span - 1`.
   #[must_use]
   pub const fn lowered(&self, cmp: u32) -> u32 {
      (cmp & !(0xFFF << 10)) | ((self.span as u32 - 1) << 10)
   }
}

const FIRST_GATED: u8 = 9;

/// Every copy of `is_page_visible`'s page-range guard, which the runtime
/// lowers so the last gated page is always shown.
///
/// Pages 9 to `9 + span` switch on flags through a jump table and the rest
/// are visible, so each copy has `page - 9`, a compare with the span, a
/// branch, and soon after the table's address. Builds before 2.0.3 open with
/// it; 2.0.3 first tests a new flag and handles a few pages, about 20
/// instructions in.
pub fn settings_visibility(ix: &Index<'_>) -> Found<Vec<VisibilityGuard>> {
   const HEAD: usize = 32;
   const OPENS: usize = 24;
   const TABLE: usize = 8;
   // macOS's `push rbp; mov rbp, rsp`.
   const FRAME: usize = 2;
   const SPANS: std::ops::RangeInclusive<u64> = 12..=24;

   let guard = |head: &[Step]| {
      (1..OPENS.min(head.len().saturating_sub(1))).find_map(|at| {
         let Op::Cmp { reg, value } = head[at].op else {
            return None;
         };
         let span = u8::try_from(value).ok().filter(|_| SPANS.contains(&value))?;
         let table = head[at + 2..head.len().min(at + 2 + TABLE)]
            .iter()
            .any(|step| matches!(step.op, Op::Addr { .. }));
         // arm64 2.0.3 sets a flag between the subtract and the compare.
         let subtracted = (at.saturating_sub(2)..at).rev().any(|from| {
            subtracts(ix, &head[from]) == Some((reg, u64::from(FIRST_GATED)))
               && head[from + 1..at]
                  .iter()
                  .all(|step| step.writes & 1 << reg == 0)
         });
         (matches!(head[at + 1].op, Op::Branch(_)) && table && subtracted).then_some(
            VisibilityGuard {
               cmp: head[at].at,
               len: head[at].len,
               span,
            },
         )
      })
   };
   // A compare with a span among the first instructions rejects nearly every function cheaply.
   let found = ix
      .heads(FRAME + OPENS, |head| {
         head[x86_frame(ix, head)..]
            .iter()
            .take(OPENS)
            .skip(1)
            .any(|step| matches!(step.op, Op::Cmp { value, .. } if SPANS.contains(&value)))
      })
      .into_iter()
      .filter_map(|func| {
         let head = func.head(FRAME + HEAD);
         guard(&head[x86_frame(ix, &head)..])
      })
      .collect::<Vec<_>>();
   if found.iter().any(|guard| guard.span != found[0].span) {
      return Err(format!("settings visibility guards disagree on the span: {found:x?}"));
   }
   match found.len() {
      1..=4 => Ok(found),
      count => Err(format!("settings visibility guard matched {count} times")),
   }
}

/// `is_page_visible` compiled as a tree of compares, as arm64 2.0.101557
/// builds it, and the branches that make its last gated page always visible.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct VisibilityTree {
   pub page:    u8,
   pub patches: Vec<CodePatch>,
}

/// [`VisibilityTree`] where [`settings_visibility`] finds no range guard.
///
/// The function compares the page with each gated page and returns a flag
/// for those, else `true` from a `mov w, #1` block. The last gated page is
/// the highest compared, and each `cmp page, #last; b.ne visible` becomes a
/// `b visible`, so it no longer reaches its flag.
pub fn settings_visibility_tree(ix: &Index<'_>) -> Found<VisibilityTree> {
   const OPENS: usize = 8;
   const MOST: usize = 0x200;
   const PAGES: std::ops::RangeInclusive<u64> = 9..=40;
   const GATED: usize = 6;
   let compares = |steps: &[Step]| {
      steps
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Cmp { value, .. } if PAGES.contains(&value) => Some(value),
               _ => None,
            }
         })
         .collect::<Vec<_>>()
   };
   let trees = ix
      .heads(OPENS, |head| !compares(head).is_empty())
      .into_iter()
      .filter(|func| func.size() <= MOST && func.calls().is_empty())
      .filter_map(|func| {
         let steps = func.steps();
         let mut pages = compares(&steps);
         pages.sort_unstable();
         pages.dedup();
         let &last = pages.last().filter(|_| pages.len() >= GATED)?;
         // The visible block sets the result to 1 and joins the return.
         let visible = |target: usize| {
            steps.iter().position(|step| step.at == target).is_some_and(|at| {
               matches!(steps[at].op, Op::Imm { value: 1, .. })
                  && matches!(steps.get(at + 1).map(|step| step.op), Some(Op::Jump(_)))
            })
         };
         let sites = steps
            .windows(2)
            .filter(|pair| matches!(pair[0].op, Op::Cmp { value, .. } if value == last))
            .filter_map(|pair| {
               match (pair[1].op, pair[1].native) {
                  (Op::Branch(target), Native::Arm64(Insn::BCond { cond: 1, .. }))
                     if visible(target) =>
                  {
                     Some((pair[1].at, target))
                  },
                  _ => None,
               }
            })
            .collect::<Vec<_>>();
         let page = u8::try_from(last).ok()?;
         (!sites.is_empty()).then_some((page, sites))
      })
      .collect::<Vec<_>>();
   let [(page, sites)] = &trees[..] else {
      return Err(format!("settings visibility tree matched {} times", trees.len()));
   };
   let patches = sites
      .iter()
      .map(|&(site, target)| CodePatch::at(ix, site, &arm64_b(site, target)?.to_le_bytes()))
      .collect::<Found<Vec<_>>>()?;
   Ok(VisibilityTree {
      page: *page,
      patches,
   })
}

/// `(dst, imm)` for `dst = src - imm` in 32 bits: `lea r32, [r - imm]` or
/// `sub w, w, #imm`.
fn subtracts(ix: &Index<'_>, step: &Step) -> Option<(Reg, u64)> {
   match step.native {
      #[cfg(desktop_locators)]
      Native::X86(iced_x86::Mnemonic::Lea) => {
         let code = ix.image.read(step.at, usize::from(step.len))?;
         let insn = iced_x86::Decoder::with_ip(64, code, step.at as u64, 0).decode();
         let dst = insn.op0_register();
         let disp = insn.memory_displacement64().cast_signed();
         if !dst.is_gpr32() || insn.memory_index() != iced_x86::Register::None || disp >= 0 {
            return None;
         }
         Some((
            Reg::try_from(dst.full_register().number()).ok()?,
            disp.unsigned_abs(),
         ))
      },
      Native::Arm64(phoenix_hook::arm64::Insn::Other(word))
         if word & 0xFFC0_0000 == 0x5100_0000 =>
      {
         Some(((word & 0x1F) as Reg, u64::from((word >> 10) & 0xFFF)))
      },
      _ => None,
   }
}

/// `host::section`, which renders a settings page, and the offset of the
/// active page byte in the state it renders.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Section {
   pub func:        usize,
   pub page_offset: usize,
   pub args:        SectionArgs,
}

/// How `host::section`'s arguments arrive at [`Section::func`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SectionArgs {
   /// `fn(sret, state, data, vtable, window, cx)`.
   Direct,
   /// `fn(sret, span: u16, &(state, data, vtable, window, cx))`, the render
   /// inlined into the profiler span's closure.
   Packed,
}

/// The one function that loads both the Privacy and Notifications pages'
/// loading ids, and the page byte it reads first.
///
/// The byte is read off `self` or a copy of it, at an offset a page byte sits
/// at. 2.0.100825 dropped `account-loading`, which this used to find it by
/// alone.
pub fn settings_section(ix: &Index<'_>) -> Found<Section> {
   const HEAD: usize = 96;

   let func = ix
      .literal(b"privacy-loading")
      .one("settings page loading ids load")?;
   // The hidden return pointer takes the first argument register on x86-64
   // and x8 on arm64, so `self` arrives second or first.
   let this = ix.isa.slot_arg(0).ok_or("no self register")?;
   // 2.0.100825 Linux spills `self` and reloads it before the read.
   let steps = &func.flat_steps()[..];
   let head = &steps[..steps.len().min(HEAD)];
   let page_load = |entry: Reg, from: usize| {
      let mut page_offset = None;
      flow::follow(ix.isa, &head[from..], entry, |step, holds| {
         match step.op {
            // Build 2383 compares the byte in place.
            Op::Load {
               base,
               offset,
               size: 1,
               ..
            }
            | Op::CmpMem {
               base,
               offset,
               size: 1,
               ..
            } if page_offset.is_none() && holds(base) && (0x100..0x2000).contains(&offset) => {
               page_offset = usize::try_from(offset).ok();
            },
            _ => {},
         }
      });
      page_offset
   };
   let packed = || {
      let args = ix.isa.slot_arg(1)?;
      let mut loads = Vec::new();
      flow::follow(ix.isa, head, args, |step, holds| {
         if let Op::Load {
            reg,
            base,
            offset: 0,
            size: 8,
         } = step.op
            && holds(base)
         {
            loads.push((reg, step.at));
         }
      });
      loads
         .into_iter()
         .find_map(|(reg, at)| page_load(reg, head.partition_point(|step| step.at <= at)))
   };
   let (page_offset, args) = page_load(this, 0)
      .map(|offset| (offset, SectionArgs::Direct))
      .or_else(|| packed().map(|offset| (offset, SectionArgs::Packed)))
      .ok_or("settings section active page load not found")?;
   Ok(Section {
      func: func.start,
      page_offset,
      args,
   })
}

/// The User Settings sidebar's entry list, which Sunbird's row joins.
///
/// The sidebar render (the one loader of Log Out's `us-logout` id) moves each
/// entry into a `Vec` through one push. Log Out's row comes from its own
/// constructor right before its push, the last one.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SidebarRows {
   /// The render, with [`settings_section`]'s arguments.
   pub sidebar:       usize,
   pub sidebar_args:  Option<usize>,
   /// `fn(page: u8) -> u8`, the page whose row is selected for the active one
   /// (a subpage's parent). The render only compares its result with its rows'
   /// pages.
   pub selected:      usize,
   /// The pointer the render calls `selected` through, on Linux, where
   /// `selected` is too short for an entry hook.
   pub selected_via:  Option<usize>,
   /// The render's call of `selected`, which macOS rewrites, calling it
   /// directly with no room for an entry hook.
   pub selected_call: usize,
   pub push:          VecPush,
   /// `fn(out, id_ptr, id_len, &SharedString, icon: u16, selected: bool,
   /// danger: bool, &closure)`, boxing the closure with Log Out's click.
   pub row:           usize,
   /// Log Out's click vtable, stored at `click_offset` after the box.
   pub click_vtable:  usize,
   pub click_offset:  usize,
   /// Mana's gear icon, Sunbird's.
   pub gear:          u16,
}

/// Native category constructor, Experience descriptor, and separator tag.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SidebarGroup {
   pub heading:   usize,
   pub after:     usize,
   pub kind:      usize,
   pub separator: u32,
   pub icons:     [u16; 5],
   /// Where an inlined push keeps the `Vec`, as an offset from the entry the
   /// category constructor fills. `len` is read again after the constructor
   /// returns, so its hook can append before the category goes in.
   pub list:      Option<isize>,
}

pub fn settings_sidebar_group(ix: &Index<'_>, rows: &SidebarRows) -> Found<SidebarGroup> {
   let sidebar = ix.func(rows.sidebar)?;
   // arm64 pushes the separator through an outlined stub that sets up the
   // push's arguments.
   let steps = sidebar.flat_steps();
   let (at, last) = category_descriptor(&steps, ix, b"USER_SETTINGS_UTILITY_SECTION")?;
   let (_, first) = category_descriptor(&steps, ix, b"USER_SETTINGS_USER_SECTION")?;
   if last.checked_sub(first).is_none_or(|span| span > 4096) {
      return Err("sidebar category table bounds not found".into());
   }
   let (after, kind) = (first..last)
      .step_by(8)
      .find_map(|addr| {
         category_kind(ix, addr, b"USER_SETTINGS_EXPERIENCE_SECTION").map(|kind| (addr, kind))
      })
      .ok_or("sidebar Experience category not found")?;
   let heading = steps[at + 1..]
      .iter()
      .take(8)
      .find_map(|step| {
         match step.op {
            Op::Call(target) => sidebar.through_outlined(target),
            _ => None,
         }
      })
      .ok_or("sidebar category constructor not found")?;

   let entry_arg = ix.isa.arg(1).ok_or("sidebar push has no entry argument")?;
   let (inline, offset) = match rows.push {
      VecPush::Function { .. } => (HashMap::new(), None),
      VecPush::Inline { grow, .. } => {
         let pushes = inline_sites(ix, &sidebar, grow);
         let (entry, vec) = inline_list(ix, &sidebar, heading, &pushes)?;
         let entries = pushes.iter().map(|site| (site.step, site.vec - vec + entry));
         (entries.collect(), Some(vec - entry))
      },
   };
   let mut stores = HashMap::new();
   let mut separator = None;
   flow::walk(ix.isa, &steps[..at], |index, step, regs| {
      let entry = match (step.op, rows.push) {
         (
            Op::Store {
               value,
               base,
               offset,
               size: 4,
            },
            _,
         ) => {
            if let Val::Stack(base) = regs[usize::from(base)] {
               stores.insert(base + offset, flow::imm_of(value, regs));
            }
            return;
         },
         (Op::Call(target), VecPush::Function { push, .. })
            if sidebar.through_outlined(target) == Some(push) =>
         {
            regs[usize::from(entry_arg)]
         },
         _ if inline.contains_key(&index) => Val::Stack(inline[&index]),
         _ => return,
      };
      separator = match entry {
         Val::Stack(slot) => stores.get(&slot).copied().flatten(),
         _ => None,
      };
   });
   let separator = separator
      .filter(|value| *value < 32)
      .and_then(|value| u32::try_from(value).ok())
      .ok_or("sidebar category separator not found")?;
   Ok(SidebarGroup {
      heading,
      after,
      kind,
      separator,
      icons: [
         "Settings",
         "PuzzlePiece",
         "PaintPalette",
         "Globe",
         "Download",
      ]
      .map(|name| mana_icon(ix, name).unwrap_or(rows.gear)),
      list: offset,
   })
}

/// `(entry, list)`, the frame slots of the entry every category constructor
/// call fills and of the `Vec` the inlined push right after appends it to,
/// reading `len` only once the constructor returns. The runtime appends at
/// that offset from any entry the constructor fills, so the sidebar must be
/// its only caller.
fn inline_list(
   ix: &Index<'_>,
   sidebar: &Func<'_>,
   heading: usize,
   sites: &[InlineSite],
) -> Found<(isize, isize)> {
   const NEAR: usize = 40;
   let slot = ix.isa.slot().ok_or("no return slot register")?;
   let callers = ix.func(heading)?.flat_callers();
   if callers.iter().any(|caller| caller.start != sidebar.start) {
      return Err("the category constructor has callers besides the sidebar".into());
   }
   let steps = sidebar.flat_steps();
   let mut found = Vec::new();
   flow::walk(ix.isa, &steps, |index, step, regs| {
      let Op::Call(target) = step.op else {
         return;
      };
      if sidebar.through_outlined(target) != Some(heading) {
         return;
      }
      let Val::Stack(entry) = regs[usize::from(slot)] else {
         return;
      };
      if let Some(site) = sites
         .iter()
         .find(|site| site.load > index && site.step <= index + NEAR)
      {
         found.push((entry, site.vec));
      }
   });
   found.sort_unstable();
   found.dedup();
   one("inlined category push", &found)
}

fn category_descriptor(steps: &[Step], ix: &Index<'_>, key: &[u8]) -> Found<(usize, usize)> {
   steps
      .iter()
      .enumerate()
      .find_map(|(at, step)| {
         let Op::Addr { target, .. } = step.op else {
            return None;
         };
         category_kind(ix, target, key).map(|_| (at, target))
      })
      .ok_or_else(|| {
         format!(
            "sidebar category {} not found",
            String::from_utf8_lossy(key)
         )
      })
}

fn category_kind(ix: &Index<'_>, addr: usize, key: &[u8]) -> Option<usize> {
   let kind = ix.image.read_usize(addr)?;
   let text = ix.image.read_usize(addr + 8)?;
   let len = ix.image.read_usize(addr + 16)?;
   (kind <= 1 && len == key.len() && ix.image.read(text, len) == Some(key)).then_some(kind)
}

/// The sidebar render, its steps, and Log Out's row constructor and push.
///
/// 2.0.100825 also loads `us-logout` in a two-call id formatter, so the render
/// is the one loader that builds a row and pushes it through a push it runs
/// for every entry.
fn sidebar_render<'ix>(ix: &'ix Index<'ix>) -> Found<(Func<'ix>, Vec<Step>, usize, usize)> {
   const ID: &[u8] = b"us-logout";
   // Pages, headers, separators and Log Out all go through the push.
   const PUSHES: usize = 3;

   let decode = |sidebar: &Func<'ix>| -> Found<(Vec<Step>, usize, usize)> {
      let steps = sidebar.steps();
      let load = steps
         .iter()
         .position(|step| {
            matches!(step.op, Op::Addr { target, .. }
               if ix.image.read(target, ID.len()) == Some(ID))
         })
         .ok_or("the sidebar never takes us-logout's address")?;
      let mut calls = steps[load..].iter().filter_map(|step| {
         match step.op {
            Op::Call(target) => sidebar.through_outlined(target),
            _ => None,
         }
      });
      let (Some(row), Some(push)) = (calls.next(), calls.next()) else {
         return Err("Log Out's row is never built and pushed".into());
      };
      let pushes = sidebar
         .calls()
         .iter()
         .filter(|&&callee| callee == push)
         .count();
      if pushes < PUSHES {
         return Err(format!("sidebar entry push {push:#x} runs {pushes} times"));
      }
      Ok((steps, row, push))
   };
   let mut found = Vec::new();
   let mut last = None;
   for sidebar in ix.literal(ID).iter() {
      match decode(sidebar) {
         Ok((steps, row, push)) => found.push((*sidebar, steps, row, push)),
         Err(err) => last = Some(err),
      }
   }
   if found.len() > 1 {
      return Err(format!("sidebar render matched {} times", found.len()));
   }
   found
      .pop()
      .ok_or_else(|| last.unwrap_or_else(|| "us-logout load matched 0 times".into()))
}

pub fn settings_sidebar_rows(ix: &Index<'_>, page_offset: usize) -> Found<SidebarRows> {
   let (sidebar, steps, row, push) = sidebar_render(ix)?;
   let push = VecPush::decode(ix, push)?;
   let entry_size = push.size();
   // Flattened, and on arm64 ELF and PE builds the store may trail the
   // address by a few steps (an outlined stub's moves, or stores scheduled
   // between, 7 of them on Windows 2.0.101557).
   let row_steps = ix.func(row)?.flat_steps();
   let reach = if ix.isa == crate::index::Isa::Aarch64 && ix.image.function_starts.is_none() {
      8
   } else {
      1
   };
   let (click_vtable, click_offset) = row_steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         let Op::Addr { reg, target } = step.op else {
            return None;
         };
         let offset = row_steps[at + 1..].iter().take(reach).find_map(|next| {
            match next.op.stored_reg() {
               Some((stored, offset, 8)) if stored == reg => Some(Some(offset)),
               _ if next.writes & (1 << reg) != 0 => Some(None),
               _ => None,
            }
         })??;
         Some((target, usize::try_from(offset).ok()?))
      })
      .next_back()
      .ok_or("Log Out's row stores no click vtable")?;
   if click_offset < 8 || click_offset + 8 > entry_size {
      return Err(format!(
         "Log Out's click at {click_offset:#x} is outside its row"
      ));
   }
   let page = isize::try_from(page_offset).map_err(|err| err.to_string())?;
   // Windows stores a drop flag between the load and the call, Linux doesn't.
   // Linux may widen the load to the page's whole dword, straight into the
   // first argument.
   let first = ix.isa.arg(0);
   // Windows arm64 addresses the drop flag in its large frame with two adds.
   let gap = if ix.isa == crate::index::Isa::Aarch64 && ix.image.format == Format::Pe {
      5
   } else {
      3
   };
   let mut selected = steps
      .iter()
      .enumerate()
      .filter(|(_, step)| {
         matches!(
            step.op,
            Op::Load { offset, size: 1, .. } if offset == page
         ) || matches!(
            step.op,
            Op::Load { reg, offset, size: 4, .. } if offset == page && Some(reg) == first
         )
      })
      .filter_map(|(at, _)| {
         steps.get(at + 1..at + gap)?.iter().find_map(|step| {
            match step.op {
               Op::Call(target) => Some((target, call_slot(ix, step), step.at)),
               _ => None,
            }
         })
      })
      .collect::<Vec<_>>();
   // macOS x86-64 2.0.101557 also maps the page through a lookup table for
   // another use, where the selected-page map only compares.
   if selected.len() > 1 {
      selected.retain(|&(map, ..)| {
         ix.func(map)
            .is_ok_and(|func| !func.steps().iter().any(|step| matches!(step.op, Op::Addr { .. })))
      });
   }
   let (selected, selected_via, selected_call) = one("sidebar selected-page map", &selected)?;
   ROW.check(ix, "settings row", row)?;
   Ok(SidebarRows {
      sidebar: sidebar.start,
      sidebar_args: stack_arity(ix, &sidebar),
      selected,
      selected_via,
      selected_call,
      push,
      row,
      click_vtable,
      click_offset,
      gear: mana_icon(ix, "Settings")?,
   })
}

/// What the settings pane's title names the active page with.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SettingsTitle {
   /// The page-name function, `fn(page) -> Text` through the return slot,
   /// [`SettingsLabel::func`].
   pub name:      usize,
   /// `fn(key, key_len, hash, &Default) -> Text` through the return slot,
   /// which the page-name function ends in. `Default` is the English text,
   /// `{ptr, len, 1, 0}`.
   pub translate: usize,
   /// The pane header's render, `fn(state, ..) -> Header` through the return
   /// slot on Windows and macOS, a closure Linux inlines it into, or the
   /// title helper ([`SettingsTitle::takes_page`]).
   pub header:    usize,
   /// The header's call of the page-name function for the title.
   pub call:      usize,
   /// Which argument holds the settings state the header reads the active
   /// page from: the first on macOS before 2498, else the second, after a
   /// closure slot the header takes.
   pub state_arg: usize,
   /// Whether `header` is 2.0.100825's title helper, `fn(page) -> Titles`
   /// through the return slot, whose `state_arg` is the page itself.
   pub takes_page: bool,
}

/// `row(out, id, id_len, label, icon, selected, danger, closure) -> out`, as
/// the runtime's `RowFn` calls it.
const ROW: Abi = Abi::sret(&[
   Arg::Ptr,
   Arg::Scalar,
   Arg::Ptr,
   Arg::Scalar,
   Arg::Scalar,
   Arg::Scalar,
   Arg::Ptr,
]);

/// `translate(out, key, key_len, hash, default) -> out`, as the runtime's
/// `TranslateFn` calls it.
const TRANSLATE: Abi = Abi::sret(&[Arg::Ptr, Arg::Scalar, Arg::Scalar, Arg::Ptr]);

/// The page-name function, the translate call each page's case shares (right
/// after the key's hash is loaded), and the header that names the active
/// page.
///
/// The header is the one caller besides the sidebar that reads the active
/// page byte as it opens. It names the page's parent, then the page, so its
/// last call of the page-name function is the title's. 2.0.100825 moved both
/// names into a helper the header passes the page byte, which [`title_helper`]
/// finds instead.
pub fn settings_title(ix: &Index<'_>, page_offset: usize) -> Found<SettingsTitle> {
   const SETUP: usize = 8;
   // macOS opens the header with outlined saves, and Windows arm64 with a
   // stack probe, before the page read.
   const STATE_HEAD: usize = 64;

   let name = ix.func(settings_label(ix)?.func)?;
   let hash = ix.isa.slot_arg(2).ok_or("no hash register")?;
   // 2.0.101321's macOS build loads the key, hash and English default in
   // outlined stubs, so a stub can be the last call after the hash.
   let steps = name.flat_steps();
   let translate = steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         let Op::Call(target) = step.op else {
            return None;
         };
         steps[at.saturating_sub(SETUP)..at]
            .iter()
            .any(|step| matches!(step.op, Op::Imm { reg, .. } if reg == hash))
            .then_some(target)
      })
      .next_back()
      .ok_or("the page-name function translates nothing")?;
   if ix.outlined(translate, 12).is_some() {
      return Err(format!("the page-name function's translate {translate:#x} is a stub"));
   }
   TRANSLATE.check(ix, "translate", translate)?;

   let sidebar = sidebar_render(ix)?.0.start;
   let page = isize::try_from(page_offset).map_err(|err| err.to_string())?;
   // Windows arm64 spills more registers before the read.
   let head = if ix.isa == crate::index::Isa::Aarch64 && ix.image.format == Format::Pe {
      64
   } else {
      40
   };
   // ELF builds call it through a pointer slot.
   let through = ix
      .image
      .pointers_to(name.start)
      .into_iter()
      .flat_map(|slot| ix.loads_of(slot..slot + 1))
      .map(|(site, _)| site);
   let callers = ix
      .call_sites(name.start)
      .into_iter()
      .chain(through)
      .filter_map(|site| ix.function(site))
      .filter(|func| func.start != sidebar)
      .collect::<Vec<_>>();
   let headers = callers
      .iter()
      .filter(|func| {
         func
            .head(head)
            .iter()
            .any(|step| matches!(step.op, Op::Load { offset, size: 1, .. } if offset == page))
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   let (header, state_arg, takes_page) = if headers.is_empty() {
      let (helper, page_arg) = title_helper(ix, name.start, &callers)?;
      (helper, page_arg, true)
   } else {
      let header = ix.func(only(headers, "settings header")?)?;
      let reads_page = |arg: usize| {
         let Some(entry) = ix.isa.arg(arg) else {
            return false;
         };
         let mut reads = false;
         let steps = header.flat_steps();
         flow::follow(ix.isa, &steps[..steps.len().min(STATE_HEAD)], entry, |step, holds| {
            reads |= matches!(step.op, Op::Load { base, offset, size: 1, .. }
               if offset == page && holds(base));
         });
         reads
      };
      let state_arg = (0..4)
         .find(|&arg| reads_page(arg))
         .ok_or("the settings header reads the page from no argument")?;
      (header, state_arg, false)
   };
   let call = header
      .steps()
      .iter()
      .filter(|step| step.op == Op::Call(name.start))
      .map(|step| step.at)
      .next_back()
      .ok_or("the settings header never names its page")?;
   Ok(SettingsTitle {
      name: name.start,
      translate,
      header: header.start,
      call,
      state_arg,
      takes_page,
   })
}

/// The title helper and the argument its page arrives in: the caller of the
/// page-name function that names two pages, a parent it looks up and then
/// the page it was passed, still in the page argument at the second call.
fn title_helper<'ix>(
   ix: &'ix Index<'ix>,
   name: usize,
   callers: &[Func<'ix>],
) -> Found<(Func<'ix>, usize)> {
   // The page follows the return slot, which x86-64 passes first and arm64
   // in x8.
   let page = ix.isa.slot_arg(0).ok_or("no page register")?;
   let arg = (0..4)
      .find(|&arg| ix.isa.arg(arg) == Some(page))
      .ok_or("the page register is no argument")?;
   let helpers = callers
      .iter()
      .filter(|func| {
         let steps = func.steps();
         let mut names = Vec::new();
         flow::follow(ix.isa, &steps, page, |step, holds| {
            if step.op == Op::Call(name) {
               names.push(holds(page));
            }
         });
         names == [false, true]
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   Ok((ix.func(only(helpers, "settings title helper")?)?, arg))
}

/// A Mana icon's number, by its name in a table of every icon's name, in
/// order. Windows has the enum's `Debug` tables (each name's length, then a
/// pointer to each); Linux has an array of records that start with the name's
/// pointer and length. Names may share bytes with other strings, so Log Out's
/// `DoorExit` finds the table by a pointer to it that sits in one.
fn mana_icon(ix: &Index<'_>, name: &str) -> Found<u16> {
   const ANCHOR: &[u8] = b"DoorExit";
   const LONGEST: usize = 64;
   const RECORD: usize = 0x100;

   let image = ix.image;
   let width = size_of::<usize>();
   let points = |slot: usize| {
      image
         .read_usize(slot)
         .is_some_and(|at| image.read(at, 1).is_some())
   };
   let text = |at: Option<usize>, len: Option<usize>| image.read(at?, len?);
   let run = |slot: usize, step: usize, holds: &dyn Fn(usize) -> bool| {
      let mut start = slot;
      while start.checked_sub(step).is_some_and(holds) {
         start -= step;
      }
      let mut end = slot;
      while holds(end) {
         end += step;
      }
      (start, end)
   };
   // Record tables are `(ptr, len)` pairs the index already holds; only
   // Windows' split tables need the whole-image scans.
   let records = ix
      .strs()
      .iter()
      .filter(|slot| slot.len == ANCHOR.len() && image.read(slot.ptr, slot.len) == Some(ANCHOR))
      .map(|slot| slot.slot);
   let anywhere = std::iter::once(ANCHOR)
      .flat_map(|anchor| ix.text(anchor))
      .flat_map(|at| image.pointers_to(at));
   for slot in records.chain(anywhere) {
      // Windows: a run of pointers right after a run of as many lengths.
      let (start, end) = run(slot, width, &points);
      let count = (end - start) / width;
      if let Some(lengths) = start.checked_sub(count * width) {
         let name_of = |index: usize| {
            text(
               image.read_usize(start + index * width),
               image.read_usize(lengths + index * width),
            )
         };
         if let Some(index) = named(count, (slot - start) / width, name, name_of) {
            return u16::try_from(index).map_err(|err| err.to_string());
         }
      }
      // Linux: `(ptr, len, ..)` records a fixed stride apart.
      let record = |at: usize| {
         points(at)
            && image
               .read_usize(at + width)
               .is_some_and(|len| (1..=LONGEST).contains(&len))
      };
      for stride in (2 * width..=RECORD).step_by(width) {
         if !record(slot + stride) || !slot.checked_sub(stride).is_some_and(record) {
            continue;
         }
         let (start, end) = run(slot, stride, &record);
         let name_of = |index: usize| {
            let at = start + index * stride;
            text(image.read_usize(at), image.read_usize(at + width))
         };
         if let Some(index) = named(
            (end - start) / stride,
            (slot - start) / stride,
            name,
            name_of,
         ) {
            return u16::try_from(index).map_err(|err| err.to_string());
         }
      }
   }
   Err(format!("no Mana icon named {name}"))
}

/// The pointer an x86 `call [rip + slot]` goes through.
fn call_slot(ix: &Index<'_>, step: &Step) -> Option<usize> {
   match step.native {
      #[cfg(desktop_locators)]
      Native::X86(iced_x86::Mnemonic::Call) => {
         let code = ix.image.read(step.at, usize::from(step.len))?;
         let insn = iced_x86::Decoder::with_ip(64, code, step.at as u64, 0).decode();
         insn
            .is_ip_rel_memory_operand()
            .then(|| usize::try_from(insn.ip_rel_memory_address()).ok())
            .flatten()
      },
      _ => None,
   }
}

/// The index of `name` among `count` names, if the one at `found` is the
/// `DoorExit` that found them and there are enough to be every icon.
fn named<'a>(
   count: usize,
   found: usize,
   name: &str,
   name_of: impl Fn(usize) -> Option<&'a [u8]>,
) -> Option<usize> {
   const ICONS: usize = 100;
   if count < ICONS {
      return None;
   }
   if name_of(found)? != b"DoorExit" {
      return None;
   }
   (0..count).find(|&index| name_of(index) == Some(name.as_bytes()))
}

/// Settings' page-changed handler, `fn(state, cx)`.
///
/// It is one of the functions that can panic in
/// `nav/settings/user/host/load.rs`, reads the page byte early, and at least
/// three page setters call it right after storing it.
///
/// Before 2.0.100825 the setters a sidebar row runs stored and called it
/// unconditionally, so clicking the page already shown called it too.
pub fn settings_page_changed(ix: &Index<'_>, page_offset: usize) -> Found<usize> {
   // The read is instruction 20 on Win64, after the frame and two field loads,
   // and 46 on newer Linux x64 builds.
   const HEAD: usize = 64;
   // Setters run one or two calls between the store and the handler's call.
   const REACH: usize = 16;
   const SETTERS: usize = 3;

   let offset = isize::try_from(page_offset).map_err(|err| err.to_string())?;
   let reads = |steps: &[Step]| {
      steps
         .iter()
         .any(|step| matches!(step.op, Op::Load { offset: at, size: 1, .. } if at == offset))
   };
   let stores =
      |step: &Step| matches!(step.op, Op::Store { offset: at, size: 1, .. } if at == offset);
   let found = ix
      .source("settings/user/host/load.rs")
      .into_iter()
      .filter(|handler| reads(&handler.head(HEAD)))
      .filter(|handler| {
         let setters = handler.callers().into_iter().filter(|setter| {
            let steps = setter.steps();
            setter
               .calls_at()
               .into_iter()
               .filter(|&(_, callee)| callee == handler.start)
               .any(|(site, _)| {
                  let call = steps.partition_point(|step| step.at < site);
                  steps[call.saturating_sub(REACH)..call].iter().any(stores)
               })
         });
         setters.count() >= SETTERS
      })
      .map(|handler| handler.start)
      .collect::<Vec<_>>();
   one("settings page-changed handler", &found)
}

/// Discord's page setter and the select a sidebar row runs before it.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PageSelect {
   /// `fn(state: &mut HostState, page: u8, cx: &mut Context<HostState>)`,
   /// which stores the page and runs the page-changed handler.
   pub setter: usize,
   /// `fn(state, page: u8, cx) -> u8`, which every row click runs with its
   /// page, the one already shown too, and whose answer decides whether its
   /// caller runs `setter`.
   pub select: usize,
}

/// Discord's page setter and the select its callers gate it on.
///
/// The setter is the one caller of the page-changed handler (`changed`) that
/// stores its second argument into its first at the page offset and that a
/// select gates. The select is the last call before a call of the setter,
/// followed by a compare and a branch.
pub fn settings_page_select(
   ix: &Index<'_>,
   page_offset: usize,
   changed: usize,
) -> Found<PageSelect> {
   // The store opens the setter on every build seen.
   const HEAD: usize = 16;
   // The select's call, compare and branch, and the setter's arguments.
   const REACH: usize = 12;

   let offset = isize::try_from(page_offset).map_err(|err| err.to_string())?;
   let (state, page) = (
      ix.isa.arg(0).ok_or("no state register")?,
      ix.isa.arg(1).ok_or("no page register")?,
   );
   let mut setters = ix
      .func(changed)?
      .callers()
      .iter()
      .filter(|func| {
         func.flat_steps().iter().take(HEAD).any(|step| {
            matches!(step.op, Op::Store { value: Value::Reg(value), base, offset: at, size: 1 }
               if value == page && base == state && at == offset)
         })
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   setters.sort_unstable();
   setters.dedup();
   // 2498 has a second setter, which stores the page and runs the handler
   // alone, and nothing gates it on a select.
   let mut gated = Vec::new();
   for setter in setters {
      let selects = page_selects(ix, setter, REACH)?;
      if !selects.is_empty() {
         gated.push((setter, selects));
      }
   }
   let [(setter, selects)] = <[_; 1]>::try_from(gated)
      .map_err(|gated| format!("settings page setter matched {} times", gated.len()))?;
   Ok(PageSelect {
      setter,
      select: only(selects, "settings page select")?,
   })
}

/// The calls `setter`'s callers make right before calling it, within `reach`
/// steps, whose answer they compare and branch on.
fn page_selects(ix: &Index<'_>, setter: usize, reach: usize) -> Found<Vec<usize>> {
   let mut selects = Vec::new();
   for caller in ix.func(setter)?.callers().iter() {
      let steps = caller.flat_steps();
      for (at, _) in steps
         .iter()
         .enumerate()
         .filter(|(_, step)| step.op == Op::Call(setter))
      {
         let from = at.saturating_sub(reach);
         let Some(call) = steps[from..at]
            .iter()
            .rposition(|step| matches!(step.op, Op::Call(_)))
            .map(|call| from + call)
         else {
            continue;
         };
         // The answer is copied or narrowed (arm64's `and w, w0, #0xff`)
         // before the compare, so any compare after the call counts.
         let compared = steps[call + 1..at]
            .iter()
            .any(|step| matches!(step.op, Op::Cmp { .. }));
         let branched = steps[call + 1..at]
            .iter()
            .any(|step| matches!(step.op, Op::Branch(_)));
         if let (true, true, Op::Call(target)) = (compared, branched, steps[call].op) {
            selects.extend(caller.through_outlined(target));
         }
      }
   }
   Ok(selects)
}

/// The client's own message deletes, found from the `MESSAGE_DELETE` handler.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct OptimisticDelete {
   /// The one other caller of callees only the handler and it call.
   pub sibling:           usize,
   pub sibling_ids:       DeleteIds,
   /// Whether only the dismissal of ephemeral messages runs the sibling, as
   /// on 2498 and 2.0.100825, which delete your own message through pending
   /// actions ([`super::pending`]).
   pub sibling_ephemeral: bool,
   /// `Store::delete_message`, which the message menu runs, and its copies
   /// for other message maps, sorted.
   pub deletes:           Vec<usize>,
   pub deletes_ids:       DeleteIds,
   pub deletes_ephemeral: bool,
}

impl OptimisticDelete {
   /// The deletes to hook and their ids, the platform's `preferred` role
   /// first: the ones that take a message id and that more than the
   /// dismissal of ephemeral messages runs.
   #[must_use]
   pub fn hooked(&self, sibling_first: bool) -> Option<(Vec<usize>, DeleteIds)> {
      let sibling = (
         vec![self.sibling],
         self.sibling_ids,
         self.sibling_ephemeral,
      );
      let deletes = (self.deletes.clone(), self.deletes_ids, self.deletes_ephemeral);
      let roles = if sibling_first {
         [sibling, deletes]
      } else {
         [deletes, sibling]
      };
      roles
         .into_iter()
         .find(|&(_, ids, ephemeral)| ids.takes_message() && !ephemeral)
         .map(|(funcs, ids, _)| (funcs, ids))
   }
}

/// Whether every caller of `func` is the dismissal of ephemeral messages,
/// which loads its refusal for other messages.
fn dismisses_ephemeral(ix: &Index<'_>, func: usize) -> bool {
   const REFUSAL: &[u8] = b"not an ephemeral message";
   let refuses = |caller: &Func<'_>| {
      caller
         .loads()
         .into_iter()
         .any(|target| ix.image.read(target, REFUSAL.len()) == Some(REFUSAL))
   };
   ix.func(func).is_ok_and(|func| {
      let callers = func.callers();
      !callers.is_empty() && callers.iter().all(refuses)
   })
}

/// Where a delete takes the channel and message ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DeleteIds {
   /// `(store, ids: &[&u64; 2], meta) -> bool`.
   Array,
   /// `&channel` and `&message` in integer arguments `channel` and `message`,
   /// counted the x86-64 way: with `sret` the return slot comes first, on
   /// arm64 too, where it arrives in `x8`. `(store, keys, key_count, &channel,
   /// &message, meta) -> bool` from build 2383, and `(sret, store, keys,
   /// key_count, _, _, &channel, &message, meta)` from 2.0.100825.
   Args {
      channel: u8,
      message: u8,
      sret:    bool,
   },
   /// No message id, as the delete of a channel's unsent messages takes.
   NoMessage,
}

impl DeleteIds {
   #[must_use]
   pub const fn takes_message(self) -> bool {
      !matches!(self, Self::NoMessage)
   }
}

/// Whether `step` reads a register `holds` matches.
fn reads(step: &Step, holds: &dyn Fn(Reg) -> bool) -> bool {
   match step.op {
      Op::Load { base, .. }
      | Op::LoadIndexed { base, .. }
      | Op::LoadPair { base, .. }
      | Op::Offset { base, .. }
      | Op::CmpMem { base, .. }
      | Op::TestMem { base, .. }
      | Op::Atomic { base, .. } => holds(base),
      Op::Move { src, .. } => holds(src),
      Op::Cmp { reg, .. } => holds(reg),
      Op::Store { value, base, .. } => {
         holds(base) || matches!(value, Value::Reg(reg) if holds(reg))
      },
      Op::StorePair {
         values: [first, second],
         base,
         ..
      } => holds(base) || holds(first) || holds(second),
      _ => false,
   }
}

/// [`DeleteIds`] from the integer arguments `func` reads. The last is the
/// lock's metadata, the two before it the ids when it loads a word through
/// both, and the three-argument form never reads a fourth.
fn delete_ids(ix: &Index<'_>, func: &Func<'_>) -> DeleteIds {
   const MOST: usize = 16;
   let steps = super::framed_steps(func);
   let mut read = [false; MOST];
   let mut derefs = [false; MOST];
   let deref = |step: &Step, holds: &dyn Fn(Reg) -> bool| {
      matches!(step.op, Op::Load { base, offset: 0, size: 8, .. } if holds(base))
   };
   for (arg, (read, derefs)) in read.iter_mut().zip(&mut derefs).enumerate() {
      let Some(reg) = ix.isa.arg(arg) else {
         break;
      };
      flow::follow(ix.isa, &steps, reg, |step, holds| {
         *read |= reads(step, holds);
         *derefs |= deref(step, holds);
      });
   }
   flow::walk(ix.isa, &steps, |_, step, vals| {
      let Op::Load {
         base, offset, size, ..
      } = step.op
      else {
         return;
      };
      let arg = match vals[usize::from(base)] {
         Val::Stack(at) => super::stack_arg(ix, at + offset),
         Val::Spilled { slot, bias: 0 } if offset == 0 && size == 8 => {
            super::stack_arg(ix, slot).inspect(|&arg| {
               if let Some(derefs) = derefs.get_mut(arg) {
                  *derefs = true;
               }
            })
         },
         _ => None,
      };
      if let Some(read) = arg.and_then(|arg| read.get_mut(arg)) {
         *read = true;
      }
   });
   let Some(slot) = ix.isa.slot() else {
      return DeleteIds::NoMessage;
   };
   let mut sret = false;
   flow::follow(ix.isa, &steps, slot, |step, holds| {
      sret |= if ix.isa == crate::index::Isa::Aarch64 {
         reads(step, holds)
      } else {
         step.op == Op::Ret && holds(ix.isa.ret())
      };
   });
   let Some(meta) = read.iter().rposition(|&read| read) else {
      return DeleteIds::NoMessage;
   };
   if meta < 3 && !sret {
      return DeleteIds::Array;
   }
   let (Some(channel), Some(message)) = (meta.checked_sub(2), meta.checked_sub(1)) else {
      return DeleteIds::NoMessage;
   };
   // arm64's slot in `x8` is no argument register, so it shifts the rest.
   let shift = usize::from(sret && ix.isa == crate::index::Isa::Aarch64);
   match (u8::try_from(channel + shift), u8::try_from(message + shift)) {
      (Ok(channel_at), Ok(message_at)) if derefs[channel] && derefs[message] => {
         DeleteIds::Args {
            channel: channel_at,
            message: message_at,
            sret,
         }
      },
      _ => DeleteIds::NoMessage,
   }
}

/// `Store::delete_message` and its sibling, from the `MESSAGE_DELETE` handler.
///
/// A sibling shares at least 3 callees with the handler, one of them called
/// by nothing else. The delete takes the sibling's lock, its first call, and
/// then removes through the handler's map delete, the shared callee with the
/// fewest callers beyond two, some time after the call the sibling makes
/// right before it (2383 calls more in between). Other siblings exist, and
/// only the store's has such a delete. A copy makes the same calls but one,
/// its map's removal (every build seen has one).
pub fn optimistic_delete<'ix>(ix: &'ix Index<'ix>, handler: Func<'ix>) -> Found<OptimisticDelete> {
   const SHARED: usize = 3;
   // The map deletes have under 10 call sites on every build seen, allocators
   // and drops hundreds of thousands, whose caller sets cost 110 ms on macOS.
   const MANY: usize = 64;

   let mut shared = handler.calls();
   shared.sort_unstable();
   shared.dedup();
   let parents = shared
      .iter()
      .filter(|&&callee| ix.call_sites(callee).len() <= MANY)
      .filter_map(|&callee| Some((callee, ix.func(callee).ok()?.callers())))
      .collect::<HashMap<_, _>>();
   let mut siblings = parents
      .values()
      .filter(|callers| {
         callers.len() == 2 && callers.iter().any(|func| func.start == handler.start)
      })
      .flat_map(|callers| {
         callers
            .iter()
            .map(|func| func.start)
            .filter(|&start| start != handler.start)
      })
      .collect::<Vec<_>>();
   siblings.sort_unstable();
   siblings.dedup();

   let delete_beside = |sibling: Func<'ix>, any_remove: bool| -> Option<Vec<usize>> {
      let calls = sibling.calls();
      let overlap = shared
         .iter()
         .filter(|callee| calls.contains(callee))
         .count();
      if overlap < SHARED {
         return None;
      }
      let lock = *calls.first()?;
      let mut removes = calls
         .iter()
         .filter_map(|callee| Some((*callee, parents.get(callee)?)))
         .filter(|(_, callers)| callers.len() > 2)
         .collect::<Vec<_>>();
      removes.sort_by_key(|(remove, callers)| (callers.len(), *remove));
      removes.dedup_by_key(|(remove, _)| *remove);
      // macOS x86-64 2.0.101557 has the sibling call another shared callee
      // with fewer callers that the delete doesn't, so the last tier tries the
      // next ones too.
      removes.truncate(if any_remove { removes.len() } else { 1 });
      removes.into_iter().find_map(|(remove, callers)| {
         let until = |calls: &[usize]| calls.iter().position(|&callee| callee == remove);
         let last = *calls[..until(&calls)?].last()?;
         let deletes = callers
            .iter()
            .filter(|func| func.start != handler.start && func.start != sibling.start)
            .filter(|func| {
               let calls = func.calls();
               calls.first() == Some(&lock)
                  && until(&calls).is_some_and(|until| calls[..until].contains(&last))
            })
            .map(|func| func.start)
            .collect::<Vec<_>>();
         (!deletes.is_empty()).then_some(deletes)
      })
   };
   let found_in = |siblings: &[usize], any_remove: bool| {
      let beside = |start| Some((start, delete_beside(ix.func(start).ok()?, any_remove)?));
      siblings.iter().filter_map(|&start| beside(start)).collect::<Vec<_>>()
   };
   let mut found = found_in(&siblings, false);
   if found.is_empty() {
      found = found_in(&wider_siblings(handler.start, &parents, &siblings, 3), false);
   }
   if found.is_empty() {
      // 100825 on macOS calls the removal straight from the handler, the
      // store's delete and the channel's, so each finds the other beside it.
      found = found_in(&paired_siblings(handler.start, &parents), false);
      found.retain(|&(sibling, _)| {
         ix.func(sibling)
            .is_ok_and(|func| delete_ids(ix, &func).takes_message())
      });
   }
   if found.is_empty() {
      // macOS x86-64 2.0.101557's sibling calls only two of the shared
      // callees, so only one delete beside a sibling taking the message counts.
      found = found_in(&wider_siblings(handler.start, &parents, &siblings, 2), true);
      lone_deletes(ix, &mut found);
   }
   let (sibling, deletes) = match found.as_slice() {
      [(sibling, deletes)] => (*sibling, deletes),
      _ => {
         return Err(format!(
            "optimistic delete sibling matched {} times",
            found.len()
         ));
      },
   };
   let delete = ix.func(one("optimistic delete", deletes)?)?;
   let deletes = copies(ix, &delete)?;
   Ok(OptimisticDelete {
      sibling,
      sibling_ids: delete_ids(ix, &ix.func(sibling)?),
      sibling_ephemeral: dismisses_ephemeral(ix, sibling),
      deletes_ids: delete_ids(ix, &delete),
      deletes_ephemeral: deletes.iter().all(|&func| dismisses_ephemeral(ix, func)),
      deletes,
   })
}

/// `delete` and its copies, the callers of its rarest callee that make the
/// same calls but one, sorted.
fn copies(ix: &Index<'_>, delete: &Func<'_>) -> Found<Vec<usize>> {
   let calls = delete.calls();
   let anchor = calls
      .iter()
      .min_by_key(|&&callee| ix.call_sites(callee).len())
      .ok_or("optimistic delete calls nothing")?;
   let mut deletes = ix
      .func(*anchor)?
      .callers()
      .iter()
      .filter(|func| {
         let copy = func.calls();
         copy.len() == calls.len()
            && copy
               .iter()
               .zip(&calls)
               .filter(|(copied, called)| copied != called)
               .count()
               <= 1
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   deletes.sort_unstable();
   deletes.dedup();
   Ok(deletes)
}

/// Keeps the siblings taking the message with one delete beside them, past
/// the pairs that each find the other as their delete, as two of the store's
/// other siblings do. The store's delete is no sibling of its own.
fn lone_deletes(ix: &Index<'_>, found: &mut Vec<(usize, Vec<usize>)>) {
   found.retain(|(sibling, deletes)| {
      deletes.len() == 1
         && ix
            .func(*sibling)
            .is_ok_and(|func| delete_ids(ix, &func).takes_message())
   });
   let mutual = found
      .iter()
      .filter(|(sibling, deletes)| {
         found
            .iter()
            .any(|(other, back)| deletes.contains(other) && back.contains(sibling))
      })
      .map(|&(sibling, _)| sibling)
      .collect::<Vec<_>>();
   found.retain(|(sibling, _)| !mutual.contains(sibling));
}

/// Callers of at least `least` of the handler's shared callees, past `siblings`.
/// Newer builds call the once-unique callee from elsewhere too.
fn wider_siblings(
   handler: usize,
   parents: &HashMap<usize, Funcs<'_>>,
   siblings: &[usize],
   least: usize,
) -> Vec<usize> {
   let mut counts = HashMap::<usize, usize>::new();
   for func in parents.values().flat_map(Funcs::iter) {
      if func.start != handler {
         *counts.entry(func.start).or_default() += 1;
      }
   }
   let mut wider = counts
      .into_iter()
      .filter(|&(start, count)| count >= least && !siblings.contains(&start))
      .map(|(start, _)| start)
      .collect::<Vec<_>>();
   wider.sort_unstable();
   wider
}

/// The two other callers of each of the handler's callees that only three
/// functions call.
fn paired_siblings(handler: usize, parents: &HashMap<usize, Funcs<'_>>) -> Vec<usize> {
   let mut paired = parents
      .values()
      .filter(|callers| {
         callers.len() == 3 && callers.iter().any(|func| func.start == handler)
      })
      .flat_map(|callers| {
         callers
            .iter()
            .map(|func| func.start)
            .filter(|&start| start != handler)
      })
      .collect::<Vec<_>>();
   paired.sort_unstable();
   paired.dedup();
   paired
}

/// [`optimistic_delete`] from the gateway registry's `MESSAGE_DELETE` entry.
pub fn optimistic_delete_of<'ix>(ix: &'ix Index<'ix>) -> Found<OptimisticDelete> {
   let registry = ix.registry()?;
   let id = registry.id("MESSAGE_DELETE").ok_or("no MESSAGE_DELETE")?;
   optimistic_delete(ix, ix.func(registry.entry(id).handler)?)
}

/// The Settings layer's render, `fn(sret: *mut AnyElement, layer, window, cx)`.
///
/// The one function that loads both its `layer-trap-` focus-trap id and
/// `settings-layer`, or on 2.0.101557 macOS x64 the `settings-layer` loader
/// calling the focus trap's builder. It draws above
/// `Workspace::render_overlays`, so plugin modals opened over Settings go
/// inside it.
pub fn settings_layer(ix: &Index<'_>) -> Found<usize> {
   const LAYER: &[u8] = b"settings-layer";
   const TRAP: &[u8] = b"layer-trap-";
   let names_layer = |func: &Func<'_>| {
      func
         .loads()
         .into_iter()
         .any(|target| ix.image.read(target, LAYER.len()) == Some(LAYER))
   };
   let both = ix.literal(TRAP).filter(names_layer);
   let render = if both.is_empty() {
      let traps = ix
         .literal(TRAP)
         .iter()
         .map(|func| func.start)
         .collect::<Vec<_>>();
      ix.literal(LAYER).filter(|func| {
         names_layer(func)
            && func
               .calls()
               .iter()
               .any(|callee| traps.contains(callee))
      })
   } else {
      both
   };
   render.one("settings layer render").map(|func| func.start)
}
