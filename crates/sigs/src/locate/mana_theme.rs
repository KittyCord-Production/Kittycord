//! Desktop `ManaTheme` global state and `SemanticColors::get_mut` locators.
//!
//! `App::global::<ManaTheme>` is the unique exact loader of the panic type name
//! `"mana_gpui::theme::ManaTheme"`. Its opening `TypeId` load identifies every
//! `ManaTheme` global accessor, and `App::set_global::<ManaTheme>` is the one
//! that allocates `size_of::<ManaTheme>()` bytes and stores the `dyn Any`
//! vtable `(drop_in_place, size, align)`.
//!
//! `SemanticColors::get` and `SemanticColors::get_mut` are the two functions
//! that load the exact token literals `"background-base-low"`,
//! `"background-base-lower"`, and `"background-base-lowest"`; `get` loads a
//! 4-byte `u32` color in its epilogue while `get_mut` returns `&mut u32`
//! directly.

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
         follow,
         walk,
      },
   },
   one,
};

/// Byte offsets inside `ManaTheme` and its `Arc` payloads, decoded from
/// `drop_in_place::<ManaTheme>` and `PartialEq::eq::<ManaTheme>` rather than
/// hardcoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManaThemeLayout {
   /// `ThemeRef` enum (`tag` at +0, `payload` at +8).
   pub theme_ref:        usize,
   /// Active `SemanticColorsRef` enum (`tag` at +0, `payload` at +8).
   pub colors_ref:       usize,
   /// `Option<SemanticColorsRef>` pre-filter colors (`u64::MAX` = `None`).
   pub pre_filter:       usize,
   /// Byte offset of `SemanticColors` inside `ArcInner<Theme>` (tag 1).
   pub arc_theme_colors: usize,
   /// Byte offset of `SemanticColors` inside `ArcInner<SemanticColors>` (tag 2).
   pub arc_colors_data:  usize,
   /// `base_theme: u8` (`0` = Dark, `1` = Light, `2` = Darker, `3` = Midnight).
   pub base_theme:       usize,
   /// `Option<GradientTheme>` discriminant byte offset inside `ManaTheme`.
   pub gradient_tag:     usize,
   /// `Option<GradientTheme>::None` discriminant value.
   pub gradient_none:    u8,
}

/// Everything the desktop theming engine needs to hook `ManaTheme` and mutate
/// its `SemanticColors` table without hardcoding struct sizes or field offsets.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ManaTheme {
   /// `gpui::App::set_global::<ManaTheme>(&mut self, global: ManaTheme)`.
   pub set_global:    usize,
   /// Per-window `ManaTheme` pool sync helper (`fn(*const c_void, *mut c_void) -> bool`)
   /// that copies `App::global::<ManaTheme>` into every window's cached theme slot.
   pub sync_pool:     usize,
   /// Post-`set_global` sync helper (`fn(&mut gpui::App)`) that rebuilds
   /// Discord's GPUI component `Theme` global from the installed `ManaTheme`.
   pub sync_theme:    usize,
   /// `fn(index: usize, theme: ManaTheme, cx: &mut App)`, storing a window's
   /// own theme in that pool. Discord's theme setters call it instead of
   /// `set_global` while the window drawing has a slot, which on Windows the
   /// main window has from its first frame.
   pub pool_set:      Option<usize>,
   /// `core::ptr::drop_in_place::<ManaTheme>` from the `dyn Any` vtable.
   pub drop_in_place: usize,
   /// `size_of::<ManaTheme>()` read from the `dyn Any` vtable.
   pub size:          usize,
   /// `SemanticColors::get_mut(&mut self, name: &str) -> Option<&mut u32>`.
   pub get_mut:       usize,
   /// `size_of::<SemanticColors>()` decoded from `get_mut`'s max token offset.
   pub colors_size:   usize,
   /// Field and `Arc` payload offsets decoded from `drop_in_place` and `eq`.
   pub layout:        ManaThemeLayout,
}

/// Locates `ManaTheme` global hooks, `SemanticColors::get_mut`, and the
/// `ManaTheme` / `SemanticColors` layout.
pub fn mana_theme(ix: &Index<'_>) -> Found<ManaTheme> {
   let globals = locate_global(ix);
   let starts = globals.iter().map(|func| func.start).collect::<Vec<_>>();
   if let [global] = globals[..] {
      return from_global(ix, global, &starts);
   }
   // Some builds also inline the panic into functions that read the global
   // without going through `App::global`.
   let found = globals
      .iter()
      .filter_map(|&global| from_global(ix, global, &starts).ok())
      .collect::<Vec<_>>();
   match <[ManaTheme; 1]>::try_from(found) {
      Ok([theme]) => Ok(theme),
      Err(found) => {
         Err(format!(
            "App::global::<ManaTheme> matched {} times, {} decode",
            globals.len(),
            found.len()
         ))
      },
   }
}

/// `readers` are every function loading the type name, `global` among them.
fn from_global(ix: &Index<'_>, global: Func<'_>, readers: &[usize]) -> Found<ManaTheme> {
   let type_ids = candidate_type_ids(ix, global);
   if type_ids.is_empty() {
      return Err(format!("ManaTheme TypeId not found in {global:?}"));
   }
   let (set_global, drop_in_place, size) = locate_set_global(ix, &type_ids)?;
   let sync_theme = locate_sync_theme(ix, set_global)?;
   let sync_pool = locate_sync_pool(ix, set_global, sync_theme, readers)?;
   let get_mut = locate_get_mut(ix)?;
   let colors_size = decode_colors_size(ix, get_mut)?;
   let (theme_ref, colors_ref, pre_filter) = decode_drop_layout(ix, drop_in_place, size)?;
   let ((base_theme, arc_theme_colors, arc_colors_data, gradient_tag, gradient_none), eqs) =
      decode_eq_layout(ix, global, size)?;
   let pool_set = locate_pool_set(ix, set_global, sync_pool, &eqs).ok();
   Ok(ManaTheme {
      set_global,
      sync_pool,
      sync_theme,
      pool_set,
      drop_in_place,
      size,
      get_mut,
      colors_size,
      layout: ManaThemeLayout {
         theme_ref,
         colors_ref,
         pre_filter,
         arc_theme_colors,
         arc_colors_data,
         base_theme,
         gradient_tag,
         gradient_none,
      },
   })
}

/// The functions that load the exact `"mana_gpui::theme::ManaTheme"` string
/// address (used in `App::global`'s missing-global panic message).
fn locate_global<'ix>(ix: &'ix Index<'ix>) -> Vec<Func<'ix>> {
   const TYPE_NAME: &[u8] = b"mana_gpui::theme::ManaTheme";

   let mut candidates = Vec::new();
   for hit in ix.text(TYPE_NAME) {
      candidates.extend(ix.loaders(hit..hit + 1));
   }
   candidates.sort_unstable_by_key(|func| func.start);
   candidates.dedup_by_key(|func| func.start);
   candidates
}

/// Where `App::global::<ManaTheme>` reads `TypeId::of::<ManaTheme>()` from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum TypeIdAt {
   Data(usize),
   /// macOS x86-64 moves each half in as a 64-bit immediate.
   Imm(u64),
}

