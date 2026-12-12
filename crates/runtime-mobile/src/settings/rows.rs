//! Sections, rows and text fields built from Phoenix's captured layouts.

use phoenix_ui_mobile::{
   Prop,
   Props,
   motion::{
      Spring,
      Worklet,
   },
   templates,
};
use phoenix_wire::Value;

use crate::settings::{
   Field,
   ICON_CHECK,
   ICON_PLUGIN,
   Press,
   Slot,
   theme::{
      Color,
      template_props,
   },
   tree::{
      Animate,
      Tree,
      text,
   },
};

const RADII: [Prop; 5] = [
   Prop::RADIUS,
   Prop::RADIUS_TOP_LEFT,
   Prop::RADIUS_TOP_RIGHT,
   Prop::RADIUS_BOTTOM_LEFT,
   Prop::RADIUS_BOTTOM_RIGHT,
];

pub fn is_radius(key: Prop) -> bool {
   RADII.contains(&key)
}

pub fn section(title: &str, rows: Vec<Tree>) -> Tree {
   section_with_title(title, rows, None)
}

/// `section`, tinting the header when `title_color` is set.
fn section_with_title(title: &str, rows: Vec<Tree>, title_color: Option<i64>) -> Tree {
   let layouts = templates();
   let mut section = Tree::from_template(&layouts.section);
   if !title.is_empty() {
      let mut header = Tree::from_template(&layouts.header);
      header.set(Prop::TEXT, Some(text(title)));
      if let Some(color) = title_color {
         header.set(Prop::COLOR, Some(Value::I64(color)));
      }
      section.kids.push(header);
   }
   if !rows.is_empty() {
      let mut group = Tree::from_template(&layouts.group);
      group.kids = rows
         .into_iter()
         .enumerate()
         .flat_map(|(index, row)| {
            let divider = (index > 0).then(|| Tree::from_template(&layouts.divider));
            divider.into_iter().chain([row])
         })
         .collect();
      section.kids.push(group);
   }
   section
}

/// `root > row > [icon, text, chevron]`
pub fn button_row(title: &str, icon: &str, press: Option<Press>, chevron: bool) -> Tree {
   let mut root = Tree::from_template(&templates().button_row);
   root.props.retain(|(key, _)| !is_radius(*key));
   root.set(Prop::ACCESSIBILITY_LABEL, Some(text(title)));
   root.set(
      Prop::ACCESSIBILITY_ID,
      Some(text(&format!("phoenix-{title}"))),
   );
   if let Some(row) = root.kids.first_mut() {
      if let Some(icon_node) = row.kids.get_mut(0) {
         icon_node.set(Prop::URI, Some(text(icon)));
      }
      if let Some(label) = row.kids.get_mut(1) {
         label.set(Prop::TEXT, Some(text(title)));
      }
      if !chevron {
         row.kids.truncate(2);
      }
   }
   if press.is_none() {
      root.set(Prop::ON, None);
      root.set(Prop::ROLE, None);
   }
   root.press = press;
   root
}

/// `row`, a [`button_row`], with its icon and label in the danger color, for a
/// press that removes something.
pub fn danger(mut row: Tree) -> Tree {
   // `root > row > [icon, label]`.
   if let Some(inner) = row.kids.first_mut() {
      if let Some(icon) = inner.kids.get_mut(0) {
         icon.set(Prop::TINT, Some(Value::I64(Color::Error.argb())));
      }
      if let Some(label) = inner.kids.get_mut(1) {
         label.set(Prop::COLOR, Some(Value::I64(Color::Error.argb())));
      }
   }
   row
}

/// A button row without an icon, with a checkmark in the chevron's place when
/// `selected`.
pub fn select_row(label: &str, selected: bool, press: Press) -> Tree {
   let mut root = button_row(label, ICON_PLUGIN, Some(press), selected);
   if let Some(row) = root.kids.first_mut() {
      row.kids.remove(0);
      if let Some(check) = row.kids.get_mut(1).and_then(|wrap| wrap.kids.first_mut()) {
         check.set(Prop::URI, Some(text(ICON_CHECK)));
      }
   }
   root.set(Prop::ACCESSIBILITY_CHECKED, Some(Value::Bool(selected)));
   root
}

/// `root > row > [label, value wrap > value, chevron]`
pub fn value_row(label: &str, value: &str) -> Tree {
   let mut root = Tree::from_template(&templates().value_row);
   root.props.retain(|(key, _)| !is_radius(*key));
   root.set(Prop::ON, None);
   root.set(Prop::ROLE, None);
   root.set(
      Prop::ACCESSIBILITY_LABEL,
      Some(text(&format!("{label}, {value}"))),
   );
   if let Some(row) = root.kids.first_mut() {
      if let Some(label_node) = row.kids.get_mut(0) {
         label_node.set(Prop::TEXT, Some(text(label)));
      }
      if let Some(value_node) = row
         .kids
         .get_mut(1)
         .and_then(|wrap| wrap.kids.get_mut(0))
         .and_then(|inner| inner.kids.get_mut(0))
      {
         value_node.set(Prop::TEXT, Some(text(value)));
      }
      row.kids.truncate(2);
   }
   root
}

