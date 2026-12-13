//! macOS-only patch sites: the webview stacking hCaptcha needs and how the
//! updater relaunches the app.

use phoenix_hook::arm64::Insn;

use crate::{
   Found,
   index::{
      Index,
      Native,
      Op,
   },
   one,
};

/// The shell script Discord's updater runs to start Discord again once it has
/// quit: it waits for the old pid, opens the app bundle and removes the old
/// build.
pub const RELAUNCH_SCRIPT: &[u8] =
   br#"while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; /usr/bin/open -n "$1"; rm -rf "$2""#;

/// How Discord's updater starts the app again once it has quit.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum Relaunch {
   /// The address of [`RELAUNCH_SCRIPT`].
   Script(usize),
   /// The address of the error the updater and Restart log when the helper
   /// they spawn with `--phoenix-mac-relaunch` (2.0.101321 on) would wait on
   /// another process. After an update the helper is the new bundle's
   /// executable, signed by Discord, so the loader never runs in it.
   Helper(usize),
}

pub fn relaunch(ix: &Index<'_>) -> Found<Relaunch> {
   if let Ok(script) = one("relaunch script", &ix.text(RELAUNCH_SCRIPT)) {
      return Ok(Relaunch::Script(script));
   }
   one(
      "relaunch helper",
      &ix.text(b"the relaunch helper only waits for the process that starts it"),
   )
   .map(Relaunch::Helper)
}

/// What keeps webview pages under the window's frame.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PagesGate {
   /// `pages_under_frame`, a `bool` function.
   Func(usize),
   /// From 2.0.101557 its lazy static's byte, which each caller reads inline
   /// with `ldrb w{reg}, [..]; tbz w{reg}, #0, ...`.
   Loads(Vec<GateLoad>),
}

/// One inline read of the lazy gate's byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GateLoad {
   pub at:  usize,
   pub reg: u8,
}

/// `discord_desktop_platform::webview::pages_under_frame`.
///
/// Release builds ignore `LIBDISCORD_MAC_PAGES_OVER_FRAME`, so callers of the
/// helper that logs `"webview: ordered under the window's frame"` gate it with
/// `bl pages_under_frame; tbz w0, #0, ...`, or test its lazy static's byte.
pub fn pages_under_frame(ix: &Index<'_>) -> Found<PagesGate> {
   const LOOKBACK: usize = 8;

   let helper = ix
      .literal(b"webview: ordered under the window's frame")
      .one("webview under-frame helper")?;
   let mut funcs = Vec::new();
   let mut loads = Vec::new();
   let mut sites = 0;
   for site in ix.call_sites(helper.start) {
      let Some(steps) = ix.function(site).map(|caller| caller.steps()) else {
         continue;
      };
      let Some(call) = steps
         .iter()
         .position(|step| step.at == site && step.op == Op::Call(helper.start))
      else {
         continue;
      };
      sites += 1;
      let window = &steps[call.saturating_sub(LOOKBACK)..call];
      let gate = window.windows(2).rev().find_map(|pair| {
         let Op::Call(target) = pair[0].op else {
            return None;
         };
         let on_false = matches!(
            pair[1].native,
            Native::Arm64(
               Insn::Tbz {
                  rt: 0,
                  bit: 0,
                  nonzero: false,
                  ..
               } | Insn::Cbz {
                  rt: 0,
                  nonzero: false,
                  ..
               }
            )
         );
         (on_false && ix.func(target).is_ok()).then_some(target)
      });
      if let Some(gate) = gate {
         funcs.push(gate);
         continue;
      }
      loads.extend(
         window
            .windows(2)
            .rev()
            .find_map(|pair| lazy_load(ix, pair, site)),
      );
   }
   funcs.sort_unstable();
   funcs.dedup();
   if loads.is_empty() {
      return one("pages_under_frame", &funcs).map(PagesGate::Func);
   }
   let globals = loads
      .iter()
      .map(|&(_, global)| global)
      .collect::<std::collections::BTreeSet<_>>();
   if !funcs.is_empty() || loads.len() != sites || globals.len() != 1 {
      return Err(format!(
         "pages_under_frame: {funcs:x?} and lazy reads {loads:x?} gate {sites} calls"
      ));
   }
   Ok(PagesGate::Loads(
      loads.into_iter().map(|(load, _)| load).collect(),
   ))
}

/// `ldrb w{reg}, [global]; tbz w{reg}, #0, past` skipping the helper call at
/// `site`, as the read and the byte's address.
fn lazy_load(
   ix: &Index<'_>,
   pair: &[crate::index::Step],
   site: usize,
) -> Option<(GateLoad, usize)> {
   const LDRB: u32 = 0x3940_0000;
   let Op::Global {
      target,
      store: false,
   } = pair[0].op
   else {
      return None;
   };
   let word = u32::from_le_bytes(ix.image.read(pair[0].at, 4)?.try_into().ok()?);
   let reg = u8::try_from(word & 0x1F).ok()?;
   let Native::Arm64(Insn::Tbz {
      rt,
      bit: 0,
      nonzero: false,
      target: past,
   }) = pair[1].native
   else {
      return None;
   };
   (word & 0xFFC0_0000 == LDRB && usize::from(rt) == usize::from(reg) && past > site).then_some((
      GateLoad {
         at: pair[0].at,
         reg,
      },
      target,
   ))
}
