//! Draws [`crate::markup::Prepared`] like a Discord message: text runs in
//! their markdown styles, mentions and timestamps as pills, custom emojis as
//! pictures from Discord's CDN, and quotes and code blocks as boxes.
//!
//! GPUI lays out each run as its own element, so styled text is split into
//! words in a wrapping row, and a line of plain text stays one element that
//! wraps on its own. A style this build's `StyleRefinement` lacks is drawn
//! plain.

use std::{
   ffi::c_void,
   mem::MaybeUninit,
   ptr,
};

use phoenix_runtime::markup::{
   Block,
   Emoji,
   Item,
   Line,
   LineKind,
   Span,
   Style as Marks,
};

use super::{
   Builder,
   CURSOR_POINTING_HAND,
   RawAnyElement,
   RawDiv,
   RcFnVtbl,
   SharedString,
   Style,
   argb_to_hsla,
   gpui_px,
};
use crate::markup::{
   Palette,
   Prepared,
};

const MONO_FONT: &str = "gg sans mono";
const FLEX_WRAP: u8 = 1;
const ALIGN_CENTER: u8 = 4;
const WHITE_SPACE_NOWRAP: u8 = 1;
/// `FontStyle::Italic`.
const ITALIC: u8 = 1;
const BOLD: f32 = 700.0;
const MEDIUM: f32 = 500.0;

/// Discord's message text, in pixels.
const TEXT_PX: f32 = 16.0;
const LINE_PX: f32 = 22.0;
/// Emojis in a line of text, and alone in a message.
const EMOJI_PX: f32 = 22.0;
const JUMBO_PX: f32 = 48.0;
/// Markup under a message, like an older version of it, is drawn this much
/// smaller than the message itself so the two read apart.
const UNDER: f32 = 0.875;

/// How one run of text is drawn.
#[derive(Clone, Copy)]
struct Look {
   px:        f32,
   line:      f32,
   color:     [f32; 4],
   weight:    Option<f32>,
   /// Italic, underline, strikethrough and monospace, from the markdown.
   marks:     Marks,
}

impl Look {
   const fn base(color: [f32; 4]) -> Self {
      Self {
         px: TEXT_PX,
         line: LINE_PX,
         color,
         weight: None,
         marks: Marks::NONE,
      }
   }

   /// `self` in a span's markdown.
   fn marked(mut self, marks: Marks, palette: &Palette) -> Self {
      if marks.has(Marks::BOLD) {
         self.weight = Some(BOLD);
      }
      self.marks = self.marks.with(marks);
      if marks.has(Marks::LINK) {
         self.color = palette.link;
      }
      if marks.has(Marks::CODE) {
         self.px *= 0.875;
      }
      self
   }

   /// Styles `s` with sizes encoded by `size`.
   fn apply(&self, s: &Style, size: impl Fn(f32) -> u64) {
      s.length(s.at.font_size, size(self.px));
      s.length(s.at.line_height, size(self.line));
      s.hsla(s.at.text_color, self.color);
      if let (Some(field), Some(weight)) = (s.at.font_weight, self.weight) {
         s.float(field, weight);
      }
      if self.marks.has(Marks::ITALIC)
         && let Some(field) = s.at.font_style
      {
         s.set(field, ITALIC);
      }
      if self.marks.has(Marks::UNDERLINE)
         && let Some(line) = s.at.underline
      {
         s.text_line(line, 1.0);
      }
      if self.marks.has(Marks::STRIKE)
         && let Some(line) = s.at.strikethrough
      {
         s.text_line(line, 1.0);
      }
      if self.marks.has(Marks::CODE) {
         s.shared_string(s.at.font_family, SharedString::from_static(MONO_FONT));
      }
   }
}

struct Painter<'a> {
   b:       &'a Builder,
   palette: Palette,
   message: u64,
   base:    [f32; 4],
}