/// Collects all distinct non-code data addresses loaded near the start of
/// `App::global::<ManaTheme>`, and the 64-bit immediates it moves, as
/// candidate `TypeId::of::<ManaTheme>()` slots.
fn candidate_type_ids(ix: &Index<'_>, global: Func<'_>) -> Vec<TypeIdAt> {
   const HEAD: usize = 32;

   let steps = global.steps();
   let head = &steps[..steps.len().min(HEAD)];
   let mut ids = Vec::new();
   let mut halves = Vec::new();
   let mut pending_addr: Option<(u8, usize)> = None;
   for step in head {
      match step.op {
         Op::Imm { value, .. } if value > u64::from(u32::MAX) => halves.push(TypeIdAt::Imm(value)),
         Op::Global {
            target,
            store: false,
         } if !ix.image.is_code(target) => {
            ids.push(target);
         },
         Op::Addr { reg, target } if !ix.image.is_code(target) => {
            if let Some((prev_reg, prev_target)) = pending_addr {
               if prev_reg == reg {
                  // Resolved `adrp + add` pair on arm64: prefer the combined address.
                  ids.push(target);
                  pending_addr = None;
                  continue;
               }
               ids.push(prev_target);
            }
            pending_addr = Some((reg, target));
         },
         Op::Load { .. } | Op::CmpMem { .. } | Op::Branch(_) | Op::Call(_) => {
            if let Some((_, target)) = pending_addr.take() {
               ids.push(target);
            }
         },
         _ => {},
      }
   }
   if let Some((_, target)) = pending_addr {
      ids.push(target);
   }
   let mut ids = ids
      .into_iter()
      .map(TypeIdAt::Data)
      .chain(halves)
      .collect::<Vec<_>>();
   ids.sort_unstable();
   ids.dedup();
   ids
}

/// Checks whether `vtable` is a valid `dyn Any` vtable for `ManaTheme`:
/// `[drop_in_place (code), size (0x80..=0x200, 8-aligned), align (8)]`.
fn read_mana_vtable(ix: &Index<'_>, vtable: usize) -> Option<(usize, usize)> {
   if ix.image.is_code(vtable) {
      return None;
   }
   let width = ix.image.pointer_width;
   let drop_fn = ix.image.read_usize(vtable)?;
   let size = ix.image.read_usize(vtable + width)?;
   let align = ix.image.read_usize(vtable + 2 * width)?;
   if ix.image.is_code(drop_fn)
      && (0x80..=0x200).contains(&size)
      && size.is_multiple_of(8)
      && align == 8
   {
      Some((drop_fn, size))
   } else {
      None
   }
}

/// Verifies that `steps` captures `arg1` (the owned `ManaTheme` pointer) near
/// entry and executes an exact `__rust_alloc(size, 8)` call (`arg0 = size`,
/// `arg1 = 8`, followed by `Call`) before storing the `dyn Any` vtable.
fn allocates_and_captures_arg1(ix: &Index<'_>, steps: &[crate::index::Step], size: usize) -> bool {
   let (Some(arg0), Some(arg1)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return false;
   };
   let head = &steps[..steps.len().min(20)];
   let captures_arg1 = head.iter().any(|step| {
      matches!(
         step.op,
         Op::Move { src, .. } if src == arg1
      ) || matches!(
         step.op,
         Op::Store {
            value: Value::Reg(reg),
            size: 8,
            ..
         } if reg == arg1
      )
   });
   if !captures_arg1 {
      return false;
   }

   // Match `arg0 = size`, `arg1 = 8` feeding the same `Call` (Rust's
   // `__rust_alloc(size, 8)`), with no intervening `Call`.
   let mut arg0_is_size = false;
   let mut arg1_is_align = false;
   for step in steps {
      match step.op {
         Op::Imm { reg, value } => {
            if reg == arg0 {
               arg0_is_size = value == size as u64;
            } else if reg == arg1 {
               arg1_is_align = value == 8;
            }
         },
         Op::Call(_) => {
            if arg0_is_size && arg1_is_align {
               return true;
            }
            arg0_is_size = false;
            arg1_is_align = false;
         },
         Op::Move { dst, .. } | Op::Load { reg: dst, .. } | Op::Offset { reg: dst, .. } => {
            if dst == arg0 {
               arg0_is_size = false;
            } else if dst == arg1 {
               arg1_is_align = false;
            }
         },
         _ => {},
      }
   }
   false
}

