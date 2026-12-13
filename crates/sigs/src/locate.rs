//! Locators written once per source tree on [`Index`] queries. Each runs on
//! every binary of its [`Family`], whatever the ISA.

#[cfg(desktop_locators)]
pub mod abi;
#[cfg(desktop_locators)]
pub mod autocomplete;
#[cfg(desktop_locators)]
pub mod badge;
#[cfg(desktop_locators)]
pub mod call_idle;
#[cfg(desktop_locators)]
pub mod build_expiry;
#[cfg(desktop_locators)]
pub mod calls;
#[cfg(desktop_locators)]
pub mod channel;
#[cfg(desktop_locators)]
pub mod chat;
#[cfg(desktop_locators)]
pub mod clickable;
#[cfg(desktop_locators)]
pub mod commands;
#[cfg(desktop_locators)]
pub mod composer;
#[cfg(desktop_locators)]
pub mod counts;
#[cfg(desktop_locators)]
pub mod dismiss_stack;
#[cfg(desktop_locators)]
pub mod dm_header;
#[cfg(desktop_locators)]
pub mod fields;
#[cfg(desktop_locators)]
pub mod favorite_media;
#[cfg(desktop_locators)]
pub mod serde_layout;
#[cfg(desktop_locators)]
pub mod debug_layout;
#[cfg(desktop_locators)]
pub mod folder_icon;
#[cfg(desktop_locators)]
pub mod elements;
#[cfg(desktop_locators)]
pub mod paint;
#[cfg(desktop_locators)]
pub mod forward;
#[cfg(desktop_locators)]
pub mod frames;
#[cfg(desktop_locators)]
pub mod gateway;
#[cfg(desktop_locators)]
pub mod gif_menu;
#[cfg(desktop_locators)]
pub mod gif_picker;
#[cfg(desktop_locators)]
pub mod header;
#[cfg(desktop_locators)]
pub mod hosted;
#[cfg(desktop_locators)]
pub mod http;
#[cfg(desktop_locators)]
pub mod image;
#[cfg(desktop_locators)]
pub mod macos;
#[cfg(desktop_locators)]
pub mod media_viewer;
#[cfg(desktop_locators)]
pub mod message;
#[cfg(desktop_locators)]
pub mod message_fade;
#[cfg(desktop_locators)]
pub mod modal;
pub mod menu;
#[cfg(desktop_locators)]
pub mod pending;
#[cfg(desktop_locators)]
pub mod profile_roles;
#[cfg(desktop_locators)]
pub mod rail;
#[cfg(desktop_locators)]
pub mod reactions;
#[cfg(desktop_locators)]
pub mod ready;
#[cfg(desktop_locators)]
pub mod rows;
#[cfg(desktop_locators)]
pub mod scale_fade;
#[cfg(desktop_locators)]
pub mod scroll;
#[cfg(desktop_locators)]
pub mod selectable;
#[cfg(desktop_locators)]
pub mod server_tooltip;
#[cfg(desktop_locators)]
pub mod settings;
#[cfg(desktop_locators)]
pub mod sounds;
pub mod spotify;
pub mod staff;
#[cfg(desktop_locators)]
pub mod sticker;
#[cfg(desktop_locators)]
pub mod svg;
#[cfg(desktop_locators)]
pub mod stream;
#[cfg(desktop_locators)]
pub mod user_link;
#[cfg(desktop_locators)]
pub mod user_panel;
pub mod vec_push;
#[cfg(desktop_locators)]
pub mod video;
#[cfg(desktop_locators)]
pub mod views;
#[cfg(desktop_locators)]
pub mod voice_join;
#[cfg(desktop_locators)]
pub mod titlebar;
#[cfg(desktop_locators)]
pub mod tokio;
#[cfg(desktop_locators)]
pub mod wheel;

#[cfg(desktop_locators)]
pub mod gpui;
#[cfg(desktop_locators)]
pub mod gpui_layout;
#[cfg(desktop_locators)]
pub mod mana_theme;
#[cfg(desktop_locators)]
mod metallib;
#[cfg(desktop_locators)]
pub mod select;

use phoenix_hook::{
   arm64::Insn,
   image::Image,
};

#[cfg(desktop_locators)]
use crate::index::flow::{
   self,
   Regs,
   Val,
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
   },
};

/// One instruction's bytes as Discord ships them and as patched. An x86 patch
/// is one byte and an arm64 one a whole aligned instruction, so a thread at
/// `site` runs the old or the new instruction whole.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct CodePatch {
   pub site:    usize,
   pub len:     usize,
   pub shipped: [u8; 4],
   pub patched: [u8; 4],
}

impl CodePatch {
   pub(crate) fn at(ix: &Index<'_>, site: usize, patched: &[u8]) -> Found<Self> {
      let len = patched.len();
      let shipped = ix
         .image
         .read(site, len)
         .ok_or_else(|| format!("{site:#x} is unmapped"))?;
      let mut patch = Self {
         site,
         len,
         shipped: [0; 4],
         patched: [0; 4],
      };
      patch.shipped[..len].copy_from_slice(shipped);
      patch.patched[..len].copy_from_slice(patched);
      Ok(patch)
   }
}

/// Writes the patched bytes in order when `on`, else the shipped ones in
/// reverse, stopping at the first failure.
///
/// # Safety
///
/// A thread runs each patch whole, and every mix of old and new is safe.
#[cfg(any(unix, windows))]
pub unsafe fn apply_all(
   image: &Image<'static>,
   patches: &[CodePatch],
   on: bool,
) -> Result<(), phoenix_hook::Error> {
   let write = |patch: &CodePatch| {
      let bytes = if on { patch.patched } else { patch.shipped };
      // SAFETY: forwarded from the caller.
      unsafe { image.write_code(patch.site, &bytes[..patch.len]) }
   };
   if on {
      patches.iter().try_for_each(write)
   } else {
      patches.iter().rev().try_for_each(write)
   }
}

/// What the island in front of a hooked call hands its detour after the
/// callee's own arguments, and what frame slots are read from.
#[cfg(desktop_locators)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Frame {
   /// A register of the caller: `rbp`, which Win64 frames address their slots
   /// from, or a callee-saved register holding a pointer the detour reads.
   Reg(#[serde(with = "register")] iced_x86::Register),
   /// The caller's `rsp` at the call. System V frames address their slots
   /// from it, keeping no frame pointer.
   Stack,
}

/// A register by its `iced_x86` number, for saved locator results.
#[cfg(desktop_locators)]
mod register {
   use iced_x86::Register;
   use serde::{
      Deserialize,
      Deserializer,
      Serializer,
      de::Error,
   };

   #[expect(
      clippy::trivially_copy_pass_by_ref,
      reason = "serde's `with` passes the field by reference"
   )]
   pub fn serialize<S: Serializer>(register: &Register, serializer: S) -> Result<S::Ok, S::Error> {
      serializer.serialize_u8(*register as u8)
   }

   pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Register, D::Error> {
      let number = u8::deserialize(deserializer)?;
      Register::values()
         .find(|register| *register as u8 == number)
         .ok_or_else(|| D::Error::custom(format!("no register {number}")))
   }
}

#[cfg(desktop_locators)]
impl Frame {
   /// What `abi` builds address frame slots from.
   #[must_use]
   pub const fn of(abi: phoenix_hook::x86::Abi) -> Self {
      match abi {
         phoenix_hook::x86::Abi::Win64 => Self::Reg(iced_x86::Register::RBP),
         phoenix_hook::x86::Abi::SysV => Self::Stack,
      }
   }

   /// The island code putting this into `arg`: `mov arg, reg`, or `lea arg,
   /// [rsp+8]`, since the call into the island pushed a return address.
   #[must_use]
   pub fn island(self, arg: iced_x86::Register) -> Vec<u8> {
      let split = |register: iced_x86::Register| {
         let number = u8::try_from(register.number()).unwrap_or(0);
         (number & 7, number >> 3 & 1)
      };
      let (to, to_ext) = split(arg);
      match self {
         Self::Reg(from) => {
            let (from, from_ext) = split(from);
            vec![0x48 | from_ext << 2 | to_ext, 0x89, 0xC0 | from << 3 | to]
         },
         Self::Stack => vec![0x48 | to_ext << 2, 0x8D, 0x44 | to << 3, 0x24, 0x08],
      }
   }
}

/// The register as `disasm` prints it, like `rbp`.
#[cfg(desktop_locators)]
impl std::fmt::Display for Frame {
   fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
      match self {
         Self::Reg(register) => f.write_str(&format!("{register:?}").to_lowercase()),
         Self::Stack => f.write_str("rsp"),
      }
   }
}

/// Where the type name of Mana's hosted `path` (`modal::Modal`) lies. Discord
/// renamed the hosted components' crate from `mana_html` to `leyline`.
#[cfg(desktop_locators)]
pub(crate) fn hosted_type(ix: &Index<'_>, path: &str) -> Vec<usize> {
   ["mana_html", "leyline"]
      .into_iter()
      .flat_map(|krate| ix.text(format!("{krate}::hosted::{path}").as_bytes()))
      .collect()
}

/// `(base, offset, size)` of an x86 `and [base + offset], 0`, which clears
/// the field as a store of zero would.
#[cfg(desktop_locators)]
pub(crate) fn clears(ix: &Index<'_>, step: &Step) -> Option<(Reg, isize, u8)> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Mnemonic,
      OpKind,
   };
   if !matches!(step.native, Native::X86(Mnemonic::And)) {
      return None;
   }
   let (base, offset, size) = x86_memory(ix, step)?;
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
   if insn.op1_kind() == OpKind::Register || insn.immediate(1) != 0 {
      return None;
   }
   Some((base, offset, u8::try_from(size).ok()?))
}

/// `(base, offset, size)` of an x86 instruction's memory destination.
#[cfg(desktop_locators)]
pub(crate) fn x86_memory(ix: &Index<'_>, step: &Step) -> Option<(Reg, isize, usize)> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      OpKind,
   };
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
   if insn.op0_kind() != OpKind::Memory {
      return None;
   }
   memory_operand(&insn)
}

/// `(base, offset, size)` of `insn`'s memory operand when it is a 64-bit
/// register plus a displacement.
#[cfg(desktop_locators)]
pub(crate) fn memory_operand(insn: &iced_x86::Instruction) -> Option<(Reg, isize, usize)> {
   let base = insn.memory_base().full_register();
   if insn.memory_index() != iced_x86::Register::None || !base.is_gpr64() {
      return None;
   }
   Some((
      Reg::try_from(base.number()).ok()?,
      isize::try_from(insn.memory_displacement64().cast_signed()).ok()?,
      insn.memory_size().size(),
   ))
}

/// Each step's registers before it.
#[cfg(desktop_locators)]
pub(crate) fn regs_of(ix: &Index<'_>, steps: &[Step]) -> Vec<Regs> {
   let mut regs = Vec::with_capacity(steps.len());
   flow::walk(ix.isa, steps, |_, _, before| regs.push(*before));
   regs
}

/// Whether `base` addresses a struct elsewhere than the stack frame.
#[cfg(desktop_locators)]
pub(crate) fn off_stack(ix: &Index<'_>, regs: &Regs, base: Reg) -> bool {
   base != ix.isa.sp() && !matches!(regs[usize::from(base)], Val::Stack(_))
}

/// A frame address far above any real one, which [`seeded_steps`] points an
/// entry argument at.
#[cfg(desktop_locators)]
pub(crate) const ARG: isize = 1 << 40;

/// `steps` behind synthetic first steps pointing each seeded register at
/// [`ARG`] plus its offset, so that [`Val::Stack`] values past `ARG / 2` are
/// offsets into what the seeds point into. An x86 `inc` and an arm64
/// pre- or post-indexed access, which `Op` leaves out, move their register.
#[cfg(desktop_locators)]
pub(crate) fn seeded_steps(
   ix: &Index<'_>,
   mut steps: Vec<Step>,
   seeds: &[(Reg, isize)],
) -> Vec<Step> {
   for step in &mut steps {
      match step.native {
         Native::Arm64(Insn::Writeback { rn, imm, .. }) => step.writeback = Some((rn, imm)),
         _ => {
            if let Some(reg) = incremented(ix, step) {
               step.op = Op::Offset {
                  reg,
                  base: reg,
                  offset: 1,
               };
            }
         },
      }
   }
   let sp = ix.isa.sp();
   let Some(&first) = steps.first() else {
      return steps;
   };
   let seeded = seeds.iter().map(|&(reg, offset)| {
      Step {
         at: first.at.wrapping_sub(1),
         len: 0,
         op: Op::Offset {
            reg,
            base: sp,
            offset: ARG + offset,
         },
         writeback: None,
         writes: 0,
         ..first
      }
   });
   steps.splice(0..0, seeded);
   steps
}