/// A read-only notice: `title` heads the section and `value` wraps below,
/// with both in the error tint when `danger`. Tinting the title keeps a notice
/// that has no description distinct from a normal section heading.
pub fn notice_section(title: &str, value: &str, danger: bool) -> Tree {
   let color = danger.then(|| Color::Error.argb());
   let rows = if value.is_empty() {
      Vec::new()
   } else {
      vec![notice_row(value, danger)]
   };
   section_with_title(title, rows, color)
}

/// A notice's body, left-aligned and wrapping across the full row width, with
/// the error tint when `danger`.
fn notice_row(value: &str, danger: bool) -> Tree {
   let mut root = value_row(value, "");
   root.set(Prop::ACCESSIBILITY_LABEL, Some(text(value)));
   if let Some(row) = root.kids.first_mut() {
      row.kids.truncate(1);
      if let Some(node) = row.kids.first_mut() {
         let color = if danger { Color::Error } else { Color::Muted };
         node.set(Prop::COLOR, Some(Value::I64(color.argb())));
         node.set(Prop::FONT_SIZE, Some(Value::F64(14.0)));
         node.set(Prop::LINE_HEIGHT, Some(Value::F64(18.0)));
      }
   }
   root
}

/// `root > row > [icon, column > [title, subtitle], wrap > track > knob]`.
/// Pressing the row runs `press`, pressing the switch runs `toggle`.
pub fn switch_row(
   icon: Option<&str>,
   title: &str,
   subtitle: Option<&str>,
   on: bool,
   press: Press,
   toggle: Press,
) -> Tree {
   let layouts = templates();
   let mut root = Tree::from_template(&layouts.switch_row);
   root.props.retain(|(key, _)| !is_radius(*key));
   let label = subtitle.map_or_else(
      || title.to_owned(),
      |subtitle| format!("{title}, {subtitle}"),
   );
   root.set(Prop::ACCESSIBILITY_LABEL, Some(text(&label)));
   root.set(Prop::ACCESSIBILITY_CHECKED, Some(Value::Bool(on)));
   root.set(
      Prop::ACCESSIBILITY_ID,
      Some(text(&format!("phoenix-{title}"))),
   );
   root.press = Some(press);
   let Some(row) = root.kids.first_mut() else {
      return root;
   };
   if let Some(icon_node) = row.kids.get_mut(0) {
      icon_node.set(Prop::URI, icon.map(text));
   }
   if let Some(column) = row.kids.get_mut(1) {
      if let Some(title_node) = column.kids.get_mut(0) {
         title_node.set(Prop::TEXT, Some(text(title)));
      }
      match subtitle {
         Some(subtitle) => {
            if let Some(subtitle_node) = column.kids.get_mut(1) {
               subtitle_node.set(Prop::TEXT, Some(text(subtitle)));
            }
         },
         None => column.kids.truncate(1),
      }
   }
   if let Some(track) = row.kids.get_mut(2).and_then(|wrap| wrap.kids.get_mut(0)) {
      track.press = Some(toggle);
      let (track_worklet, knob_worklet) = super::batch::switch_worklets();
      animate(track, track_worklet, &layouts.track_off, on);
      if let Some(knob) = track.kids.get_mut(0) {
         animate(knob, knob_worklet, &layouts.knob_off, on);
      }
   }
   if icon.is_none() {
      row.kids.remove(0);
   }
   root
}

/// Gives a switch part built from the "on" template the props for `on` and a
/// worklet to spring between both states.
fn animate(node: &mut Tree, worklet: &'static Worklet, off: &Props, on: bool) {
   let mut off = off.clone();
   template_props(&mut off);
   let other = if on {
      off
   } else {
      std::mem::replace(&mut node.props, off)
   };
   node.animate = Some(Animate {
      worklet,
      other,
      flipped: false,
      spring: Spring::SWITCH,
   });
}

/// What a text field takes, which picks its keyboard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
   Text,
   Number,
   Secret,
}

/// `root > frame > row > [icon wrap > icon, input]`, Phoenix's search box.
pub fn text_field(
   field: Field,
   icon: Option<&str>,
   placeholder: &str,
   value: &str,
   entry: InputKind,
) -> Tree {
   let mut root = Tree::from_template(&templates().input);
   let Some(row) = root
      .kids
      .first_mut()
      .and_then(|frame| frame.kids.first_mut())
   else {
      return root;
   };
   if let Some(icon_node) = row.kids.first_mut().and_then(|wrap| wrap.kids.first_mut()) {
      icon_node.set(Prop::URI, icon.map(text));
   }
   if let Some(input) = row.kids.get_mut(1) {
      input.set(Prop::PLACEHOLDER, Some(text(placeholder)));
      input.set(Prop::VALUE, Some(text(value)));
      input.set(
         Prop::KEYBOARD,
         (entry == InputKind::Number).then(|| text("number")),
      );
      input.set(
         Prop::SECURE,
         (entry == InputKind::Secret).then_some(Value::Bool(true)),
      );
      input.set(Prop::RETURN_KEY, Some(text("go")));
      input.set(Prop::ROLE, None);
      input.set(
         Prop::ACCESSIBILITY_ID,
         Some(text(&format!("phoenix-{placeholder}"))),
      );
      input.slot = Some(Slot::Input(field));
   }
   if icon.is_none() {
      row.kids.remove(0);
      if let Some(input) = row.kids.first_mut() {
         input.set(Prop::MARGIN, None);
      }
   }
   root
}
