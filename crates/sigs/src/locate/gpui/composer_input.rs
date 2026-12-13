//! The chat pane's rich-text entity and GPUI's borrowed-string edit.

use super::{
   Expr,
   Trace,
   current_view,
   render_window,
   trace,
   unique,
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
   },
};

const RICH: &[u8] = b"mana_gpui::components::rich_text::state::RichTextState";

fn steps(ix: &Index<'_>, f: &Func<'_>) -> Vec<Step> {
   if ix.isa == Isa::Aarch64 {
      f.flat_steps()
   } else {
      f.steps()
   }
}

/// Mach-O outlines the register saves before calling `Any::type_id` through
/// its vtable. The callee-saved arguments survive that call.
fn callback_steps(ix: &Index<'_>, f: &Func<'_>) -> Vec<Step> {
   let mut result = Vec::new();
   for step in steps(ix, f) {
      if ix.isa == Isa::Aarch64
         && let Op::Call(target) = step.op
         && let Ok(stub) = ix.func(target)
         && stub.size() <= 48
      {
         let body = stub.steps();
         if let Some((last, setup)) = body.split_last()
            && let Native::Arm64(phoenix_hook::arm64::Insn::Br { rn }) = last.native
            && setup
               .iter()
               .any(|s| matches!(s.op, Op::Load { reg, base: 2, offset: 24, size: 8 } if reg == rn))
         {
            result.extend_from_slice(setup);
         }
      }
      result.push(step);
   }
   result
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct ComposerInput {
   /// The primary editor's `Entity<RichTextState>` in `ChatPaneView`.
   pub editor: usize,
   /// Window's `Rc<Cell<bool>>` observing OS window activation.
   pub active: usize,
   pub insert: Insert,
   /// The render drawing the message box when the button row's render no
   /// longer does (2.0.101321), taking the same pane, channel, Window and
   /// Context.
   pub field:  Option<usize>,
}

/// How the runtime inserts text into the editor.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub enum Insert {
   /// `fn(&Entity<RichTextState>, &mut App, &String)`, which copies the
   /// String's bytes in.
   Borrowed(usize),
   /// `update(app, &entity, name, name_len, &mut closure, vtable)`, GPUI's
   /// entity update, with a callback that only inserts its closure's
   /// `&&str`. The closure is `[&&str, &Entity, &mut bool]`, the flag set
   /// once the callback ran. 2.0.101557 inlines every borrowed insert into
   /// its caller this way.
   Update {
      update:   usize,
      name:     usize,
      name_len: usize,
      vtable:   usize,
   },
}

/// The caret observes both focus within the editor and window activation.
/// Before logging the pair it reads the activation cell inline or goes
/// through the active-window test and its tracked getter. The observer gets
/// the Window either through its boxed closure (Linux, and macOS from build
/// 100825) or directly as its second argument, and the App either as its
/// fourth argument or behind the Context in its third (Windows 100825).
fn active_window(ix: &Index<'_>) -> Found<usize> {
   let log = b"caret focus state changed";
   let f = ix.literal(log).one("rich-text caret focus change")?;
   let steps = steps(ix, &f);
   let before = steps
      .iter()
      .position(|step| {
         matches!(step.op, Op::Addr { target, .. }
      if ix.image.read(target, log.len()) == Some(log))
      })
      .ok_or("caret focus log")?;
   let windows = [parameter(ix, 0).field(0, 8).field(0, 8), parameter(ix, 1)];
   let apps = [parameter(ix, 3), parameter(ix, 2).field(0, 8)];
   let mut offsets = Vec::new();
   let mut checks = Vec::new();
   let cell = |step: &crate::index::Step, regs: &Trace, window: &Expr| {
      let Op::Load {
         base,
         offset: 16,
         size: 1,
         ..
      } = step.op
      else {
         return None;
      };
      let Expr::Field(owner, field, 8) = regs.get(base) else {
         return None;
      };
      (*owner == *window)
         .then(|| usize::try_from(field).ok())
         .flatten()
   };
   trace(ix, &steps[..before], |step, regs| {
      for window in &windows {
         offsets.extend(cell(step, regs, window));
      }
      if let Op::Call(target) = step.op
         && windows.contains(&argument(ix, regs, 0))
         && apps.contains(&argument(ix, regs, 1))
      {
         checks.push(target);
      }
   });
   for check in checks {
      let f = ix.func(check)?;
      let Some(getter) = f.calls().first().and_then(|&g| ix.func(g).ok()) else {
         continue;
      };
      trace(ix, &getter.steps(), |step, regs| {
         offsets.extend(cell(step, regs, &parameter(ix, 0)));
      });
   }
   unique(offsets, "rich-text window activation cell")
}

