//! `ui.open-page` and `ui.open-dialog`: a plugin's node tree drawn as a page
//! of its own, redrawn whenever a node in it changes.

use std::{
   collections::BTreeMap,
   sync::{
      Arc,
      Mutex,
      Weak,
      atomic::{
         AtomicU32,
         Ordering,
      },
   },
};

use wasmtime::component::Resource;

use crate::{
   Align,
   ButtonStyle,
   DialogSize,
   DialogSpec,
   IconSpec,
   PageEvent,
   PageKind,
   PageNode,
   PageSpec,
   SelectEntry,
   SliderMark,
   Space,
   TextStyle,
   WasmTab,
   wasm::{
      Guest,
      bindings::{
         exports::sunbird::plugin::ui_handler::Event as UiEvent,
         sunbird::plugin::ui,
      },
      imports::{
         Mounted,
         Node,
         next_id,
         place_here,
         refusal,
      },
      lock,
      session::Session,
   },
};

/// What a node draws: a `component`, or one of the controls added after it.
pub(crate) enum Made {
   Component(ui::Component),
   Select(ui::Select),
   Segmented(ui::Select),
   Progress(ui::Progress),
   Slider(ui::Slider),
   Radio(ui::Select),
   Checkbox(ui::Checkbox),
   Badge(ui::Badge),
}

impl Made {
   /// Whether the user picks in it, which only shows once the page draws
   /// again.
   const fn picks(&self) -> bool {
      matches!(self, Self::Select(_) | Self::Segmented(_) | Self::Radio(_))
   }
}

/// A node as the host keeps it: a page holds its root, and each node holds
/// its children, so nodes outlive the handles the plugin drops.
pub struct NodeData {
   /// Names the node in drawings and [`PageEvent`]s, kept for its lifetime
   /// so a text box keeps its state while nodes around it change.
   key:                  u32,
   pub(crate) tag:       u32,
   pub(crate) made:      Made,
   pub(crate) children:  Vec<Arc<Mutex<Self>>>,
   pub(crate) parent:    Weak<Mutex<Self>>,
   /// The platform id while the node is mounted as a button slot's root.
   pub(crate) mounted:   Option<u64>,
   /// The page id while the node is an open page's root or footer.
   pub(crate) page:      Option<u64>,
   /// What the user typed into an input or picked in a select, which
   /// replaces the plugin's text or pick until the plugin sets it again.
   pub(crate) typed:     Option<String>,
   pub(crate) highlight: bool,
}

impl NodeData {
   pub(crate) fn new(tag: u32, made: Made) -> Arc<Mutex<Self>> {
      static NEXT: AtomicU32 = AtomicU32::new(0);

      Arc::new(Mutex::new(Self {
         key: NEXT.fetch_add(1, Ordering::Relaxed),
         tag,
         made,
         children: Vec::new(),
         parent: Weak::new(),
         mounted: None,
         page: None,
         typed: None,
         highlight: false,
      }))
   }

   /// The component, for a node made from one.
   pub(crate) const fn component(&self) -> Option<&ui::Component> {
      match &self.made {
         Made::Component(component) => Some(component),
         _ => None,
      }
   }
}

struct Page {
   session: Weak<Session>,
   title:   String,
   root:    Arc<Mutex<NodeData>>,
   /// Set when the plugin opened the page as a dialog.
   dialog:  Option<Dialog>,
   /// The node behind each key of the last drawing.
   keys:    BTreeMap<u32, Weak<Mutex<NodeData>>>,
}

struct Dialog {
   subtitle: Option<String>,
   size:     DialogSize,
   footer:   Option<Arc<Mutex<NodeData>>>,
}

impl Page {
   /// What the platforms draw, numbering nodes into `keys`.
   fn spec(&self, keys: &mut BTreeMap<u32, Weak<Mutex<NodeData>>>) -> PageSpec {
      PageSpec {
         title:  self.title.clone(),
         root:   draw(&self.root, keys),
         dialog: self.dialog.as_ref().map(|dialog| {
            DialogSpec {
               subtitle: dialog.subtitle.clone(),
               size:     dialog.size,
               footer:   dialog.footer.as_ref().map(|footer| draw(footer, keys)),
            }
         }),
      }
   }

