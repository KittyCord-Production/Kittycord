//! Mana's `SelectableText` and the selection scope, region and handle it needs.
//!
//! Texts register with the scope around them while laying out. A text outside
//! every scope draws as plain styled text.
//!
//! The text's `into_any_element` records its type name, and the handle, scope
//! and region come from `mana-gpui/src/components/selectable.rs`. x86-64 only:
//! the layouts are read off `movups` copies [`Op`] does not decode.

use iced_x86::{
   Decoder,
   DecoderOptions,
   InstructionInfoFactory,
   Mnemonic,
   OpAccess,
   OpKind,
   Register,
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
         self,
         Val,
      },
   },
   layout,
   locate::abi::{
      Abi,
      Arg::{
         Ptr,
         Scalar,
      },
   },
};

const TYPE_NAME: &[u8] = b"mana_gpui::components::selectable::SelectableText";

const SOURCE: &str = "components/selectable.rs";

/// The region's debug name, a `&'static str` its constructor stores.
const REGION_NAME: &[u8] = b"scope";

/// Constructors and `into_any_element` thunks run this short.
const SHORT: usize = 0x100;

/// An `on_action` listener: a `TypeId` check and one call.
const LISTENER: usize = 0x80;

/// `SelectableText`, a `RenderOnce` moved into its `into_any_element`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct TextLayout {
   pub size:       usize,
   /// `u64` tag of the selection key: 0 hashes the `&Location` in `key`, 1
   /// takes `key` as the `u64` itself.
   pub key_tag:    usize,
   pub key:        usize,
   /// `Vec<(Range<usize>, HighlightStyle)>` as `(cap, ptr, len)`.
   pub highlights: usize,
   /// The `SharedString` drawn.
   pub text:       usize,
   /// `&'static Location` the styled text is built with.
   pub caller:     usize,
}

/// The selection scope: an `AnyElement` child, the handle and the key, with
/// any other bytes zeroed but [`Self::tag`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScopeLayout {
   pub size:   usize,
   pub child:  usize,
   /// Every `Rc` of the handle, each holding a strong count of its own.
   pub handle: usize,
   /// A `u64` naming the scope among its siblings, like a message id.
   pub key:    usize,
   /// A word the constructor sets ahead of the handle, which 101321 makes 1.
   pub tag:    Option<Tag>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tag {
   pub at:    usize,
   pub value: u64,
}

/// How the handle's constructor hands back its `Rc`s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Handle {
   /// `fn() -> (Rc<_>, Rc<_>)`, in the first two return registers.
   Pair,
   /// `fn(out: *mut [Rc<_>; 3]) -> *mut [Rc<_>; 3]`, from build 101321.
   Triple,
}