/// `prepared` as a column of lines, its text in `color` (or Discord's muted
/// text) where markdown sets no other.
pub(super) fn draw(
   b: &Builder,
   prepared: &Prepared,
   message: u64,
   color: Option<u32>,
) -> RawDiv {
   let palette = crate::markup::palette();
   let painter = Painter {
      b,
      palette,
      message,
      base: color.map_or(palette.muted, argb_to_hsla),
   };
   let mut column = b.v_stack(2.0);
   let mut quote: Option<RawDiv> = None;
   let jumbo = prepared.markup.jumbo;
   for (at, block) in prepared.markup.blocks.iter().enumerate() {
      let (drawn, quoted) = match block {
         Block::Line(line) => (painter.line(prepared, line, at, jumbo), line.quote),
         Block::Code { text, quote } => (painter.code_block(text), *quote),
      };
      let Some(drawn) = drawn else {
         continue;
      };
      if quoted {
         let bar = quote.take().unwrap_or_else(|| painter.quote_bar());
         quote = Some(b.push_div(bar, drawn));
         continue;
      }
      if let Some(bar) = quote.take() {
         column = b.push_div(column, bar);
      }
      column = b.push_div(column, drawn);
   }
   if let Some(bar) = quote {
      column = b.push_div(column, bar);
   }
   column
}

