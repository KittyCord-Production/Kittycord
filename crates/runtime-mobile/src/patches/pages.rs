//! Full-screen plugin pages pushed onto Phoenix's active navigator.

use std::sync::atomic::Ordering;

use phoenix_ui_mobile::{
   Op,
   Prop,
   Props,
   ViewKind,
   get_prop,
   prop,
};
use phoenix_wire::Value;

use crate::{
   host::{
      self,
      Method,
   },
   js::page::page_closed,
   patches::{
      ACTIVE,
      tree,
      Before,
      Draft,
      Handler,
      Patches,
      Place,
      Slot,
      SlotKind,
      patches,
      worker::{
         Job,
         queue,
      },
   },
};

/// A button row on a plugin full-screen page.
pub struct PageButton {
   pub label:  String,
   pub icon:   Option<String>,
   pub danger: bool,
   pub index:  u32,
}

/// A section on a plugin full-screen page.
pub enum PageSection {
   Code {
      title:     Option<String>,
      text:      String,
      monospace: bool,
      highlight: bool,
   },
   Text {
      title: Option<String>,
      text:  String,
   },
   Buttons {
      title:   Option<String>,
      buttons: Vec<PageButton>,
   },
}

/// Pushes a full-screen page onto Phoenix's active navigator.
pub fn open_page(id: u32, title: String, sections: Vec<PageSection>) {
   ACTIVE.store(true, Ordering::Release);
   queue(Job::OpenPage {
      id,
      title,
      sections,
   });
}

/// Closes a plugin full-screen page pushed with [`open_page`].
pub fn close_page(id: u32) {
   queue(Job::ClosePage(id));
}

const PAGE_HEADER_SPACER: u32 = 0x4E1;
const PAGE_CONTENT: u32 = 0x4E4;
const PAGE_HEADER: u32 = 0x562;
const PAGE_BACK: u32 = 0x565;
const PAGE_TITLE: u32 = 0x56A;
const RADII: [Prop; 5] = [
   Prop::RADIUS,
   Prop::RADIUS_TOP_LEFT,
   Prop::RADIUS_TOP_RIGHT,
   Prop::RADIUS_BOTTOM_LEFT,
   Prop::RADIUS_BOTTOM_RIGHT,
];

impl Patches {
   /// The topmost plugin page pushed onto `navigator`, if any.
   pub fn top_page_on(&self, navigator: i32) -> Option<u32> {
      self.slots.iter().rev().find_map(|slot| {
         match slot.kind {
            SlotKind::Page(id) if slot.parent == navigator => Some(id),
            _ => None,
         }
      })
   }

   /// Pushes a full-screen native Phoenix page onto the active `Navigator`.
   pub fn open_page(&mut self, id: u32, title: &str, sections: Vec<PageSection>) -> Vec<Op> {
      let content = sections
         .into_iter()
         .map(|section| self.page_section(id, section))
         .collect();
      self.push_page(id, title, content).0
   }

   /// Pushes wasm page `id` with its tree drawn as `root`.
   pub fn open_tree(&mut self, id: u32, title: &str, root: Draft) -> Vec<Op> {
      let (ops, content) = self.push_page(id, title, vec![root]);
      if let Some((content, tree)) = content
         && let Some(root) = Placed::from_ops(&ops, tree)
      {
         self.trees.insert(id, Shown { content, root });
      }
      ops
   }