impl Handle {
   #[must_use]
   pub const fn words(self) -> usize {
      match self {
         Self::Pair => 2,
         Self::Triple => 3,
      }
   }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Selectable {
   /// `fn(out: *mut AnyElement, text: *mut SelectableText, caller: &Location)`.
   pub text_into_any:   usize,
   pub text:            TextLayout,
   pub handle_new:      usize,
   pub handle:          Handle,
   pub scope:           ScopeLayout,
   /// `fn(out: *mut AnyElement, scope: *mut Scope)`.
   pub scope_into_any:  usize,
   /// `fn(out: *mut Region, handle: &[Rc<_>; N], scope: *mut Scope)`.
   pub region_new:      usize,
   pub region_size:     usize,
   /// `fn(out: *mut AnyElement, region: *mut Region)`.
   pub region_into_any: usize,
   /// A `&'static Location` in `selectable.rs`, for the caller a text takes.
   pub location:        usize,
}

pub fn selectable(ix: &Index<'_>) -> Found<Selectable> {
   if !matches!(ix.isa, Isa::X86_64 { .. }) {
      return Err("selectable text reads x86-64 copies only".to_owned());
   }
   let into_any = text_into_any(ix)?;
   let size = read_extent(ix, &into_any, arg(ix, 1)?);
   let text = text_layout(ix, &into_any)?;
   if text.caller + 8 != size {
      return Err(format!(
         "SelectableText is {size:#x} bytes but its caller field ends at {:#x}",
         text.caller + 8
      ));
   }
   let handle_new = handle_new(ix)?;
   let handle = if write_extent(ix, &handle_new, arg(ix, 0)?) == 24 {
      Handle::Triple
   } else {
      Handle::Pair
   };
   // 101321 builds one constructor per child type, all filling one layout.
   let scope_news = ix
      .source(SOURCE)
      .filter(|func| clones_pair(ix, func) && calls_with_location(ix, func))
      .into_iter()
      .collect::<Vec<Func<'_>>>();
   let layouts = scope_news
      .iter()
      .map(|scope_new| scope_layout(ix, scope_new, handle))
      .collect::<Found<Vec<ScopeLayout>>>()?;
   let Some((&scope, rest)) = layouts.split_first() else {
      return Err("selection scope constructor matched 0 times".to_owned());
   };
   if rest.iter().any(|layout| *layout != scope) {
      return Err(format!("selection scope layouts: {layouts:x?}"));
   }
   let region_new = region_new(ix, &scope_news)?;
   let scope_into_any = *region_new
      .calls()
      .first()
      .ok_or("selection region makes no call")?;
   if read_extent(ix, &ix.func(scope_into_any)?, arg(ix, 1)?) != scope.size {
      return Err("the region's first call does not take the scope".to_owned());
   }
   let region_size = write_extent(ix, &region_new, arg(ix, 0)?).next_multiple_of(8);
   let region_into_any = region_into_any(ix, &region_new, region_size)?;
   let location = ix
      .locations()
      .find(|location| {
         ix.str_of(location.file)
            .replace('\\', "/")
            .ends_with(SOURCE)
      })
      .ok_or("no Location in selectable.rs")?
      .file
      .slot;
   Abi::plain(&[Ptr, Ptr, Scalar]).check(ix, "SelectableText::into_any", into_any.start)?;
   Abi::plain(&[Ptr, Ptr, Ptr]).check(ix, "SelectableRegion::new", region_new.start)?;
   Ok(Selectable {
      text_into_any: into_any.start,
      text,
      handle_new: handle_new.start,
      handle,
      scope,
      scope_into_any,
      region_new: region_new.start,
      region_size,
      region_into_any,
      location,
   })
}

/// `fn(selection: &Rc<_>, cx: &mut App) -> bool`, which writes what the
/// selection holds to the clipboard and says whether it held anything. The
/// handle's first `Rc` is the selection.
///
/// Discord binds Ctrl+C to it only in its message views' key context, through
/// `on_action` listeners small enough to tell apart from the one other
/// function here that ends `cmp _, -1; setne`.
pub fn copy_selection(ix: &Index<'_>) -> Found<usize> {
   if !matches!(ix.isa, Isa::X86_64 { .. }) {
      return Err("selection copy reads x86-64 code only".to_owned());
   }
   ix.source(SOURCE)
      .filter(|func| {
         func.steps().windows(2).any(|pair| {
            matches!(pair[0].op, Op::Cmp { value: u64::MAX, .. })
               && matches!(pair[1].native, Native::X86(Mnemonic::Setne))
         }) && func
            .callers()
            .iter()
            .any(|listener| listener.end - listener.start < LISTENER)
      })
      .one("selection copy")
      .map(|copy| copy.start)
}

fn arg(ix: &Index<'_>, index: usize) -> Found<Reg> {
   ix.isa
      .arg(index)
      .ok_or_else(|| format!("no argument register {index}"))
}

/// The one loader of the type name whose callers pass it a `Location`, as
/// `#[track_caller]` makes them.
fn text_into_any<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   let caller = arg(ix, 2)?;
   ix.literal(TYPE_NAME)
      .filter(|func| {
         func
            .callers()
            .iter()
            .any(|parent| !located_calls(ix, parent, caller, func.start).is_empty())
      })
      .one("SelectableText into_any_element")
}

/// The `Location`s `parent` passes in `reg` to its calls of `callee`.
fn located_calls(ix: &Index<'_>, parent: &Func<'_>, reg: Reg, callee: usize) -> Vec<usize> {
   let mut found = Vec::new();
   flow::walk(ix.isa, &parent.steps(), |_, step, regs| {
      if matches!(step.op, Op::Call(target) | Op::Jump(target) if target == callee)
         && let Val::Addr(at) = regs[usize::from(reg)]
         && ix.location_at(at).is_some()
      {
         found.push(at);
      }
   });
   found
}

/// Each step's registers holding what `entry` held on entry, a bit per
/// [`Reg`].
pub(super) fn holders(isa: Isa, steps: &[Step], entry: Reg) -> Vec<u32> {
   let mut masks = Vec::with_capacity(steps.len());
   flow::follow(isa, steps, entry, |_, holds| {
      masks.push(
         (0..32_u8)
            .filter(|&reg| holds(reg))
            .fold(0, |mask, reg| mask | 1 << reg),
      );
   });
   masks
}

/// A memory operand an instruction reads or writes: base, displacement, size.
pub(super) struct Access {
   pub(super) base:   Reg,
   pub(super) offset: isize,
   pub(super) size:   usize,
   pub(super) write:  bool,
}