impl Painter<'_> {
   /// `px` of message-sized markup encoded at the size it is drawn under a
   /// message.
   fn size(&self, px: f32) -> u64 {
      (self.b.size)(px * UNDER)
   }

   fn quote_bar(&self) -> RawDiv {
      let mut bar = self.b.v_stack(2.0);
      let quote = self.palette.quote;
      self.b.style_div(&mut bar, |s| {
         s.length(s.at.border_widths[3], gpui_px(4.0));
         s.hsla(s.at.border_color, quote);
         s.length(s.at.padding[3], gpui_px(12.0));
      });
      bar
   }

   fn code_block(&self, text: &str) -> Option<RawDiv> {
      let b = self.b;
      let mut block = b.v_stack(0.0);
      let palette = self.palette;
      b.style_div(&mut block, |s| {
         s.solid_background(palette.code_bg);
         s.lengths(&s.at.border_widths, gpui_px(1.0));
         s.hsla(s.at.border_color, palette.border);
         s.lengths(&s.at.corner_radii, gpui_px(4.0));
         s.lengths(&s.at.padding, gpui_px(8.0));
      });
      let look = Look {
         px: 14.0,
         line: 18.0,
         marks: Marks::CODE,
         ..Look::base(palette.text)
      };
      for line in text.lines() {
         let shown = if line.is_empty() { " " } else { line };
         block = b.push_div(block, self.text(shown, &look, false)?);
      }
      Some(block)
   }

   fn line(&self, prepared: &Prepared, line: &Line, at: usize, jumbo: bool) -> Option<RawDiv> {
      let b = self.b;
      let mut look = Look::base(self.base);
      match line.kind {
         LineKind::Heading(level) => {
            look.px = match level {
               1 => 24.0,
               2 => 20.0,
               _ => 16.0,
            };
            look.line = look.px * 1.375;
            look.weight = Some(BOLD);
         },
         LineKind::Subtext => {
            look.px = 13.0;
            look.line = 18.0;
            look.color = self.palette.muted;
         },
         LineKind::Text => {},
      }
      if line.spans.is_empty() {
         return self.text(" ", &look, false);
      }
      // A line of one plain run wraps inside one element.
      if line.bullet == 0
         && let [
            Span {
               item: Item::Text(text),
               style,
            },
         ] = &line.spans[..]
         && style.is_plain()
      {
         return self.text(text, &look, true);
      }
      let mut row = b.raw_div();
      b.style_div(&mut row, |s| {
         s.set(s.at.display, 1);
         s.set(s.at.flex_wrap, FLEX_WRAP);
         s.set(s.at.align_items, ALIGN_CENTER);
      });
      if line.bullet > 0 {
         let indent = f32::from(line.bullet - 1) * 20.0;
         if let Some(mut marker) = self.text("\u{2022}\u{a0}\u{a0}", &look, false) {
            b.style_div(&mut marker, |s| s.length(s.at.padding[3], gpui_px(indent + 4.0)));
            row = b.push_div(row, marker);
         }
      }
      for (n, span) in line.spans.iter().enumerate() {
         row = self.span(prepared, span, &look, jumbo, (at, n), row);
      }
      Some(row)
   }

   /// Adds `span` to `row`.
   fn span(
      &self,
      prepared: &Prepared,
      span: &Span,
      line_look: &Look,
      jumbo: bool,
      (line, n): (usize, usize),
      mut row: RawDiv,
   ) -> RawDiv {
      let b = self.b;
      let marks = span.style;
      let look = line_look.marked(marks, &self.palette);
      let spoiler = marks.has(Marks::SPOILER).then(|| {
         let key = crate::markup::spoiler_key(self.message, line, n);
         (key, crate::markup::revealed(key))
      });
      // Hidden spoilers keep their size, in a box of their color.
      let look = match spoiler {
         Some((_, false)) => {
            Look {
               color: [0.0; 4],
               ..look
            }
         },
         _ => look,
      };
      let mut pieces = Vec::new();
      match &span.item {
         Item::Text(text) if marks.has(Marks::CODE) => {
            if let Some(mut code) = self.text(text, &look, false) {
               let bg = self.palette.code_bg;
               b.style_div(&mut code, |s| {
                  s.solid_background(bg);
                  s.lengths(&s.at.corner_radii, gpui_px(4.0));
                  s.pad_xy(3.0, 0.0);
               });
               pieces.push(code);
            }
         },
         Item::Text(text) if spoiler.is_some() => pieces.extend(self.text(text, &look, false)),
         Item::Text(text) => {
            pieces.extend(words(text).filter_map(|word| self.text(word, &look, false)));
         },
         Item::Mention(mention) => {
            let label = prepared.names.label(*mention);
            let (fg, bg) = prepared.names.color(*mention).map_or(
               (self.palette.mention_fg, self.palette.mention_bg),
               |rgb| {
                  let hsla = argb_to_hsla(0xFF00_0000 | rgb);
                  (hsla, [hsla[0], hsla[1], hsla[2], 0.1])
               },
            );
            pieces.extend(self.pill(&label, &look, fg, bg, spoiler));
         },
         Item::Time { secs, style } => {
            let shown = crate::markup::clock().format(*secs, *style, crate::markup::now());
            let bg = self.palette.code_bg;
            pieces.extend(self.pill(&shown, &look, look.color, bg, spoiler));
         },
         Item::Command(name) => {
            let (fg, bg) = (self.palette.mention_fg, self.palette.mention_bg);
            pieces.extend(self.pill(&format!("/{name}"), &look, fg, bg, spoiler));
         },
         Item::Page(name) => {
            let (fg, bg) = (self.palette.mention_fg, self.palette.mention_bg);
            pieces.extend(self.pill(name, &look, fg, bg, spoiler));
         },
         Item::Emoji(emoji) => {
            let px = if jumbo { JUMBO_PX } else { EMOJI_PX };
            match emoji {
               Emoji::Custom { name, .. } => {
                  let shown = emoji
                     .url(if jumbo { 96 } else { 48 })
                     .filter(|_| !matches!(spoiler, Some((_, false))))
                     .and_then(|url| {
                        super::image_sized(&url, self.size(px), self.size(px), super::gpui_px(0.0))
                     });
                  match shown {
                     Some(mut image) => {
                        let mut holder = b.raw_div();
                        b.style_div(&mut holder, |s| {
                           s.float(s.at.flex_shrink, 0.0);
                           s.pad_xy(1.0, 0.0);
                        });
                        if b.push_any(&mut holder, &mut image) {
                           pieces.push(holder);
                        }
                     },
                     None => pieces.extend(self.text(&format!(":{name}:"), &look, false)),
                  }
               },
               Emoji::Unicode(text) => {
                  let big = Look {
                     px,
                     line: px.max(look.line),
                     ..look
                  };
                  pieces.extend(self.text(text, &big, false));
               },
            }
         },
      }
      for mut piece in pieces {
         if let Some((key, open)) = spoiler {
            self.spoiler_box(&mut piece, key, open);
         }
         row = b.push_div(row, piece);
      }
      row
   }

   /// Draws `piece` inside a spoiler: a box hiding it until pressed, then a
   /// faint one behind it.
   fn spoiler_box(&self, piece: &mut RawDiv, key: u64, open: bool) {
      static PRESS: RcFnVtbl = RcFnVtbl::zst(spoiler_press as *const c_void);
      let bg = if open {
         self.palette.spoiler_revealed
      } else {
         self.palette.spoiler_hidden
      };
      self.b.style_div(piece, |s| {
         s.solid_background(bg);
         s.lengths(&s.at.corner_radii, gpui_px(4.0));
         if !open {
            s.set(s.at.mouse_cursor, CURSOR_POINTING_HAND);
         }
      });
      if !open {
         let data = ptr::with_exposed_provenance_mut::<u8>(usize::try_from(key).unwrap_or(1));
         crate::modal::listen_mouse_down(piece, data, &PRESS);
      }
   }

   /// `label` in a rounded box like Discord's mentions.
   fn pill(
      &self,
      label: &str,
      look: &Look,
      fg: [f32; 4],
      bg: [f32; 4],
      spoiler: Option<(u64, bool)>,
   ) -> Option<RawDiv> {
      let hidden = matches!(spoiler, Some((_, false)));
      let look = Look {
         color: if hidden { [0.0; 4] } else { fg },
         weight: Some(look.weight.unwrap_or(MEDIUM).max(MEDIUM)),
         ..*look
      };
      let mut pill = self.text(label, &look, false)?;
      if !hidden {
         self.b.style_div(&mut pill, |s| {
            s.solid_background(bg);
            s.lengths(&s.at.corner_radii, gpui_px(3.0));
            s.pad_xy(2.0, 0.0);
         });
      }
      Some(pill)
   }

   /// `text` in `look` as a `Div`. Unless it may `wrap`, it keeps its width
   /// and stays on one line.
   fn text(&self, text: &str, look: &Look, wrap: bool) -> Option<RawDiv> {
      let b = self.b;
      let str_into_any = b.sym.str_into_any?;
      let mut div = b.raw_div();
      b.style_div(&mut div, |s| {
         look.apply(s, |px| self.size(px));
         if !wrap {
            s.float(s.at.flex_shrink, 0.0);
            s.set(s.at.white_space, WHITE_SPACE_NOWRAP);
         }
      });
      let mut ss = SharedString::from_str(text);
      // SAFETY: moves the `SharedString` into a 32-byte `AnyElement`.
      let mut any = unsafe {
         let mut out = MaybeUninit::<RawAnyElement>::uninit();
         str_into_any(out.as_mut_ptr(), &raw mut ss);
         out.assume_init()
      };
      b.push_any(&mut div, &mut any).then_some(div)
   }
}