/// Finds `App::set_global::<ManaTheme>` among the functions loading any
/// candidate `TypeId`, verifying that it allocates `size_of::<ManaTheme>()`
/// bytes (`align == 8`), copies `size` bytes from arg 1 into the allocation,
/// notifies global observers (tag 3), and stores the `dyn Any` vtable.
fn locate_set_global(ix: &Index<'_>, type_ids: &[TypeIdAt]) -> Found<(usize, usize, usize)> {
   let mut found = Vec::new();
   for &type_id in type_ids {
      let users = match type_id {
         TypeIdAt::Data(slot) => ix.loaders(slot..slot + 1).into_iter().collect::<Vec<_>>(),
         TypeIdAt::Imm(half) => {
            let mut users = ix
               .image
               .find_bytes(&half.to_le_bytes())
               .into_iter()
               .filter_map(|hit| ix.function(hit))
               .filter(|func| {
                  func
                     .steps()
                     .iter()
                     .any(|step| matches!(step.op, Op::Imm { value, .. } if value == half))
               })
               .collect::<Vec<_>>();
            users.dedup_by_key(|func| func.start);
            users
         },
      };
      for func in users {
         let steps = func.steps();
         let notifies = steps.iter().any(|step| {
            matches!(
               step.op,
               Op::Imm { value: 3, .. }
                  // Build 2383 stores the tag as a `u16`.
                  | Op::Store {
                     value: Value::Imm(3),
                     size: 2 | 4,
                     ..
                  }
            )
         });
         if !notifies {
            continue;
         }
         let vtable = steps.iter().find_map(|step| {
            let Op::Addr { target, .. } = step.op else {
               return None;
            };
            let (drop_fn, size) = read_mana_vtable(ix, target)?;
            allocates_and_captures_arg1(ix, &steps, size).then_some((drop_fn, size))
         });
         if let Some((drop_fn, size)) = vtable {
            found.push((func.start, drop_fn, size));
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   one("App::set_global::<ManaTheme>", &found)
}

/// Locates `SemanticColors::get_mut(&mut self, name: &str) -> Option<&mut u32>`.
///
/// Intersecting exact-boundary loaders of three non-prefix canonical Mana
/// tokens yields `[SemanticColors::get, SemanticColors::get_mut]`. `get` loads
/// a 4-byte `u32` color from `self` on its return path, whereas `get_mut`
/// computes `&mut u32` via pointer arithmetic without a 4-byte load.
fn locate_get_mut(ix: &Index<'_>) -> Found<usize> {
   // Three non-prefix canonical Mana tokens so substring hits cannot alias
   // another token literal in Rust's non-NUL-terminated rodata pool.
   const TOKENS: [&[u8]; 3] = [
      b"background-mod-muted",
      b"badge-premium-background-gradient-start",
      b"control-critical-primary-text-default",
   ];

   let exact_loaders = |needle: &[u8]| -> Vec<usize> {
      let mut starts = Vec::new();
      for hit in ix.text(needle) {
         starts.extend(ix.loaders(hit..hit + 1).into_iter().map(|func| func.start));
      }
      starts.sort_unstable();
      starts.dedup();
      starts
   };

   // Builds that compare a longer run of the token pool at once load the
   // literal holding each token.
   let literal_loaders = |needle: &[u8]| -> Vec<usize> {
      let mut starts = ix.literal(needle).iter().map(|func| func.start).collect::<Vec<_>>();
      starts.sort_unstable();
      starts.dedup();
      starts
   };
   let common_to = |loaders: &dyn Fn(&[u8]) -> Vec<usize>| {
      let mut common = loaders(TOKENS[0]);
      for token in &TOKENS[1..] {
         let next = loaders(token);
         common.retain(|start| next.binary_search(start).is_ok());
      }
      common
   };
   let mut common = common_to(&exact_loaders);
   if common.is_empty() {
      common = common_to(&literal_loaders);
   }

   let arg0 = ix
      .isa
      .arg(0)
      .ok_or_else(|| "ISA has no arg0 register".to_owned())?;
   let funcs = common.iter().filter_map(|&start| ix.func(start).ok()).collect::<Vec<_>>();
   // `get` reads the colour it finds, `get_mut` only returns its address.
   // 2.0.101557 on x86-64 funnels every arm of both into one shared tail, so
   // their load counts tie.
   let pointer_only = funcs
      .iter()
      .filter(|func| !reads_color(&func.flat_steps(), arg0))
      .map(|func| func.start)
      .collect::<Vec<_>>();
   if let ([start], [_, _]) = (&pointer_only[..], &funcs[..]) {
      return Ok(*start);
   }

   // `get` and `get_mut` share the exact same match tree, so `get` has
   // strictly more 4-byte color loads than `get_mut`, or `get_mut` has zero.
   let mut scored = funcs
      .iter()
      .map(|func| {
         let u32_loads = func
            .steps()
            .iter()
            .filter(|step| matches!(step.op, Op::Load { size: 4, .. }))
            .count();
         (u32_loads, func.start)
      })
      .collect::<Vec<_>>();
   scored.sort_unstable();

   match scored.as_slice() {
      [(0, start)] => Ok(*start),
      [(lo, start), (hi, _)] if lo < hi => Ok(*start),
      _ => {
         let addrs: Vec<usize> = scored.into_iter().map(|(_, s)| s).collect();
         Err(format!(
            "SemanticColors::get_mut could not be distinguished among {addrs:#x?}"
         ))
      },
   }
}

/// Whether a 4-byte load reads a token's colour at `self + offset`, either
/// directly or through a register holding that address in the same straight
/// run, since another arm may reuse the register.
fn reads_color(steps: &[crate::index::Step], arg0: u8) -> bool {
   let (self_regs, _) = collect_self_regs(steps, arg0);
   let mut fields = Vec::<u8>::new();
   steps.iter().any(|step| {
      let base_field = match step.op {
         Op::Load { base, .. } => fields.contains(&base),
         _ => false,
      };
      fields.retain(|&reg| step.writes & 1 << reg == 0);
      if matches!(step.op, Op::Jump(_) | Op::Branch(_) | Op::Call(_)) {
         fields.clear();
      }
      match step.op {
         Op::Offset { reg, base, offset }
            if self_regs.contains(&base) && (0x400..0x10_000).contains(&offset) =>
         {
            fields.push(reg);
            false
         },
         Op::Load {
            base,
            offset,
            size: 4,
            ..
         } => base_field || (self_regs.contains(&base) && (0x400..0x10_000).contains(&offset)),
         _ => false,
      }
   })
}

/// Decodes `size_of::<SemanticColors>()` from the largest 4-byte-aligned field
/// offset added to `self` inside `SemanticColors::get_mut`.
fn decode_colors_size(ix: &Index<'_>, get_mut: usize) -> Found<usize> {
   let arg0 = ix
      .isa
      .arg(0)
      .ok_or_else(|| "ISA has no arg0 register".to_owned())?;
   let func = ix.func(get_mut)?;
   // Flattened, since arm64 ELF builds move `self` aside in an outlined stub.
   let steps = func.flat_steps();

   // x86-64 spills `self` and reloads it into another register.
   let (self_regs, _) = collect_self_regs(&steps, arg0);

   let max_off = steps
      .iter()
      .filter_map(|step| {
         let Op::Offset { base, offset, .. } = step.op else {
            return None;
         };
         let off = usize::try_from(offset).ok()?;
         (self_regs.contains(&base) && (4..0x10_000).contains(&off) && off.is_multiple_of(4))
            .then_some(off)
      })
      .max()
      .filter(|&off| off >= 0x400)
      .ok_or_else(|| format!("SemanticColors max token offset not found in {get_mut:#x}"))?;

   Ok((max_off + 4).next_multiple_of(8))
}

/// Tracks registers and stack spill slots holding `arg0` through a small
/// function.
fn collect_self_regs(
   steps: &[crate::index::Step],
   arg0: u8,
) -> (Vec<u8>, Vec<(u8, isize)>) {
   let mut regs = vec![arg0];
   let mut spills = Vec::new();
   for step in steps {
      match step.op {
         Op::Move { dst, src } if regs.contains(&src) && !regs.contains(&dst) => {
            regs.push(dst);
         },
         Op::Store {
            value: Value::Reg(src),
            base,
            offset,
            size: 8,
         } if regs.contains(&src) => {
            let slot = (base, offset);
            if !spills.contains(&slot) {
               spills.push(slot);
            }
         },
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } if spills.contains(&(base, offset)) && !regs.contains(&reg) => {
            regs.push(reg);
         },
         _ => {},
      }
   }
   (regs, spills)
}

/// Decodes `(theme_ref, colors_ref, pre_filter)` offsets from
/// `drop_in_place::<ManaTheme>` and its tail-called inner drop helper.
fn decode_drop_layout(
   ix: &Index<'_>,
   drop_in_place: usize,
   size: usize,
) -> Found<(usize, usize, usize)> {
   let arg0 = ix
      .isa
      .arg(0)
      .ok_or_else(|| "ISA has no arg0 register".to_owned())?;
   let func = ix.func(drop_in_place)?;
   let steps = func.steps();
   let (self_regs, _) = collect_self_regs(&steps, arg0);

   // `theme_ref`: first 8-byte tag check on `self` before the Arc atomic dec.
   let theme_ref = steps
      .iter()
      .take_while(|step| !matches!(step.op, Op::Atomic { .. }))
      .find_map(|step| {
         let (Op::Load {
            base,
            offset,
            size: 8,
            ..
         }
         | Op::CmpMem {
            base,
            offset,
            size: 8,
            ..
         }) = step.op
         else {
            return None;
         };
         let off = usize::try_from(offset).ok()?;
         (self_regs.contains(&base) && off < size && off.is_multiple_of(8)).then_some(off)
      })
      .ok_or_else(|| format!("ManaTheme::theme_ref offset not found in {drop_in_place:#x}"))?;

   // `colors_ref` + `inner_drop`: offset added to `self` before the tail jump.
   let mut last_off: Option<usize> = None;
   let mut colors_and_inner: Option<(usize, usize)> = None;
   for step in &steps {
      match step.op {
         Op::Offset { base, offset, .. } if self_regs.contains(&base) => {
            if let Ok(off) = usize::try_from(offset)
               && off > theme_ref
               && off < size
               && off.is_multiple_of(8)
            {
               last_off = Some(off);
            }
         },
         Op::Jump(target) if !(func.start..func.end).contains(&target) => {
            if let Some(off) = last_off {
               colors_and_inner = Some((off, target));
               break;
            }
         },
         _ => {},
      }
   }
   let (colors_ref, inner_addr) = colors_and_inner.ok_or_else(|| {
      format!("ManaTheme::colors_ref offset and inner drop not found in {drop_in_place:#x}")
   })?;

   // `pre_filter`: first positive 8-byte load from `inner_self` in `inner_drop`.
   let inner = ix.func(inner_addr)?;
   let inner_steps = inner.steps();
   let (inner_regs, _) = collect_self_regs(&inner_steps, arg0);
   let pre_filter_rel = inner_steps
      .iter()
      .find_map(|step| {
         let Op::Load {
            base,
            offset,
            size: 8,
            ..
         } = step.op
         else {
            return None;
         };
         let off = usize::try_from(offset).ok()?;
         (inner_regs.contains(&base)
            && off > 0
            && colors_ref + off < size
            && off.is_multiple_of(8))
         .then_some(off)
      })
      .ok_or_else(|| format!("ManaTheme::pre_filter offset not found in {inner_addr:#x}"))?;

   Ok((theme_ref, colors_ref, colors_ref + pre_filter_rel))
}

/// Locates the `fn(&mut gpui::App)` sync helper that every caller of
/// `App::set_global::<ManaTheme>` invokes immediately afterwards to rebuild
/// Discord's GPUI component `Theme` global (colors, fonts, shadows) from the
/// newly installed `ManaTheme`.
fn locate_sync_theme(ix: &Index<'_>, set_global: usize) -> Found<usize> {
   let func = ix.func(set_global)?;
   let shadow_loaders: Vec<usize> = ix
      .literal(b"shadow-low")
      .iter()
      .map(|f| f.start)
      .collect();
   let mut next_callees = Vec::new();
   for caller in func.callers() {
      let calls = caller.calls();
      for pair in calls.windows(2) {
         if pair[0] == set_global && shadow_loaders.binary_search(&pair[1]).is_ok() {
            next_callees.push(pair[1]);
         }
      }
   }
   next_callees.sort_unstable();
   next_callees.dedup();
   one("ManaTheme sync_theme", &next_callees)
}

/// Locates the `fn(*const c_void, *mut c_void) -> bool` pool sync helper
/// invoked right after `sync_theme` in `set_global`'s callers, which reads
/// `App::global::<ManaTheme>` and updates every window's cached `ManaTheme`.
fn locate_sync_pool(
   ix: &Index<'_>,
   set_global: usize,
   sync_theme: usize,
   readers: &[usize],
) -> Found<usize> {
   let func = ix.func(set_global)?;
   let mut candidates = Vec::new();
   for caller in func.callers() {
      let calls = caller.calls();
      for (idx, pair) in calls.windows(2).enumerate() {
         if pair[0] == set_global && pair[1] == sync_theme {
            for &callee in calls[idx + 2..].iter().take(3) {
               // Later builds inline `App::global` into the pool sync.
               if readers.contains(&callee)
                  || ix
                     .func(callee)
                     .is_ok_and(|cf| cf.calls().iter().any(|call| readers.contains(call)))
               {
                  candidates.push(callee);
               }
            }
         }
      }
   }
   candidates.sort_unstable();
   candidates.dedup();
   one("ManaTheme sync_pool", &candidates)
}

/// Locates the window pool's setter: of the callees of `set_global`'s callers
/// that also sync the pool, the one besides `sync_pool` that compares themes
/// with `ManaTheme::eq` (`eqs`), which it does to skip storing an unchanged
/// theme.
fn locate_pool_set(
   ix: &Index<'_>,
   set_global: usize,
   sync_pool: usize,
   eqs: &[usize],
) -> Found<usize> {
   let func = ix.func(set_global)?;
   let mut callees = Vec::new();
   for caller in func.callers() {
      let calls = caller.calls();
      if calls.contains(&sync_pool) {
         callees.extend(calls.into_iter().filter(|&callee| callee != sync_pool));
      }
   }
   callees.sort_unstable();
   callees.dedup();
   callees.retain(|&callee| {
      ix.func(callee)
         .is_ok_and(|cf| cf.calls().iter().any(|call| eqs.contains(call)))
   });
   one("ManaTheme pool_set", &callees)
}

/// Decodes `(arc_colors_data, arc_theme_colors)` from the tag-2 / tag-1 branch
/// inside `PartialEq::eq::<ManaTheme>`.
fn find_arc_offsets(steps: &[crate::index::Step]) -> Option<(usize, usize)> {
   steps.windows(2).enumerate().find_map(|(idx, pair)| {
      let (Op::Cmp { value: 2, .. }, Op::Branch(target)) = (pair[0].op, pair[1].op) else {
         return None;
      };
      let after_branch = &steps[idx + 2..];
      let tag2_off = after_branch
         .iter()
         .take_while(|step| step.at < target)
         .find_map(|step| {
            let Op::Offset { offset, .. } = step.op else {
               return None;
            };
            let off = usize::try_from(offset).ok()?;
            (off > 0 && off < 0x200 && off.is_multiple_of(8)).then_some(off)
         })?;
      let tag1_off = after_branch
         .iter()
         .skip_while(|step| step.at < target)
         .take(4)
         .find_map(|step| {
            let Op::Offset { offset, .. } = step.op else {
               return None;
            };
            let off = usize::try_from(offset).ok()?;
            (off > 0 && off < 0x200 && off.is_multiple_of(8)).then_some(off)
         })?;
      (tag1_off != tag2_off).then_some((tag2_off, tag1_off))
   })
}

/// Decodes `(gradient_tag, gradient_none)` from the `Option<GradientTheme>`
/// discriminant comparison against `None` inside `PartialEq::eq::<ManaTheme>`.
fn find_gradient_tag(
   steps: &[crate::index::Step],
   arg0: u8,
   arg1: u8,
   size: usize,
) -> Option<(usize, u8)> {
   steps.iter().enumerate().find_map(|(idx, step)| {
      match step.op {
         Op::CmpMem {
            base,
            offset,
            size: 1,
            value,
         } if base == arg0 => {
            let off = usize::try_from(offset).ok()?;
            let none = u8::try_from(value).ok().filter(|&v| v > 0 && v < 16)?;
            if off >= size {
               return None;
            }
            let pair_matches = steps[idx + 1..].iter().take(4).any(|next| {
               matches!(
                  next.op,
                  Op::CmpMem {
                     base: b2,
                     offset: o2,
                     size: 1,
                     value: v2,
                  } if b2 == arg1 && o2 == offset && v2 == value
               )
            });
            pair_matches.then_some((off, none))
         },
         Op::Load {
            reg,
            base,
            offset,
            size: 1,
         } if base == arg0 => {
            let off = usize::try_from(offset).ok()?;
            if off >= size {
               return None;
            }
            // Linux arm64 schedules both loads before the compares:
            // `ldrb w8, [x0, #off]; ldrb w9, [x1, #off]; cmp w8, #n; cset;
            // cmp w9, #n`.
            if let Op::Load {
               reg: other,
               base: b2,
               offset: o2,
               size: 1,
            } = steps.get(idx + 1)?.op
               && b2 == arg1
               && o2 == offset
            {
               let cmps = steps[idx + 2..]
                  .iter()
                  .take(4)
                  .filter_map(|next| {
                     match next.op {
                        Op::Cmp { reg: r, value } => Some((r, value)),
                        _ => None,
                     }
                  })
                  .collect::<Vec<_>>();
               return match cmps[..] {
                  [(r1, v1), (r2, v2), ..] if r1 == reg && r2 == other && v1 == v2 => {
                     let none = u8::try_from(v1).ok().filter(|&v| v > 0 && v < 16)?;
                     Some((off, none))
                  },
                  _ => None,
               };
            }
            let Op::Cmp { reg: cmp_reg, value } = steps.get(idx + 1)?.op else {
               return None;
            };
            let none = u8::try_from(value).ok().filter(|&v| v > 0 && v < 16)?;
            if cmp_reg != reg {
               return None;
            }
            let pair_matches = steps[idx + 2..].windows(2).take(4).any(|pair| {
               matches!(
                  (pair[0].op, pair[1].op),
                  (
                     Op::Load {
                        reg: r2,
                        base: b2,
                        offset: o2,
                        size: 1,
                     },
                     Op::Cmp {
                        reg: c2,
                        value: v2,
                     },
                  ) if b2 == arg1 && o2 == offset && c2 == r2 && v2 == value
               )
            });
            pair_matches.then_some((off, none))
         },
         _ => None,
      }
   })
}

/// `(base_theme, arc_theme_colors, arc_colors_data, gradient_tag, gradient_none)`.
type EqLayout = (usize, usize, usize, usize, u8);

/// Decodes the [`EqLayout`] from `PartialEq::eq::<ManaTheme>`, called by
/// GPUI's `ManaTheme` global observers, with every function it decodes from.
fn decode_eq_layout(
   ix: &Index<'_>,
   global: Func<'_>,
   size: usize,
) -> Found<(EqLayout, Vec<usize>)> {
   let arg0 = ix
      .isa
      .arg(0)
      .ok_or_else(|| "ISA has no arg0 register".to_owned())?;
   let arg1 = ix
      .isa
      .arg(1)
      .ok_or_else(|| "ISA has no arg1 register".to_owned())?;

   let mut callees = Vec::new();
   for caller in global.callers() {
      if caller.size() > 1024 {
         continue;
      }
      callees.extend(caller.calls());
   }
   callees.sort_unstable();
   callees.dedup();

   let mut decoded = Vec::new();
   for callee in callees {
      let Ok(func) = ix.func(callee) else {
         continue;
      };
      if func.size() < 64 || func.size() > 1024 {
         continue;
      }
      // Flattened, so an arm64 ELF build's outlined stubs neither count as
      // calls nor hide the field loads.
      let steps = func.flat_steps();
      if steps.iter().any(|step| matches!(step.op, Op::Call(_))) {
         continue;
      }
      let Some(base_theme) = steps.iter().take(4).find_map(|step| {
         let Op::Load {
            base,
            offset,
            size: 1,
            ..
         } = step.op
         else {
            return None;
         };
         let off = usize::try_from(offset).ok()?;
         (base == arg0 && off < size).then_some(off)
      }) else {
         continue;
      };
      let Some((arc_colors_data, arc_theme_colors)) = find_arc_offsets(&steps) else {
         continue;
      };
      let Some((gradient_tag, gradient_none)) = find_gradient_tag(&steps, arg0, arg1, size) else {
         continue;
      };
      decoded.push((
         (
            base_theme,
            arc_theme_colors,
            arc_colors_data,
            gradient_tag,
            gradient_none,
         ),
         callee,
      ));
   }

   let eqs = decoded.iter().map(|&(_, eq)| eq).collect();
   let mut layouts = decoded
      .into_iter()
      .map(|(layout, _)| layout)
      .collect::<Vec<_>>();
   layouts.sort_unstable();
   layouts.dedup();
   Ok((one("ManaTheme::eq layout", &layouts)?, eqs))
}

/// Renderer draw entrypoint and `Scene::quads` `Vec` offset for cross-platform
/// `--radius-scale` corner-radius scaling.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct SceneDraw {
   /// `WgpuRenderer::draw` (Linux), `DirectXRenderer::draw` (Windows), or
   /// `MetalRenderer::draw` (macOS), taking `(renderer, scene, ...)`. On
   /// Windows builds that track damage it draws one damaged rect, and `entry`
   /// calls it once per rect.
   pub draw:    usize,
   /// Where the draw ending in `draw` starts, taking `&Scene` in the same
   /// argument. Phoenix's Windows renderer diffs the scene against the last
   /// frame and cuts background quads around the opaque quads above them
   /// before it calls `draw`, so geometry must change here for both to see
   /// it. Elsewhere it is `draw`.
   pub entry:   usize,
   /// Byte offset of `Vec<Quad>` (`cap`, `ptr`, `len`) inside `gpui::Scene`.
   pub quads:   usize,
   /// Byte offset of `Vec<Shadow>` inside `gpui::Scene`, where the binary
   /// names it in its scene-size panic and confirms the `Shadow` layout.
   pub shadows: Option<usize>,
   /// Byte offset of Discord's `Vec` of rounded clip shapes inside the scene,
   /// 64-byte `[bounds, radii, bounds, radii]` entries a primitive names by
   /// index. Only Phoenix's Windows renderer has them.
   #[serde(default)]
   pub clips:   Option<usize>,
}

/// Locates the GPUI renderer's `draw(&mut self, scene: &Scene)` and
/// `Scene::quads` across Windows, Linux, and macOS.
pub fn scene_draw(ix: &Index<'_>) -> Found<SceneDraw> {
   match ix.isa {
      Isa::Aarch64 | Isa::X86_64 { .. } if ix.image.format == Format::MachO => scene_draw_metal(ix),
      Isa::X86_64 { .. } | Isa::Aarch64 => scene_draw_formatted(ix),
      Isa::Thumb2 => Err("scene draw locator requires x86-64 or arm64".to_owned()),
   }
}

fn scene_draw_formatted(ix: &Index<'_>) -> Found<SceneDraw> {
   const ANCHOR: &[u8] = b"scene too large:";
   let text = one("scene template", &ix.text(ANCHOR))?;
   let formatter = ix
      .loaders(text.saturating_sub(1)..text + 1)
      .one("scene formatter")?;

   let tail = ix
      .image
      .read(text + ANCHOR.len(), 0x100)
      .ok_or("scene template is unmapped")?;
   let tail = &tail[..tail.iter().position(|&b| b == 0).unwrap_or(tail.len())];
   // Rust's `fmt::Arguments` template encodes each `{}` placeholder as `0xC0`
   // followed by a length-prefixed literal piece (`" quads, "`, etc.).
   let names = tail.split(|&b| b == 0xC0).skip(1).collect::<Vec<_>>();
   let piece_idx = |name: &[u8]| {
      names
         .iter()
         .position(|piece| piece.windows(name.len()).any(|w| w == name))
   };
   let quad_idx = piece_idx(b"quads").ok_or("scene template has no quads")?;
   let shadow_idx = piece_idx(b"shadows");

   // Only inspect loads before the template address load inside `formatter`.
   // When `formatter` returns a struct via hidden `sret`, `&Scene` shifts from
   // arg 1 to arg 2 (`rdx` -> `r8` on Win64, `rsi` -> `rdx` on SysV, while
   // arm64 passes `sret` in `x8`); `draw` itself always receives `&Scene` in
   // arg 1.
   let steps = formatter.steps();
   let template_at = steps
      .iter()
      .find(|step| {
         matches!(
            step.op,
            Op::Addr { target, .. } if target == text || target + 1 == text
         )
      })
      .map_or(formatter.end, |step| step.at);

   let scene_regs: &[u8] = match ix.isa {
      Isa::X86_64 { win64: true } => &[2, 8],
      Isa::X86_64 { win64: false } => &[6, 2],
      Isa::Aarch64 => &[1],
      Isa::Thumb2 => &[],
   };
   let mut matched = Vec::new();
   for &scene_reg in scene_regs {
      let lens = steps
         .iter()
         .take_while(|step| step.at < template_at)
         .filter_map(|step| {
            match step.op {
               Op::Load {
                  size: 8,
                  base,
                  offset,
                  ..
               } if base == scene_reg && offset >= 0x10 => usize::try_from(offset).ok(),
               _ => None,
            }
         })
         .collect::<Vec<_>>();
      if lens.len() == names.len()
         && let Some(quads) = lens[quad_idx].checked_sub(0x10)
      {
         matched.push((
            quads,
            shadow_idx.and_then(|idx| lens[idx].checked_sub(0x10)),
         ));
      }
   }
   matched.sort_unstable();
   matched.dedup();
   let (quads, shadows) = one("Scene::quads offset", &matched)?;

   let draw = formatter.callers().one("renderer draw")?;
   // `draw` must read `Scene::quads` `ptr` or `len` through a register or
   // stack slot still holding its `&Scene` argument, and it or one of its
   // direct upload callees (DirectX) must scale quad indices by
   // `size_of::<Quad>()`.
   let ptr_disp = isize::try_from(quads + 8).map_err(|_| "quads offset overflows")?;
   let scene_arg = ix.isa.arg(1).ok_or("renderer draw has no scene argument")?;
   let reads = scene_reads(ix, &draw, scene_arg);
   if !reads(&[ptr_disp, ptr_disp + 8]) {
      return Err(format!(
         "renderer draw {:#x} never reads the scene's quads at +{ptr_disp:#x}",
         draw.start
      ));
   }
   if !strides_quads(ix, &draw, quads) {
      return Err("renderer draw never scales quad indices by 160 bytes".to_owned());
   }
   verify_quad_layout(ix)?;
   let shadows = shadows.filter(|&at| {
      isize::try_from(at + 8).is_ok_and(|ptr| reads(&[ptr, ptr + 8])) && shadow_layout_confirmed(ix)
   });
   let (entry, clips) = if matches!(ix.isa, Isa::X86_64 { win64: true }) {
      (scene_entry(ix, draw, scene_arg), clip_shapes(ix, &draw))
   } else {
      (draw.start, None)
   };
   Ok(SceneDraw {
      draw: draw.start,
      entry,
      quads,
      shadows,
      clips,
   })
}

/// Whether `draw` or one of its direct callees scales quad indices by
/// `size_of::<Quad>()`.
fn strides_quads(ix: &Index<'_>, draw: &Func<'_>, quads: usize) -> bool {
   let mut candidates = draw.calls();
   candidates.push(draw.start);
   candidates.into_iter().any(|addr| {
      let Ok(func) = ix.func(addr) else {
         return false;
      };
      if ix.isa == Isa::Aarch64 {
         return dx_quad_upload(ix, &func, quads)
            || find_arm64_quads_offset(ix, func) == Some(quads);
      }
      ix.image
         .read(func.start, func.end - func.start)
         .is_some_and(|body| has_x64_quad_stride(body, func.start as u64))
   })
}

/// The scene's clip shapes, from the constant buffer upload `draw` reaches
/// through one of its callees: it caps the scene's transforms at 1024 entries
/// and its clip shapes at 256, the arrays its shaders declare, reading each
/// `Vec`'s `len` from the `&Scene` it takes and the clips' `ptr` beside it.
fn clip_shapes(ix: &Index<'_>, draw: &Func<'_>) -> Option<usize> {
   const TRANSFORMS: u64 = 0x400;
   const CLIPS: u64 = 0x100;
   let mut uploads = draw
      .calls()
      .into_iter()
      .filter_map(|callee| ix.func(callee).ok())
      .flat_map(|callee| callee.calls())
      .collect::<Vec<_>>();
   uploads.sort_unstable();
   uploads.dedup();
   let mut found = Vec::new();
   for func in uploads.into_iter().filter_map(|at| ix.func(at).ok()) {
      let steps = func.steps();
      for arg in (0..4).filter_map(|n| ix.isa.arg(n)) {
         let capped = capped_fields(ix.isa, &steps, arg);
         let len = |cap| {
            capped
               .iter()
               .filter(move |&&(_, c)| c == Some(cap))
               .map(|&(at, _)| at)
         };
         if len(TRANSFORMS).next().is_none() {
            continue;
         }
         let ptr_read = |at: usize| capped.iter().any(|&(read, _)| read + 8 == at);
         found.extend(
            len(CLIPS)
               .filter(|&at| ptr_read(at))
               .filter_map(|at| at.checked_sub(0x10)),
         );
      }
   }
   found.sort_unstable();
   found.dedup();
   one("Scene clip shapes", &found).ok()
}

/// Every word `steps` load from `[arg + offset]`, with the bound a `cmp` right
/// after the load holds it to.
fn capped_fields(isa: Isa, steps: &[Step], arg: Reg) -> Vec<(usize, Option<u64>)> {
   let mut loads = Vec::new();
   follow(isa, steps, arg, |step, holds| {
      if let Op::Load {
         reg,
         base,
         offset,
         size: 8,
      } = step.op
         && holds(base)
         && let Ok(offset) = usize::try_from(offset)
      {
         loads.push((step.at, reg, offset));
      }
   });
   loads
      .into_iter()
      .map(|(at, reg, offset)| {
         let mut next = steps.iter().skip_while(|step| step.at <= at).take(2);
         let cap = next.find_map(|step| {
            match step.op {
               Op::Cmp { reg: cmp, value } if cmp == reg => Some(value),
               _ => None,
            }
         });
         (offset, cap)
      })
      .collect()
}

/// Climbs from `draw` through its callers while exactly one of them hands it
/// the `&Scene` it got itself, in the same register. On 2.0.100825 that is the
/// per-frame half of `DirectXRenderer::draw`, then `DirectXRenderer::draw`,
/// then the window's `draw`, which only a vtable calls. It stops below a
/// caller that reads a stack argument, since the detour forwards only the four
/// register arguments.
fn scene_entry<'ix>(ix: &'ix Index<'ix>, draw: Func<'ix>, scene: Reg) -> usize {
   let mut entry = draw;
   // A longer chain is no longer the renderer's.
   for _ in 0..6 {
      let callers = entry.callers().filter(|caller| {
         caller.start != entry.start && passes_arg(ix, caller, entry.start, scene)
      });
      let Ok(caller) = callers.one("scene draw caller") else {
         break;
      };
      if crate::locate::stack_arity(ix, &caller).is_some_and(|args| args > 4) {
         break;
      }
      entry = caller;
   }
   entry.start
}

