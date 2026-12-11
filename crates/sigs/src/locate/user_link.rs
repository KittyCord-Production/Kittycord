//! The mention click's check that its user is loaded, which turns a mention
//! of anyone Discord has not loaded into the "You don't have access to this
//! link" modal.

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
   },
   locate::CodePatch,
};

/// The modal's type name, which its opener loads.
const INACCESSIBLE: &[u8] = b"discord_desktop_workspace::nav::inaccessible_link::Inaccessible";
/// Where a Rust `dyn FnOnce` vtable keeps its call, after drop, size and align
/// and sometimes `call_mut`.
const CALL_SLOTS: [usize; 3] = [0x18, 0x20, 0x28];

/// The test of whether a clicked mention's user is loaded, patched so the
/// click always opens the user's profile popout. The popout fetches the
/// profile itself, one request per click.
///
/// The modal's opener takes whether the link is to a user, and its user
/// wrapper passes true. The closures calling that wrapper are deferred by the
/// mention click, which calls the check and branches to the deferral when it
/// returns false.
pub fn open_unloaded_users(ix: &Index<'_>) -> Found<CodePatch> {
   let is_user = ix.isa.arg(1).ok_or("no second argument register")?;
   let opens = ix.literal(INACCESSIBLE).callers();
   let wrappers = opens.callers().filter(|func| {
      let steps = func.steps();
      steps
         .iter()
         .any(|step| step.op == Op::Imm { reg: is_user, value: 1 })
         && steps.iter().any(|step| {
            matches!(step.op, Op::Jump(to) | Op::Call(to) if opens.iter().any(|open| open.start == to))
         })
   });
   let closures = wrappers.callers();
   let mut sites = closures
      .iter()
      .flat_map(|closure| ix.image.pointers_to(closure.start))
      .flat_map(|slot| CALL_SLOTS.map(|at| slot.wrapping_sub(at)))
      .flat_map(|vtable| ix.loaders(vtable..vtable + 1).iter().copied().collect::<Vec<_>>())
      .filter_map(|func| check_branch(ix, &func))
      .collect::<Vec<_>>();
   sites.sort_unstable();
   sites.dedup();
   let site = crate::one("unloaded user check", &sites)?;
   match ix.isa {
      // `or al, 1` clears the zero flag, so the `je` falls through to the popout.
      #[cfg(desktop_locators)]
      Isa::X86_64 { .. } => CodePatch::at(ix, site, &[0x0C, 0x01]),
      Isa::Aarch64 => CodePatch::at(ix, site, &0xD503_201F_u32.to_le_bytes()),
      Isa::Thumb2 => Err("Desktop Phoenix has no Thumb-2 build".into()),
   }
}

/// In a mention click, the test of a call's returned bool that skips to the
/// deferral on false: an x86 `test al, al` before a `je`, or an arm64 `cbz w0`
/// or `tbz w0, #0`, right after the call.
fn check_branch(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   func.steps().windows(3).find_map(|window| {
      let [call, test, branch] = window else {
         return None;
      };
      if !matches!(call.op, Op::Call(_)) {
         return None;
      }
      match ix.isa {
         #[cfg(desktop_locators)]
         Isa::X86_64 { .. } => {
            (ix.image.read(test.at, 2) == Some(&[0x84, 0xC0][..])
               && matches!(branch.native, Native::X86(iced_x86::Mnemonic::Je)))
            .then_some(test.at)
         },
         Isa::Aarch64 => {
            matches!(
               test.native,
               Native::Arm64(
                  Insn::Cbz {
                     rt: 0,
                     nonzero: false,
                     ..
                  } | Insn::Tbz {
                     rt: 0,
                     bit: 0,
                     nonzero: false,
                     ..
                  }
               )
            )
            .then_some(test.at)
         },
         Isa::Thumb2 => None,
      }
   })
}