   /// Lets go of the page's trees, so they can be shown again.
   fn release(&self) {
      lock(&self.root).page = None;
      if let Some(footer) = self
         .dialog
         .as_ref()
         .and_then(|dialog| dialog.footer.as_ref())
      {
         lock(footer).page = None;
      }
   }
}

static PAGES: Mutex<BTreeMap<u64, Page>> = Mutex::new(BTreeMap::new());

/// `node`'s subtree as the platforms draw it, numbering nodes into `keys`.
fn draw(node: &Arc<Mutex<NodeData>>, keys: &mut BTreeMap<u32, Weak<Mutex<NodeData>>>) -> PageNode {
   let data = lock(node);
   let key = data.key;
   keys.insert(key, Arc::downgrade(node));
   let kind = match &data.made {
      Made::Component(component) => kind(&data, component),
      Made::Select(select) => {
         PageKind::Select {
            entries:  entries(select),
            selected: data.typed.clone().or_else(|| select.selected.clone()),
         }
      },
      Made::Segmented(select) => {
         PageKind::Segmented {
            entries:  entries(select),
            selected: data.typed.clone().or_else(|| select.selected.clone()),
         }
      },
      Made::Radio(select) => {
         PageKind::Radio {
            entries:  entries(select),
            selected: data.typed.clone().or_else(|| select.selected.clone()),
         }
      },
      Made::Checkbox(checkbox) => {
         PageKind::Checkbox {
            label:   checkbox.label.clone(),
            checked: checkbox.checked,
         }
      },
      Made::Badge(badge) => {
         PageKind::Badge {
            text:  badge.text.clone(),
            color: badge.color,
         }
      },
      Made::Slider(slider) => {
         // The platform keeps the user's drag, so the value is the
         // plugin's: a platform moves the knob only when it changes.
         PageKind::Slider {
            min:   slider.min,
            max:   slider.max,
            step:  slider.step,
            value: slider.value.clamp(slider.min, slider.max),
            marks: slider
               .marks
               .iter()
               .map(|mark| {
                  SliderMark {
                     value: mark.value,
                     label: mark.label.clone(),
                  }
               })
               .collect(),
         }
      },
      Made::Progress(progress) => {
         PageKind::Progress {
            // `clamp` keeps a NaN, which would reach the bar.
            value: if progress.value.is_nan() {
               0.0
            } else {
               progress.value.clamp(0.0, 1.0)
            },
            label: progress.label.clone(),
         }
      },
   };
   let children = data.children.clone();
   drop(data);
   PageNode {
      key,
      kind,
      children: children.iter().map(|child| draw(child, keys)).collect(),
   }
}

fn entries(select: &ui::Select) -> Vec<SelectEntry> {
   select
      .entries
      .iter()
      .map(|entry| {
         SelectEntry {
            value: entry.value.clone(),
            label: entry.label.clone(),
         }
      })
      .collect()
}

fn kind(data: &NodeData, component: &ui::Component) -> PageKind {
   match component {
      ui::Component::Row(stack) => {
         PageKind::Row {
            gap:   stack.gap.into(),
            align: stack.align.into(),
            wrap:  stack.wrap,
         }
      },
      ui::Component::Column(stack) => {
         PageKind::Column {
            gap:   stack.gap.into(),
            align: stack.align.into(),
         }
      },
      ui::Component::Text(text) => {
         PageKind::Text {
            text:  text.value.clone(),
            style: match text.style {
               ui::TextStyle::Body => TextStyle::Body,
               ui::TextStyle::Muted => TextStyle::Muted,
               ui::TextStyle::Heading => TextStyle::Heading,
               ui::TextStyle::Label => TextStyle::Label,
               ui::TextStyle::Code => TextStyle::Code { highlight: data.highlight },
            },
            color: text.color,
         }
      },
      ui::Component::Button(button) => {
         PageKind::Button {
            label:    button.label.clone(),
            icon:     button.icon.clone().map(IconSpec::from),
            style:    button.style.into(),
            active:   button.active,
            disabled: button.disabled,
         }
      },
      ui::Component::Input(input) => {
         PageKind::Input {
            text:        data.typed.clone().unwrap_or_else(|| input.initial.clone()),
            placeholder: input.placeholder.clone(),
            search:      input.style == ui::InputStyle::Search,
            multiline:   input.multiline,
         }
      },
      ui::Component::Scroll(scroll) => {
         PageKind::Scroll {
            max_height: scroll.max_height,
            columns:    scroll.columns,
         }
      },
      ui::Component::Image(image) => {
         PageKind::Image {
            url:    image.url.clone(),
            width:  image.width,
            height: image.height,
         }
      },
      ui::Component::Icon(icon) => PageKind::Icon(icon.clone().into()),
      ui::Component::Toggle(toggle) => {
         PageKind::Toggle {
            label: toggle.label.clone(),
            on:    toggle.on,
         }
      },
      ui::Component::Divider => PageKind::Divider,
   }
}

