//! Double taps on message rows for wasm plugins. The gesture a plugin picks
//! runs as its row in the long-press sheet, which opens hidden.

use std::{
   sync::{
      Mutex,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::Gesture;
use phoenix_ui_mobile::{
   Prop,
   prop,
};
use phoenix_wire::{
   Key,
   Value,
};

use crate::patches::{
   events,
   nodes::{
      self,
      NodeInfo,
      NodeMatch,
   },
   props::{
      self,
      PatchTarget,
   },
};

/// The event hook and node watcher id, past any the JS side hands out.
pub const ID: u64 = u64::MAX;
const OWNER: &str = "wasm";
const SHEET: &str = "message.actions.root";
/// How long the hidden sheet waits for its row to be pressed.
const WINDOW: Duration = Duration::from_secs(2);

static ON: AtomicBool = AtomicBool::new(false);
static LIST_PATCH: Mutex<Option<u64>> = Mutex::new(None);
static PENDING: Mutex<Option<(Gesture, Instant)>> = Mutex::new(None);

pub fn set(on: bool) {
   ON.store(on, Ordering::Release);
   let old = LIST_PATCH.lock().unwrap_or_else(PoisonError::into_inner).take();
   if let Some(old) = old {
      props::remove_prop_patch(old);
      events::remove_event_hook(ID);
      nodes::remove_node_watcher(ID);
   }
   if !on {
      return;
   }
   let patch = props::add_prop_patch(
      OWNER.to_owned(),
      NodeMatch::Prefix("message.content:".to_owned()),
      PatchTarget::List,
      Vec::new(),
      vec!["rowDoubleTap".to_owned()],
      false,
      None,
   );
   *LIST_PATCH.lock().unwrap_or_else(PoisonError::into_inner) = Some(patch);
   events::add_event_hook(ID, OWNER.to_owned(), prop!("rowDoubleTap").key(), true);
   nodes::add_node_watcher(ID, OWNER.to_owned(), NodeMatch::Exact(SHEET.to_owned()));
}

/// Whether a wasm plugin took a double tap on row list `node`, opening the
/// row's sheet hidden for [`sheet_opened`] to press.
pub fn tapped(node: i32, event: Key, payload: &Value, message: &str) -> bool {
   if !ON.load(Ordering::Acquire) || event != prop!("rowDoubleTap").key() {
      return false;
   }
   let Some(gesture) = phoenix_runtime::wasm_double_tap(message, None) else {
      return false;
   };
   *PENDING.lock().unwrap_or_else(PoisonError::into_inner) = Some((gesture, Instant::now()));
   props::add_prop_patch(
      OWNER.to_owned(),
      NodeMatch::Exact(SHEET.to_owned()),
      PatchTarget::Sheet,
      vec![
         (prop!("hidden"), Value::Bool(true)),
         (prop!("opacity"), Value::F64(0.0)),
         (prop!("scrimOpacity"), Value::F64(0.0)),
      ],
      Vec::new(),
      true,
      Some(WINDOW),
   );
   events::dispatch_event(node, prop!("rowLongPress").key(), payload)
}

/// Presses the pending gesture's row in the sheet that just opened, or
/// dismisses the sheet when it has no such row.
pub fn sheet_opened(info: &NodeInfo) {
   let pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner).take();
   let Some((gesture, _)) = pending.filter(|(_, at)| at.elapsed() < WINDOW) else {
      return;
   };
   let row = match gesture {
      Gesture::Reply => "message.actions.reply",
      Gesture::Edit => "message.actions.edit",
   };
   let empty = Value::Obj(Vec::new());
   if let Some(button) = nodes::find_down(info.id, &NodeMatch::Exact(row.to_owned()), 8) {
      events::dispatch_event(button, Prop::PRESS.key(), &empty);
   } else if let Some(sheet) = info.sheet {
      events::dispatch_event(sheet, prop!("dismiss").key(), &empty);
   }
}
