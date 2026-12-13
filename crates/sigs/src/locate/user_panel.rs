//! The user area's panel stack, where `phoenix.ui.addUserPanel` draws.
//!
//! `discord-desktop/src/ui/user_panel.rs` renders the stack that holds the
//! voice, activity and account panels above the channel list's foot, a div it
//! names `user-panels` (labelled "User status and settings"). The runtime marks
//! that render and catches the name through its `Div::id` detour, which puts
//! the plugin panels first among the stack's children. The stack's background
//! is a later child that would paint over them, so the runtime also takes the
//! render's last call, which wraps the finished stack into the element it
//! returns, and moves them to just before the account row there.
//!
//! From 2.0.101321 the stack is built outside GPUI, and the render that hosts
//! it names its own div `user-panels-host`, which the runtime marks instead.

use crate::{
   Found,
   index::{
      Index,
      Isa,
      Op,
      Reg,
      Step,
      flow,
   },
};

/// The div id the render gives the div plugin panels join.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Anchor {
   /// `user-panels`, the panel stack itself.
   Stack,
   /// `user-panels-host`, the div around the stack.
   Host,
}

impl Anchor {
   #[must_use]
   pub const fn id(self) -> &'static [u8] {
      match self {
         Self::Stack => b"user-panels",
         Self::Host => b"user-panels-host",
      }
   }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct UserPanel {
   /// The render, which returns its element through the return slot and takes
   /// `&mut App` last.
   pub render:  usize,
   /// How many arguments the render takes, the return slot included.
   pub args:    usize,
   pub anchor:  Anchor,
   /// The render's call that wraps the finished stack `Div` into the returned
   /// element, which x86 builds redirect.
   pub wrap:    usize,
   /// What that call reaches, which arm64 builds hook and tell this call from
   /// the others by its return address.
   pub wrapper: usize,
}

/// The user panel render: the one function naming the `user-panels-host` div,
/// else the one naming the `user-panels` stack, with one caller (the user
/// panel view), so a shared helper is never taken.
pub fn user_panels(ix: &Index<'_>) -> Found<UserPanel> {
   let (render, anchor) = match ix.literal(Anchor::Host.id()).one("user panel host") {
      Ok(render) => (render, Anchor::Host),
      Err(_) => {
         (
            ix.literal(Anchor::Stack.id()).one("user panel render")?,
            Anchor::Stack,
         )
      },
   };
   let callers = render.callers();
   let count = callers.iter().count();
   if count != 1 {
      return Err(format!(
         "user panel render {render:?} has {count} callers, not 1"
      ));
   }
   let (wrap, target) = wrap_call(ix.isa, &render.flat_steps())
      .map_err(|err| format!("user panel render {render:?}: {err}"))?;
   let wrapper = render
      .through_outlined(target)
      .ok_or_else(|| format!("the wrap call at {wrap:#x} reaches no function"))?;
   // arm64 passes every argument in registers, where no stack read counts them.
   let args = crate::locate::stack_arity(ix, &render).unwrap_or(match anchor {
      Anchor::Stack => 5,
      Anchor::Host => 7,
   });
   if args > MOST_ARGS {
      return Err(format!(
         "user panel render {render:?} takes {args} arguments"
      ));
   }
   Ok(UserPanel {
      render: render.start,
      args,
      anchor,
      wrap,
      wrapper,
   })
}

/// The frame pointer Windows builds address the render's locals from, where
/// ELF builds use the stack pointer.
const RBP: Reg = 5;
/// How many steps into the render the prologue copies `sp`. Newer macOS
/// builds set up their frame 252 steps in, counting the stubs they outline.
const PROLOGUE: usize = 320;
/// A `call rel32` or `call [rip + slot]`, the calls `hook_call` redirects.
const CALL_LENS: [u8; 2] = [5, 6];
/// How many steps before the wrap call set up its arguments.
const SETUP: usize = 8;
/// The most arguments the runtime's detour forwards.
pub const MOST_ARGS: usize = 8;

/// The one call that takes the render's return slot and two of the render's
/// locals, the stack `Div` and the `Rc`, as its arguments, set up by the steps
/// just before it.
fn wrap_call(isa: Isa, steps: &[Step]) -> Result<(usize, usize), String> {
   let (Some(slot_reg), Some(div_reg), Some(rc_reg)) =
      (isa.slot(), isa.slot_arg(0), isa.slot_arg(1))
   else {
      return Err("no argument registers".to_owned());
   };
   // Windows arm64 frames over a page address their locals from a copy of
   // `sp` taken after `__chkstk`.
   let prologue = &steps[..steps.len().min(PROLOGUE)];
   let sp_copy = prologue.iter().find_map(|step| {
      match step.op {
         Op::Move { dst, src } if src == isa.sp() && isa == Isa::Aarch64 => Some(dst),
         _ => None,
      }
   });
   let frames = [
      Some(isa.sp()),
      sp_copy,
      (isa == (Isa::X86_64 { win64: true })).then_some(RBP),
   ];
   // Where the slot is in `slot_reg`, kept in a callee-saved register or
   // spilled to the frame and reloaded.
   let mut held = vec![false; steps.len()];
   let mut at = 0;
   flow::follow(isa, steps, slot_reg, |_, holds| {
      held[at] = holds(slot_reg);
      at += 1;
   });
   // The steps setting up the call at `at`: those after the previous call.
   let setup = |at: usize| {
      let from = at.saturating_sub(SETUP);
      let after = steps[from..at]
         .iter()
         .rposition(|step| matches!(step.op, Op::Call(_)))
         .map_or(from, |call| from + call + 1);
      &steps[after..at]
   };
   // What last wrote `reg` among `steps`.
   let last_write = |steps: &[Step], reg: Reg| {
      steps
         .iter()
         .rposition(|step| step.writes & 1 << reg != 0)
         .map(|at| (at, steps[at].op))
   };
   // Whether `reg` holds the address of one of the frame's locals, which
   // arm64 forms in two adds past 4 KB.
   let local = |steps: &[Step], reg: Reg| {
      let mut steps = steps;
      loop {
         match last_write(steps, reg) {
            Some((_, Op::Offset { base, .. })) if frames.contains(&Some(base)) => return true,
            Some((at, Op::Offset { base, .. })) if base == reg => steps = &steps[..at],
            _ => return false,
         }
      }
   };
   let sites = steps
      .iter()
      .enumerate()
      .filter(|&(at, call)| {
         let setup = setup(at);
         matches!(call.op, Op::Call(_))
            && (isa == Isa::Aarch64 || CALL_LENS.contains(&call.len))
            && held[at]
            && local(setup, div_reg)
            && local(setup, rc_reg)
      })
      .filter_map(|(_, call)| {
         match call.op {
            Op::Call(target) => Some((call.at, target)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   match sites[..] {
      [site] => Ok(site),
      _ => Err(format!("{} wrap calls, not 1", sites.len())),
   }
}