impl From<ui::DialogSize> for DialogSize {
   fn from(size: ui::DialogSize) -> Self {
      match size {
         ui::DialogSize::Small => Self::Small,
         ui::DialogSize::Medium => Self::Medium,
         ui::DialogSize::Large => Self::Large,
      }
   }
}

impl From<ui::Space> for Space {
   fn from(space: ui::Space) -> Self {
      match space {
         ui::Space::None => Self::None,
         ui::Space::Xs => Self::Xs,
         ui::Space::Sm => Self::Sm,
         ui::Space::Md => Self::Md,
         ui::Space::Lg => Self::Lg,
         ui::Space::Xl => Self::Xl,
      }
   }
}

impl From<ui::Align> for Align {
   fn from(align: ui::Align) -> Self {
      match align {
         ui::Align::Start => Self::Start,
         ui::Align::Center => Self::Center,
         ui::Align::End => Self::End,
         ui::Align::Stretch => Self::Stretch,
      }
   }
}

impl From<ui::ButtonStyle> for ButtonStyle {
   fn from(style: ui::ButtonStyle) -> Self {
      match style {
         ui::ButtonStyle::Primary => Self::Primary,
         ui::ButtonStyle::Secondary => Self::Secondary,
         ui::ButtonStyle::Ghost => Self::Ghost,
         ui::ButtonStyle::Pill => Self::Pill,
         ui::ButtonStyle::Icon => Self::Icon,
         ui::ButtonStyle::Danger => Self::Danger,
      }
   }
}

/// The tree's root, following parents up from `node`.
fn root_of(node: &Arc<Mutex<NodeData>>) -> Arc<Mutex<NodeData>> {
   let mut at = Arc::clone(node);
   loop {
      let parent = lock(&at).parent.upgrade();
      match parent {
         Some(parent) => at = parent,
         None => return at,
      }
   }
}

/// Redraws the page `node` is on, if it is on one.
pub(crate) fn redraw(node: &Arc<Mutex<NodeData>>) {
   let root = root_of(node);
   let Some(id) = lock(&root).page else {
      return;
   };
   let mut pages = lock(&PAGES);
   let Some(page) = pages.get_mut(&id) else {
      return;
   };
   let mut keys = BTreeMap::new();
   let spec = page.spec(&mut keys);
   page.keys = keys;
   drop(pages);
   if let Some(platform) = crate::platform() {
      platform.update_page(id, &spec);
   }
}

impl Guest {
   /// Shows `root`'s tree as a page of its own, or with `tab` as that tab's
   /// page on the user's profile.
   pub(crate) fn show_page(
      &mut self,
      title: String,
      root: &Resource<Node>,
      tab: Option<(&WasmTab, u64)>,
   ) -> Result<Resource<Mounted>, ui::UiError> {
      self.show(title, root, None, tab)
   }

   /// Shows `root`'s tree as a dialog, with `footer`'s buttons in its footer.
   pub(crate) fn show_dialog(
      &mut self,
      dialog: ui::Dialog,
      root: &Resource<Node>,
      footer: Option<&Resource<Node>>,
   ) -> Result<Resource<Mounted>, ui::UiError> {
      let footer = footer.map(|footer| self.free_tree(footer)).transpose()?;
      let shown = Dialog {
         subtitle: dialog.subtitle,
         size: dialog.size.into(),
         footer,
      };
      self.show(dialog.title, root, Some(shown), None)
   }

   /// A tree no page shows and no node holds, which a page can show.
   fn free_tree(&self, node: &Resource<Node>) -> Result<Arc<Mutex<NodeData>>, ui::UiError> {
      let tree = Arc::clone(
         &self
            .table
            .get(node)
            .map_err(|_| ui::UiError::NotOnThisPlatform)?
            .0,
      );
      if lock(&tree).page.is_some() || lock(&tree).parent.upgrade().is_some() {
         return Err(ui::UiError::WrongKind);
      }
      Ok(tree)
   }