/// Where Discord's rich-text editors keep their focus and entity, for telling
/// a focused message box from other inputs while a key is dispatched.
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct RichTextFocus {
   /// The caret's focus observer, which runs on every focus change of its
   /// editor.
   pub observer: usize,
   pub args:     ObserverArgs,
   /// Where [`Self::args`] keep the editor's entity id: the offset of the
   /// captures' `&WeakEntity<RichTextState>`, or of the Context's
   /// `WeakEntity`, whose entity id opens it as it opens an `Entity`.
   pub entity:   usize,
   /// `RichTextState`'s `FocusHandle`, which opens with its 8-byte `FocusId`.
   pub handle:   usize,
   /// `Window`'s focused `FocusId`, which reads 0 while nothing has focus.
   pub focused:  usize,
}

/// The observer's arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum ObserverArgs {
   /// GPUI's update callback with the observer inlined, `fn(&Captures, &mut
   /// RichTextState, _, &mut App)`, whose captures hold the window behind
   /// their first word.
   Captures,
   /// The observer itself, `fn(&mut RichTextState, &mut Window, &mut
   /// Context<RichTextState>)`, which Windows 100825 keeps out of two update
   /// callbacks.
   Context,
}

/// The caret observer clones its editor's `WeakEntity`, then tests
/// `FocusHandle::is_focused(&state.handle, window)`, which compares the
/// handle's id with the window's.
pub fn focus(ix: &Index<'_>) -> Found<RichTextFocus> {
   let observer = ix
      .literal(b"caret focus state changed")
      .one("rich-text caret focus change")?;
   let forms = [
      (
         ObserverArgs::Captures,
         parameter(ix, 1),
         parameter(ix, 0).field(0, 8).field(0, 8),
      ),
      (ObserverArgs::Context, parameter(ix, 0), parameter(ix, 1)),
   ];
   let mut clones = Vec::new();
   let mut tests = Vec::new();
   trace(ix, &steps(ix, &observer), |step, regs| {
      let Op::Call(target) = step.op else { return };
      let test = forms.iter().find_map(|(args, state, window)| {
         let Expr::Offset(base, handle) = argument(ix, regs, 0) else {
            return None;
         };
         (argument(ix, regs, 1) == *window && *base == *state)
            .then(|| Some((*args, usize::try_from(handle).ok()?, target)))
            .flatten()
      });
      if let Some(test) = test {
         tests.push(test);
      } else {
         clones.extend(captured_clone(ix, regs, target));
      }
   });
   let (args, handle, test) = unique(tests, "rich-text focus test")?;
   let (entity, clone, source) = match args {
      ObserverArgs::Captures => clones.first().copied().ok_or("rich-text weak entity clone")?,
      ObserverArgs::Context => context_entity(ix, &observer)?,
   };
   if !loads(ix, clone, source, 8) {
      return Err("the weak entity's id no longer opens it".into());
   }
   // arm64 2.0.101321 adds 0x4000 to the Window first, past ldr's reach.
   let window = parameter(ix, 1);
   let mut focused = None;
   trace(ix, &steps(ix, &ix.func(test)?), |step, regs| {
      if focused.is_none()
         && let Op::Load {
            base,
            offset,
            size: 4,
            ..
         } = step.op
      {
         let bias = match regs.get(base) {
            read if read == window => Some(0),
            Expr::Offset(read, bias) if *read == window => Some(bias),
            _ => None,
         };
         focused = bias.and_then(|bias| usize::try_from(bias.checked_add(offset)?).ok());
      }
   });
   Ok(RichTextFocus {
      observer: observer.start,
      args,
      entity,
      handle,
      focused: focused.ok_or("window focus read")?,
   })
}

