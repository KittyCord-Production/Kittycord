//! `ui.decorate`: what wasm plugins draw beside Discord's messages, names,
//! channels and server tooltips, asked for per item by the platforms'
//! drawing workers.

use std::{
   sync::{
      Mutex,
      Weak,
      atomic::{
         AtomicU64,
         AtomicUsize,
         Ordering,
      },
   },
   time::Duration,
};

use wasmtime::component::Resource;

use crate::{
   Decoration,
   Glyph,
   Piece,
   Rendered,
   WasmDecorator,
   wasm::{
      Guest,
      bindings::sunbird::plugin::ui,
      lock,
      session::{
         LOCK_WAIT,
         Session,
      },
   },
};

struct Registration {
   decorator: WasmDecorator,
   session:   Weak<Session>,
   tag:       u32,
}

static REGISTRATIONS: Mutex<Vec<Registration>> = Mutex::new(Vec::new());
/// Registrations per [`Decoration`], read on Discord's render paths without
/// the lock.
static COUNTS: [AtomicUsize; 11] = [const { AtomicUsize::new(0) }; 11];

const fn slot(decoration: Decoration) -> usize {
   match decoration {
      Decoration::MessageContent => 0,
      Decoration::MessageHeader => 1,
      Decoration::MemberName => 2,
      Decoration::AuthorName => 3,
      Decoration::ChannelStart => 4,
      Decoration::ChannelEnd => 5,
      Decoration::ServerTooltip => 6,
      Decoration::ProfileSection => 7,
      Decoration::MessageContentMarkup => 8,
      Decoration::MessageText => 9,
      Decoration::DmHeader => 10,
   }
}

/// The places `ui.decorate` takes by name. Profile sections come through
/// `add-profile-section` instead.
#[must_use]
pub fn named(name: &str) -> Option<Decoration> {
   Some(match name {
      "message-content" => Decoration::MessageContent,
      "message-content-markup" => Decoration::MessageContentMarkup,
      "message-header" => Decoration::MessageHeader,
      "message-text" => Decoration::MessageText,
      "member-name" => Decoration::MemberName,
      "author-name" => Decoration::AuthorName,
      "channel-start" => Decoration::ChannelStart,
      "channel-end" => Decoration::ChannelEnd,
      "server-tooltip" => Decoration::ServerTooltip,
      "dm-header" => Decoration::DmHeader,
      _ => return None,
   })
}

/// A plugin's registration, which it takes down when dropped.
pub struct Decorator(WasmDecorator);

impl Drop for Decorator {
   fn drop(&mut self) {
      lock(&REGISTRATIONS).retain(|registration| registration.decorator.id != self.0.id);
      COUNTS[slot(self.0.decoration)].fetch_sub(1, Ordering::AcqRel);
      if let Some(platform) = crate::platform() {
         platform.decorator_removed(&self.0);
      }
   }
}

impl Guest {
   pub(crate) fn add_decorator(
      &mut self,
      tag: u32,
      decoration: Decoration,
      priority: i32,
      title: String,
   ) -> Result<Resource<Decorator>, ui::UiError> {
      static NEXT: AtomicU64 = AtomicU64::new(1);
      let id = NEXT.fetch_add(1, Ordering::Relaxed);
      let decorator = WasmDecorator {
         id,
         plugin: self.plugin.name.clone(),
         decoration,
         priority,
         title,
      };
      let resource = self
         .table
         .push(Decorator(decorator.clone()))
         .map_err(|_| ui::UiError::Failed)?;
      COUNTS[slot(decorator.decoration)].fetch_add(1, Ordering::AcqRel);
      lock(&REGISTRATIONS).push(Registration {
         decorator: decorator.clone(),
         session: self.session.clone(),
         tag,
      });
      if let Some(platform) = crate::platform() {
         platform.decorator_added(&decorator);
      }
      Ok(resource)
   }
}