/// The offset a value [`seeded_steps`] walked stands for.
#[cfg(desktop_locators)]
pub(crate) const fn arg_offset(value: Val) -> Option<isize> {
   match value {
      Val::Stack(at) if at >= ARG / 2 => Some(at - ARG),
      _ => None,
   }
}

/// The register an x86 `inc r64` steps, which `Op` leaves as `Op::Other`.
#[cfg(desktop_locators)]
fn incremented(ix: &Index<'_>, step: &Step) -> Option<Reg> {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Mnemonic,
      OpKind,
   };
   if !matches!(step.native, Native::X86(Mnemonic::Inc)) {
      return None;
   }
   let code = ix.image.read(step.at, usize::from(step.len))?;
   let insn = Decoder::new(64, code, DecoderOptions::NONE).decode();
   let reg = insn.op0_register();
   (insn.op0_kind() == OpKind::Register && reg.is_gpr64())
      .then(|| Reg::try_from(reg.number()).ok())?
}

/// A copy of a constant length.
#[cfg(desktop_locators)]
#[derive(Clone, Copy)]
pub(crate) struct Copied {
   pub step: usize,
   /// Where it copies to.
   pub dest: Val,
   pub src:  Val,
   pub len:  usize,
}

/// Whether `step` is an x86 `rep movsb`, which copies `rcx` bytes from `rsi`
/// to `rdi`.
#[cfg(desktop_locators)]
pub(crate) fn rep_movsb(ix: &Index<'_>, step: &Step) -> bool {
   matches!(step.native, Native::X86(iced_x86::Mnemonic::Movsb))
      && ix
         .image
         .read(step.at, usize::from(step.len))
         .is_some_and(|code| {
            iced_x86::Decoder::new(64, code, iced_x86::DecoderOptions::NONE)
               .decode()
               .has_rep_prefix()
         })
}

/// Every copy of a constant length: x86 `rep movsb` (into `rdi`, `rcx`
/// bytes), or `memcpy(dest, src, len)` through a call, a tail jump or an
/// arm64 `br` veneer.
#[cfg(desktop_locators)]
pub(crate) fn copies(ix: &Index<'_>, steps: &[Step], regs: &[Regs]) -> Vec<Copied> {
   const RDI: Reg = 7;
   const RSI: Reg = 6;
   const RCX: Reg = 1;
   let (Some(dest), Some(src), Some(len)) = (ix.isa.arg(0), ix.isa.arg(1), ix.isa.arg(2)) else {
      return Vec::new();
   };
   steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         // PE arm64 links `memcpy` in, and its frames keep a -2 in `x2` for
         // the unwinder's state slot across calls.
         if ix.image.format == phoenix_hook::image::Format::Pe
            && matches!(step.native, Native::Arm64(_))
            && let Op::Call(target) | Op::Jump(target) = step.op
            && !ix.is_block_copy(target)
         {
            return None;
         }
         let (to, from, bytes) = match step.native {
            _ if rep_movsb(ix, step) => (RDI, RSI, RCX),
            Native::Arm64(Insn::Br { .. }) => (dest, src, len),
            _ if flow::calls(step) || matches!(step.op, Op::Jump(_)) => (dest, src, len),
            _ => return None,
         };
         let Val::Imm(bytes) = regs[at][usize::from(bytes)] else {
            return None;
         };
         Some(Copied {
            step: at,
            dest: regs[at][usize::from(to)],
            src:  regs[at][usize::from(from)],
            len:  usize::try_from(bytes).ok()?,
         })
      })
      .collect()
}

/// Binaries built from one Rust tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
   /// `libdiscord/desktop`: Windows, Linux and macOS Desktop Phoenix.
   Desktop,
   /// `libdiscord/crates` behind the wasm host: Android and iOS.
   Mobile,
}

pub mod mobile;
pub mod mobile_theme;

const DESKTOP: &[Family] = &[Family::Desktop];
const MOBILE: &[Family] = &[Family::Mobile];
const ALL: &[Family] = &[Family::Desktop, Family::Mobile];

/// A locator, the families it reads, and what it found as text.
pub struct Locator {
   pub name:     &'static str,
   pub families: &'static [Family],
   pub run:      for<'ix> fn(&'ix Index<'ix>) -> Found<String>,
}

#[cfg(desktop_locators)]
const fn redraw_desktop(ix: &Index<'_>) -> bool {
   use crate::index::Isa;
   use phoenix_hook::image::Format;
   matches!(ix.isa, Isa::X86_64 { .. })
      || matches!((ix.isa, ix.image.format), (Isa::Aarch64, Format::MachO))
}

/// Where element rules run: the targets their locators are checked on.
#[cfg(desktop_locators)]
#[must_use]
pub const fn elements_target(isa: Isa, format: phoenix_hook::image::Format) -> bool {
   use phoenix_hook::image::Format;
   matches!(
      (isa, format),
      (Isa::Aarch64, Format::MachO)
         | (Isa::X86_64 { win64: false }, Format::Elf)
         | (Isa::X86_64 { win64: true }, Format::Pe)
   )
}

/// `found` as text where element rules run, and a note elsewhere.
#[cfg(desktop_locators)]
fn on_elements_target(ix: &Index<'_>, found: impl FnOnce() -> Found<String>) -> Found<String> {
   if elements_target(ix.isa, ix.image.format) {
      found()
   } else {
      Ok("unsupported desktop target".to_owned())
   }
}