   /// Draws `root` in place of wasm page `id`'s tree, keeping the page open
   /// and every view whose kind did not change, so a text box keeps focus.
   pub fn replace_tree(&mut self, id: u32, root: Draft) -> Vec<Op> {
      let Some(shown) = self.trees.remove(&id) else {
         return Vec::new();
      };
      let Some(at) = self
         .slots
         .iter()
         .position(|slot| slot.kind == SlotKind::Page(id))
      else {
         return Vec::new();
      };
      let mut out = Vec::new();
      let mut dead = Vec::new();
      let was = shown.root.id;
      let root = self.reconcile(shown.root, root, None, &mut out, &mut dead);
      if root.id != was {
         out.push(Op::Children {
            id:  shown.content,
            ids: vec![root.id],
         });
      }
      self.forget_ids(&dead);
      let slot = &mut self.slots[at];
      slot.all.retain(|known| !dead.contains(known));
      let mut drawn = Vec::new();
      root.ids(&mut drawn);
      drawn.retain(|id| !slot.all.contains(id));
      slot.all.extend(drawn);
      if !dead.is_empty() {
         out.push(Op::Delete { ids: dead });
      }
      self.trees.insert(id, Shown {
         content: shown.content,
         root,
      });
      out
   }

   /// `draft` drawn over `old`: views of the same kind at the same place are
   /// updated in place, the rest made anew, and what is left goes to `dead`.
   /// A text box for another key is made anew, so its focus and typing in
   /// flight stay with the key they belong to.
   fn reconcile(
      &mut self,
      old: Placed,
      draft: Draft,
      inherited: Option<&Handler>,
      out: &mut Vec<Op>,
      dead: &mut Vec<i32>,
   ) -> Placed {
      let rekeyed = matches!(
         (self.handlers.get(&old.id), &draft.press),
         (Some(Handler::TreeInput { key: was, .. }), Some(Handler::TreeInput { key, .. }))
            if was != key
      );
      if old.kind != draft.kind || rekeyed {
         old.ids(dead);
         return self.place_view(draft, inherited, out);
      }
      let handler = draft.press.or_else(|| inherited.cloned());
      match &handler {
         Some(handler) => self.handlers.insert(old.id, handler.clone()),
         None => self.handlers.remove(&old.id),
      };
      let was_ids = old.kids.iter().map(|kid| kid.id).collect::<Vec<_>>();
      let mut leftover = old.kids.into_iter();
      let kids = draft
         .kids
         .into_iter()
         .map(|kid| {
            match leftover.next() {
               Some(was) => self.reconcile(was, kid, handler.as_ref(), out, dead),
               None => self.place_view(kid, handler.as_ref(), out),
            }
         })
         .collect::<Vec<_>>();
      for was in leftover {
         was.ids(dead);
      }
      let mut changed = draft
         .props
         .iter()
         .filter(|(key, value)| get_prop(&old.props, *key) != Some(value))
         .cloned()
         .collect::<Vec<_>>();
      changed.extend(
         old.props
            .iter()
            .filter(|(key, _)| get_prop(&draft.props, *key).is_none())
            .map(|(key, _)| (*key, Value::Null)),
      );
      if !changed.is_empty() {
         out.push(Op::Update {
            id:    old.id,
            props: changed,
         });
      }
      let ids = kids.iter().map(|kid| kid.id).collect::<Vec<_>>();
      if ids != was_ids {
         out.push(Op::Children { id: old.id, ids });
      }
      Placed {
         id: old.id,
         kind: draft.kind,
         props: draft.props,
         kids,
      }
   }

   /// `draft` made anew, with handlers bound and its ops in `out`.
   fn place_view(
      &mut self,
      draft: Draft,
      inherited: Option<&Handler>,
      out: &mut Vec<Op>,
   ) -> Placed {
      let handler = draft.press.or_else(|| inherited.cloned());
      let kids = draft
         .kids
         .into_iter()
         .map(|kid| self.place_view(kid, handler.as_ref(), out))
         .collect::<Vec<_>>();
      let id = self.next_id;
      self.next_id += 1;
      if let Some(handler) = handler {
         self.handlers.insert(id, handler);
      }
      out.push(Op::Create {
         id,
         kind: draft.kind.clone(),
         props: draft.props.clone(),
      });
      if !kids.is_empty() {
         out.push(Op::Children {
            id,
            ids: kids.iter().map(|kid| kid.id).collect(),
         });
      }
      Placed {
         id,
         kind: draft.kind,
         props: draft.props,
         kids,
      }
   }