/// `text` cut after each run of whitespace, so a wrapping row breaks between
/// words and keeps the spaces.
fn words(text: &str) -> impl Iterator<Item = &str> {
   let mut rest = text;
   std::iter::from_fn(move || {
      if rest.is_empty() {
         return None;
      }
      let word_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
      let end = rest[word_end..]
         .find(|c: char| !c.is_whitespace())
         .map_or(rest.len(), |gap| word_end + gap);
      let (word, after) = rest.split_at(end);
      rest = after;
      Some(word)
   })
}

/// Rust ABI like the `Fn::call` slot it fills, see `gpui::element_press`.
unsafe fn spoiler_press(
   data: *const u8,
   _event: *mut u8,
   phase: u8,
   hitbox: *const c_void,
   window: *const c_void,
   _app: *mut u8,
) {
   let _ = std::panic::catch_unwind(|| {
      if phase == crate::modal::PHASE_BUBBLE && crate::modal::hovered(hitbox, window) {
         crate::markup::reveal(data.addr() as u64);
         crate::accessories::redraw();
      }
   });
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn words_keep_their_spaces() {
      assert_eq!(words("a bc  d ").collect::<Vec<_>>(), ["a ", "bc  ", "d "]);
      assert_eq!(words("  lead").collect::<Vec<_>>(), ["  ", "lead"]);
      assert_eq!(words("").count(), 0);
   }
}