pub const LOCATORS: &[Locator] = &[
   Locator {
      name:     "access gate",
      families: DESKTOP,
      run:      |ix| access_gate(ix).map(|func| format!("{func:?}")),
   },
   Locator {
      name:     "access evaluator",
      families: MOBILE,
      run:      |ix| mobile::access_evaluator(ix).map(|func| format!("{func:#x}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "build expiry",
      families: DESKTOP,
      run:      |ix| build_expiry::state(ix).map(|found| format!("{found:x?}")),
   },
   Locator {
      name:     "media fetch",
      families: DESKTOP,
      run:      |ix| media_fetch(ix).map(|func| format!("{func:?}")),
   },
   Locator {
      name:     "spotify auto pause",
      families: DESKTOP,
      run:      |ix| spotify::auto_pause(ix).map(|patch| format!("{patch:x?}")),
   },
   Locator {
      name:     "spotify idle activity",
      families: DESKTOP,
      run:      |ix| spotify::idle_activity(ix).map(|patch| format!("{patch:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gpui builders",
      families: DESKTOP,
      run:      |ix| {
         let found = gpui::gpui(ix)?;
         if found.div_push_any.is_none() || found.str_into_any.is_none() {
            return Err(format!("no div_push_any or str_into_any in {found:x?}"));
         }
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gpui text styles",
      families: DESKTOP,
      run:      |ix| {
         let style = gpui_layout::gpui_layouts(ix, &gpui::gpui(ix)?)?.style;
         match (
            style.font_weight,
            style.font_style,
            style.underline,
            style.strikethrough,
         ) {
            (Some(weight), Some(italic), Some(underline), Some(strike)) => {
               Ok(format!(
                  "family +{:#x}, weight +{weight:#x}, style +{italic:#x}, underline \
                   {underline:x?}, strikethrough {strike:x?}",
                  style.font_family
               ))
            },
            missing => Err(format!("text styles missing from {missing:x?}")),
         }
      },
   },
   #[cfg(any(target_arch = "x86_64", target_os = "macos"))]
   Locator {
      name:     "composer buttons",
      families: DESKTOP,
      run:      |ix| {
         let bar = composer::composer_buttons(ix)?;
         let emoji = composer::composer_emoji(ix, bar)?;
         Ok(emoji.map_or_else(
            || format!("{bar:#x}"),
            |emoji| format!("{bar:#x}, emoji button {emoji:#x}"),
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "composer insertion",
      families: DESKTOP,
      run:      |ix| gpui::composer_input::locate(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "rich text focus",
      families: DESKTOP,
      run:      |ix| gpui::composer_input::focus(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message header",
      families: DESKTOP,
      run:      |ix| header::message_header(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "dm staff tag",
      families: DESKTOP,
      run:      |ix| {
         if matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            dm_header::dm_staff_tag(ix).map(|found| format!("{found:x?}"))
         } else {
            Ok("not an x86-64 build".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "header name color",
      families: DESKTOP,
      run:      |ix| {
         header::message_header(ix)
            .and_then(|found| header::name_color(ix, &found))
            .map(|found| format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "header text",
      families: DESKTOP,
      run:      |ix| {
         if !redraw_desktop(ix) {
            return Ok("unsupported desktop target".to_owned());
         }
         header::message_header(ix)
            .and_then(|found| header::node_text(ix, &found))
            .map(|found| format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "composer gift",
      families: DESKTOP,
      run:      |ix| composer::composer_gift(ix).map(|patch| format!("{patch:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "native text fields",
      families: DESKTOP,
      run:      |ix| {
         fields::text_fields(ix).map(|found| {
            format!(
               "single={:#x}, multi={:#x}, ti={:#x}, ta={:#x}, get={:#x}, set={:#x}{} {:x?}",
               found.cx_new_single,
               found.cx_new_multiline,
               found.text_input_new,
               found.text_area_new,
               found.text_get,
               found.set_value,
               match found.set_value_arg {
                  fields::ValueArg::Borrowed => "",
                  fields::ValueArg::Windowless => " (no window)",
                  fields::ValueArg::Promoted => " (data, len)",
               },
               found.layout,
            )
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "dismiss stack",
      families: DESKTOP,
      run:      |ix| dismiss_stack::dismiss_stack(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "radio group",
      families: DESKTOP,
      run:      |ix| hosted::radio::radio(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "segmented control",
      families: DESKTOP,
      run:      |ix| hosted::segmented::segmented(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "progress bar",
      families: DESKTOP,
      run:      |ix| hosted::progress::progress(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "slider",
      families: DESKTOP,
      run:      |ix| hosted::slider::slider(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "checkbox",
      families: DESKTOP,
      run:      |ix| hosted::checkbox::checkbox(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "text badge",
      families: DESKTOP,
      run:      |ix| hosted::badge::text_badge(ix).map(|found| hosted::shown(found.as_ref())),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "mana select",
      families: DESKTOP,
      run:      |ix| select::select(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "svg builders",
      families: DESKTOP,
      run:      |ix| svg::svg_builders(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "asset loader",
      families: DESKTOP,
      run:      |ix| svg::asset_load(ix).map(|func| format!("{func:#x}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gif picker",
      families: DESKTOP,
      run:      |ix| gif_picker::gif_picker(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gif send",
      families: DESKTOP,
      run:      |ix| gif_picker::gif_send(ix).and_then(|func| hookable(ix, func)),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "voice join",
      families: DESKTOP,
      run:      |ix| {
         let found = voice_join::voice_join(ix)?;
         for &join in &found.joins {
            hookable(ix, join)?;
         }
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "stay after forward",
      families: DESKTOP,
      run:      |ix| forward::stay_after_forward(ix).map(|patch| format!("{patch:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "unloaded user check",
      families: DESKTOP,
      run:      |ix| user_link::open_unloaded_users(ix).map(|patch| format!("{patch:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "quick reaction take",
      families: DESKTOP,
      run:      |ix| reactions::quick_reaction_take(ix).map(|at| format!("{at:#x}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "reaction polls",
      families: DESKTOP,
      run:      |ix| {
         reactions::reaction_polls(ix)?
            .iter()
            .map(|found| hookable(ix, found.poll).map(|poll| format!("{poll} {found:x?}")))
            .collect::<Found<Vec<_>>>()
            .map(|polls| polls.join(", "))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "burst entry",
      families: DESKTOP,
      run:      |ix| {
         let found = reactions::burst_entry(ix, &reactions::reaction_polls(ix)?)?;
         Ok(format!(
            "entry {}, has reacted {}",
            hookable(ix, found.entry)?,
            hookable(ix, found.has_reacted)?
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "call buttons",
      families: DESKTOP,
      run:      |ix| calls::call_buttons(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "sticker send",
      families: DESKTOP,
      run:      |ix| sticker::sticker_send(ix).and_then(|func| hookable(ix, func)),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "sticker gates",
      families: DESKTOP,
      run:      |ix| sticker::locked_gates(ix).map(|patches| format!("{patches:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "stream quality",
      families: DESKTOP,
      run:      |ix| {
         stream::stream_quality(ix).and_then(|found| {
            let hd = match found.hd {
               stream::HdGate::Check(at) => format!("check {}", hookable(ix, at)?),
               stream::HdGate::Feature(at) => format!("feature {}", hookable(ix, at)?),
            };
            let perks = hookable(ix, found.perks)?;
            Ok(format!(
               "hd {hd}, perks={perks}, mid=+{:#x}, high=+{:#x}",
               found.stream_mid, found.stream_high
            ))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message context menu",
      families: DESKTOP,
      run:      |ix| menu::message_context_menu(ix).map(|menu| format!("{menu:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "mark read",
      families: DESKTOP,
      run:      |ix| {
         if redraw_desktop(ix) {
            menu::mark_read(ix).map(|found| found.to_string())
         } else {
            Ok("unsupported desktop target".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "target context menus",
      families: DESKTOP,
      run:      |ix| {
         if menu::linux_arm64(ix) {
            return Ok("Linux arm64 not supported yet".to_owned());
         }
         let item = menu::message_context_menu(ix)?.layout.size;
         // The runtime hooks whichever menus it finds, but a new build
         // that loses one should still miss here.
         let menus = menu::target_menus(ix, item)?;
         for (what, menu) in
            [("person", &menus.user), ("channel", &menus.channel), ("server", &menus.guild)]
         {
            menu.as_ref().map_err(|err| format!("{what} menu: {err}"))?;
         }
         Ok(format!("{menus:x?}"))
      },
   },
   Locator {
      name:     "menu submenu",
      families: DESKTOP,
      run:      |ix| menu::submenu(ix).map(|layout| format!("{layout:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "pane commands",
      families: DESKTOP,
      run:      |ix| chat::pane_commands(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "clickable",
      families: DESKTOP,
      run:      |ix| clickable::clickable(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "built-in commands",
      families: DESKTOP,
      run:      |ix| {
         let table = commands::builtin_table(ix)?;
         let code = commands::builtin_code(ix, &table)?;
         let run = commands::builtin_run(ix, &code)?;
         let submit = commands::submit(ix)?;
         let lookup = commands::builtin_lookup(ix, &table, &run, submit)?;
         let used = commands::builtin_analytics(ix, &lookup)?;
         Ok(format!(
            "{} {code:x?} {run:x?} {submit:x?} {lookup:x?} {used:x?}",
            table.names.join(" ")
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "built-in command lists",
      families: DESKTOP,
      run:      |ix| {
         let table = commands::builtin_table(ix)?;
         let code = commands::builtin_code(ix, &table)?;
         let choices = commands::builtin_choices(ix, &code)?;
         let options = commands::builtin_option_layout(ix, &choices)?;
         let sections = commands::builtin_sections(ix, &table, &code)?;
         Ok(format!("{choices:x?} {options:x?} {sections:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "client new",
      families: DESKTOP,
      run:      |ix| http::client_new(ix).map(|func| format!("{func:#x}")),
   },
   Locator {
      name:     "staff flag",
      families: ALL,
      run:      |ix| staff::staff(ix).map(|staff| staff.to_string()),
   },
   Locator {
      name:     "color tables",
      families: MOBILE,
      run:      |ix| {
         mobile_theme::color_tables(ix).map(|found| {
            let cell = found.cell;
            let mirrors = found
               .mirrors
               .iter()
               .map(|mirror| format!("{:#x}", mirror.at))
               .collect::<Vec<String>>()
               .join(", ");
            format!(
               "table {:#x}, size {:#x} ({} slots), {} names, template {:#x} (base {}), cell \
                {:#x} getter {:#x} (base +{:#x}, bytes +{:#x} +{:#x}, tag +{:#x}, colors \
                +{:#x}), mirrors [{mirrors}]",
               found.table.at,
               found.size,
               found.size / mobile_theme::SLOT,
               found.names.len(),
               found.template.slot,
               found.template.base,
               cell.key,
               cell.getter,
               cell.base,
               cell.saturation,
               cell.contrast,
               cell.tag,
               cell.colors
            )
         })
      },
   },
   Locator {
      name:     "viewer star",
      families: MOBILE,
      run:      |ix| {
         if ix.isa != crate::index::Isa::Aarch64 {
            return Ok("arm64 only".to_owned());
         }
         mobile::viewer_star(ix)
            .map(|patches| patches.map(|patch| format!("{:#x}", patch.site)).join(", "))
      },
   },
   Locator {
      name:     "emoji check",
      families: ALL,
      run:      |ix| {
         emoji_check(ix).map(|check| {
            let line = format!("{:#x}, intention +{:#x}", check.func, check.intention);
            if (check.context, check.args) == (1, 2) {
               line
            } else {
               format!("{line}, context arg {}, {} args", check.context, check.args)
            }
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "profile roles",
      families: DESKTOP,
      run:      |ix| profile_roles::expand_roles(ix).map(|patches| format!("{patches:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "video fallbacks",
      families: DESKTOP,
      // Only Linux builds have the playback allowlist.
      run:      |ix| {
         if ix.image.format == phoenix_hook::image::Format::Elf {
            video::video_fallbacks(ix).map(|found| format!("{found:x?}"))
         } else {
            Ok("not a Linux build".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "video HTTP source check",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format == phoenix_hook::image::Format::Elf
            && matches!(ix.isa, crate::index::Isa::X86_64 { win64: false })
         {
            video::http_source_check(ix).map(|patch| format!("{patch:x?}"))
         } else {
            Ok("not a Linux x86-64 build".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "member row",
      families: DESKTOP,
      run:      |ix| rows::member_row(ix).map(|row| format!("{row:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "member node row",
      families: DESKTOP,
      run:      |ix| {
         match rows::member_row(ix)? {
            rows::MemberRow {
               func,
               name: rows::MemberName::Calls { .. },
               ..
            } => rows::node_row(ix, func).map(|row| format!("{row:x?}")),
            rows::MemberRow {
               name: rows::MemberName::Builder { .. },
               ..
            } => Ok("rows are nodes".to_owned()),
            _ => Ok("not located on arm64".to_owned()),
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "dm row",
      families: DESKTOP,
      run:      |ix| rows::dm_row(ix).map(|row| format!("{row:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message row",
      families: DESKTOP,
      run:      |ix| message::message_row(ix).map(|row| format!("{row:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message json",
      families: DESKTOP,
      run:      |ix| message::message_writer(ix).map(|found| format!("{found:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "scroll handle",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            Ok("arm64 not supported yet".to_owned())
         } else {
            scroll::scroll_handle(ix).map(|found| format!("{found:x?}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "wheel line height",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format != phoenix_hook::image::Format::Elf {
            Ok(wheel::LINUX_ONLY.to_owned())
         } else if ix.isa == crate::index::Isa::Aarch64 {
            Ok(wheel::X86_ONLY.to_owned())
         } else {
            wheel::wheel(ix).map(|found| format!("{found:x?}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "window decorations",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format != phoenix_hook::image::Format::Elf {
            return Ok(titlebar::LINUX_ONLY.to_owned());
         }
         let found = titlebar::decorations(ix)?;
         Ok(format!(
            "wayland {}, x11 {}",
            hookable(ix, found.wayland)?,
            hookable(ix, found.x11)?
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message fade",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            Ok("arm64 not supported yet".to_owned())
         } else {
            message_fade::message_fade(ix).map(|found| format!("{found:x?}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "mouse move",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            Ok("arm64 not supported yet".to_owned())
         } else {
            scroll::mouse_move(ix).map(|found| format!("{found:x?}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "selectable text",
      families: DESKTOP,
      // The layouts are read off x86-64 `movups` copies.
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            Ok("arm64 not supported yet".to_owned())
         } else {
            selectable::selectable(ix).map(|found| format!("{found:x?}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "selection copy",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            Ok("arm64 not supported yet".to_owned())
         } else {
            selectable::copy_selection(ix).map(|copy| format!("{copy:#x}"))
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "GPUI shortcuts",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format == phoenix_hook::image::Format::MachO
            || matches!(ix.isa, crate::index::Isa::X86_64 { .. })
         {
            gpui::keystroke_dispatch(ix).map(|found| {
               format!(
                  "dispatch {:#x}, drop {:#x}",
                  found.dispatch, found.drop_event
               )
            })
         } else {
            Ok("legacy shortcuts on this platform".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "window validation",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format == phoenix_hook::image::Format::Pe {
            gpui::window_validation(ix).map(|offset| format!("+{offset:#x}"))
         } else {
            Ok("not a Windows build".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "message body",
      families: DESKTOP,
      run:      |ix| {
         message::message_row(ix)
            .and_then(|row| message::message_body(ix, row.func))
            .map(|body| format!("{body:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings label",
      families: DESKTOP,
      run:      |ix| {
         settings::settings_label(ix).map(|label| {
            format!(
               "{:#x} (id {:#x}, suffix {:#x})",
               label.name, label.id, label.suffix
            )
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings visibility",
      families: DESKTOP,
      run:      |ix| {
         settings::settings_visibility(ix).map(|guards| {
            guards
               .iter()
               .map(|guard| {
                  format!(
                     "{:#x} (imm8 {:#x}, page {})",
                     guard.cmp,
                     guard.imm8(),
                     guard.page()
                  )
               })
               .collect::<Vec<_>>()
               .join(", ")
         })
         .or_else(|_| {
            settings::settings_visibility_tree(ix)
               .map(|tree| format!("tree, page {}, {:x?}", tree.page, tree.patches))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings section",
      families: DESKTOP,
      run:      |ix| {
         settings::settings_section(ix)
            .map(|section| {
               format!("{:#x} (page +{:#x}, {:?})", section.func, section.page_offset, section.args)
            })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings sidebar rows",
      families: DESKTOP,
      run:      |ix| {
         let section = settings::settings_section(ix)?;
         let rows = settings::settings_sidebar_rows(ix, section.page_offset)?;
         Ok(format!(
            "{rows:x?}, hooks {}, {}, {}",
            hookable(ix, rows.sidebar)?,
            hookable(ix, rows.selected).or_else(|err| {
               match (rows.selected_via, ix.isa) {
                  (Some(slot), _) => Ok(format!("through {slot:#x}")),
                  (None, crate::index::Isa::Aarch64) => {
                     Ok(format!("call {:#x} rewritten", rows.selected_call))
                  },
                  (None, _) => Err(err),
               }
            })?,
            match rows.push {
               vec_push::VecPush::Function { push, .. } => hookable(ix, push)?,
               vec_push::VecPush::Inline { grow, .. } => format!("inline, grow {grow:#x}"),
            }
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings sidebar group",
      families: DESKTOP,
      run:      |ix| {
         let section = settings::settings_section(ix)?;
         let rows = settings::settings_sidebar_rows(ix, section.page_offset)?;
         settings::settings_sidebar_group(ix, &rows).map(|group| format!("{group:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings title",
      families: DESKTOP,
      run:      |ix| {
         let section = settings::settings_section(ix)?;
         let title = settings::settings_title(ix, section.page_offset)?;
         Ok(format!(
            "name {:#x}, translate {:#x}, header {}, call {:#x}, {} arg {}",
            title.name,
            title.translate,
            hookable(ix, title.header)?,
            title.call,
            if title.takes_page { "page" } else { "state" },
            title.state_arg
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings page changed",
      families: DESKTOP,
      run:      |ix| {
         settings::settings_section(ix)
            .and_then(|section| settings::settings_page_changed(ix, section.page_offset))
            .and_then(|func| hookable(ix, func))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings page select",
      families: DESKTOP,
      run:      |ix| {
         let section = settings::settings_section(ix)?;
         let changed = settings::settings_page_changed(ix, section.page_offset)?;
         let pages = settings::settings_page_select(ix, section.page_offset, changed)?;
         Ok(format!(
            "setter {:#x}, select {}",
            pages.setter,
            hookable(ix, pages.select)?
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "settings layer",
      families: DESKTOP,
      run:      |ix| settings::settings_layer(ix).map(|func| format!("{func:#x}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "animation frame",
      families: DESKTOP,
      run:      |ix| modal::animation_frame(ix).map(|func| format!("{func:#x}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "GPUI view notify",
      families: DESKTOP,
      run:      |ix| {
         if redraw_desktop(ix) {
            gpui::view_notify(ix).map(|found| format!("{found:x?}"))
         } else {
            Ok("unsupported desktop target".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "GPUI app borrow",
      families: DESKTOP,
      run:      |ix| {
         if redraw_desktop(ix) {
            gpui::app_borrow(ix).map(|found| format!("{found:x?}"))
         } else {
            Ok("unsupported desktop target".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "GPUI linux loop",
      families: DESKTOP,
      run:      |ix| {
         if ix.image.format == phoenix_hook::image::Format::Elf
            && matches!(ix.isa, crate::index::Isa::X86_64 { win64: false })
         {
            gpui::linux_event_loop(ix).map(|found| format!("{found:x?}"))
         } else {
            Ok("Linux x86-64 only".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "mana theme",
      families: DESKTOP,
      run:      |ix| {
         mana_theme::mana_theme(ix).and_then(|found| {
            Ok(format!(
               "set_global {}, pool {:#x}, pool_set {}, sync {:#x}, drop {:#x}, size {:#x}, \
                get_mut {:#x}, colors {:#x}, {:x?}",
               hookable(ix, found.set_global)?,
               found.sync_pool,
               match found.pool_set {
                  Some(pool_set) => hookable(ix, pool_set)?,
                  None => "none".to_owned(),
               },
               found.sync_theme,
               found.drop_in_place,
               found.size,
               found.get_mut,
               found.colors_size,
               found.layout,
            ))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "element layout",
      families: DESKTOP,
      run:      |ix| {
         on_elements_target(ix, || {
            let found = elements::element_layout(ix)?;
            Ok(format!(
               "div {}, children {}, id +{:#x}, {:x?}, names {:x?}",
               hookable(ix, found.div_layout)?,
               hookable(ix, found.children_layout)?,
               found.element_id,
               found.id_stack,
               found.names
            ))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "element styles",
      families: DESKTOP,
      run:      |ix| {
         on_elements_target(ix, || {
            let gpui = gpui::gpui(ix)?;
            let layout = gpui_layout::gpui_layouts(ix, &gpui)?;
            let svg = svg::svg_builders(ix)?;
            let img = image::img_builders(ix, &layout.div)?;
            elements::element_styles(ix, &gpui, &layout, &svg, &img)
               .map(|found| format!("{found:x?}"))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "element paints",
      families: DESKTOP,
      run:      |ix| {
         on_elements_target(ix, || {
            let found = paint::paints(ix)?;
            Ok(format!(
               "glyph {}, image {}, svg {}, quad {}, {:x?}",
               hookable(ix, found.glyph)?,
               hookable(ix, found.image)?,
               hookable(ix, found.svg)?,
               hookable(ix, found.quad)?,
               (found.subject, found.shape)
            ))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "element nodes",
      families: DESKTOP,
      run:      |ix| {
         on_elements_target(ix, || {
            let found = elements::node_layout(ix)?;
            Ok(format!("request {}, {:x?}", hookable(ix, found.request)?, found.style))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "element svg",
      families: DESKTOP,
      run:      |ix| {
         on_elements_target(ix, || {
            let found = svg::svg_layout(ix, &svg::svg_builders(ix)?)?;
            Ok(format!("{}, style box +{:#x}", hookable(ix, found.layout)?, found.style_box))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "scene draw",
      families: DESKTOP,
      run:      |ix| {
         mana_theme::scene_draw(ix).and_then(|found| {
            let entry = if found.entry == found.draw {
               "draw".to_owned()
            } else {
               hookable(ix, found.entry)?
            };
            let offset =
               |at: Option<usize>| at.map_or_else(|| "off".to_owned(), |at| format!("+{at:#x}"));
            Ok(format!(
               "draw {}, entry {entry}, quads +{:#x}, shadows {}, clips {}",
               hookable(ix, found.draw)?,
               found.quads,
               offset(found.shadows),
               offset(found.clips),
            ))
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "window frames",
      families: DESKTOP,
      run:      |ix| {
         if matches!(ix.isa, crate::index::Isa::X86_64 { .. })
            && ix.image.format != phoenix_hook::image::Format::MachO
         {
            frames::window_frames(ix).and_then(|found| {
               Ok(format!(
                  "present {}, needs_present +{:#x}, damage_switch {:#x}",
                  hookable(ix, found.present)?,
                  found.needs_present,
                  found.damage_switch
               ))
            })
         } else {
            Ok("Windows and Linux x86-64 only".to_owned())
         }
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "optimistic delete",
      families: DESKTOP,
      run:      |ix| {
         settings::optimistic_delete_of(ix).map(|found| {
            let deletes = found.deletes.iter().map(|func| format!("{func:#x}"));
            let ephemeral = |dismisses| if dismisses { " ephemeral" } else { "" };
            format!(
               "{} {:?}{} (sibling {:#x} {:?}{})",
               deletes.collect::<Vec<_>>().join(", "),
               found.deletes_ids,
               ephemeral(found.deletes_ephemeral),
               found.sibling,
               found.sibling_ids,
               ephemeral(found.sibling_ephemeral)
            )
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "pending delete",
      families: DESKTOP,
      run:      |ix| {
         pending::pending_delete(ix)
            .map(|found| {
               let copy = found
                  .replay_remove
                  .map_or_else(String::new, |copy| format!(" (replay copy {copy:#x})"));
               format!("record {:#x}, remove {:#x}{copy}", found.record, found.remove)
            })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "views",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa == crate::index::Isa::Aarch64 {
            return Ok("arm64 not supported yet".to_owned());
         }
         let found = views::views(ix)?;
         let known = ["user_panel_view::PanelView", "pane::ChatPaneView"]
            .iter()
            .filter_map(|suffix| {
               found
                  .entries
                  .iter()
                  .find(|entry| entry.name.ends_with(suffix))
                  .map(|entry| hookable(ix, entry.render).map(|at| format!("{suffix} {at}")))
            })
            .collect::<Found<Vec<String>>>()?;
         Ok(format!(
            "{} named ({} entities, {} checked), {} unnamed of {} calls, cached {:#x}, \
             placeholder {:#x}, update {:#x}; {}",
            found.entries.len(),
            found.entries.iter().filter(|entry| entry.entity).count(),
            found.checked,
            found.unnamed.len(),
            found.calls,
            found.cached,
            found.placeholder,
            found.update,
            known.join(", ")
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "user panel",
      families: DESKTOP,
      run:      |ix| {
         let found = user_panel::user_panels(ix)?;
         hookable(ix, found.render).map(|render| {
            format!(
               "render {render} ({} args, {:?}), wrap call {:#x} to {:#x}",
               found.args, found.anchor, found.wrap, found.wrapper
            )
         })
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "sound volume",
      families: DESKTOP,
      run:      |ix| {
         sounds::play(ix)
            .and_then(|play| hookable(ix, play))
            .map(|play| format!("play {play}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "call idle",
      families: DESKTOP,
      run:      |ix| {
         let dm = call_idle::dm_idle(ix)?;
         let afk = call_idle::guild_afk(ix)?;
         Ok(format!(
            "dm {}, afk move {}, afk disconnect {}",
            hookable(ix, dm)?,
            hookable(ix, afk.move_poll)?,
            hookable(ix, afk.disconnect_poll)?
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "pending counts",
      families: DESKTOP,
      run:      |ix| {
         let found = counts::pending_counts(ix)?;
         let badges = found
            .badges
            .funcs()
            .into_iter()
            .map(|badge| hookable(ix, badge))
            .collect::<Found<Vec<String>>>()?;
         Ok(format!(
            "badges {}, friend requests {}, message requests {:#x}",
            badges.join(", "),
            hookable(ix, found.friend_requests)?,
            found.message_requests
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "home count",
      families: DESKTOP,
      run:      |ix| {
         let found = counts::pending_counts(ix)?;
         hookable(ix, counts::home_count(ix, &found)?.func)
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "home badge",
      families: DESKTOP,
      run:      |ix| {
         let found = counts::pending_counts(ix)?;
         hookable(ix, counts::home_badge(ix, &found)?.func)
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "unread badge",
      families: DESKTOP,
      run:      |ix| badge::unread_badge(ix).map(|patch| format!("{patch:x?}")),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "relationship counts",
      families: DESKTOP,
      run:      |ix| {
         counts::relationship_counts(ix)?
            .into_iter()
            .map(|tally| hookable(ix, tally))
            .collect::<Found<Vec<String>>>()
            .map(|tallies| tallies.join(", "))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "favorite media",
      families: DESKTOP,
      run:      |ix| {
         if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            return Ok("x86-64 only".to_owned());
         }
         let found = favorite_media::favorite_media(ix)?;
         hookable(ix, found.build)?;
         if let Some(video) = &found.video {
            hookable(ix, video.render)?;
         }
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "favorite poster",
      families: DESKTOP,
      run:      |ix| {
         if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            return Ok("x86-64 only".to_owned());
         }
         let found = favorite_media::favorite_media(ix)?;
         Ok(format!("{:x?}", favorite_media::poster(ix, &found)?))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gif menu",
      families: DESKTOP,
      run:      |ix| {
         if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            return Ok("x86-64 only".to_owned());
         }
         let found = gif_menu::gif_menu(ix)?;
         hookable(ix, found.build)?;
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "gif item",
      families: DESKTOP,
      run:      |ix| {
         if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            return Ok("x86-64 only".to_owned());
         }
         let found = gif_menu::gif_item(ix)?;
         hookable(ix, found.clone)?;
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "autocomplete",
      families: DESKTOP,
      run:      |ix| {
         if !matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
            return Ok("x86-64 only".to_owned());
         }
         let found = autocomplete::autocomplete(ix)?;
         hookable(ix, found.build)?;
         Ok(format!("{found:x?}"))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "avatar viewer",
      families: DESKTOP,
      run:      |ix| {
         let found = media_viewer::avatar_viewer(ix)?;
         Ok(format!(
            "build {}, items +{:#x}, hide options +{:#x}, copy +{:#x}, save +{:#x}",
            hookable(ix, found.build)?,
            found.items,
            found.hide_options,
            found.copy,
            found.save
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "server list entry",
      families: DESKTOP,
      run:      |ix| {
         hookable(ix, rail::item(ix)?)
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "server folder grid",
      families: DESKTOP,
      run:      |ix| {
         let layouts = gpui_layout::gpui_layouts(ix, &gpui::gpui(ix)?)?;
         let img = image::img_builders(ix, &layouts.div)?;
         let found = folder_icon::folder_grid(ix, img.new)?;
         let id = found.check(ix.isa, || Ok(scale_fade::scale_fade(ix)?.layout))?;
         Ok(format!(
            "grid {} (args {:?}), layer {:#x} (mask {:#x}), source {:#x}, folder id {:x?}, {:x?}, \
             {:x?}",
            hookable(ix, found.grid)?,
            found.args,
            found.layer,
            found.mask_size,
            found.source,
            found.folder_id,
            found.layout,
            id,
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "server list heights",
      families: DESKTOP,
      run:      |ix| {
         let found = rail::list(ix)?;
         Ok(format!(
            "render {}, list at self+{:#x} (borrow +{:#x}), remeasure {:#x}",
            hookable(ix, found.render)?,
            found.field,
            found.borrow,
            found.remeasure
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "server tooltip",
      families: DESKTOP,
      run:      |ix| {
         let found = server_tooltip::tooltip(ix)?;
         Ok(format!(
            "render {}, server id at self+{:#x}",
            hookable(ix, found.render)?,
            found.guild
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "channel sidebar",
      families: DESKTOP,
      run:      |ix| {
         let found = channel::channel_sidebar(ix)?;
         let gate = match found.gate {
            channel::HandleGate::Call { covered, site } => {
               format!("covered {} (call {site:#x})", hookable(ix, covered)?)
            },
            channel::HandleGate::Field(patch) => {
               format!("covered flag {:#x} -> {:x?}", patch.site, &patch.patched[..patch.len])
            },
         };
         let inlined = found
            .publish_site
            .map_or_else(String::new, |site| format!(" (render call {site:#x})"));
         Ok(format!(
            "width {}, column {} (call {:#x}), publish {}{inlined}, {gate}, rail {:#x}",
            hookable(ix, found.width)?,
            hookable(ix, found.column)?,
            found.column_site,
            hookable(ix, found.publish)?,
            found.rail
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "channel row",
      families: DESKTOP,
      run:      |ix| {
         let row = channel::channel_row(ix)?;
         let (frame, entry) = if ix.isa == crate::index::Isa::Aarch64 {
            let setter = hookable(ix, row.setter)?;
            ("sp".to_owned(), format!(", setter {setter}, name [sp+{:#x}]", row.name))
         } else {
            (row.frame.to_string(), String::new())
         };
         Ok(format!(
            "{} (label call {:#x}, channel [{frame}+{:#x}], label +{:#x}, {}{entry})",
            hookable(ix, row.func)?,
            row.site,
            row.channel,
            row.label,
            row.args.map_or_else(
               || "no window".to_owned(),
               |args| format!("window +{:#x}, app +{:#x}", args.window, args.app)
            )
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "channel row start slot",
      families: DESKTOP,
      run:      |ix| {
         if ix.isa != (crate::index::Isa::X86_64 { win64: true }) {
            return Ok("unsupported desktop target".to_owned());
         }
         let start = channel::channel_row_start(ix)?;
         Ok(format!("call {:#x}, slot +{:#x}", start.site, start.slot))
      },
   },
   #[cfg(any(target_arch = "x86_64", target_os = "macos"))]
   Locator {
      name:     "channel toolbar",
      families: DESKTOP,
      run:      |ix| {
         let found = channel::channel_toolbar(ix)?;
         Ok(format!(
            "button {}, append {}, id {:#x}, sizes {:#x}/{:#x}, click +{:#x}",
            hookable(ix, found.button)?,
            hookable(ix, found.append)?,
            found.members_id,
            found.button_size,
            found.toolbar_size,
            found.on_click
         ))
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "ready text",
      families: DESKTOP,
      run:      |ix| {
         let parse = ready_parse(ix)?;
         hookable(ix, ready::ready_text(ix, &parse)?)
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "ready supplemental text",
      families: DESKTOP,
      run:      |ix| {
         let registry = ix.registry()?;
         let id = registry
            .id("READY_SUPPLEMENTAL")
            .ok_or("the registry has no READY_SUPPLEMENTAL")?;
         hookable(ix, ready::supplemental_text(ix, registry.entry(id).handler)?)
      },
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "ready source",
      families: DESKTOP,
      run:      |ix| {
         let parse = ready_parse(ix)?;
         let source = ready::ready_source(ix, ready::ready_text(ix, &parse)?)?;
         Ok(format!(
            "{} (text {})",
            hookable(ix, source.handler)?,
            hookable(ix, source.text)?
         ))
      },
   },
   #[cfg(any(target_arch = "x86_64", target_os = "macos"))]
   Locator {
      name:     "resolve font",
      families: DESKTOP,
      run:      |ix| resolve_font(ix).and_then(|func| hookable(ix, func.start)),
   },
   #[cfg(desktop_locators)]
   Locator {
      name:     "add fonts",
      families: DESKTOP,
      run:      |ix| add_fonts(ix).map(|func| format!("{func:#x}")),
   },
];

/// GPUI's `TextSystem::resolve_font(&self, font: &Font) -> FontId`, the one
/// caller of the cold path that panics with `"failed to resolve font"`. Every
/// font passes through it before GPUI's caches.
pub fn resolve_font<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   ix.literal(b"failed to resolve font")
      .callers()
      .one("resolve_font")
}

/// GPUI's `TextSystem::add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) ->
/// anyhow::Result<()>`.
///
/// It is called as `(text_system, &mut fonts) -> error or null`, on the
/// `TextSystem` [`resolve_font`] takes. Discord calls it with each font file
/// it ships and logs the error. Before any other call it hands
/// the `Vec` on, by the same pointer, to the first method of the
/// `Arc<dyn PlatformTextSystem>` the `TextSystem` starts with, `[vtable +
/// 0x18]`; then it clears its font caches.
///
/// The callee owns the `Vec` (`cap, ptr, len`) and frees its buffer. On Linux
/// 2498 it keeps each `Cow` (`cap` or `1 << 63` when borrowed, `ptr, len`)
/// behind an `Arc` without copying, so a borrowed file must outlive the
/// process.
#[cfg(desktop_locators)]
pub fn add_fonts(ix: &Index<'_>) -> Found<usize> {
   let found = ix
      .literal(b"failed to register a font")
      .iter()
      .flat_map(Func::calls)
      .filter(|&callee| {
         ix.func(callee)
            .is_ok_and(|func| hands_on_to_platform(ix, &func))
      })
      .collect();
   crate::only(found, "TextSystem::add_fonts")
}

/// Whether `func`'s first call goes through `[[this + 8] + 0x18]`, the first
/// method of the `Arc<dyn _>` at `this`, with its second argument untouched.
/// x86-64 Linux calls through the slot itself, Windows loads it for its
/// control flow guard.
#[cfg(desktop_locators)]
fn hands_on_to_platform(ix: &Index<'_>, func: &Func<'_>) -> bool {
   const HEAD: usize = 32;
   const FIRST_METHOD: isize = 0x18;
   let (Some(this), Some(fonts)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return false;
   };
   let mut head = func.head(HEAD);
   let Some(call) = head.iter().position(flow::calls) else {
      return false;
   };
   head.truncate(call + 1);
   let carriers = selectable::holders(ix.isa, &head, this);
   let slots = |op: Op| -> Vec<(Reg, Reg, isize)> {
      match op {
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } => vec![(reg, base, offset)],
         Op::LoadPair {
            regs: [low, high],
            base,
            offset,
            size: 8,
         } => vec![(low, base, offset), (high, base, offset + 8)],
         _ => Vec::new(),
      }
   };
   let vtables = head
      .iter()
      .zip(carriers)
      .flat_map(|(step, set)| {
         slots(step.op)
            .into_iter()
            .filter(move |&(_, base, offset)| offset == 8 && set & 1 << base != 0)
            .map(|(reg, ..)| reg)
      })
      .collect::<Vec<_>>();
   let method = head.iter().any(|step| {
      let slot = match step.native {
         Native::X86(_) if flow::calls(step) => {
            x86_memory(ix, step)
               .and_then(|(base, offset, _)| (offset == FIRST_METHOD).then_some(base))
         },
         _ => {
            slots(step.op)
               .into_iter()
               .find_map(|(_, base, offset)| (offset == FIRST_METHOD).then_some(base))
         },
      };
      slot.is_some_and(|base| vtables.contains(&base))
   });
   method && head[..call].iter().all(|step| step.writes & 1 << fonts == 0)
}

/// GPUI's Windows restart script.
#[cfg(desktop_locators)]
pub const WINDOWS_RESTART_SCRIPT: &str = r#"
            $pidToWaitFor = $env:ZED_RESTART_PID
            $exePath = $env:ZED_RESTART_EXECUTABLE
            $argumentList = $env:ZED_RESTART_ARGUMENTS

            [Environment]::SetEnvironmentVariable("ZED_RESTART_PID", $null)
            [Environment]::SetEnvironmentVariable("ZED_RESTART_EXECUTABLE", $null)
            [Environment]::SetEnvironmentVariable("ZED_RESTART_ARGUMENTS", $null)

            while ($true) {
                $process = Get-Process -Id $pidToWaitFor -ErrorAction SilentlyContinue
                if (-not $process) {
                    if ([string]::IsNullOrEmpty($argumentList)) {
                        Start-Process -FilePath $exePath
                    } else {
                        Start-Process -FilePath $exePath -ArgumentList $argumentList
                    }
                    break
                }
                Start-Sleep -Seconds 0.1
            }
            "#;

/// Where [`WINDOWS_RESTART_SCRIPT`] sits, read from the image alone.
#[cfg(desktop_locators)]
pub fn windows_restart_script(image: &Image<'_>) -> Found<usize> {
   crate::one(
      "Windows restart script",
      &image.find_data(WINDOWS_RESTART_SCRIPT.as_bytes()),
   )
}

/// The `ClientAccessGate` read the runtime makes answer "no gate".
///
/// The blocked page calls the `signed_in && access(..) != 2` stub, whose first
/// call is the read, and then the read itself. Builds since 2.0.101334 inline
/// the stub's `!= 2` test into the page, leaving the read as the call whose
/// result the page compares with 2; [`gate_read_by_cmp`] catches that form.
pub fn access_gate<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   const STUB: usize = 64;

   let page = ix
      .literal(b"desktop_access_gate_blocked")
      .one("access gate page")?;
   let reads = page
      .calls()
      .windows(2)
      .filter_map(|pair| {
         let stub = ix.func(pair[0]).ok()?;
         (stub.size() <= STUB && stub.calls().first() == Some(&pair[1]))
            .then(|| ix.func(pair[1]).ok())
            .flatten()
      })
      .collect::<Vec<Func<'ix>>>();

   crate::one("access gate read", &reads).or_else(|_| gate_read_by_cmp(ix, &page))
}

/// The gate read where the `access(..) != 2` test is inlined into the page:
/// the page's own call whose returned value the next `cmp` tests against 2. The
/// read answers the gate enum in the return register, which x86-64 compares
/// directly (`cmp al, 2`); arm64 first masks it into another register (`and w,
/// w0, #0xff`), so [`zero_extend`] follows that register into the `cmp`.
fn gate_read_by_cmp<'ix>(ix: &'ix Index<'ix>, page: &Func<'ix>) -> Found<Func<'ix>> {
   let ret = ix.isa.ret();
   let steps = page.steps();
   let mut reads = steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         let Op::Call(target) = step.op else {
            return None;
         };
         let next = steps.get(at + 1)?;
         let tested = match zero_extend(next) {
            Some((dst, src)) if src == ret => {
               matches!(steps.get(at + 2)?.op, Op::Cmp { reg, value: 2 } if reg == dst)
            },
            _ => matches!(next.op, Op::Cmp { reg, value: 2 } if reg == ret),
         };
         tested.then(|| ix.func(target).ok()).flatten()
      })
      .collect::<Vec<Func<'ix>>>();
   reads.sort_unstable_by_key(|func| func.start);
   reads.dedup_by_key(|func| func.start);

   crate::one("access gate read", &reads)
}

/// `(dst, src)` of an arm64 `and wd, wn, #0xff`, the byte zero-extension the
/// compiler puts between the gate read and the `cmp`. x86-64 compares the
/// return register directly, so this matches arm64 only.
fn zero_extend(step: &Step) -> Option<(Reg, Reg)> {
   let Native::Arm64(Insn::Other(word)) = step.native else {
      return None;
   };
   // AND (immediate), 32-bit, N=0 immr=0 imms=7: the `#0xff` byte mask.
   if word & 0xFFFF_FC00 != 0x1200_1C00 {
      return None;
   }
   Some((u8::try_from(word & 0x1F).ok()?, u8::try_from((word >> 5) & 0x1F).ok()?))
}

/// `mov w0, #2; ret`, the access read answering "no gate".
pub const NO_GATE: [u8; 8] = [0x40, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6];

/// `mov w0, #0; ret`, an arm64 `bool` function answering false.
pub const RETURN_FALSE: [u8; 8] = [0x00, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6];

/// `xor eax, eax; ret`, an x86-64 `bool` function answering false.
pub const X86_RETURN_FALSE: [u8; 3] = [0x31, 0xC0, 0xC3];

/// `client_access::enforced`, which drops every message alert while it is true.
///
/// On arm64 it is the first call of macOS's access read; Linux's read does not
/// call it, so there it is found by shape. In a frame it runs `ldr r, [x0];
/// add x0, r, #state; bl read; ldrb f, [x0, #flag]; mov o, #1; bic w0, o, f;
/// ret`. Linux outlines the `add` and a `b read` into a stub reached through a
/// veneer, and macOS 2498 outlines the `ldr` with them.
pub fn access_enforced<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   const OPEN: usize = 3;
   const MOST: usize = 0x40;
   #[cfg(desktop_locators)]
   if matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
      return x86_access_enforced(ix);
   }
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   if let Ok(first) = access_gate(ix).and_then(|read| read.call(0))
      && enforced_shape(ix, &first.steps(), this)
   {
      return Ok(first);
   }
   // `ldr r, [x0]`, or the call of the stub holding it, in the frame's first
   // instructions keeps the scan short.
   let opens = |step: &Step| {
      matches!(step.op, Op::Call(_))
         || matches!(step.op, Op::Load { base, offset: 0, size: 8, .. } if base == this)
   };
   ix.heads(OPEN, |head| head.iter().any(opens))
      .filter(|func| func.size() <= MOST && enforced_shape(ix, &func.steps(), this))
      .one("client_access::enforced")
}

/// Whether `steps` answer the inverse of a flag of the state `this` leads to.
fn enforced_shape(ix: &Index<'_>, steps: &[Step], this: Reg) -> bool {
   const STUB: usize = 3;
   // A stub ending in `b read` is spelled out to read like the inline frame.
   // Unlike `Func::flat_steps`, a leaf ending in `ret` stays a call: macOS's
   // read itself is three instructions.
   let steps = steps
      .iter()
      .flat_map(|step| {
         let Op::Call(stub) = step.op else {
            return vec![*step];
         };
         let mut inner = ix.outlined(stub, STUB).unwrap_or_default();
         let Some(last) = inner.last_mut() else {
            return vec![*step];
         };
         let Op::Jump(tail) = last.op else {
            return vec![*step];
         };
         last.op = Op::Call(tail);
         inner
      })
      .collect::<Vec<_>>();
   steps.iter().enumerate().any(|(at, load)| {
      let Op::Load {
         reg: state,
         base,
         offset: 0,
         size: 8,
      } = load.op
      else {
         return false;
      };
      let rest = match &steps[at + 1..] {
         [
            Step {
               op: Op::Offset { reg, base, .. },
               ..
            },
            Step {
               op: Op::Call(_), ..
            },
            rest @ ..,
         ] if *reg == this && *base == state => rest,
         _ => return false,
      };
      // The frame's `ldp` and the `ret` follow the `bic`.
      let [flag, one, bic, tail @ ..] = rest else {
         return false;
      };
      let (
         Op::Load {
            reg: flag,
            base: from,
            size: 1,
            ..
         },
         Op::Imm { reg: one, value: 1 },
      ) = (flag.op, one.op)
      else {
         return false;
      };
      base == this
         && from == this
         && matches!(
            bic.native,
            Native::Arm64(Insn::Bic { rd, rn, rm, wide: false })
               if rd == this && rn == one && rm == flag
         )
         && tail.iter().take(2).any(|step| step.op == Op::Ret)
   })
}

/// The branches on `client_access::enforced`'s flag where 2.0.101557 inlines
/// it, each patched to take its not-enforced path.
///
/// Every inlined copy sets the read's argument (`add x0, state, #k`, or on
/// macOS x86-64 a move of an outlined stub's answer), calls the read, then
/// tests the flag byte of the read's answer and branches. The
/// copies sit in `client_access.rs` and its callers, which also read the same
/// flag elsewhere for other gates, so all must share the read and the flag.
#[cfg(desktop_locators)]
pub fn access_enforced_inline(ix: &Index<'_>) -> Found<Vec<CodePatch>> {
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let module = ix.source("ops-surfaces/src/client_access.rs");
   let mut funcs = module
      .callers()
      .iter()
      .chain(module.iter())
      .copied()
      .collect::<Vec<_>>();
   funcs.sort_unstable_by_key(|func| func.start);
   funcs.dedup_by_key(|func| func.start);
   let mut sites = Vec::new();
   for func in &funcs {
      let steps = func.steps();
      for (at, call) in steps.iter().enumerate().skip(1) {
         let Op::Call(read) = call.op else { continue };
         if steps[at - 1].writes & (1 << this) == 0 {
            continue;
         }
         if let Some((flag, branch, taken)) = flag_branch(ix, &steps[at + 1..]) {
            sites.push((read, flag, branch, taken));
         }
      }
   }
   let Some(&(read, flag, ..)) = sites.first() else {
      return Err("no inlined client_access::enforced".to_owned());
   };
   if sites.iter().any(|site| (site.0, site.1) != (read, flag)) {
      return Err(format!(
         "inlined client_access::enforced reads differ: {sites:x?}"
      ));
   }
   sites
      .iter()
      .map(|&(_, _, branch, taken)| enforced_branch_patch(ix, branch, taken))
      .collect()
}

/// The flag offset, the branch and whether its target is the not-enforced
/// path, when `steps` open with a test of the flag byte the read returned.
/// x86 Linux may set a result register between the read and the test.
#[cfg(desktop_locators)]
fn flag_branch(ix: &Index<'_>, steps: &[Step]) -> Option<(isize, Step, bool)> {
   let ret = ix.isa.ret();
   let test = |steps: &[Step]| {
      let [test, branch, ..] = steps else {
         return None;
      };
      let Op::Branch(target) = branch.op else {
         return None;
      };
      match (test.op, branch.native) {
         (
            Op::CmpMem {
               base,
               offset,
               size: 1,
               value: 0,
            },
            Native::X86(mnemonic),
         ) if base == ret => {
            match mnemonic {
               iced_x86::Mnemonic::Jne => Some((offset, *branch, true)),
               iced_x86::Mnemonic::Je => Some((offset, *branch, false)),
               _ => None,
            }
         },
         (
            Op::Load {
               reg,
               base,
               offset,
               size: 1,
            },
            Native::Arm64(
               Insn::Tbz {
                  rt,
                  bit: 0,
                  nonzero,
                  target: to,
               }
               | Insn::Cbz {
                  rt,
                  nonzero,
                  target: to,
               },
            ),
         ) if base == ret && rt == reg && to == target => Some((offset, *branch, nonzero)),
         _ => None,
      }
   };
   test(steps).or_else(|| {
      match steps {
         [first, later @ ..] if first.writes & (1 << ret) == 0 => test(later),
         _ => None,
      }
   })
}

/// Rewrites `branch` so it always takes the not-enforced path. A `cmp` with 0
/// never overflows, so x86's `jo` there is never taken.
#[cfg(desktop_locators)]
fn enforced_branch_patch(ix: &Index<'_>, branch: Step, taken: bool) -> Found<CodePatch> {
   let Op::Branch(target) = branch.op else {
      return Err(format!("{:#x} is not a branch", branch.at));
   };
   let site = branch.at;
   if matches!(branch.native, Native::Arm64(_)) {
      let word = if taken {
         arm64_b(site, target)?
      } else {
         0xD503_201F
      };
      return CodePatch::at(ix, site, &word.to_le_bytes());
   }
   let near = ix.image.read(site, 1) == Some(&[0x0F][..]);
   match (near, taken) {
      (false, true) => CodePatch::at(ix, site, &[0xEB]),
      (false, false) => CodePatch::at(ix, site, &[0x70]),
      (true, true) => CodePatch::at(ix, site, &[0x90, 0xE9]),
      (true, false) => CodePatch::at(ix, site, &[0x0F, 0x80]),
   }
}

/// `client_access::enforced` on x86-64, found by shape.
#[cfg(desktop_locators)]
fn x86_access_enforced<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   const ENFORCED: usize = 9;
   // Linux and Windows open with `push rax` (Windows 2.0.100825 with `sub rsp,
   // 0x28`), macOS with `push rbp; mov rbp, rsp`. The `mov eax, state` or
   // `mov this, [this]` after that keeps the scan of every function to three
   // decodes.
   fn body<'st>(ix: &Index<'_>, head: &'st [Step]) -> &'st [Step] {
      match x86_frame(ix, head) {
         0 => head.get(1..).unwrap_or_default(),
         frame => &head[frame..],
      }
   }
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   ix.heads(3, |head| {
      match body(ix, head) {
         [
            Step {
               op: Op::Imm { reg: 0, .. },
               ..
            },
            ..,
         ] => true,
         [
            Step {
               op:
                  Op::Load {
                     reg,
                     base,
                     offset: 0,
                     size: 8,
                  },
               ..
            },
            ..,
         ] => *reg == this && *base == this,
         _ => false,
      }
   })
   .filter(|func| x86_enforced_shape(ix, body(ix, &func.head(ENFORCED + 2)), this))
   .one("client_access::enforced")
}

/// The length of an x86 `push rbp; mov rbp, rsp` opening `head`, or 0.
pub(crate) fn x86_frame(ix: &Index<'_>, head: &[Step]) -> usize {
   match head {
      [
         push,
         Step {
            op: Op::Move { dst: 5, src: 4 },
            ..
         },
         ..,
      ] if !matches!(ix.isa, Isa::Aarch64 | Isa::Thumb2)
         && ix.image.read(push.at, 1) == Some(&[0x55][..]) =>
      {
         2
      },
      _ => 0,
   }
}

/// Whether `body` is x86 `enforced` past its opening push or `sub rsp`:
/// `mov eax, state; add rax, [this]; mov this, rax`, or on 2.0.100825 with a
/// small offset `mov this, [this]; add this, state`, then `call read; mov al,
/// [rax + flag]; xor al, 1; pop; ret`.
#[cfg(desktop_locators)]
fn x86_enforced_shape(ix: &Index<'_>, body: &[Step], this: Reg) -> bool {
   use iced_x86::{
      Decoder,
      DecoderOptions,
      Instruction,
      Mnemonic,
      OpKind,
      Register,
   };
   let decode = |step: &Step| -> Option<Instruction> {
      let code = ix.image.read(step.at, usize::from(step.len))?;
      Some(Decoder::new(64, code, DecoderOptions::NONE).decode())
   };
   let tail = match body {
      [state, add, arg, tail @ ..]
         if matches!(
            (state.op, arg.op),
            (Op::Imm { reg: 0, .. }, Op::Move { dst, src: 0 }) if dst == this
         ) && decode(add).is_some_and(|insn| {
            insn.mnemonic() == Mnemonic::Add
               && insn.op0_register() == Register::RAX
               && insn.op1_kind() == OpKind::Memory
               && insn.memory_base().number() == usize::from(this)
               && insn.memory_index() == Register::None
               && insn.memory_displacement64() == 0
         }) =>
      {
         tail
      },
      [load, add, tail @ ..]
         if matches!(
            (load.op, add.op),
            (
               Op::Load { reg, base, offset: 0, size: 8 },
               Op::Offset { reg: to, base: from, offset: 1.. },
            ) if reg == this && base == this && to == this && from == this
         ) =>
      {
         tail
      },
      _ => return false,
   };
   let [call, flag, xor, _, ret] = tail else {
      return false;
   };
   matches!(
      (call.op, flag.op, ret.op),
      (
         Op::Call(_),
         Op::Load {
            reg: 0,
            base: 0,
            size: 1,
            ..
         },
         Op::Ret
      )
   ) && decode(xor).is_some_and(|insn| {
      insn.mnemonic() == Mnemonic::Xor
         && insn.op0_register() == Register::AL
         && insn.op1_kind() == OpKind::Immediate8
         && insn.immediate8() == 1
   })
}

/// `b target` at `site`.
#[cfg(desktop_locators)]
pub(crate) fn arm64_b(site: usize, target: usize) -> Found<u32> {
   const B: u32 = 0x1400_0000;
   const REACH: isize = 1 << 27;
   let delta = target.wrapping_sub(site).cast_signed();
   if !(-REACH..REACH).contains(&delta) || delta % 4 != 0 {
      return Err(format!(
         "{target:#x} is out of a branch's reach from {site:#x}"
      ));
   }
   let offset = u32::try_from((delta >> 2) & 0x03FF_FFFF).map_err(|err| err.to_string())?;
   Ok(B | offset)
}

/// GPUI's `LinuxPlatform::primary_display` and `displays`, the slot before
/// it in the `Platform` vtable.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct LinuxPrimaryDisplay {
   pub primary_display: usize,
   pub displays:        usize,
}

/// Locates [`LinuxPrimaryDisplay`] on Linux arm64 and x86-64.
///
/// `primary_display(&self) -> Option<Rc<dyn PlatformDisplay>>` borrows the
/// platform's `RefCell` and matches its client: `ldr f, [x0, #borrow]; mov x,
/// #i64::MAX; cmp; b.hs; ldr k, [x0, #client]; add f, f, #1; str f, [x0,
/// #borrow]; cmp k, #2; b.ne` (x86 compares the client in place). It returns
/// in registers, never touching `x8` on arm64, and sits in the `Platform`
/// vtable right after `displays`.
#[cfg(desktop_locators)]
pub fn linux_primary_display(ix: &Index<'_>) -> Found<LinuxPrimaryDisplay> {
   const HEAD: usize = 16;
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let slot = ix.isa.slot().ok_or("no return slot register")?;
   let displays_this = ix.isa.slot_arg(0).ok_or("no first argument register")?;
   let found = ix
      .heads(HEAD, |head| borrows_and_matches(head, this, slot).is_some())
      .iter()
      .filter_map(|func| {
         let borrow = borrows_and_matches(&func.head(HEAD), this, slot)?;
         let code_at = |at: usize| {
            ix.image
               .read_usize(at)
               .filter(|&func| ix.image.is_code(func))
         };
         let slots = ix
            .image
            .pointers_to(func.start)
            .into_iter()
            .filter(|&at| at >= 8 && code_at(at - 8).is_some() && code_at(at + 8).is_some())
            .collect::<Vec<_>>();
         let [at] = slots[..] else {
            return None;
         };
         // `displays` borrows the same `RefCell`, and returns its `Vec` through
         // the slot: empty, it is `{cap: 0, ptr: 8, len: 0}` there.
         let displays = code_at(at - 8)?;
         let displays_fn = ix.func(displays).ok()?;
         let returns_vec = returns_empty_vec(&displays_fn.steps(), slot);
         let same_cell = borrow_checks(&displays_fn.head(HEAD), displays_this)
            .any(|(_, _, offset)| offset == borrow);
         (returns_vec && same_cell).then_some(LinuxPrimaryDisplay {
            primary_display: func.start,
            displays,
         })
      })
      .collect::<Vec<_>>();
   crate::one("Linux primary_display", &found)
}

/// Whether `steps` store an empty `Vec` of 8-aligned items through `slot` or
/// a copy of it: `mov w, #8; str xzr, [slot, #16]; stp xzr, w, [slot]` on
/// arm64, three immediate stores of 0, 8 and 0 on x86, in any order.
#[cfg(desktop_locators)]
fn returns_empty_vec(steps: &[Step], slot: Reg) -> bool {
   const ZERO: Reg = 31;
   let holders = steps.iter().fold(1u32 << slot, |holders, step| {
      match step.op {
         Op::Move { dst, src } if holders & (1 << src) != 0 => holders | 1 << dst,
         _ => holders,
      }
   });
   let held = |base: Reg| holders & (1 << base) != 0;
   let stores = |window: &[Step], at: isize, value: u64| {
      window.iter().any(|step| {
         matches!(step.op, Op::Store { value: stored, base, offset, size: 8 }
         if held(base) && offset == at && match stored {
            crate::index::Value::Imm(imm) => imm == value,
            crate::index::Value::Reg(reg) => value == 0 && reg == ZERO,
         })
      })
   };
   steps.windows(3).any(|window| {
      let pair = window.iter().any(|step| {
         let Op::StorePair {
            values: [ZERO, ptr],
            base,
            offset: 0,
            size: 8,
         } = step.op
         else {
            return false;
         };
         held(base)
            && window
               .iter()
               .any(|set| matches!(set.op, Op::Imm { reg, value: 8 } if reg == ptr))
      });
      (pair || stores(window, 0, 0) && stores(window, 8, 8)) && stores(window, 16, 0)
   })
}

/// The `RefCell` borrow flags `head` checks at `this`: `(step, flag register,
/// offset)` for each `ldr flag, [this, #offset]` next to an `i64::MAX` it is
/// compared with, loaded after the flag on arm64 and before it on x86.
#[cfg(desktop_locators)]
fn borrow_checks(head: &[Step], this: Reg) -> impl Iterator<Item = (usize, Reg, isize)> + '_ {
   head.iter().enumerate().filter_map(move |(at, step)| {
      let Op::Load {
         reg: flag,
         base,
         offset,
         size: 8,
      } = step.op
      else {
         return None;
      };
      let checked = head[at.saturating_sub(2)..head.len().min(at + 3)]
         .iter()
         .any(|near| matches!(near.op, Op::Imm { value, .. } if value == i64::MAX.cast_unsigned()));
      (base == this && checked).then_some((at, flag, offset))
   })
}

/// The borrow flag's offset when `head` borrows a `RefCell` at `this` and
/// compares the word after the flag with 2, without reading a return slot
/// other than `this`.
#[cfg(desktop_locators)]
fn borrows_and_matches(head: &[Step], this: Reg, slot: Reg) -> Option<isize> {
   if slot != this
      && head
         .iter()
         .any(|step| matches!(step.op, Op::Move { src, .. } if src == slot))
   {
      return None;
   }
   borrow_checks(head, this).find_map(|(at, flag, borrow)| {
      let rest = &head[at + 1..];
      let client_at = borrow.checked_add(8)?;
      let increments = rest.iter().any(|next| {
         matches!(next.op, Op::Offset { base, offset: 1, .. } if base == flag)
      });
      let stores = rest.iter().any(|next| {
         matches!(next.op, Op::Store { base, offset, size: 8, .. } if base == this && offset == borrow)
      });
      let client = rest.iter().enumerate().find_map(|(i, next)| {
         match next.op {
            Op::Load {
               reg,
               base,
               offset,
               size: 8,
            } if base == this && offset == client_at => Some((i, reg)),
            _ => None,
         }
      });
      let compares = client.is_some_and(|(i, kind)| {
         rest[i + 1..]
            .iter()
            .any(|next| matches!(next.op, Op::Cmp { reg, value: 2 } if reg == kind))
      }) || rest.iter().any(|next| {
         matches!(next.op, Op::CmpMem { base, offset, value: 2, .. } if base == this && offset == client_at)
      });
      (increments && stores && compares).then_some(borrow)
   })
}

/// GPUI's Wayland frame scheduling, which [`wayland_frame`] locates.
///
/// Each `WaylandWindow` is `{state, callbacks, status, ping, requested}`:
/// `status` an `Rc<Cell<u8>>` (7 idle, 5 requested, 1 in flight, 2 again),
/// `ping` the calloop `Ping` whose callback calls [`Self::frame`] on every
/// requested window, and `requested` an `Rc<Cell<Option<Instant>>>`.
#[cfg(desktop_locators)]
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct WaylandFrame {
   /// `WaylandWindowStatePtr::frame(&window, requested, force)`, which hands
   /// the window's `request_frame` callback `state + force_render` as its
   /// `force_render`.
   pub frame:        usize,
   pub force_render: usize,
   /// calloop's `Ping::ping(&ping)`, safe from any thread.
   pub ping:         usize,
}

/// Locates [`WaylandFrame`] on Linux arm64 and x86-64.
///
/// Both functions take the 5-word `WaylandWindow`. `frame` opens `ldr s, [x0,
/// #0x10]; mov m, #1; strb m, [s, #0x10]` (an immediate store on x86) and
/// loads the state and callbacks from the first two words, then reads
/// `force_render` with its first byte load off the state. `request_frame`
/// moves `status` from idle 7 to requested 5 and tail calls
/// `Ping::ping(&self.ping)`, through a GOT slot on x86.
#[cfg(desktop_locators)]
pub fn wayland_frame(ix: &Index<'_>) -> Found<WaylandFrame> {
   const HEAD: usize = 80;
   const STATUS: isize = 0x10;
   const REQUEST_MOST: usize = 0x80;
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let loads = |head: &[Step], offset: isize| {
      head.iter().find_map(|step| {
         match step.op {
            Op::Load {
               reg,
               base,
               offset: at,
               size: 8,
            } if base == this && at == offset => Some(reg),
            _ => None,
         }
      })
   };
   let frame = ix
      .heads(HEAD, |head| {
         loads(head, 0).is_some()
            && head.iter().any(|step| {
               matches!(step.op, Op::Store {
                  offset: STATUS,
                  size: 1,
                  ..
               })
            })
      })
      .filter(|func| {
         let steps = seeded_steps(ix, func.head(HEAD), &[(this, 0)]);
         let regs = regs_of(ix, &steps);
         let loads_this = |offset: isize| {
            steps.iter().zip(&regs).any(|(step, regs)| {
               matches!(step.op, Op::Load { base, offset: at, size: 8, .. }
                  if at == offset && arg_offset(regs[usize::from(base)]) == Some(0))
            })
         };
         marks_in_flight(&steps, &regs).is_some() && loads_this(0) && loads_this(8)
      })
      .and(&ix.source("linux/wayland/window.rs"))
      .one("Wayland frame")?;
   let force_render = force_render(ix, &frame.head(HEAD), this)
      .ok_or("Wayland frame force_render did not decode")?;
   let requests = ix
      .heads(8, |head| {
         loads(head, STATUS).is_some_and(|status| {
            head.iter().any(|step| {
               matches!(step.op, Op::Load { base, offset: STATUS, size: 1, .. } if base == status)
            }) && head.iter().any(|step| matches!(step.op, Op::Cmp { value: 7, .. }))
         })
      })
      .filter(|func| func.size() <= REQUEST_MOST)
      .iter()
      .filter_map(|func| {
         let steps = func.steps();
         let requested = steps.iter().any(|step| {
            matches!(
               step.op,
               Op::Imm { value: 5, .. }
                  | Op::Store {
                     value: crate::index::Value::Imm(5),
                     offset: STATUS,
                     size: 1,
                     ..
                  }
            )
         });
         let Op::Jump(ping) = steps.last()?.op else {
            return None;
         };
         (requested && passes_ping(ix, &steps, this) && ix.image.is_code(ping)).then_some(ping)
      })
      .collect::<Vec<_>>();
   let ping = crate::one("Wayland request_frame", &requests)?;
   Ok(WaylandFrame {
      frame: frame.start,
      force_render,
      ping,
   })
}

/// Where `steps` store 1 to the cell of `status`, loaded from `this + 0x10`,
/// as `frame` does to mark its window in flight. Newer x86 builds check other
/// window state first, so the mark sits behind a branch.
#[cfg(desktop_locators)]
fn marks_in_flight(steps: &[Step], regs: &[Regs]) -> Option<usize> {
   const STATUS: isize = 0x10;
   steps.iter().enumerate().find_map(|(at, step)| {
      let Op::Load {
         reg: status,
         base,
         offset: STATUS,
         size: 8,
      } = step.op
      else {
         return None;
      };
      if arg_offset(regs[at][usize::from(base)]) != Some(0) {
         return None;
      }
      steps
         .iter()
         .enumerate()
         .skip(at + 1)
         .take_while(|(_, step)| step.writes & 1 << status == 0)
         .find(|(_, step)| {
            let Op::Store {
               value,
               base,
               offset: STATUS,
               size: 1,
            } = step.op
            else {
               return false;
            };
            base == status
               && match value {
                  crate::index::Value::Imm(imm) => imm == 1,
                  crate::index::Value::Reg(value) => {
                     steps
                        .iter()
                        .any(|set| matches!(set.op, Op::Imm { reg, value: 1 } if reg == value))
                  },
               }
         })
         .map(|(store, _)| store)
   })
}

/// `force_render`'s offset in the window state: `frame`'s first byte load off
/// it after the in-flight mark. The state's fields sit past 4 KiB, reached
/// through `add r, state, #n`, so each register's offset from the state is
/// followed in instruction order.
#[cfg(desktop_locators)]
fn force_render(ix: &Index<'_>, head: &[Step], this: Reg) -> Option<usize> {
   let steps = seeded_steps(ix, head.to_vec(), &[(this, 0)]);
   let regs = regs_of(ix, &steps);
   let marked = marks_in_flight(&steps, &regs)?;
   steps[marked..]
      .iter()
      .zip(&regs[marked..])
      .find_map(|(step, regs)| {
         let Op::Load {
            base,
            offset,
            size: 1,
            ..
         } = step.op
         else {
            return None;
         };
         let Val::Spilled { slot, bias } = regs[usize::from(base)] else {
            return None;
         };
         (arg_offset(Val::Stack(slot)) == Some(0)).then(|| {
            bias
               .checked_add(offset)
               .and_then(|at| usize::try_from(at).ok())
         })
      })?
}

/// Whether `steps` reach their last with `&self.ping` (`self + 0x18`) in the
/// first argument.
#[cfg(desktop_locators)]
fn passes_ping(ix: &Index<'_>, steps: &[Step], this: Reg) -> bool {
   const PING: isize = 0x18;
   let steps = seeded_steps(ix, steps.to_vec(), &[(this, 0)]);
   regs_of(ix, &steps)
      .last()
      .is_some_and(|regs| arg_offset(regs[usize::from(this)]) == Some(PING))
}

/// `libdiscord_media::fetch`, the function that enters its tracing span.
pub fn media_fetch<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   ix.tracing("libdiscord_media::fetch")
      .one("libdiscord_media::fetch")
}

/// `getEmojiUnavailableReason(&Emoji, &EmojiContext)`, a leaf that answers 3
/// for profiles before anything else, or the function Windows 2.0.3 inlines
/// it into.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct EmojiCheck {
   pub func:      usize,
   /// `EmojiContext.intention`, 3 (`CHAT`) for the message box.
   pub intention: usize,
   /// The argument holding the context.
   pub context:   usize,
   /// The integer arguments `func` reads, which a detour forwards.
   pub args:      usize,
}

/// Every build opens it `intention = ctx.intention; if intention | 2 == 14
/// { return 3 }`, a byte load off the second argument, a compare with 14, a
/// branch and a return of 3 within 8 instructions.
pub fn emoji_check(ix: &Index<'_>) -> Found<EmojiCheck> {
   const HEAD: usize = 8;
   // macOS x86-64's `push rbp; mov rbp, rsp`.
   const FRAME: usize = 2;
   let context = ix.isa.arg(1).ok_or("no second argument register")?;
   let opens = |step: &Step| matches!(step.op, Op::Load { base, size: 1, .. } if base == context);
   // Rejecting on the first instruction past the frame keeps the scan of every
   // function to three decodes each.
   let checks = ix
      .heads(FRAME + 1, |head| {
         head.get(x86_frame(ix, head)).is_some_and(opens)
      })
      .filter(|func| {
         let head = func.head(FRAME + HEAD);
         let ops = head[x86_frame(ix, &head)..]
            .iter()
            .take(HEAD)
            .skip(1)
            .map(|step| step.op);
         ops.clone()
            .any(|op| matches!(op, Op::Cmp { value: 14, .. }))
            && ops.clone().any(|op| matches!(op, Op::Imm { value: 3, .. }))
            && ops.clone().any(|op| op == Op::Ret)
            && ops.clone().any(|op| matches!(op, Op::Branch(_)))
      });
   let func = match checks.one("emoji check") {
      Ok(func) => func,
      #[cfg(desktop_locators)]
      Err(err) => return inlined_emoji_check(ix).map_err(|inlined| format!("{err}, {inlined}")),
      #[cfg(not(desktop_locators))]
      Err(err) => return Err(err),
   };
   let head = func.head(FRAME + 1);
   let Some(Op::Load { offset, .. }) = head.get(x86_frame(ix, &head)).map(|step| step.op) else {
      return Err(format!("emoji check at {func:?} reads no context byte"));
   };
   Ok(EmojiCheck {
      func:      func.start,
      intention: usize::try_from(offset)
         .map_err(|_| format!("emoji check at {func:?} reads a negative offset"))?,
      context:   1,
      args:      2,
   })
}

/// The caller the check is inlined into on Windows since 2.0.3, which the
/// emoji autocomplete calls: its `intention | 2 == 14` test reads the byte off
/// one of its arguments, which [`EmojiCheck::context`] names.
#[cfg(desktop_locators)]
fn inlined_emoji_check(ix: &Index<'_>) -> Found<EmojiCheck> {
   /// The most steps between the intention read, its compare with 14 and the
   /// 3 it answers.
   const NEAR: usize = 6;
   /// The most arguments [`EmojiCheck::args`] can name, which detours forward.
   const MOST: usize = 8;
   let mut callees = ix
      .source("expressions/src/autocomplete.rs")
      .iter()
      .flat_map(Func::calls)
      .collect::<Vec<_>>();
   callees.sort_unstable();
   callees.dedup();
   let found = callees
      .into_iter()
      .filter_map(|callee| ix.func(callee).ok())
      .filter_map(|func| {
         // macOS keeps the context from an outlined stub's `mov x19, x0`.
         let steps = func.flat_steps();
         let test = steps.iter().position(|step| matches!(step.op, Op::Cmp { value: 14, .. }))?;
         let (offset, base, at) = (test.saturating_sub(NEAR)..test).rev().find_map(|at| {
               match steps[at].op {
                  Op::Load {
                     base,
                     offset,
                     size: 1,
                     ..
                  } => Some((offset, base, at)),
                  _ => None,
               }
            })?;
         // x86 loads the 3 before the compare, arm64 after its branch.
         steps[at..steps.len().min(test + NEAR)]
            .iter()
            .any(|step| matches!(step.op, Op::Imm { value: 3, .. }))
            .then_some((func, offset, base, at))
      })
      .collect::<Vec<_>>();
   let [(func, offset, base, at)] = found[..] else {
      return Err(format!("inlined emoji check matched {} times", found.len()));
   };
   let steps = func.flat_steps();
   let context = (0..MOST)
      .find(|&index| {
         ix.isa.arg(index).is_some_and(|arg| {
            let mut held = false;
            crate::index::flow::follow(ix.isa, &steps[..=at], arg, |step, holds| {
               if step.at == steps[at].at {
                  held = holds(base);
               }
            });
            held
         })
      })
      .ok_or_else(|| format!("the inlined emoji check at {func:?} reads no argument"))?;
   let registers = (0..MOST).take_while(|&n| ix.isa.arg(n).is_some()).count();
   let args = stack_arity(ix, &func).unwrap_or(registers);
   if args > MOST {
      return Err(format!("the inlined emoji check at {func:?} takes {args} arguments"));
   }
   Ok(EmojiCheck {
      func: func.start,
      intention: usize::try_from(offset)
         .map_err(|_| format!("emoji check at {func:?} reads a negative offset"))?,
      context,
      args,
   })
}

/// [`ready::ready_parse`] from the registry's READY handler.
#[cfg(desktop_locators)]
fn ready_parse<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   let registry = ix.registry()?;
   let id = registry.id("READY").ok_or("the registry has no READY")?;
   ready::ready_parse(ix, registry.entry(id).handler)
}

/// `func` with the whole instructions an x86-64 entry hook displaces there.
/// arm64 hooks always displace four.
#[cfg(desktop_locators)]
pub fn hookable(ix: &Index<'_>, func: usize) -> Found<String> {
   match ix.isa {
      crate::index::Isa::X86_64 { .. } => {
         entry_moved(ix.image, func).map(|moved| format!("{func:#x} ({moved} bytes moved)"))
      },
      _ => entry_hookable(ix, func).map(|()| format!("{func:#x}")),
   }
}

/// How many bytes of `func`'s opening `Image::hook_entry` moves to a
/// trampoline, or why it cannot.
#[cfg(desktop_locators)]
pub fn entry_moved(image: &Image<'_>, func: usize) -> Found<usize> {
   phoenix_hook::x86::displaced(image, func)
      .map(|displaced| displaced.iter().map(iced_x86::Instruction::len).sum())
      .map_err(|err| format!("{func:#x}: {err}"))
}

/// How many integer arguments `func` takes, from the highest incoming stack
/// slot it reads.
///
/// `None` when it reads none and every argument it has fits in registers.
/// Detours forward this many, as builds add arguments silently.
#[must_use]
pub fn stack_arity(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   let mut highest = None::<usize>;
   crate::index::flow::walk(ix.isa, &framed_steps(func), |_, step, vals| {
      let (base, first, last) = match step.op {
         Op::Load { base, offset, .. } | Op::VecLoad { base, offset, .. } => (base, offset, offset),
         Op::LoadPair { base, offset, size, .. } | Op::VecLoadPair { base, offset, size, .. } => {
            (base, offset, offset + isize::from(size))
         },
         _ => return,
      };
      if let crate::index::flow::Val::Stack(at) = vals[usize::from(base)] {
         highest = highest.max(stack_arg(ix, at + first)).max(stack_arg(ix, at + last));
      }
   });
   highest.map(|arg| arg + 1)
}

/// Whether a hook that passes eight arguments on, as the element rule hooks
/// do, hands `func` all of its own: none read past the eighth integer one,
/// which arm64 and System V pass on the stack, or the eighth of any kind on
/// Win64, which gives every argument the next place. An x86 float on the
/// stack is read by an SSE instruction, which [`stack_arity`] leaves out.
#[cfg(desktop_locators)]
pub(crate) fn passes_on(ix: &Index<'_>, func: &Func<'_>) -> Found<()> {
   const PASSED: usize = 8;
   let mut floats = None::<usize>;
   if matches!(ix.isa, crate::index::Isa::X86_64 { .. }) {
      crate::index::flow::walk(ix.isa, &framed_steps(func), |_, step, vals| {
         let Some(code) = ix.image.read(step.at, usize::from(step.len)) else {
            return;
         };
         let insn = iced_x86::Decoder::new(64, code, iced_x86::DecoderOptions::NONE).decode();
         if step.op == Op::Other
            && (0..insn.op_count()).any(|op| insn.op_kind(op) == iced_x86::OpKind::Memory)
            && let Some((base, offset, _)) = memory_operand(&insn)
            && let Val::Stack(at) = vals[usize::from(base)]
         {
            floats = floats.max(stack_arg(ix, at + offset).map(|arg| arg + 1));
         }
      });
   }
   match stack_arity(ix, func).max(floats) {
      Some(arity) if arity > PASSED => {
         Err(format!(
            "{func:?} takes {arity} arguments, more than a hook passes on"
         ))
      },
      _ => Ok(()),
   }
}

/// `func`'s steps with every move of `sp` in `writeback`, as
/// [`crate::index::flow::walk`] needs to place its stack slots.
#[must_use]
pub fn framed_steps(func: &Func<'_>) -> Vec<crate::index::Step> {
   // macOS openings save registers and move `sp` in an outlined stub.
   let mut steps = func.flat_steps();
   // An arm64 opening can move `sp` with a single pre-indexed `str`, which
   // `Op` leaves out.
   for step in &mut steps {
      if let Native::Arm64(Insn::Writeback { rn, imm, .. }) = step.native {
         step.writeback = Some((rn, imm));
      }
   }
   steps
}

/// The integer argument a function finds at entry `sp` plus `at`, past those
/// in registers, when `at` is one of its first 32 stack arguments.
#[must_use]
pub fn stack_arg(ix: &Index<'_>, at: isize) -> Option<usize> {
   const MOST: isize = 32;
   let regs = (0..16).take_while(|&n| ix.isa.arg(n).is_some()).count();
   // Win64 callers reserve 32 bytes of home space under the stack arguments.
   let first: isize = match ix.isa {
      #[cfg(desktop_locators)]
      crate::index::Isa::X86_64 { win64: true } => 0x28,
      #[cfg(desktop_locators)]
      crate::index::Isa::X86_64 { win64: false } => 8,
      crate::index::Isa::Aarch64 | crate::index::Isa::Thumb2 => 0,
   };
   let width = isize::try_from(ix.image.pointer_width).ok()?;
   let slot = at - first;
   if slot % width != 0 || slot >= MOST * width {
      return None;
   }
   Some(regs + usize::try_from(slot / width).ok()?)
}

/// Whether sunhook can hook `func`'s entry. On arm64 it jumps back from the
/// moved opening through `x17`, or `x16` when the opening sets `x17`, so an
/// opening that sets both has no register left for the jump.
pub fn entry_hookable(ix: &Index<'_>, func: usize) -> Found<()> {
   if ix.isa != crate::index::Isa::Aarch64 {
      return Ok(());
   }
   opening_hookable(ix.image, func, ix.func(func)?.end)
}

/// [`entry_hookable`] for the arm64 function `[func, end)`, read from the
/// image alone.
pub fn opening_hookable(image: &Image<'_>, func: usize, end: usize) -> Found<()> {
   /// The instructions an arm64 entry hook displaces.
   const DISPLACED: usize = 4;
   /// sunhook's jump when no island is in reach, as on macOS.
   const JUMP: usize = 20;
   /// `x16` and `x17`.
   const SCRATCH: u32 = 3 << 16;
   if end.saturating_sub(func) < JUMP {
      return Err(format!(
         "{func:#x} is {} bytes, shorter than sunhook's {JUMP}-byte jump",
         end.saturating_sub(func)
      ));
   }
   let sets =
      crate::index::op::decode_head(image, crate::index::Isa::Aarch64, func, end, DISPLACED)
         .iter()
         .fold(0, |seen, step| seen | step.writes & SCRATCH);
   if sets == SCRATCH {
      return Err(format!(
         "{func:#x} sets x16 and x17 as it opens, leaving sunhook no register to jump back through"
      ));
   }
   Ok(())
}

/// The one candidate `decode` accepts, else its refusal of the last one or how
/// many it accepted.
#[cfg(desktop_locators)]
pub(crate) fn one_decoded<C, T>(
   what: &str,
   candidates: impl IntoIterator<Item = C>,
   decode: impl Fn(C) -> Found<T>,
) -> Found<T> {
   let mut found = Vec::new();
   let mut refusal = None;
   for candidate in candidates {
      match decode(candidate) {
         Ok(value) => found.push(value),
         Err(err) => refusal = Some(err),
      }
   }
   match (found.len(), refusal) {
      (1, _) => Ok(found.remove(0)),
      (0, Some(err)) => Err(err),
      (count, _) => Err(format!("{what} matched {count} times")),
   }
}

/// Whether `func` keeps argument `arg` among its first `head` instructions,
/// moved to another register or stored in its frame, or, past the argument
/// registers, reads it anywhere from where the caller put it, which nothing
/// overwrites.
#[cfg(desktop_locators)]
pub(crate) fn kept(ix: &Index<'_>, func: &Func<'_>, arg: usize, head: usize) -> bool {
   let reg = ix.isa.arg(arg);
   let steps = if reg.is_some() { func.head(head) } else { framed_steps(func) };
   steps.iter().zip(regs_of(ix, &steps)).any(|(step, regs)| {
      let framed = |base: Reg| base == ix.isa.sp() || matches!(regs[usize::from(base)], Val::Stack(_));
      match (step.op, reg) {
         (Op::Move { src, .. }, Some(reg)) => src == reg,
         (
            Op::Store {
               value: crate::index::Value::Reg(value),
               base,
               ..
            },
            Some(reg),
         ) => value == reg && framed(base),
         (Op::Load { base, offset, .. }, None) => {
            matches!(regs[usize::from(base)], Val::Stack(at) if stack_arg(ix, at + offset) == Some(arg))
         },
         _ => false,
      }
   })
}

/// The top `(count, value)` if it beats the runner-up `margin` times over.
#[cfg(desktop_locators)]
pub(crate) fn clear_winner(
   what: &str,
   counts: impl IntoIterator<Item = (usize, usize)>,
   margin: usize,
) -> Found<usize> {
   let mut ranked = counts.into_iter().collect::<Vec<_>>();
   ranked.sort_unstable_by(|a, b| b.cmp(a));
   match ranked[..] {
      [(top, value), ref rest @ ..]
         if rest.first().is_none_or(|&(next, _)| top >= margin * next) =>
      {
         Ok(value)
      },
      _ => {
         Err(format!(
            "{what} is ambiguous ({:x?})",
            &ranked[..ranked.len().min(4)]
         ))
      },
   }
}

#[cfg(all(test, desktop_locators))]
mod tests {
   use iced_x86::Register;

   use super::{
      Frame,
      passes_on,
   };
   use crate::index::test_image::{
      BASE,
      arm64,
   };

   #[test]
   fn a_hook_refuses_a_pair_of_arguments_past_the_eighth() {
      // ldp x8, x9, [sp]; ret
      arm64(&[0xA940_27E8, 0xD65F_03C0], |ix| {
         assert!(passes_on(ix, &ix.func(BASE).unwrap()).is_err());
      });
   }

   #[test]
   fn islands_hand_over_the_frame() {
      let text = |frame: Frame, arg: Register| {
         let code = frame.island(arg);
         let lines = phoenix_hook::x86::disasm(&code, 0, usize::MAX);
         assert_eq!(lines.iter().map(|line| line.len).sum::<usize>(), code.len());
         lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("; ")
      };
      assert_eq!(text(Frame::Reg(Register::RBP), Register::R9), "mov r9,rbp");
      assert_eq!(text(Frame::Reg(Register::RBP), Register::R8), "mov r8,rbp");
      assert_eq!(
         text(Frame::Reg(Register::RBX), Register::RCX),
         "mov rcx,rbx"
      );
      assert_eq!(
         text(Frame::Reg(Register::R14), Register::RCX),
         "mov rcx,r14"
      );
      assert_eq!(text(Frame::Stack, Register::RCX), "lea rcx,[rsp+8]");
      assert_eq!(text(Frame::Stack, Register::RDX), "lea rdx,[rsp+8]");
      assert_eq!(text(Frame::Stack, Register::R9), "lea r9,[rsp+8]");
   }
}