/// A call to `target` cloning the `&WeakEntity` the captures in the first
/// parameter hold, as `(offset in the captures, target, the clone's source
/// argument)`. arm64 returns the clone through x8, so its source comes first.
fn captured_clone(ix: &Index<'_>, regs: &Trace, target: usize) -> Option<(usize, usize, usize)> {
   [0, 1].into_iter().find_map(|source| {
      let Expr::Field(captures, entity, 8) = argument(ix, regs, source) else {
         return None;
      };
      (*captures == parameter(ix, 0) && entity > 0)
         .then(|| Some((usize::try_from(entity).ok()?, target, usize::from(source))))
         .flatten()
   })
}

/// Where each update callback calling the observer `body` clones the
/// captured `WeakEntity` into the Context it passes, as `(offset in the
/// Context, clone, the clone's source argument)`.
fn context_entity(ix: &Index<'_>, body: &Func<'_>) -> Found<(usize, usize, usize)> {
   let mut found = Vec::new();
   for callback in body.callers().iter() {
      let mut clones = Vec::new();
      trace(ix, &steps(ix, callback), |step, regs| {
         let Op::Call(target) = step.op else { return };
         if target != body.start {
            if let Some((_, clone, source)) = captured_clone(ix, regs, target) {
               clones.push((regs.get(ix.isa.sret()), clone, source));
            }
            return;
         }
         let Expr::Stack(cx) = argument(ix, regs, 2) else {
            return;
         };
         found.extend(clones.iter().filter_map(|(into, clone, source)| {
            let Expr::Stack(into) = *into else { return None };
            Some((usize::try_from(into - cx).ok()?, *clone, *source))
         }));
      });
   }
   unique(found, "rich-text context entity")
}

/// Whether `func` reads the word at `offset` of its argument `source`, where
/// a `WeakEntity` clone finds the `Weak` it counts.
fn loads(ix: &Index<'_>, func: usize, source: usize, offset: isize) -> bool {
   let Ok(func) = ix.func(func) else {
      return false;
   };
   let mut found = false;
   trace(ix, &steps(ix, &func), |step, regs| {
      found |= matches!(step.op, Op::Load { base, offset: at, size: 8, .. }
         if at == offset && regs.get(base) == parameter(ix, source));
   });
   found
}

fn parameter(ix: &Index<'_>, n: usize) -> Expr {
   ix.isa.arg(n).map_or(Expr::Unknown, Expr::Arg)
}

fn argument(ix: &Index<'_>, regs: &Trace, n: u8) -> Expr {
   ix.isa.arg(usize::from(n)).map_or_else(
      || regs.load(regs.get(ix.isa.sp()), isize::from(n) * 8, 8),
      |arg| regs.get(arg),
   )
}

struct Update {
   editor:   Expr,
   app:      Expr,
   capture:  Expr,
   name:     usize,
   vtable:   usize,
   callback: usize,
   target:   usize,
}

