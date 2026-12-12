//! Rewrites Rust's UI batches to splice phoenix's nodes in, and takes view
//! events on them out of Java's dispatches.

use std::{
   collections::{
      HashMap,
      HashSet,
   },
   sync::OnceLock,
};

use memchr::memmem;
use phoenix_ui_mobile::{
   ChildEdit,
   Op,
   Prop,
   Props,
   ViewKind,
   decode,
   encode,
   get_prop,
   motion::Worklet,
   prop,
   resolve_word_patches,
   templates,
};
use phoenix_wire::{
   DispatchEvent,
   Value,
   decode_dispatch,
   without_frames,
};

use crate::{
   bridge::Action,
   settings::{
      Entry,
      ICON_PLUGIN,
      Job,
      Navigator,
      Press,
      Rows,
      Screen,
      Settings,
      TITLE,
      WORKER,
      rows::{
         button_row,
         section,
      },
      settings,
      theme,
   },
};

const LOGOUT_ROW: &str = "settings.row.logout";

static SWITCH_WORKLETS: OnceLock<(Worklet, Worklet)> = OnceLock::new();

pub(super) fn switch_worklets() -> (&'static Worklet, &'static Worklet) {
   SWITCH_WORKLETS.get().map_or_else(
      || {
         let layouts = templates();
         (&layouts.track_worklet, &layouts.knob_worklet)
      },
      |(track, knob)| (track, knob),
   )
}

/// The slot table is stable, but the descriptor after it changed on 358202.
/// Take both complete programs from one of Phoenix's switches. Binding them
/// replaces only its slot numbers and leaves its native descriptor intact.
fn observe_switch(
   creates: &HashMap<i32, (&ViewKind, &Props)>,
   parents: &HashMap<i32, i32>,
) -> Option<(Worklet, Worklet)> {
   let layouts = templates();
   let observed = |props: &Props, reference: &Worklet| {
      let Value::Words(words) = get_prop(props, prop!("worklet"))? else {
         return None;
      };
      let program = Worklet::try_from(words.clone()).ok()?;
      program.same_channels(reference).then_some(program)
   };
   creates.iter().find_map(|(&id, &(kind, knob_props))| {
      if id >= super::FIRST_ID || *kind != ViewKind::View {
         return None;
      }
      let knob = observed(knob_props, &layouts.knob_worklet)?;
      let track_id = parents.get(&id)?;
      let (_, track_props) = creates.get(track_id)?;
      let track = observed(track_props, &layouts.track_worklet)?;
      std::iter::successors(Some(track_id), |id| parents.get(id))
         .take(8)
         .any(|id| {
            creates
               .get(id)
               .and_then(|(_, p)| get_prop(p, Prop::ROLE))
               .and_then(Value::as_str)
               == Some("switch")
         })
         .then_some((track, knob))
   })
}

/// Splices phoenix's nodes into a Rust-to-Java UI batch.
pub fn rewrite_ops(batch: &[u8]) -> Action {
   // Most batches carry neither the Settings list nor a navigator, so they
   // pass without being decoded.
   let learn_switch = SWITCH_WORKLETS.get().is_none() && memmem::find(batch, b"switch").is_some();
   let relevant = learn_switch
      || settings().screen.is_some()
      || memmem::find(batch, LOGOUT_ROW.as_bytes()).is_some()
      || memmem::find(batch, ViewKind::Navigator.as_str().as_bytes()).is_some();
   if !relevant {
      return Action::Pass;
   }
   let mut ops = match decode(batch) {
      Ok(ops) => ops,
      Err(err) => {
         log::warn!("settings: undecodable batch: {err}");
         return Action::Pass;
      },
   };
   if learn_switch && !resolve_word_patches(&mut ops) {
      return Action::Pass;
   }
   let theme_changed = theme::observe(&ops);
   if theme_changed
      && settings().screen.is_some()
      && let Some(worker) = WORKER.get()
   {
      let _ = worker.send(Job::ThemeChanged);
   }
   settings()
      .rewrite(ops, learn_switch)
      .map_or(Action::Pass, |ops| Action::Replace(encode(&ops)))
}