impl ui::HostDecorator for Guest {
   fn invalidate(&mut self, decorator: Resource<Decorator>, id: Option<u64>) {
      if let Ok(decorator) = self.table.get(&decorator)
         && let Some(platform) = crate::platform()
      {
         platform.redecorate(&decorator.0, id);
      }
   }

   fn drop(&mut self, decorator: Resource<Decorator>) -> wasmtime::Result<()> {
      self.table.delete(decorator)?;
      Ok(())
   }
}

#[must_use]
pub fn active(decoration: Decoration) -> bool {
   COUNTS[slot(decoration)].load(Ordering::Acquire) > 0
}

/// What each plugin decorating at `decoration` draws for `id`, by priority.
#[must_use]
pub fn render(decoration: Decoration, id: u64) -> Vec<Rendered> {
   let mut drawn = decorators(decoration)
      .into_iter()
      .filter_map(|decorator| render_one(decorator, id))
      .collect::<Vec<_>>();
   drawn.sort_by_key(|rendered| rendered.priority);
   drawn
}

#[must_use]
pub fn render_now(decoration: Decoration, id: u64) -> Option<Vec<Rendered>> {
   let mut drawn = Vec::new();
   for decorator in decorators(decoration) {
      match ask(decorator, id, Duration::ZERO) {
         Asked::Busy => return None,
         Asked::Drew(rendered) => drawn.push(rendered),
         Asked::Nothing => {},
      }
   }
   drawn.sort_by_key(|rendered| rendered.priority);
   Some(drawn)
}

fn decorators(decoration: Decoration) -> Vec<u64> {
   lock(&REGISTRATIONS)
      .iter()
      .filter(|registration| registration.decorator.decoration == decoration)
      .map(|registration| registration.decorator.id)
      .collect()
}

/// What `decorator` draws for `id`, or `None` when it draws nothing or its
/// plugin is busy, stopped or trapped. Plugins may register or drop
/// decorators, so the lock goes before calling them.
#[must_use]
pub fn render_one(decorator: u64, id: u64) -> Option<Rendered> {
   match ask(decorator, id, LOCK_WAIT) {
      Asked::Drew(rendered) => Some(rendered),
      Asked::Busy | Asked::Nothing => None,
   }
}

enum Asked {
   Drew(Rendered),
   Nothing,
   Busy,
}

fn ask(decorator: u64, id: u64, wait: Duration) -> Asked {
   let Some((session, tag, priority)) = lock(&REGISTRATIONS)
      .iter()
      .find(|registration| registration.decorator.id == decorator)
      .map(|registration| {
         (
            registration.session.clone(),
            registration.tag,
            registration.decorator.priority,
         )
      })
   else {
      return Asked::Nothing;
   };
   let Some(session) = session.upgrade() else {
      return Asked::Nothing;
   };
   let Some(rendered) = session.blocking_within(wait, async |accessor, exports| {
      match exports.ui.as_ref() {
         Some(handler) => handler.call_render(accessor, tag, id).await,
         None => Ok(None),
      }
   }) else {
      return Asked::Busy;
   };
   let Some(rendered) = rendered else {
      return Asked::Nothing;
   };
   let pieces = rendered
      .pieces
      .into_iter()
      .map(|piece| {
         Piece {
            text:  piece.text,
            color: piece.color,
            icons: piece.icons.into_iter().map(Glyph::from).collect(),
         }
      })
      .filter(|piece| !piece.text.is_empty() || !piece.icons.is_empty())
      .collect::<Vec<_>>();
   if pieces.is_empty() && rendered.tint.is_none() {
      return Asked::Nothing;
   }
   Asked::Drew(Rendered {
      priority,
      pieces,
      tint: rendered.tint,
   })
}

impl From<ui::Glyph> for Glyph {
   fn from(glyph: ui::Glyph) -> Self {
      let (frames, frame_ms) = match glyph.art {
         ui::GlyphArt::Svg(svg) => (vec![svg], 100),
         ui::GlyphArt::Frames(frames) => (frames.svgs, frames.frame_ms),
      };
      Self {
         frames,
         frame_ms,
         color: glyph.color,
         uri: glyph.uri,
      }
   }
}