/// GPUI takes an App, an entity, its type name, and a borrowed `FnMut`. The
/// capture contains the user closure, entity, and completion flag.
fn updates(ix: &Index<'_>, f: &Func<'_>, mut visit: impl FnMut(Update)) {
   trace(ix, &steps(ix, f), |step, regs| {
      let Op::Call(target) = step.op else { return };
      let Expr::Imm(name) = argument(ix, regs, 2) else {
         return;
      };
      let Expr::Imm(vtable) = argument(ix, regs, 5) else {
         return;
      };
      let (Ok(name), Ok(vtable)) = (usize::try_from(name), usize::try_from(vtable)) else {
         return;
      };
      let Some(table) = ix.image.read(vtable, 40) else {
         return;
      };
      if ix.image.read(name, RICH.len()) != Some(RICH)
         || argument(ix, regs, 3) != Expr::Imm(RICH.len() as u64)
         || table[8..16] != 24_u64.to_le_bytes()
         || table[16..24] != 8_u64.to_le_bytes()
      {
         return;
      }
      let Some(callback) = ix.image.read_usize(vtable + 32) else {
         return;
      };
      let closure = argument(ix, regs, 4);
      let editor = argument(ix, regs, 1);
      if regs.load(closure.clone(), 8, 8) != editor {
         return;
      }
      visit(Update {
         editor,
         app: argument(ix, regs, 0),
         capture: regs.load(regs.load(closure, 0, 8), 0, 8),
         name,
         vtable,
         callback,
         target,
      });
   });
}

/// The author-mention action formats the mention, then inserts that string
/// into the pane's editor with `RichTextState::insert_text(state, ptr, len,
/// cx)`.
fn mention(ix: &Index<'_>) -> Found<(usize, usize, usize)> {
   let f = ix.source("chat/author_mention.rs").one("mention author")?;
   let mut found = Vec::new();
   updates(ix, &f, |update| {
      let Expr::Offset(pane, offset) = update.editor else {
         return;
      };
      if *pane != parameter(ix, 0) || update.app != parameter(ix, 3).field(0, 8) {
         return;
      }
      let Ok(offset) = usize::try_from(offset) else {
         return;
      };
      let Ok(callback) = ix.func(update.callback) else {
         return;
      };
      trace(ix, &callback_steps(ix, &callback), |step, regs| {
         if let Op::Call(insert) = step.op
            && argument(ix, regs, 0) == parameter(ix, 1)
            && let cx @ Expr::Stack(_) = argument(ix, regs, 3)
            && regs.load(cx, 0, 8) == parameter(ix, 3)
         {
            found.push((offset, update.target, insert));
         }
      });
   });
   unique(found, "author mention editor update")
}

/// Whether `value` is the editor's address in a pane a register was reloaded
/// with from the frame. Windows arm64 2.0.101557 spills a pane argument on
/// each of two paths and reloads it into one register after they join,
/// which the trace cannot follow, so the reads after the clone decide.
fn spilled_pane(value: &Expr, editor: isize) -> bool {
   matches!(value, Expr::Offset(base, offset) if *offset == editor && matches!(**base, Expr::Arg(_)))
}