/// Takes view events on phoenix's nodes out of a Java-to-Rust dispatch.
pub fn filter_dispatch(frame: &[u8]) -> Action {
   let Ok(items) = decode_dispatch(frame) else {
      return Action::Pass;
   };
   let mut taken = Vec::new();
   let mut jobs = Vec::new();
   {
      let state = settings();
      let Some(screen) = &state.screen else {
         return Action::Pass;
      };
      for item in &items {
         let DispatchEvent::View {
            node,
            event,
            payload,
         } = &item.event
         else {
            continue;
         };
         let job = if *event == Prop::NAVIGATE.key()
            && !screen.stack.is_empty()
            && Some(*node) == screen.navigator_id()
         {
            let index = payload
               .field(Prop::INDEX.key())
               .and_then(Value::as_i32)
               .and_then(|index| usize::try_from(index).ok());
            Some(Job::NavigateTo(
               index.unwrap_or_else(|| state.page_index().saturating_sub(1)),
            ))
         } else if let Some(field) = state.field(*node) {
            if *event == Prop::CHANGE_TEXT.key() {
               text_of(payload).map(|text| Job::Draft(field, text))
            } else {
               (*event == Prop::SUBMIT.key()).then_some(Job::Submit(field))
            }
         } else if let Some(&press) = state.handlers.get(node) {
            if press == Press::Measure {
               let width = payload.field(prop!("width").key()).and_then(|width| {
                  match width {
                     Value::F64(width) => Some(*width),
                     Value::I32(width) => Some(f64::from(*width)),
                     _ => None,
                  }
               });
               (*event == prop!("layout").key() && width.is_some_and(super::cards::measured))
                  .then_some(Job::Refresh)
            } else {
               (*event == Prop::PRESS.key()).then_some(Job::Press(press))
            }
         } else {
            continue;
         };
         taken.push(item.offset);
         jobs.extend(job);
      }
   }

   if let Some(worker) = WORKER.get() {
      for job in jobs {
         if worker.send(job).is_err() {
            log::warn!("settings: the worker stopped");
            break;
         }
      }
   }
   match (taken.len(), frame.first()) {
      (0, _) => Action::Pass,
      (count, _) if count == items.len() => Action::Drop,
      (_, Some(4)) => Action::Replace(without_frames(frame, &taken)),
      _ => Action::Drop,
   }
}

/// A `changeText` payload is the text itself or an object holding it.
fn text_of(payload: &Value) -> Option<String> {
   match payload {
      Value::Str(text) => Some(text.clone()),
      Value::Obj(_) => {
         [Prop::TEXT, Prop::VALUE]
            .into_iter()
            .find_map(|prop| payload.field(prop.key())?.as_str().map(str::to_owned))
      },
      _ => {
         log::warn!("settings: unexpected changeText payload {payload:?}");
         None
      },
   }
}

impl Settings {
   pub(super) fn entry_ops(&mut self) -> (Entry, Vec<Op>) {
      let row = button_row(TITLE, ICON_PLUGIN, Some(Press::OpenMain), true);
      let mut section = section("", vec![row]);
      let mut ops = Vec::new();
      let root = self.build(&mut section, None, &mut ops);
      (
         Entry {
            root,
            ids: section.ids(),
         },
         ops,
      )
   }

   fn rewrite(&mut self, ops: Vec<Op>, learn_switch: bool) -> Option<Vec<Op>> {
      let mut creates = HashMap::new();
      let mut parents = HashMap::new();
      for op in &ops {
         match op {
            Op::Create { id, kind, props } => {
               if *kind == ViewKind::Navigator {
                  self.navigators.insert(*id);
               }
               creates.insert(*id, (kind, props));
            },
            Op::Children { id, ids } => {
               for kid in ids {
                  parents.insert(*kid, *id);
               }
            },
            _ => {},
         }
      }
      if learn_switch && let Some(pair) = observe_switch(&creates, &parents) {
         let _ = SWITCH_WORKLETS.set(pair);
         if self
            .screen
            .as_ref()
            .is_some_and(|screen| !screen.stack.is_empty())
         {
            super::refresh();
         }
      }
      self.find_screen(&creates, &parents);
      self.screen.as_ref()?;
      let stacks = creates
         .iter()
         .filter(|(_, (kind, _))| **kind == ViewKind::Stack)
         .map(|(id, _)| *id)
         .collect::<HashSet<i32>>();
      drop(creates);

      let mut changed = false;
      let mut out = Vec::with_capacity(ops.len());
      let mut rest = ops.into_iter();
      while let Some(op) = rest.next() {
         let screen = self.screen.as_ref().expect("checked above");
         let (list, navigator) = (screen.list, screen.navigator_id());
         match op {
            Op::Children { id, ids } if id == list => {
               let search = ids.first().copied().filter(|first| stacks.contains(first));
               self.list_changed(ids, search, &mut out);
               changed = true;
            },
            Op::ChildEdits { id, edits } if id == list && screen.rows.is_some() => {
               let rows = screen.rows.as_ref().expect("checked by the guard");
               let ids = apply_edits(&rows.rust, &edits);
               let search = rows.search;
               self.list_changed(ids, search, &mut out);
               changed = true;
            },
            Op::Children { id, ids } if Some(id) == navigator => {
               let original = Op::Children {
                  id,
                  ids: ids.clone(),
               };
               changed |= self.navigator_changed(original, ids, &mut out);
            },
            Op::ChildEdits { id, edits }
               if Some(id) == navigator && screen.rust_pages().is_some() =>
            {
               let ids = apply_edits(screen.rust_pages().unwrap_or_default(), &edits);
               changed |= self.navigator_changed(Op::ChildEdits { id, edits }, ids, &mut out);
            },
            Op::Delete { mut ids }
               if ids.contains(&list)
                  || navigator.is_some_and(|navigator| ids.contains(&navigator)) =>
            {
               // Java's delete does not recurse, so phoenix's nodes are listed
               // here.
               let screen = self.screen.take().expect("checked above");
               if !screen.stack.is_empty() {
                  phoenix_runtime::offer_pending_restart();
               }
               let ours = screen
                  .rows
                  .into_iter()
                  .flat_map(|rows| rows.entry.ids)
                  .chain(screen.stack.into_iter().flat_map(|page| page.ids))
                  .collect::<Vec<i32>>();
               self.forget(&ours);
               ids.extend(ours);
               out.push(Op::Delete { ids });
               out.extend(rest.by_ref());
               changed = true;
            },
            other => out.push(other),
         }
      }
      changed.then_some(out)
   }