/// Whether `func` calls `callee` with its own `arg` still in that register.
fn passes_arg(ix: &Index<'_>, func: &Func<'_>, callee: usize, arg: Reg) -> bool {
   let mut passes = false;
   follow(ix.isa, &func.steps(), arg, |step, holds| {
      passes |= step.op == Op::Call(callee) && holds(arg);
   });
   passes
}

/// Whether `draw` or one of its direct callees reads `[scene + disp]` for one
/// of the displacements: build 2383 hands the scene on to an upload callee,
/// with `&Scene` in the same argument register.
fn scene_reads(ix: &Index<'_>, draw: &Func<'_>, scene: Reg) -> impl Fn(&[isize]) -> bool {
   let mut readers = vec![draw.steps()];
   readers.extend(
      draw
         .calls()
         .into_iter()
         .filter_map(|callee| ix.func(callee).ok())
         .map(|callee| callee.steps()),
   );
   let isa = ix.isa;
   move |disps| {
      readers
         .iter()
         .any(|steps| reads_arg_field(isa, steps, scene, disps))
   }
}

/// Whether `steps` load `[arg + disp]` for one of `disps` through a register
/// or stack slot still holding argument `arg` on the fall-through path.
fn reads_arg_field(isa: Isa, steps: &[Step], arg: Reg, disps: &[isize]) -> bool {
   let mut holders = 1u32 << arg;
   let mut slots = Vec::<isize>::new();
   let mut found = false;
   walk(isa, steps, |_, step, regs| {
      let held = |reg: Reg| holders & 1 << reg != 0;
      let slot = |base: Reg, offset: isize| {
         match regs[usize::from(base)] {
            Val::Stack(at) => Some(at + offset),
            _ => None,
         }
      };
      let mut next = holders & !step.writes;
      match step.op {
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } => {
            found |= held(base) && disps.contains(&offset);
            if slot(base, offset).is_some_and(|at| slots.contains(&at)) {
               next |= 1 << reg;
            }
         },
         Op::Move { dst, src } if held(src) => next |= 1 << dst,
         Op::Store {
            value: Value::Reg(src),
            base,
            offset,
            size: 8,
         } => {
            if let Some(at) = slot(base, offset) {
               slots.retain(|&kept| kept != at);
               if held(src) {
                  slots.push(at);
               }
            }
         },
         _ => {},
      }
      if matches!(step.op, Op::Call(_)) {
         next &= !isa.caller_saved();
      }
      holders = next;
   });
   found
}