/// The editable branch clones the editor from the saved pane argument, then
/// reads that clone as a `RichTextState` entity. The mode switch above it can
/// be an indirect jump table. x86 builds spill the saved pane to a frame slot
/// past that switch and reload it just before taking the editor's address.
fn draws_editor(ix: &Index<'_>, render: &Func<'_>, editor: usize) -> bool {
   let (Some(pane), Some(slot)) = (ix.isa.slot_arg(0), ix.isa.slot()) else {
      return false;
   };
   let Ok(offset) = isize::try_from(editor) else {
      return false;
   };
   let body = steps(ix, render);
   let mut saved = Vec::new();
   let mut homes = Vec::new();
   trace(ix, &body[..body.len().min(95)], |step, regs| {
      if let Op::Move { dst, src } = step.op
         && regs.get(src) == Expr::Arg(pane)
         && ix.isa.caller_saved() & (1 << dst) == 0
      {
         saved.push(Expr::Arg(dst).offset(offset));
         homes.push(dst);
      }
   });
   let frame = |base: Reg| {
      base == ix.isa.sp()
         || match ix.isa {
            Isa::Aarch64 => base == 29,
            Isa::Thumb2 => false,
            #[cfg(desktop_locators)]
            Isa::X86_64 { .. } => base == 5,
         }
   };
   let slots = body
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Store {
               base,
               offset,
               size: 8,
               value: Value::Reg(reg),
            } if homes.contains(&reg) && frame(base) => Some((base, offset)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   body.iter().enumerate().any(|(at, step)| {
      if !matches!(step.op, Op::Offset { offset: n, .. } if n == offset)
         && !matches!(step.op, Op::Imm { value, .. } if value == editor as u64)
      {
         return false;
      }
      let reloaded = match step.op {
         Op::Offset { base: pane, .. } => {
            body[at.saturating_sub(3)..at]
               .iter()
               .rev()
               .find(|s| s.writes & (1 << pane) != 0)
               .and_then(|s| {
                  match s.op {
                     Op::Load {
                        reg,
                        base,
                        offset: slot,
                        size: 8,
                     } if reg == pane && slots.contains(&(base, slot)) => {
                        Some(Expr::Arg(pane).offset(offset))
                     },
                     _ => None,
                  }
               })
         },
         _ => None,
      };
      let window = &body[at..body.len().min(at + 20)];
      let mut clone = None;
      let mut cloned = false;
      let mut read = None;
      trace(ix, window, |s, regs| {
         if let Op::Call(target) = s.op {
            if let Some(out) = clone.take()
               && argument(ix, regs, 0) == out
            {
               read = Some(target);
            } else if saved.contains(&regs.get(pane))
               || reloaded.as_ref() == Some(&regs.get(pane))
               || spilled_pane(&regs.get(pane), offset)
            {
               clone = Some(regs.get(slot));
               cloned = true;
            }
         }
      });
      read
         .and_then(|target| ix.func(target).ok())
         .is_some_and(|get| names_rich(ix, &steps(ix, &get)))
         || cloned && reads_inline(ix, &body, window)
   })
}

/// Each update wrapper whose only capture is its third argument, a borrowed
/// String, and whose callback reads exactly its pointer and length for the
/// mention edit.
fn borrowed_inserts(ix: &Index<'_>, update_entity: usize, insert_text: usize) -> Found<Vec<usize>> {
   let mut wrappers = Vec::new();
   for site in ix.func(update_entity)?.flat_call_sites() {
      let Some(f) = ix.function(site) else { continue };
      if f.size() > 192 {
         continue;
      }
      let calls = steps(ix, &f)
         .into_iter()
         .take_while(|s| s.op != Op::Ret)
         .filter_map(|s| {
            if let Op::Call(t) = s.op {
               Some(t)
            } else {
               None
            }
         })
         .collect::<Vec<_>>();
      if calls != [update_entity] {
         continue;
      }
      updates(ix, &f, |update| {
         if update.editor != parameter(ix, 0)
            || update.app != parameter(ix, 1)
            || update.capture != parameter(ix, 2)
            || update.target != update_entity
         {
            return;
         }
         let Ok(callback) = ix.func(update.callback) else {
            return;
         };
         let string = parameter(ix, 0).field(0, 8).field(0, 8);
         trace(ix, &callback_steps(ix, &callback), |step, regs| {
            if step.op == Op::Call(insert_text)
               && argument(ix, regs, 0) == parameter(ix, 1)
               && argument(ix, regs, 1) == string.clone().field(8, 8)
               && argument(ix, regs, 2) == string.clone().field(16, 8)
            {
               wrappers.push(f.start);
            }
         });
      });
   }
   Ok(wrappers)
}

/// The update callbacks some caller of `update_entity` passes that insert
/// the `&str` behind their closure's first word and touch the editor's state
/// with no other call. They clone the entity from the closure's second word
/// and set the flag behind its third. The lowest vtable wins, since any of
/// them inserts the same way.
fn update_insert(ix: &Index<'_>, update_entity: usize, insert_text: usize) -> Found<Insert> {
   let closure = parameter(ix, 0);
   let text = closure.clone().field(0, 8);
   let mut found = Vec::new();
   for caller in ix.func(update_entity)?.callers().iter() {
      updates(ix, caller, |update| {
         if update.target != update_entity {
            return;
         }
         let Ok(callback) = ix.func(update.callback) else {
            return;
         };
         let (mut inserts, mut others, mut clones, mut flagged) = (0, 0, 0, false);
         trace(ix, &callback_steps(ix, &callback), |step, regs| {
            if let Op::Store {
               base,
               offset: 0,
               size: 1,
               value,
            } = step.op
               && regs.get(base) == closure.clone().field(16, 8)
               && match value {
                  Value::Imm(one) => one == 1,
                  Value::Reg(reg) => regs.get(reg) == Expr::Imm(1),
               }
            {
               flagged = true;
            }
            // The closure's `&str` is two words, read nowhere past them.
            match step.op {
               Op::Load { base, offset, .. } | Op::LoadPair { base, offset, .. }
                  if regs.get(base) == text && !matches!(offset, 0 | 8) =>
               {
                  others += 1;
               },
               _ => {},
            }
            let Op::Call(target) = step.op else { return };
            let args = [0, 1, 2].map(|n| argument(ix, regs, n));
            let state = parameter(ix, 1);
            // A panic's location leaves the state in its stale second register.
            let touches = |arg: &Expr| matches!(arg, Expr::Offset(base, _) if **base == state);
            if target == insert_text {
               let ours = args[0] == parameter(ix, 1)
                  && args[1] == text.clone().field(0, 8)
                  && args[2] == text.clone().field(8, 8);
               if ours {
                  inserts += 1;
               } else {
                  others += 1;
               }
            } else if args[0] == state || args.iter().any(touches) {
               others += 1;
            } else if args[..2].contains(&closure.clone().field(8, 8)) {
               // arm64 returns the clone through x8, so its source comes first.
               clones += 1;
            }
         });
         if inserts == 1 && others == 0 && clones == 1 && flagged {
            found.push((update.vtable, update.name));
         }
      });
   }
   let (vtable, name) = found
      .into_iter()
      .min()
      .ok_or("no update callback only inserts a borrowed str")?;
   Ok(Insert::Update {
      update: update_entity,
      name,
      name_len: RICH.len(),
      vtable,
   })
}

/// Whether `run` loads the `RichTextState` type name.
fn names_rich(ix: &Index<'_>, run: &[Step]) -> bool {
   run.iter().any(|s| {
      matches!(s.op, Op::Addr { target, .. }
      if ix.image.read(target, RICH.len()) == Some(RICH))
   })
}

/// Whether `window` branches to a panic naming `RichTextState`, where builds
/// that inline `Entity::read` look the editor's clone up in place.
fn reads_inline(ix: &Index<'_>, body: &[Step], window: &[Step]) -> bool {
   window.iter().any(|s| {
      let Op::Branch(to) = s.op else { return false };
      body
         .iter()
         .position(|s| s.at == to)
         .is_some_and(|from| names_rich(ix, &body[from..body.len().min(from + 4)]))
   })
}

/// The native update wrapper does all entity leasing and Context management,
/// or where builds inline it, the entity update it wraps.
pub fn locate(ix: &Index<'_>) -> Found<ComposerInput> {
   let (editor, update_entity, insert_text) = mention(ix)?;
   let view = current_view(ix)?;
   // The pane's channel comes after it only while the Window is the fourth.
   let draws = |render: &Func<'_>| {
      render_window(ix, render.start, view).is_ok_and(|slot| slot == 3)
         && draws_editor(ix, render, editor)
   };
   let bar = ix.func(crate::locate::composer::composer_buttons(ix)?)?;
   let field = if draws(&bar) {
      None
   } else {
      Some(ix.literal(b"composer-field").filter(draws).one("message box render")?.start)
   };
   let wrappers = borrowed_inserts(ix, update_entity, insert_text)?;
   let insert = if wrappers.is_empty() {
      update_insert(ix, update_entity, insert_text)?
   } else {
      Insert::Borrowed(unique(wrappers, "borrowed composer insert")?)
   };
   Ok(ComposerInput {
      editor,
      active: active_window(ix)?,
      insert,
      field,
   })
}