   fn find_screen(
      &mut self,
      creates: &HashMap<i32, (&ViewKind, &Props)>,
      parents: &HashMap<i32, i32>,
   ) {
      for (id, (_, props)) in creates {
         let is_logout = props.iter().any(|(key, value)| {
            *key == Prop::ACCESSIBILITY_ID
               && matches!(value, Value::Str(found) if found == LOGOUT_ROW)
         });
         if !is_logout {
            continue;
         }
         let Some(list) = parents
            .get(id)
            .and_then(|row| parents.get(row))
            .and_then(|group| parents.get(group))
            .copied()
         else {
            continue;
         };
         if self
            .screen
            .as_ref()
            .is_some_and(|screen| screen.list == list)
         {
            continue;
         }

         let presented = |node: &i32| {
            creates.get(node).is_some_and(|(_, props)| {
               props
                  .iter()
                  .any(|(key, _)| *key == Prop::PRESENTATION || *key == Prop::UIKIT_PUSH)
            })
         };
         let mut navigator = None;
         let mut cursor = Some(list);
         while let Some(node) = cursor {
            if self.navigators.contains(&node) {
               navigator = Some(node);
               break;
            }
            if presented(&node) {
               navigator = parents.get(&node).copied();
               break;
            }
            cursor = parents.get(&node).copied();
         }
         let header = creates
            .values()
            .find(|(_, props)| props.iter().any(|(key, _)| *key == Prop::STACK_HEADER))
            .map(|(_, props)| (*props).clone());
         self.screen = Some(Screen {
            list,
            rows: None,
            navigator: navigator.map(|id| {
               Navigator {
                  id,
                  rust_pages: None,
               }
            }),
            header,
            stack: Vec::new(),
         });
      }
   }

   fn list_changed(&mut self, ids: Vec<i32>, search: Option<i32>, out: &mut Vec<Op>) {
      let Some(known) = self.screen.as_mut().map(|screen| screen.rows.take()) else {
         return;
      };
      let mut rows = known.unwrap_or_else(|| {
         let (entry, ops) = self.entry_ops();
         out.extend(ops);
         Rows {
            rust: Vec::new(),
            search: None,
            entry,
         }
      });
      if rows.search.is_none() {
         rows.search = search;
      }
      let at = usize::from(rows.search.is_some() && ids.first() == rows.search.as_ref());
      let mut with_entry = ids.clone();
      with_entry.insert(at, rows.entry.root);
      rows.rust = ids;
      let Some(screen) = &mut self.screen else {
         return;
      };
      screen.rows = Some(rows);
      out.push(Op::Children {
         id:  screen.list,
         ids: with_entry,
      });
   }

   /// Records Rust's pages on the navigator. While phoenix has pages open,
   /// they stay on top of Rust's.
   fn navigator_changed(&mut self, original: Op, ids: Vec<i32>, out: &mut Vec<Op>) -> bool {
      let Some(screen) = &mut self.screen else {
         out.push(original);
         return false;
      };
      let Some(navigator) = &mut screen.navigator else {
         out.push(original);
         return false;
      };
      if screen.stack.is_empty() {
         let first = navigator.rust_pages.is_none();
         navigator.rust_pages = Some(ids);
         out.push(original);
         #[cfg(target_os = "android")]
         if first && crate::discord_update::take_open_page() {
            super::open_discord_update();
         }
         #[cfg(not(target_os = "android"))]
         let _ = first;
         return false;
      }
      let mut all = ids.clone();
      all.extend(screen.stack.iter().map(|page| page.root));
      navigator.rust_pages = Some(ids);
      out.push(Op::Children {
         id:  navigator.id,
         ids: all,
      });
      true
   }
}

fn apply_edits(old: &[i32], edits: &[ChildEdit]) -> Vec<i32> {
   let mut out = Vec::new();
   let mut cursor = 0;
   for edit in edits {
      let keep = usize::try_from(edit.keep).unwrap_or(0);
      let del = usize::try_from(edit.del).unwrap_or(0);
      out.extend(old.iter().skip(cursor).take(keep));
      cursor += keep + del;
      out.extend(&edit.ins);
   }
   out.extend(old.iter().skip(cursor));
   out
}