#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "register numbers and displacements are bounded by the encoding"
)]
pub(super) fn accesses(ix: &Index<'_>, step: &Step) -> Vec<Access> {
   let Some(code) = ix.image.read(step.at, usize::from(step.len)) else {
      return Vec::new();
   };
   let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
   let mut factory = InstructionInfoFactory::new();
   factory
      .info(&insn)
      .used_memory()
      .iter()
      .filter(|used| used.index() == Register::None && used.base().is_gpr64())
      .map(|used| {
         Access {
            base:   used.base().number() as Reg,
            offset: used.displacement() as i64 as isize,
            size:   used.memory_size().size(),
            write:  matches!(
               used.access(),
               OpAccess::Write | OpAccess::ReadWrite | OpAccess::CondWrite
            ),
         }
      })
      .collect()
}

/// Where the fields `func` reads or writes through `entry` end.
fn extent(ix: &Index<'_>, func: &Func<'_>, entry: Reg, write: bool) -> usize {
   let steps = func.steps();
   let masks = holders(ix.isa, &steps, entry);
   // macOS copies with `rep movs`, `rcx` elements from `[rsi]` to `[rdi]`.
   let mut copies = vec![None; steps.len()];
   flow::walk(ix.isa, &steps, |index, step, regs| {
      let width = match step.native {
         Native::X86(Mnemonic::Movsb) => 1,
         Native::X86(Mnemonic::Movsw) => 2,
         Native::X86(Mnemonic::Movsd) => 4,
         Native::X86(Mnemonic::Movsq) => 8,
         _ => return,
      };
      if ix.image.read(step.at, 1) == Some(&[0xF3][..])
         && let Val::Imm(count) = regs[1]
      {
         copies[index] = usize::try_from(count).ok().map(|count| count * width);
      }
   });
   steps
      .iter()
      .zip(masks)
      .zip(copies)
      .flat_map(|((step, mask), copied)| {
         let copy = copied.map(|size| {
            Access {
               base: if write { 7 } else { 6 },
               offset: 0,
               size,
               write,
            }
         });
         accesses(ix, step)
            .into_iter()
            .chain(copy)
            .filter(move |access| access.write == write && mask & 1 << access.base != 0)
      })
      .filter_map(|access| {
         usize::try_from(access.offset)
            .ok()
            .map(|at| at + access.size)
      })
      .max()
      .unwrap_or(0)
}

fn read_extent(ix: &Index<'_>, func: &Func<'_>, entry: Reg) -> usize {
   extent(ix, func, entry, false)
}

fn write_extent(ix: &Index<'_>, func: &Func<'_>, entry: Reg) -> usize {
   extent(ix, func, entry, true)
}

/// The layout every `SelectableText::new` near the text's callers agrees on.
///
/// `new(out, text, caller)` converts the text into `&out.text`, stores
/// `caller` into the key and the caller fields, zeroes the key's tag and
/// leaves the highlights an empty `Vec` with the dangling pointer 8.
fn text_layout(ix: &Index<'_>, into_any: &Func<'_>) -> Found<TextLayout> {
   let parents = into_any.callers();
   let grandparents = parents.callers();
   let mut near = parents
      .iter()
      .chain(grandparents.iter())
      .flat_map(Func::calls)
      .collect::<Vec<usize>>();
   near.sort_unstable();
   near.dedup();
   let mut layouts = near
      .into_iter()
      .filter_map(|start| ix.func(start).ok())
      .filter(|func| func.size() <= SHORT)
      .filter_map(|func| new_layout(ix, &func))
      .map(|layout| {
         (
            layout.size,
            layout.key_tag,
            layout.key,
            layout.highlights,
            layout.text,
            layout.caller,
         )
      })
      .collect::<Vec<_>>();
   layouts.sort_unstable();
   layouts.dedup();
   let [(size, key_tag, key, highlights, text, caller)] = layouts[..] else {
      return Err(format!("SelectableText::new layouts: {layouts:x?}"));
   };
   Ok(TextLayout {
      size,
      key_tag,
      key,
      highlights,
      text,
      caller,
   })
}