   /// Pushes a page holding `content`, returning its ops and, when the
   /// content box was drawn, its id and the first content node's.
   fn push_page(
      &mut self,
      id: u32,
      title: &str,
      content: Vec<Draft>,
   ) -> (Vec<Op>, Option<(i32, i32)>) {
      let Some(navigator) = self.mirror.active_navigator() else {
         log::warn!("open_page: no active navigator");
         return (Vec::new(), None);
      };
      log::info!("open_page: pushing page {id} onto navigator {navigator}");
      let layouts = phoenix_ui_mobile::templates();
      let mut page = Draft::from_node(&layouts.page);
      page.set(Prop::PANE_TITLE, Some(Value::Str(title.to_owned())));
      if let Some(title_node) = page.find(PAGE_TITLE) {
         title_node.set(Prop::TEXT, Some(Value::Str(title.to_owned())));
      }
      let (header_padding, header_height) = self.mirror.stack_header().map_or(
         (Value::Rect([6.0, 44.0, 6.0, 0.0]), Value::F64(100.0)),
         |header| {
            let padding = get_prop(header, Prop::PADDING)
               .cloned()
               .unwrap_or(Value::Rect([6.0, 44.0, 6.0, 0.0]));
            let height = get_prop(header, Prop::HEIGHT)
               .cloned()
               .unwrap_or(Value::F64(100.0));
            (padding, height)
         },
      );
      if let Some(node) = page.find(PAGE_HEADER) {
         node.set(Prop::PADDING, Some(header_padding));
         node.set(Prop::HEIGHT, Some(header_height.clone()));
      }
      if let Some(node) = page.find(PAGE_HEADER_SPACER) {
         node.set(Prop::HEIGHT, Some(header_height));
      }
      if let Some(back) = page.find(PAGE_BACK) {
         back.set(
            Prop::ACCESSIBILITY_LABEL,
            Some(Value::Str("Back".to_owned())),
         );
         back.press = Some(Handler::PageBack(id));
      }

      if let Some(box_) = page.find(PAGE_CONTENT) {
         box_.kids = content;
      }

      let mut out = Vec::new();
      let mut all = Vec::new();
      let mut seen = Vec::new();
      let root = self.emit_seen(page, None, &mut out, &mut all, &mut seen);
      let content = seen
         .iter()
         .find(|(src, _)| *src == PAGE_CONTENT)
         .map(|&(_, box_)| box_)
         .and_then(|box_| {
            out.iter().find_map(|op| {
               match op {
                  Op::Children { id, ids } if *id == box_ => Some((box_, *ids.first()?)),
                  _ => None,
               }
            })
         });
      self.slots.push(Slot {
         kind: SlotKind::Page(id),
         anchor: navigator,
         parent: navigator,
         before: Before::End,
         place: Place::Screen,
         roots: vec![root],
         all,
      });
      let ids = self.merged(navigator);
      let index = i32::try_from(ids.len().saturating_sub(1)).unwrap_or(i32::MAX);
      out.push(Op::Children { id: navigator, ids });
      out.push(Op::Update {
         id:    navigator,
         props: vec![(Prop::INDEX, Value::I32(index))],
      });
      (out, content)
   }