   fn show(
      &mut self,
      title: String,
      root: &Resource<Node>,
      dialog: Option<Dialog>,
      tab: Option<(&WasmTab, u64)>,
   ) -> Result<Resource<Mounted>, ui::UiError> {
      let platform = crate::platform().ok_or(ui::UiError::NotOnThisPlatform)?;
      let tree = self.free_tree(root)?;
      if let Some(footer) = dialog.as_ref().and_then(|dialog| dialog.footer.as_ref())
         && Arc::ptr_eq(footer, &tree)
      {
         return Err(ui::UiError::WrongKind);
      }
      let id = next_id();
      let page = Page {
         session: self.session.clone(),
         title,
         root: Arc::clone(&tree),
         dialog,
         keys: BTreeMap::new(),
      };
      let mut keys = BTreeMap::new();
      let spec = page.spec(&mut keys);
      lock(&tree).page = Some(id);
      if let Some(footer) = page
         .dialog
         .as_ref()
         .and_then(|dialog| dialog.footer.as_ref())
      {
         lock(footer).page = Some(id);
      }
      lock(&PAGES).insert(id, Page { keys, ..page });
      let shown = match tab {
         Some((tab, user)) => platform.show_tab(tab, user, id, &spec),
         None => platform.open_page(id, &spec),
      };
      if let Err(refused) = shown {
         let page = lock(&PAGES).remove(&id);
         if let Some(page) = page {
            page.release();
         }
         return Err(refusal(refused));
      }
      self
         .table
         .push(Mounted::page(id))
         .map_err(|_| ui::UiError::NotOnThisPlatform)
   }
}

/// Forgets page `id`, closing it on screen when the plugin asked.
pub(crate) fn close(id: u64) {
   let Some(page) = lock(&PAGES).remove(&id) else {
      return;
   };
   page.release();
   if let Some(platform) = crate::platform() {
      platform.close_page(id);
   }
}

/// Sends what the user did on page `id` to the plugin that opened it.
pub fn event(id: u64, event: PageEvent) {
   let found = {
      let mut pages = lock(&PAGES);
      let Some(page) = pages.get(&id) else {
         return;
      };
      let node = match &event {
         PageEvent::Pressed(key) | PageEvent::Toggled(key, _) | PageEvent::Typed(key, _) => {
            page.keys.get(key).and_then(Weak::upgrade)
         },
         PageEvent::Dismissed => Some(Arc::clone(&page.root)),
      };
      let session = page.session.clone();
      let closed = matches!(event, PageEvent::Dismissed)
         .then(|| pages.remove(&id))
         .flatten();
      drop(pages);
      if let Some(page) = closed {
         page.release();
      }
      node.map(|node| (session, node))
   };
   let Some((session, node)) = found else {
      return;
   };
   let mut data = lock(&node);
   let tag = data.tag;
   let mut select = data.made.picks();
   let ui_event = match event {
      PageEvent::Pressed(_) => UiEvent::Press,
      PageEvent::Toggled(_, on) => {
         // The user's click shows until the plugin sets the box again.
         if let Made::Checkbox(checkbox) = &mut data.made {
            checkbox.checked = on;
            select = true;
         }
         UiEvent::Toggled(on)
      },
      PageEvent::Typed(_, text) => {
         data.typed = Some(text.clone());
         UiEvent::Input(text)
      },
      PageEvent::Dismissed => UiEvent::Dismissed,
   };
   drop(data);
   // A pick draws from the page's snapshot, so the user's pick only shows
   // once the page draws again. That redraw runs as the plugin's job, which
   // holds its store like the plugin's own redraws, so an older drawing can't
   // land after a newer one.
   let feedback =
      (select && matches!(ui_event, UiEvent::Input(_) | UiEvent::Toggled(_))).then_some(node);
   let Some(session) = session.upgrade() else {
      return;
   };
   let place = place_here();
   session.run(Box::new(move |accessor, exports| {
      Box::pin(async move {
         if let Some(node) = feedback {
            redraw(&node);
         }
         match exports.ui.as_ref() {
            Some(handler) => handler.call_on_event(accessor, tag, ui_event, place).await,
            None => Ok(()),
         }
      })
   }));
}