fn new_layout(ix: &Index<'_>, func: &Func<'_>) -> Option<TextLayout> {
   let (out, caller) = (ix.isa.arg(0)?, ix.isa.arg(2)?);
   let steps = func.steps();
   let outs = holders(ix.isa, &steps, out);
   let callers = holders(ix.isa, &steps, caller);
   let mut stored = Vec::new();
   let mut dangling = Vec::new();
   let mut zeroed = Vec::new();
   let mut text = None;
   // From 101557 the text is built in a local and moved in word by word.
   let mut moved = Vec::new();
   let mut regs = Vec::with_capacity(steps.len());
   flow::walk(ix.isa, &steps, |_, _, held| regs.push(*held));
   for (((step, outs), callers), held) in steps.iter().zip(outs).zip(callers).zip(&regs) {
      let into_out = |base: Reg| outs & 1 << base != 0;
      match step.op {
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } if into_out(base) && callers & 1 << value != 0 => stored.push(offset),
         Op::Store {
            value: Value::Imm(8),
            base,
            offset,
            size: 8,
         } if into_out(base) => dangling.push(offset),
         Op::Store {
            value: Value::Imm(0),
            base,
            offset,
            size: 8,
         } if into_out(base) => zeroed.push(offset),
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } if into_out(base) && held[usize::from(value)] == Val::Imm(0) => zeroed.push(offset),
         Op::Store {
            value: Value::Reg(_),
            base,
            offset,
            ..
         } if into_out(base) => moved.push(offset),
         Op::Offset { reg, base, offset } if reg == out && into_out(base) && offset > 0 => {
            text = text.or(Some(offset));
         },
         Op::Other => {
            moved.extend(
               accesses(ix, step)
                  .into_iter()
                  .filter(|access| access.write && access.size == 16 && into_out(access.base))
                  .map(|access| access.offset),
            );
            zeroed.extend(
               zeroes(ix, step)
                  .filter(|&(base, _)| into_out(base))
                  .map(|(_, offset)| offset),
            );
         },
         _ => {},
      }
   }
   stored.sort_unstable();
   let (&[key, caller], &[pointer]) = (stored.as_slice(), dangling.as_slice()) else {
      return None;
   };
   let highlights = pointer - 8;
   let key_tag = key - 8;
   let zero = |at: isize| zeroed.contains(&at);
   if !(zero(key_tag) && zero(highlights) && zero(highlights + 16)) {
      return None;
   }
   let field = |at: isize| usize::try_from(at).ok();
   Some(TextLayout {
      size:       field(caller + 8)?,
      key_tag:    field(key_tag)?,
      key:        field(key)?,
      highlights: field(highlights)?,
      text:       field(text.or_else(|| moved.into_iter().min())?)?,
      caller:     field(caller)?,
   })
}

/// `and qword ptr [base + offset], 0`, which zeroes a field as `mov` does.
#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "register numbers and displacements are bounded by the encoding"
)]
fn zeroes(ix: &Index<'_>, step: &Step) -> impl Iterator<Item = (Reg, isize)> {
   let insn = ix
      .image
      .read(step.at, usize::from(step.len))
      .map(|code| Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode());
   insn
      .filter(|insn| {
         insn.mnemonic() == Mnemonic::And
            && insn.op0_kind() == OpKind::Memory
            && insn.memory_size().size() == 8
            && insn.memory_index() == Register::None
            && insn.memory_base().is_gpr64()
            && insn.op1_kind() != OpKind::Register
            && insn.immediate(1) == 0
      })
      .map(|insn| {
         (
            insn.memory_base().number() as Reg,
            insn.memory_displacement64() as i64 as isize,
         )
      })
      .into_iter()
}

/// The handle's constructor: three allocations of alignment 8 from one
/// allocator, two `Rc`s and a box, in or calling into
/// `components/selectable.rs`. Linux builds move its borrow check, the only
/// panic, into a function of its own, and 100825 builds the first `Rc` in a
/// helper taking no arguments. Helpers count only when no function makes all
/// three itself, since on Windows 2498 twelve reach three through one.
fn handle_new<'ix>(ix: &'ix Index<'ix>) -> Found<Func<'ix>> {
   const ALLOCATIONS: usize = 3;
   const LONGEST: usize = 0x400;
   let source = ix.source(SOURCE);
   let mut near = source.callers().into_iter().collect::<Vec<Func<'ix>>>();
   near.extend(source);
   near.sort_unstable_by_key(|func| func.start);
   near.dedup_by_key(|func| func.start);
   near.retain(|func| func.size() <= LONGEST);
   let with_helpers = |func: &Func<'_>| {
      let mut targets = allocation_targets(ix, func);
      let mut helpers = func.calls();
      helpers.sort_unstable();
      helpers.dedup();
      for start in helpers {
         if let Some(helper) = ix
            .function(start)
            .filter(|helper| helper.start == start && helper.size() <= LONGEST)
            && super::header::takes_nothing(ix, start)
         {
            targets.extend(allocation_targets(ix, &helper));
         }
      }
      most_often(targets)
   };
   let (own, rest): (Vec<Func<'ix>>, Vec<Func<'ix>>) = near
      .into_iter()
      .partition(|func| allocations(ix, func) == ALLOCATIONS);
   let found = if own.is_empty() {
      rest
         .into_iter()
         .filter(|func| with_helpers(func) == ALLOCATIONS)
         .collect::<Vec<Func<'ix>>>()
   } else {
      own
   };
   crate::one("selection handle constructor", &found)
}