/// Confirms `bounds` at `+8` and `corner_radii` at `+128` in GPUI's `Quad`.
fn verify_quad_layout(ix: &Index<'_>) -> Found<()> {
   let confirmed = layout_confirmed(
      ix,
      b"struct Quad {",
      &[
         "order: u32",
         "border_style: u32",
         "bounds: Bounds",
         "content_mask: Bounds",
         "background: Background",
         "border_color: Hsla",
         "corner_radii: Corners",
         "border_widths: Edges",
      ],
      &[
         "DrawOrder order;",
         "enum BorderStyle border_style;",
         "struct Bounds_ScaledPixels bounds;",
         "struct ContentMask_ScaledPixels content_mask;",
         "struct Background background;",
         "struct Hsla border_color;",
         "struct Corners_ScaledPixels corner_radii;",
         "struct Edges_ScaledPixels border_widths;",
      ],
      &[
         (b"order", 0),
         (b"border_style", 4),
         (b"bounds", 8),
         (b"content_mask", 24),
         (b"background", 40),
         (b"border_color", 112),
         (b"corner_radii", 128),
         (b"border_widths", 144),
      ],
   );
   if confirmed {
      Ok(())
   } else {
      Err("no shader source or reflection confirms the Quad layout".to_owned())
   }
}