   fn page_section(&self, id: u32, section: PageSection) -> Draft {
      let layouts = phoenix_ui_mobile::templates();
      let mut root = Draft::from_node(&layouts.section);
      let mut group = Draft::from_node(&layouts.group);
      let (heading, rows) = match section {
         PageSection::Buttons { title, buttons } => {
            let rows = buttons
               .into_iter()
               .map(|btn| self.page_button(id, btn))
               .collect::<Vec<_>>();
            (title, rows)
         },
         PageSection::Code {
            title,
            text,
            monospace,
            highlight,
         } => (title, vec![boxed(code(&text, monospace, highlight))]),
         PageSection::Text { title, text } => {
            let content = Draft {
               kind:  ViewKind::Text,
               props: vec![
                  (Prop::TEXT, Value::Str(text)),
                  (Prop::COLOR, Value::I64(0xFFF6_F6F7)),
                  (Prop::FONT_SIZE, Value::F64(14.0)),
                  (Prop::LINE_HEIGHT, Value::F64(20.0)),
                  (Prop::SELECTABLE, Value::Bool(true)),
               ],
               kids:  Vec::new(),
               press: None,
               src:   None,
            };
            (title, vec![boxed(content)])
         },
      };
      group.kids = rows
         .into_iter()
         .enumerate()
         .flat_map(|(index, row)| {
            let divider = (index > 0).then(|| Draft::from_node(&layouts.divider));
            divider.into_iter().chain([row])
         })
         .collect();
      if let Some(heading) = heading.filter(|h| !h.is_empty()) {
         let mut header = Draft::from_node(&layouts.header);
         header.set(Prop::TEXT, Some(Value::Str(heading)));
         root.kids.push(header);
      }
      root.kids.push(group);
      root
   }

   fn page_button(&self, id: u32, btn: PageButton) -> Draft {
      let mut row_root = Draft::from_node(&phoenix_ui_mobile::templates().button_row);
      for radius in RADII {
         row_root.set(radius, None);
      }
      row_root.set(
         Prop::ACCESSIBILITY_LABEL,
         Some(Value::Str(btn.label.clone())),
      );
      row_root.set(
         Prop::ACCESSIBILITY_ID,
         Some(Value::Str(format!("phoenix-page-{}", btn.label))),
      );
      row_root.press = Some(Handler::PageButton {
         page:  id,
         index: btn.index,
      });
      if let Some(row) = row_root.kids.first_mut() {
         let icon = self.templates.resolve_icon(btn.icon.as_deref()).to_owned();
         if let Some(img) = row.kids.first_mut() {
            img.set(Prop::URI, Some(Value::Str(icon)));
            if btn.danger {
               img.set(Prop::TINT, Some(Value::I64(0xFFF2_3F42)));
            }
         }
         if let Some(label) = row.kids.get_mut(1) {
            label.set(Prop::TEXT, Some(Value::Str(btn.label)));
            if btn.danger {
               label.set(Prop::COLOR, Some(Value::I64(0xFFF2_3F42)));
            }
         }
         row.kids.truncate(2);
      }
      row_root
   }

   fn close_page(&mut self, id: u32) -> Vec<Op> {
      let Some(at) = self
         .slots
         .iter()
         .position(|slot| slot.kind == SlotKind::Page(id))
      else {
         return Vec::new();
      };
      let slot = self.slots.remove(at);
      self.trees.remove(&id);
      self.forget_ids(&slot.all);
      let mut out = Vec::new();
      if self.mirror.has_kids(slot.parent) {
         let ids = self.merged(slot.parent);
         let index = i32::try_from(ids.len().saturating_sub(1)).unwrap_or(i32::MAX);
         out.push(Op::Children {
            id: slot.parent,
            ids,
         });
         out.push(Op::Update {
            id:    slot.parent,
            props: vec![(Prop::INDEX, Value::I32(index))],
         });
      }
      out.push(Op::Delete { ids: slot.all });
      out
   }
}

fn code(text: &str, monospace: bool, highlight: bool) -> Draft {
   let mut content = Draft {
      kind:  ViewKind::Text,
      props: vec![
         (Prop::TEXT, Value::Str(text.to_owned())),
         (Prop::COLOR, Value::I64(0xFFF6_F6F7)),
         (Prop::FONT_SIZE, Value::F64(12.0)),
         (Prop::LINE_HEIGHT, Value::F64(17.0)),
         (prop!("fontWeight"), Value::I32(400)),
         (Prop::SELECTABLE, Value::Bool(true)),
      ],
      kids:  Vec::new(),
      press: None,
      src:   None,
   };
   if monospace {
      content.set(Prop::FONT_FAMILY, Some(Value::Str("monospace".to_owned())));
   }
   if highlight {
      highlight_code(&mut content, text);
   }
   content
}