/// How many times `func` calls one allocator with an immediate size and
/// alignment 8: the handle allocates its two `Rc`s and a box.
pub(super) fn allocations(ix: &Index<'_>, func: &Func<'_>) -> usize {
   most_often(allocation_targets(ix, func))
}

/// The allocator each of `func`'s allocations with an immediate size and
/// alignment 8 calls.
fn allocation_targets(ix: &Index<'_>, func: &Func<'_>) -> Vec<usize> {
   let (Some(size), Some(align)) = (ix.isa.arg(0), ix.isa.arg(1)) else {
      return Vec::new();
   };
   let mut targets = Vec::new();
   flow::walk(ix.isa, &func.steps(), |_, step, regs| {
      if let Op::Call(target) = step.op
         && matches!(regs[usize::from(size)], Val::Imm(1..))
         && regs[usize::from(align)] == Val::Imm(8)
      {
         targets.push(target);
      }
   });
   targets
}

/// How many times the most frequent of `targets` appears.
fn most_often(mut targets: Vec<usize>) -> usize {
   targets.sort_unstable();
   targets
      .chunk_by(|a, b| a == b)
      .map(<[usize]>::len)
      .max()
      .unwrap_or(0)
}

/// Whether `func` clones the `Rc`s its second argument points at, itself or
/// through a call taking them first or, from 101321, second.
fn clones_pair(ix: &Index<'_>, func: &Func<'_>) -> bool {
   let (Some(pair), Some(first)) = (ix.isa.arg(1), ix.isa.arg(0)) else {
      return false;
   };
   let steps = func.steps();
   let pairs = holders(ix.isa, &steps, pair);
   clones_from(ix, &steps, &pairs)
      || steps.iter().zip(&pairs).any(|(step, mask)| {
         let Op::Call(target) = step.op else {
            return false;
         };
         [first, pair].into_iter().any(|reg| {
            mask & 1 << reg != 0
               && ix.func(target).is_ok_and(|callee| {
                  let steps = callee.steps();
                  clones_from(ix, &steps, &holders(ix.isa, &steps, reg))
               })
         })
      })
}

/// Whether `steps` load both words of what the `pairs` registers point at
/// and bump the count each points at.
fn clones_from(ix: &Index<'_>, steps: &[Step], pairs: &[u32]) -> bool {
   const REACH: usize = 4;
   let cloned = |word: isize| {
      steps
         .iter()
         .zip(pairs)
         .enumerate()
         .any(|(at, (step, mask))| {
            let Op::Load {
               reg,
               base,
               offset,
               size: 8,
            } = step.op
            else {
               return false;
            };
            offset == word
               && mask & 1 << base != 0
               && steps[at + 1..steps.len().min(at + 1 + REACH)]
                  .iter()
                  .take_while(|next| next.writes & 1 << reg == 0)
                  .any(|next| bumps(ix, next, reg))
         })
   };
   cloned(0) && cloned(8)
}

/// `inc qword ptr [reg]`.
fn bumps(ix: &Index<'_>, step: &Step, reg: Reg) -> bool {
   ix.image
      .read(step.at, usize::from(step.len))
      .map(|code| Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode())
      .is_some_and(|insn| {
         insn.mnemonic() == Mnemonic::Inc
            && insn.op0_kind() == OpKind::Memory
            && insn.memory_size().size() == 8
            && insn.memory_index() == Register::None
            && insn.memory_displacement64() == 0
            && insn.memory_base().is_gpr64()
            && usize::from(reg) == insn.memory_base().number()
      })
}

/// Whether `func` passes a `Location` in `components/selectable.rs` as a
/// third argument, the scope converting its child.
fn calls_with_location(ix: &Index<'_>, func: &Func<'_>) -> bool {
   let Some(reg) = ix.isa.arg(2) else {
      return false;
   };
   let mut found = false;
   flow::walk(ix.isa, &func.steps(), |_, step, regs| {
      if matches!(step.op, Op::Call(_))
         && let Val::Addr(at) = regs[usize::from(reg)]
         && let Some(location) = ix.location_at(at)
      {
         found |= ix
            .str_of(location.file)
            .replace('\\', "/")
            .ends_with(SOURCE);
      }
   });
   found
}

/// What a store into the scope puts there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
   Key,
   Zero,
   /// A word of the handle, cloned into the frame by a call.
   Handle,
   Imm(u64),
   /// Part of a value a call wrote into the frame, like the converted child.
   Called,
   Other,
}

/// A store the scope constructor makes into its own frame.
#[derive(Clone, Copy)]
struct FrameStore {
   at:    isize,
   size:  usize,
   field: Field,
}

/// A field of the scope, as the constructor fills it.
#[derive(Clone, Copy)]
struct ScopeField {
   at:   usize,
   size: usize,
   kind: Field,
}