/// Whether GPUI's 112-byte `Shadow` keeps `corner_radii` at `+24`,
/// `shape_bounds` at `+72` and `shape_corner_radii` at `+88`.
fn shadow_layout_confirmed(ix: &Index<'_>) -> bool {
   layout_confirmed(
      ix,
      b"struct Shadow {",
      &[
         "order: u32",
         "blur_radius: f32",
         "bounds: Bounds",
         "corner_radii: Corners",
         "content_mask: Bounds",
         "color: Hsla",
         "shape_bounds: Bounds",
         "shape_corner_radii: Corners",
         "inset: u32",
         "pad: u32",
      ],
      &[
         "DrawOrder order;",
         "ScaledPixels blur_radius;",
         "struct Bounds_ScaledPixels bounds;",
         "struct Corners_ScaledPixels corner_radii;",
         "struct ContentMask_ScaledPixels content_mask;",
         "struct Hsla color;",
         "struct Bounds_ScaledPixels shape_bounds;",
         "struct Corners_ScaledPixels shape_corner_radii;",
         "PaddedBool32 inset;",
         "uint32_t pad;",
      ],
      &[
         (b"order", 0),
         (b"blur_radius", 4),
         (b"bounds", 8),
         (b"corner_radii", 24),
         (b"content_mask", 40),
         (b"color", 56),
         (b"shape_bounds", 72),
         (b"shape_corner_radii", 88),
         (b"inset", 104),
         (b"pad", 108),
      ],
   )
}