pub(super) fn highlight_code(content: &mut Draft, text: &str) {
   if text.len() <= 48 * 1024 {
      let spans = crate::highlight::js(text)
         .into_iter()
         .map(|(kind, run)| {
            let color = match kind {
               crate::highlight::Kind::Plain => 0xFFF6_F6F7,
               crate::highlight::Kind::Comment => 0xFF8B_949E,
               crate::highlight::Kind::String => 0xFF7E_E787,
               crate::highlight::Kind::Keyword => 0xFFFF_7B72,
               crate::highlight::Kind::Number => 0xFF79_C0FF,
            };
            Value::Obj(vec![
               (Prop::TEXT.key(), Value::Str(run.to_owned())),
               (Prop::COLOR.key(), Value::I64(color)),
            ])
         })
         .collect();
      content.set(prop!("spans"), Some(Value::Arr(spans)));
   }
}

fn boxed(content: Draft) -> Draft {
   Draft {
      kind:  ViewKind::View,
      props: vec![
         (prop!("width"), Value::Str("fill".to_owned())),
         (prop!("background"), Value::I64(0xFF14_1518)),
         (Prop::PADDING, Value::Rect([14.0, 12.0, 14.0, 12.0])),
      ],
      kids:  vec![content],
      press: None,
      src:   None,
   }
}

/// A wasm page's tree on screen: the box holding it and its root view.
pub struct Shown {
   content: i32,
   root:    Placed,
}

/// A view of a wasm page as last sent, so a redraw sends only what changed.
struct Placed {
   id:    i32,
   kind:  ViewKind,
   props: Props,
   kids:  Vec<Self>,
}

impl Placed {
   /// View `id` as the `Create` and `Children` ops in `ops` built it.
   fn from_ops(ops: &[Op], id: i32) -> Option<Self> {
      let (kind, props) = ops.iter().find_map(|op| {
         match op {
            Op::Create { id: made, kind, props } if *made == id => Some((kind, props)),
            _ => None,
         }
      })?;
      let kids = ops
         .iter()
         .find_map(|op| {
            match op {
               Op::Children { id: parent, ids } if *parent == id => Some(ids.as_slice()),
               _ => None,
            }
         })
         .unwrap_or_default()
         .iter()
         .map(|kid| Self::from_ops(ops, *kid))
         .collect::<Option<Vec<_>>>()?;
      Some(Self {
         id,
         kind: kind.clone(),
         props: props.clone(),
         kids,
      })
   }

   /// This view's id and every one under it.
   fn ids(&self, into: &mut Vec<i32>) {
      into.push(self.id);
      for kid in &self.kids {
         kid.ids(into);
      }
   }
}

/// Pushes wasm page `id`, and tells its plugin it closed when there was no
/// navigator to push it onto.
pub fn open(id: u32, title: &str, root: Draft) -> Vec<Op> {
   let ops = patches().open_tree(id, title, root);
   if ops.is_empty() {
      tree::closed(id);
   } else {
      hide_keyboard();
   }
   ops
}

/// Pushes plugin full-screen page `id`.
pub fn open_sections(id: u32, title: &str, sections: Vec<PageSection>) -> Vec<Op> {
   let ops = patches().open_page(id, title, sections);
   if !ops.is_empty() {
      hide_keyboard();
   }
   ops
}

/// Hides the keyboard, which stays up over a page pushed while the message box
/// has focus.
fn hide_keyboard() {
   if let Err(err) = host::send(Method::KeyboardDismiss, &[], Vec::new()) {
      log::warn!("open_page: the keyboard stays up: {err}");
   }
}

pub fn close(id: u32) -> Vec<Op> {
   let ops = patches().close_page(id);
   if !tree::closed(id)
      && let Some(engine) = phoenix_runtime::engine()
   {
      page_closed(&engine, id);
   }
   ops
}