/// What a store into the scope writes.
#[derive(Clone, Copy)]
enum Source {
   /// A register last loaded from this frame slot.
   Frame(isize),
   Field(Field),
}

#[derive(Clone, Copy)]
struct ScopeStore {
   at:     usize,
   size:   usize,
   source: Source,
}

/// The handle's words a call clones into the frame, as 101321 does through
/// `fn(out, &handle)`.
fn cloned_handle(ix: &Index<'_>, step: &Step, out: Val) -> Vec<FrameStore> {
   let (Op::Call(target), Val::Stack(at), Some(dest)) = (step.op, out, ix.isa.arg(0)) else {
      return Vec::new();
   };
   let Ok(clone) = ix.func(target) else {
      return Vec::new();
   };
   (0..write_extent(ix, &clone, dest) / 8)
      .map(|word| {
         FrameStore {
            at:    at + (8 * word).cast_signed(),
            size:  8,
            field: Field::Handle,
         }
      })
      .collect()
}

/// What `insn` stores: the key when a register among `keys` holds it.
fn stored(insn: &iced_x86::Instruction, keys: u32) -> Field {
   match insn.op1_kind() {
      OpKind::Register => {
         let reg = insn.op1_register().full_register();
         if reg.is_gpr64() && keys & 1 << reg.number() != 0 {
            Field::Key
         } else {
            Field::Other
         }
      },
      _ if insn.immediate(1) == 0 && matches!(insn.mnemonic(), Mnemonic::Mov | Mnemonic::And) => {
         Field::Zero
      },
      OpKind::Immediate8to64 | OpKind::Immediate32to64 if insn.mnemonic() == Mnemonic::Mov => {
         Field::Imm(insn.immediate(1))
      },
      _ => Field::Other,
   }
}

/// The scope's head as macOS copies it out of the frame, with a `rep movsb`
/// into the scope.
fn copied_head(insn: &iced_x86::Instruction, regs: &[Val]) -> Option<ScopeStore> {
   const RCX: usize = 1;
   const RSI: usize = 6;
   if insn.mnemonic() != Mnemonic::Movsb || !insn.has_rep_prefix() {
      return None;
   }
   let (Val::Stack(from), Val::Imm(size)) = (regs[RSI], regs[RCX]) else {
      return None;
   };
   Some(ScopeStore {
      at:     0,
      size:   usize::try_from(size).ok()?,
      source: Source::Frame(from),
   })
}

/// The registers holding a word loaded from the handle before each step. From
/// 101557 the scope constructor clones the handle inline, loading its words
/// into registers it stores into the frame.
fn handle_words(steps: &[Step], handles: &[u32]) -> Vec<u32> {
   let mut words = 0_u32;
   steps
      .iter()
      .zip(handles)
      .map(|(step, &held)| {
         let before = words;
         words &= !step.writes;
         if let Op::Load { reg, base, .. } = step.op
            && held & 1 << base != 0
         {
            words |= 1 << reg;
         }
         before
      })
      .collect()
}