/// Whether some copy of a shader struct the binary carries lists `wgsl`
/// (Linux source), `metal` (macOS source before 2498) or `reflected` (Windows
/// DXBC or macOS AIR `(name, offset)` members) field for field.
fn layout_confirmed(
   ix: &Index<'_>,
   header: &[u8],
   wgsl: &[&str],
   metal: &[&str],
   reflected: &[(&[u8], u32)],
) -> bool {
   let source = ix.text(header).into_iter().any(|addr| {
      let Some(bytes) = ix.image.read(addr, 0x400) else {
         return false;
      };
      let text = String::from_utf8_lossy(bytes);
      let Some(end) = text.find('}') else {
         return false;
      };
      let fields = text[..end]
         .lines()
         .skip(1)
         .map(|line| {
            line
               .split("//")
               .next()
               .unwrap_or_default()
               .trim()
               .trim_end_matches(',')
         })
         .filter(|line| !line.is_empty())
         .collect::<Vec<_>>();
      fields == wgsl || fields == metal
   });
   source || reflects_layout(ix, reflected) || super::metallib::reflects(ix.image, reflected)
}

/// Finds a struct's `$Element` member list in a DXBC `RDEF` chunk, whose
/// 12-byte records are `(name, type, offset)` with names relative to the
/// chunk.
fn reflects_layout(ix: &Index<'_>, fields: &[(&[u8], u32)]) -> bool {
   let word = |bytes: &[u8], at: usize| -> Option<u32> {
      Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
   };
   ix.text(b"RDEF").into_iter().any(|tag| {
      let Some(size) = ix
         .image
         .read(tag + 4, 4)
         .and_then(|bytes| word(bytes, 0))
         .and_then(|size| usize::try_from(size).ok())
         .filter(|&size| size <= 0x1_0000)
      else {
         return false;
      };
      let Some(chunk) = ix.image.read(tag + 8, size) else {
         return false;
      };
      let name = |at: u32| -> Option<&[u8]> {
         let rest = chunk.get(usize::try_from(at).ok()?..)?;
         Some(&rest[..rest.iter().position(|&b| b == 0)?])
      };
      (0..chunk.len()).step_by(4).any(|start| {
         fields.iter().enumerate().all(|(i, &(want, offset))| {
            let at = start + 12 * i;
            word(chunk, at).and_then(name) == Some(want) && word(chunk, at + 8) == Some(offset)
         })
      })
   })
}

fn has_x64_quad_stride(code: &[u8], ip: u64) -> bool {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Mnemonic,
      OpKind,
      Register,
   };

   let mut decoder = Decoder::with_ip(64, code, ip, DecoderOptions::NONE);
   let mut mul5_dst: Option<(Register, u8)> = None;
   let mut shl5_dst: Option<(Register, u8)> = None;
   while decoder.can_decode() {
      let ins = decoder.decode();
      match ins.mnemonic() {
         Mnemonic::Imul
            if ins.op_count() == 3
               && matches!(
                  ins.op2_kind(),
                  OpKind::Immediate8to64 | OpKind::Immediate32to64 | OpKind::Immediate32
               )
               && ins.immediate(2) == 160 =>
         {
            return true;
         },
         Mnemonic::Lea
            if ins.memory_index_scale() == 4
               && ins.memory_base() != Register::None
               && ins.memory_base() == ins.memory_index()
               && ins.memory_displacement64() == 0 =>
         {
            if shl5_dst.is_some_and(|(reg, _)| ins.memory_base() == reg) {
               return true;
            }
            mul5_dst = Some((ins.op0_register(), 3));
            shl5_dst = None;
            continue;
         },
         Mnemonic::Shl if ins.op1_kind() == OpKind::Immediate8 && ins.immediate8() == 5 => {
            let dst = ins.op0_register();
            if mul5_dst.is_some_and(|(reg, _)| dst == reg) {
               return true;
            }
            shl5_dst = Some((dst, 3));
            mul5_dst = None;
            continue;
         },
         _ => {},
      }
      if let Some((reg, rem)) = mul5_dst {
         mul5_dst = (rem > 1).then_some((reg, rem - 1));
      }
      if let Some((reg, rem)) = shl5_dst {
         shl5_dst = (rem > 1).then_some((reg, rem - 1));
      }
   }
   false
}

fn scene_draw_metal(ix: &Index<'_>) -> Found<SceneDraw> {
   let exact_loader = |needle: &[u8], label: &str| -> Found<Func<'_>> {
      let mut funcs = Vec::new();
      for hit in ix.text(needle) {
         funcs.extend(ix.loaders(hit..hit + 1));
      }
      funcs.sort_unstable_by_key(|func| func.start);
      funcs.dedup_by_key(|func| func.start);
      one(label, &funcs)
   };

   let draw = exact_loader(b"draw() called on headless renderer", "MetalRenderer::draw")?;
   let mut candidates = vec![draw.start];
   for callee in draw.calls() {
      candidates.push(callee);
      candidates.extend(ix.func(callee).map_or_default(|func| func.calls()));
   }
   candidates.sort_unstable();
   candidates.dedup();

   let mut quad_offsets = Vec::new();
   for addr in candidates {
      let Ok(func) = ix.func(addr) else {
         continue;
      };
      if ix.isa == Isa::Aarch64 {
         quad_offsets.extend(find_arm64_quads_offset(ix, func));
         quad_offsets.extend(quads_end_offset(func));
      } else {
         quad_offsets.extend(find_x64_quads_offset(ix, &func));
      }
   }
   quad_offsets.sort_unstable();
   quad_offsets.dedup();
   let quads = one("Scene::quads offset", &quad_offsets)?;
   verify_quad_layout(ix)?;
   Ok(SceneDraw {
      draw: draw.start,
      entry: draw.start,
      clips: None,
      quads,
      shadows: None,
   })
}

/// `Scene::quads` from `Scene::batches`, which ends each primitive slice at
/// `ptr + len * size_of`: two loads of the `Vec`'s `ptr` and `len`, then
/// `mov xK, #160` and `madd _, len, xK, ptr`.
fn quads_end_offset(func: Func<'_>) -> Option<usize> {
   let steps = func.steps();
   steps.windows(4).find_map(|window| {
      let [ptr, len, size, end] = window else {
         return None;
      };
      let (
         Op::Load {
            reg: ptr_reg,
            base,
            offset,
            size: 8,
         },
         Op::Load {
            reg: len_reg,
            base: len_base,
            offset: len_offset,
            size: 8,
         },
         Op::Imm {
            reg: size_reg,
            value: 160,
         },
         Native::Arm64(Insn::Other(word)),
      ) = (ptr.op, len.op, size.op, end.native)
      else {
         return None;
      };
      let field = |shift: u32| ((word >> shift) & 0x1F) as Reg;
      (word & 0xFFE0_8000 == 0x9B00_0000
         && len_base == base
         && len_offset == offset + 8
         && field(5) == len_reg
         && field(16) == size_reg
         && field(10) == ptr_reg)
         .then(|| usize::try_from(offset).ok()?.checked_sub(8))
         .flatten()
   })
}