/// What the scope constructor stores in its frame and into the scope.
#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_possible_wrap,
   reason = "register numbers and displacements are bounded by the encoding"
)]
fn scope_stores(
   ix: &Index<'_>,
   scope_new: &Func<'_>,
) -> Found<(Vec<FrameStore>, Vec<ScopeStore>)> {
   const RDI: Reg = 7;
   let (out, handle, key) = (arg(ix, 0)?, arg(ix, 1)?, arg(ix, 2)?);
   let steps = scope_new.steps();
   let (outs, handles, keys) = (
      holders(ix.isa, &steps, out),
      holders(ix.isa, &steps, handle),
      holders(ix.isa, &steps, key),
   );
   let words_held = handle_words(&steps, &handles);
   let (mut frame, mut stores) = (Vec::new(), Vec::new());
   // The frame slot each register last loaded.
   let mut loaded = Vec::<(Register, isize)>::new();
   let mut factory = InstructionInfoFactory::new();
   flow::walk(ix.isa, &steps, |index, step, regs| {
      let Some(code) = ix.image.read(step.at, usize::from(step.len)) else {
         return;
      };
      let insn = Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode();
      let base = insn.memory_base();
      let slot = (base.is_gpr64() && insn.memory_index() == Register::None)
         .then(|| regs[base.number()])
         .and_then(|val| {
            match val {
               Val::Stack(at) => Some(at + insn.memory_displacement64() as i64 as isize),
               _ => None,
            }
         });
      let into_scope = base.is_gpr64()
         && insn.memory_index() == Register::None
         && outs[index] & 1 << base.number() != 0;
      let moves = matches!(
         insn.mnemonic(),
         Mnemonic::Mov | Mnemonic::Movups | Mnemonic::Movaps | Mnemonic::Movdqu
      );
      let writes = matches!(
         factory.info(&insn).op0_access(),
         OpAccess::Write | OpAccess::ReadWrite | OpAccess::CondWrite
      );
      let written = (writes && insn.op0_kind() == OpKind::Register)
         .then(|| insn.op0_register().full_register());
      let calls = matches!(step.op, Op::Call(_));
      if handles[index] & 1 << handle != 0 {
         frame.extend(cloned_handle(ix, step, regs[usize::from(out)]));
      }
      loaded.retain(|&(reg, _)| {
         if reg.is_gpr64() {
            step.writes & 1 << reg.number() == 0
         } else {
            !calls && written != Some(reg)
         }
      });
      if outs[index] & 1 << RDI != 0
         && let Some(head) = copied_head(&insn, regs)
      {
         stores.push(head);
         return;
      }
      if insn.op_count() != 2 || insn.op0_kind() != OpKind::Memory || !writes {
         if moves
            && insn.op1_kind() == OpKind::Memory
            && let (Some(reg), Some(at)) = (written, slot)
         {
            loaded.push((reg, at));
         }
         return;
      }
      let size = insn.memory_size().size();
      let field = match stored(&insn, keys[index]) {
         Field::Other
            if insn.op1_kind() == OpKind::Register
               && insn.op1_register().is_gpr64()
               && words_held[index] & 1 << insn.op1_register().number() != 0 =>
         {
            Field::Handle
         },
         field => field,
      };
      if into_scope && let Ok(at) = usize::try_from(insn.memory_displacement64() as i64) {
         let copied = (moves && insn.op1_kind() == OpKind::Register)
            .then(|| {
               let reg = insn.op1_register().full_register();
               loaded
                  .iter()
                  .rev()
                  .find(|(held, _)| *held == reg)
                  .map(|&(_, at)| at)
            })
            .flatten();
         let source = copied.map_or(Source::Field(field), Source::Frame);
         stores.push(ScopeStore { at, size, source });
      } else if let Some(at) = slot {
         frame.push(FrameStore { at, size, field });
      }
   });
   stores.sort_unstable_by_key(|store| store.at);
   Ok((frame, stores))
}

/// The fields the scope constructor writes, read through the frame copy it
/// builds the scope in: the child it converts, the key, the handle's words,
/// and the tag it zeroes or, from 101321, sets.
fn scope_layout(ix: &Index<'_>, scope_new: &Func<'_>, shape: Handle) -> Found<ScopeLayout> {
   let (frame, stores) = scope_stores(ix, scope_new)?;
   let mut end = 0;
   let mut fields = Vec::<ScopeField>::new();
   for &ScopeStore { at, size, source } in &stores {
      if at != end {
         return Err(format!("selection scope stores leave a gap at {end:#x}"));
      }
      end = at + size;
      let from = match source {
         Source::Frame(from) => from,
         Source::Field(kind) => {
            fields.push(ScopeField { at, size, kind });
            continue;
         },
      };
      let inner = frame
         .iter()
         .filter(|store| {
            store.at >= from && store.at + store.size.cast_signed() <= from + size.cast_signed()
         })
         .map(|store| {
            ScopeField {
               at:   at + (store.at - from).cast_unsigned(),
               size: store.size,
               kind: store.field,
            }
         })
         .collect::<Vec<_>>();
      if inner.is_empty() {
         fields.push(ScopeField {
            at,
            size,
            kind: Field::Called,
         });
         continue;
      }
      fields.extend(inner);
   }
   let of = |kind: Field, size: usize| {
      fields
         .iter()
         .filter(|field| field.kind == kind && (size == 0 || field.size == size))
         .map(|field| field.at)
         .collect::<Vec<_>>()
   };
   let fail = || {
      format!(
         "selection scope fields: {:x?}",
         fields
            .iter()
            .map(|field| (field.at, field.size))
            .collect::<Vec<_>>()
      )
   };
   let [key] = of(Field::Key, 0)[..] else {
      return Err(fail());
   };
   let (words, tag) = handle_fields(&fields, shape).ok_or_else(fail)?;
   let handle = *words.first().ok_or_else(fail)?;
   let child = *of(Field::Called, 0).first().ok_or_else(fail)?;
   let called = fields.iter().filter(|field| field.kind == Field::Called);
   let joined = called
      .clone()
      .zip(called.clone().skip(1))
      .all(|(field, next)| field.at + field.size == next.at);
   // `region` writes a whole `AnyElement` at `child`.
   let span = called.map(|field| field.size).sum::<usize>();
   let contiguous = words
      .iter()
      .enumerate()
      .all(|(word, &at)| at == handle + 8 * word);
   if !joined
      || span != layout::ANY_ELEMENT
      || of(Field::Key, 8) != [key]
      || words.len() != shape.words()
      || !contiguous
   {
      return Err(fail());
   }
   Ok(ScopeLayout {
      size: end,
      child,
      handle,
      key,
      tag,
   })
}

/// The handle's words in the scope, and the tag 101321 sets ahead of them.
/// Up to 100825 the constructor clones the pair itself, so its words are the
/// only other stores.
fn handle_fields(fields: &[ScopeField], shape: Handle) -> Option<(Vec<usize>, Option<Tag>)> {
   let of = |kind: Field| {
      fields
         .iter()
         .filter(|field| field.kind == kind && field.size == 8)
         .map(|field| field.at)
         .collect::<Vec<_>>()
   };
   let others = fields
      .iter()
      .filter(|field| field.kind == Field::Other)
      .count();
   match shape {
      Handle::Pair => (others == 2).then(|| (of(Field::Other), None)),
      Handle::Triple => {
         let set = fields
            .iter()
            .filter_map(|field| {
               match field.kind {
                  Field::Imm(value) if field.size == 8 => Some(Tag { at: field.at, value }),
                  _ => None,
               }
            })
            .collect::<Vec<_>>();
         let [tag] = set[..] else {
            return None;
         };
         (others == 0).then(|| (of(Field::Handle), Some(tag)))
      },
   }
}

/// The call each caller of a scope constructor makes next with the scope it
/// built as third argument, and which names itself `"scope"`.
fn region_new<'ix>(ix: &'ix Index<'ix>, scope_news: &[Func<'ix>]) -> Found<Func<'ix>> {
   let (out, scope) = (arg(ix, 0)?, arg(ix, 2)?);
   let mut found = Vec::new();
   for (scope_new, parent) in scope_news
      .iter()
      .flat_map(|scope_new| scope_new.callers().into_iter().map(move |parent| (scope_new, parent)))
   {
      let mut built = Vec::new();
      flow::walk(ix.isa, &parent.steps(), |_, step, regs| {
         let Op::Call(target) = step.op else {
            return;
         };
         if target == scope_new.start {
            if let Val::Stack(at) = regs[usize::from(out)] {
               built.push(at);
            }
         } else if let Val::Stack(at) = regs[usize::from(scope)]
            && built.contains(&at)
         {
            found.push(target);
         }
      });
   }
   found.sort_unstable();
   found.dedup();
   let named = found
      .into_iter()
      .filter_map(|start| ix.func(start).ok())
      .filter(|func| {
         func.loads().into_iter().any(|target| {
            ix.image
               .read(target, REGION_NAME.len())
               .is_some_and(|bytes| bytes == REGION_NAME)
         })
      })
      .collect::<Vec<Func<'ix>>>();
   crate::one("selection region constructor", &named)
}

/// The region builder methods macOS x64 calls from 101557 between the
/// region's constructor and its `into_any_element`.
const REGION_SETTERS: usize = 2;

/// The region's `into_any_element`: the first call each caller of the region
/// constructor makes after it, past its builder methods, a single call that
/// reads a whole region from its second argument.
fn region_into_any(ix: &Index<'_>, region_new: &Func<'_>, region_size: usize) -> Found<usize> {
   let source = arg(ix, 1)?;
   let mut found = region_new
      .callers()
      .iter()
      .filter_map(|parent| {
         parent
            .steps()
            .iter()
            .filter_map(|step| {
               match step.op {
                  Op::Call(target) => Some(target),
                  _ => None,
               }
            })
            .skip_while(|&target| target != region_new.start)
            .skip(1)
            .take(REGION_SETTERS + 1)
            .find(|&start| {
               ix.func(start).is_ok_and(|func| {
                  func.size() <= SHORT
                     && func.calls().len() == 1
                     && copies(ix, &func, source) == region_size
               })
            })
      })
      .collect::<Vec<usize>>();
   found.sort_unstable();
   found.dedup();
   crate::one("selection region into_any_element", &found)
}

/// How many bytes `func` copies from what `entry` points at: its reads'
/// extent, or the count of a `rep movsb` from it.
fn copies(ix: &Index<'_>, func: &Func<'_>, entry: Reg) -> usize {
   const RCX: Reg = 1;
   let mut count = None;
   flow::walk(ix.isa, &func.steps(), |_, step, regs| {
      let movsb = ix
         .image
         .read(step.at, usize::from(step.len))
         .map(|code| Decoder::with_ip(64, code, step.at as u64, DecoderOptions::NONE).decode())
         .is_some_and(|insn| insn.mnemonic() == Mnemonic::Movsb && insn.has_rep_prefix());
      if movsb && let Val::Imm(bytes) = regs[usize::from(RCX)] {
         count = usize::try_from(bytes).ok();
      }
   });
   count.unwrap_or_else(|| read_extent(ix, func, entry))
}