/// `Scene::quads` from x86-64 code slicing the quads, `&quads[start..]`: it
/// reads the `Vec`'s `len` (`[scene + quads + 0x10]`) nearby for the bounds
/// check, loads its `ptr` (`[scene + quads + 8]`) and adds an index scaled by
/// `size_of::<Quad>()`, 160, as `lea s, [i + i * 4]` and `shl s, 5` in either
/// order or one `imul`.
fn find_x64_quads_offset(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Instruction,
      Mnemonic,
      OpKind,
      Register,
   };
   const NEAR: usize = 24;
   const AFTER: usize = 8;
   let code = ix.image.read(func.start, func.end - func.start)?;
   let insns = Decoder::with_ip(64, code, func.start as u64, DecoderOptions::NONE)
      .into_iter()
      .collect::<Vec<Instruction>>();
   // `[base + disp]` with no index, as `(base, disp)`.
   let field = |insn: &Instruction| {
      (insn.op_count() == 2
         && insn.op1_kind() == OpKind::Memory
         && insn.memory_index() == Register::None
         && insn.memory_base().is_gpr64()
         && insn.memory_base() != Register::RSP
         && insn.memory_base() != Register::RBP)
         .then(|| (insn.memory_base(), insn.memory_displacement64()))
   };
   let full = |reg: Register| reg.full_register();
   // The register holding `x * 160` after `insn`, given the register a
   // previous step left holding `x * 5` or `x * 32`.
   let scaled = |insn: &Instruction, partial: Option<Register>| -> (Option<Register>, bool) {
      match insn.mnemonic() {
         Mnemonic::Imul if insn.op_count() == 3 && insn.immediate(2) == 160 => {
            (Some(full(insn.op0_register())), true)
         },
         Mnemonic::Lea
            if insn.memory_index_scale() == 4
               && insn.memory_base() == insn.memory_index()
               && insn.memory_displacement64() == 0 =>
         {
            let done = partial == Some(full(insn.memory_base()));
            (Some(full(insn.op0_register())), done)
         },
         Mnemonic::Shl if insn.op1_kind() == OpKind::Immediate8 && insn.immediate8() == 5 => {
            let reg = full(insn.op0_register());
            (Some(reg), partial == Some(reg))
         },
         _ => (partial, false),
      }
   };
   let mut found = Vec::new();
   for (at, load) in insns.iter().enumerate() {
      if load.mnemonic() != Mnemonic::Mov || load.op0_kind() != OpKind::Register {
         continue;
      }
      let Some((base, disp)) = field(load) else {
         continue;
      };
      let ptr = full(load.op0_register());
      let Some(quads) = disp.checked_sub(8).and_then(|at| usize::try_from(at).ok()) else {
         continue;
      };
      let Some(len) = disp.checked_add(8) else {
         continue;
      };
      let near = &insns[at.saturating_sub(NEAR)..(at + NEAR).min(insns.len())];
      if !near.iter().any(|insn| field(insn) == Some((base, len))) {
         continue;
      }
      let mut partial = None;
      let mut stride = None;
      for insn in insns.iter().skip(at + 1).take(AFTER) {
         let adds = |reg: Register| {
            let pair = match insn.mnemonic() {
               Mnemonic::Lea
                  if insn.memory_index_scale() == 1 && insn.memory_displacement64() == 0 =>
               {
                  [insn.memory_base(), insn.memory_index()]
               },
               Mnemonic::Add if insn.op1_kind() == OpKind::Register => {
                  [full(insn.op0_register()), full(insn.op1_register())]
               },
               _ => return false,
            };
            pair == [ptr, reg] || pair == [reg, ptr]
         };
         if stride.is_some_and(adds) {
            found.push(quads);
            break;
         }
         let (next, done) = scaled(insn, partial);
         partial = next;
         if done {
            stride = next;
         }
      }
   }
   found.sort_unstable();
   found.dedup();
   let [quads] = found[..] else {
      return None;
   };
   Some(quads)
}

/// Whether `func` is the DirectX renderer's quad upload on Windows arm64: it
/// tests the quads' length, `ldr len, [scene, #quads + 0x10]`, takes their
/// `Vec`'s address, `add vec, scene, #quads`, nearby, and sizes the buffer
/// with `mov w, #160`, `size_of::<Quad>()`.
fn dx_quad_upload(ix: &Index<'_>, func: &Func<'_>, quads: usize) -> bool {
   const NEAR: usize = 8;
   const QUAD: u32 = 160;
   if ix.image.format != Format::Pe {
      return false;
   }
   let Some(bytes) = ix.image.read(func.start, func.end - func.start) else {
      return false;
   };
   let words = bytes
      .as_chunks::<4>()
      .0
      .iter()
      .map(|&chunk| u32::from_le_bytes(chunk))
      .collect::<Vec<_>>();
   let imm12 = |word: u32| ((word >> 10) & 0xFFF) as usize;
   let base = |word: u32| (word >> 5) & 0x1F;
   let sized = words
      .iter()
      .any(|&word| word & 0x7FFF_FFE0 == (0x5280_0000 | QUAD << 5));
   sized
      && words.iter().enumerate().any(|(at, &len)| {
         len & 0xFFC0_0000 == 0xF940_0000
            && imm12(len) * 8 == quads + 0x10
            && words[at.saturating_sub(NEAR)..(at + NEAR).min(words.len())]
               .iter()
               .any(|&add| {
                  add & 0xFFC0_0000 == 0x9100_0000 && base(add) == base(len) && imm12(add) == quads
               })
      })
}

/// Decodes `Scene::quads` from `upload_scene_buffers` (or inlined `draw_scene`)
/// using a small dataflow window around `(ldr ptr [xB, #off], ldr len [xB, #off+8])`
/// followed by `add xL, xL, xL, lsl #2` (`* 5`) and `lsl _, xL, #5` (`* 32`,
/// total `len * 160 == len * size_of::<Quad>()`).
fn find_arm64_quads_offset(ix: &Index<'_>, func: Func<'_>) -> Option<usize> {
   let bytes = ix.image.read(func.start, func.end - func.start)?;
   let words = bytes
      .as_chunks::<4>()
      .0
      .iter()
      .map(|&chunk| u32::from_le_bytes(chunk))
      .collect::<Vec<_>>();
   for (i, &ldr_ptr) in words.iter().enumerate() {
      if (ldr_ptr & 0xFFC0_0000) != 0xF940_0000 {
         continue;
      }
      let base = (ldr_ptr >> 5) & 0x1F;
      let off_ptr = (((ldr_ptr >> 10) & 0xFFF) as usize) * 8;
      if off_ptr < 8 {
         continue;
      }
      let tail = &words[i + 1..(i + 9).min(words.len())];
      let Some((j, &ldr_len)) = tail.iter().enumerate().find(|&(_, &w)| {
         (w & 0xFFC0_0000) == 0xF940_0000
            && ((w >> 5) & 0x1F) == base
            && (((w >> 10) & 0xFFF) as usize) * 8 == off_ptr + 8
      }) else {
         continue;
      };
      let len_reg = ldr_len & 0x1F;
      let after_len = &tail[j + 1..];
      let want_mul5 = 0x8B00_0800 | (len_reg << 16) | (len_reg << 5) | len_reg;
      let Some((k, _)) = after_len.iter().enumerate().find(|&(_, &w)| w == want_mul5) else {
         continue;
      };
      let want_shl5_mask = 0xD37B_E800 | (len_reg << 5);
      if after_len[k + 1..]
         .iter()
         .any(|&w| (w & 0xFFFF_FFE0) == want_shl5_mask)
      {
         return Some(off_ptr - 8);
      }
   }
   None
}
