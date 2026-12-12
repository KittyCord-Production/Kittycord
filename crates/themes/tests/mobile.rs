//! The slot list check the runtime runs before it themes a Phoenix build.

use phoenix_themes::{
   Color,
   ThemeConfig,
   ThemeSpec,
   load_active_spec,
   mobile::{
      ALIASES,
      Base,
      Confidence,
      Evidence,
      Mismatch,
      Painted,
      RAW_ALIASES,
      Rgba,
      SLOTS,
      SlotMap,
      from_rgba,
      to_rgba,
   },
};

/// The stock tables of the build the list was made from, as Phoenix stores
/// them.
fn stock() -> [Vec<Rgba>; 4] {
   Base::ALL.map(|base| {
      SLOTS
         .iter()
         .map(|slot| {
            slot.stock[base.index()]
               .to_be_bytes()
               .map(|byte| f32::from(byte) / 255.0)
         })
         .collect()
   })
}

/// The `(name, byte offset)` pairs the binary names itself.
fn anchors() -> Vec<(&'static str, usize)> {
   SLOTS
      .iter()
      .enumerate()
      .filter(|(_, slot)| slot.confidence == Confidence::Anchor)
      .map(|(at, slot)| (slot.name, at * 16))
      .collect()
}

fn refs(tables: &[Vec<Rgba>; 4]) -> [&[Rgba]; 4] {
   [&tables[0], &tables[1], &tables[2], &tables[3]]
}

#[test]
fn refuses_another_slot_count() {
   let mut tables = stock();
   for table in &mut tables {
      table.push([0.0; 4]);
   }
   let err = SlotMap::validate(SLOTS.len() + 1, &anchors(), refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::SlotCount {
         found:    464,
         expected: 463,
      }),
      "{err}"
   );
}

#[test]
fn refuses_a_short_table() {
   let mut tables = stock();
   tables[2].pop();
   let err = SlotMap::validate(SLOTS.len(), &anchors(), refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::TableLength {
         base: Base::Midnight,
         found: 462,
         ..
      }),
      "{err}"
   );
}

#[test]
fn refuses_a_shifted_or_missing_anchor() {
   let tables = stock();
   let mut shifted = anchors();
   shifted[10].1 += 16;
   let err = SlotMap::validate(SLOTS.len(), &shifted, refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::Anchors {
         misplaced: 1,
         missing: 0,
         ..
      }),
      "{err}"
   );

   let mut odd = anchors();
   odd[0].1 += 4;
   let err = SlotMap::validate(SLOTS.len(), &odd, refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::Anchors { misplaced: 1, .. }),
      "{err}"
   );

   let mut gone = anchors();
   gone.pop();
   let err = SlotMap::validate(SLOTS.len(), &gone, refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::Anchors {
         misplaced: 0,
         missing: 1,
         ..
      }),
      "{err}"
   );

   let mut far = anchors();
   far.push(("background_base_low", usize::MAX - 15));
   let err = SlotMap::validate(SLOTS.len(), &far, refs(&tables)).unwrap_err();
   assert!(
      matches!(err, Mismatch::Anchors { misplaced: 1, .. }),
      "{err}"
   );
}

#[test]
fn tolerates_a_few_recolors_and_refuses_a_shifted_list() {
   let mut tables = stock();
   for rgba in tables[0].iter_mut().take(20) {
      rgba[0] = 1.0 - rgba[0];
   }
   let map = SlotMap::validate(SLOTS.len(), &anchors(), refs(&tables)).expect("fits");
   assert!(!map.recolored().is_empty() && map.recolored().len() <= 20);

   // A token inserted after the last anchor keeps every name in place and
   // moves every later color one slot down.
   let mut shifted = stock();
   for table in &mut shifted {
      table.insert(0, [0.5; 4]);
      table.pop();
   }
   let err = SlotMap::validate(SLOTS.len(), &anchors(), refs(&shifted)).unwrap_err();
   let Mismatch::Fingerprint {
      matched,
      checked: 448,
      required,
   } = err
   else {
      panic!("{err}");
   };
   assert!(matched < required, "{matched} of {required}");
}

#[test]
fn never_paints_a_guessed_name() {
   for slot in SLOTS {
      assert_eq!(
         slot.confidence.paints(),
         matches!(
            slot.confidence,
            Confidence::Anchor | Confidence::ValueAndOrder
         )
      );
      assert_eq!(slot.name.is_empty(), slot.confidence == Confidence::Unknown);
   }
}

fn map() -> SlotMap {
   let tables = stock();
   SlotMap::validate(SLOTS.len(), &anchors(), refs(&tables)).expect("fits")
}

fn css(text: &str) -> ThemeSpec {
   ThemeSpec::parse_css(text)
}

fn at(name: &str) -> usize {
   SLOTS
      .iter()
      .position(|slot| slot.name == name)
      .unwrap_or_else(|| panic!("no slot {name}"))
}

fn color(painted: &Painted, base: Base, name: &str) -> Color {
   from_rgba(painted.tables[base.index()][at(name)])
}

const CATPPUCCIN_CSS: &str = include_str!("fixtures/mobile/catppuccin-mocha.theme.css");

#[test]
fn no_theme_paints_stock() {
   let map = map();
   let painted = map.paint(&[]);
   assert_eq!(&painted.tables, map.stock());
   assert!(painted.coverage.iter().all(|c| c.written == 0));
}

#[test]
fn painting_twice_equals_painting_once() {
   let map = map();
   let layers = [
      css(CATPPUCCIN_CSS),
      css(":root { --text-normal: #ff0000; }"),
   ];
   let once = map.paint(&layers);
   let twice = map.paint(&layers);
   assert_eq!(once, twice);
   assert_ne!(&once.tables, map.stock());
   assert_eq!(map.paint(&[]).tables, *map.stock());
}

#[test]
fn guessed_slots_keep_their_stock_colors() {
   let map = map();
   let painted = map.paint(&[css(CATPPUCCIN_CSS)]);
   for (index, slot) in SLOTS.iter().enumerate() {
      if !slot.confidence.paints() {
         for base in Base::ALL {
            assert_eq!(
               painted.tables[base.index()][index],
               map.stock()[base.index()][index],
               "slot {index} on {base:?}"
            );
         }
      }
   }
}

#[test]
fn a_desktop_theme_recolors_mobile_surfaces() {
   let map = map();
   let painted = map.paint(&[css(CATPPUCCIN_CSS)]);
   for base in [Base::Dark, Base::Midnight, Base::Darker] {
      assert_eq!(
         color(&painted, base, "background_base_low"),
         Color::rgb(0x1C, 0x1C, 0x2B)
      );
      assert_eq!(
         color(&painted, base, "text_default"),
         Color::rgb(0xCD, 0xD6, 0xF4)
      );
      // Mobile-only surfaces follow the desktop token they share stock
      // colors with.
      assert_eq!(
         color(&painted, base, "mobile_actionsheet_background"),
         color(&painted, base, "background_surface_high")
      );
      assert_ne!(
         painted.tables[base.index()][at("mobile_chatinput_background_default")],
         map.stock()[base.index()][at("mobile_chatinput_background_default")]
      );
   }
   // Catppuccin Mocha styles only `.theme-dark`.
   assert_eq!(painted.coverage[Base::Light.index()].written, 0);
   assert_eq!(
      painted.tables[Base::Light.index()],
      map.stock()[Base::Light.index()]
   );
   let written = painted.coverage.each_ref().map(|c| c.written);
   assert_eq!(written, [203, 0, 203, 203]);
}

#[test]
fn direct_tokens_win_over_aliases() {
   let map = map();
   let painted = map.paint(&[css(
      ":root { --bg-primary: #111111; --background-base-low: #222222; \
       --background-modifier-hover: #333333; --interactive-background-active: #444444; \
       --background-modifier-active: #555555; }",
   )]);
   assert_eq!(
      color(&painted, Base::Dark, "background_base_low"),
      Color::rgb(0x22, 0x22, 0x22)
   );
   assert_eq!(
      color(&painted, Base::Dark, "interactive_background_hover"),
      Color::rgb(0x33, 0x33, 0x33)
   );
   assert_eq!(
      color(&painted, Base::Dark, "interactive_background_active"),
      Color::rgb(0x44, 0x44, 0x44)
   );
}

#[test]
fn mode_follows_the_base_unless_the_theme_forces_one() {
   let map = map();
   let both = ".theme-dark { --text-default: #ff0000; } .theme-light { --text-default: #00ff00; }";
   let painted = map.paint(&[css(both)]);
   assert_eq!(
      color(&painted, Base::Darker, "text_default"),
      Color::rgb(0xFF, 0, 0)
   );
   assert_eq!(
      color(&painted, Base::Light, "text_default"),
      Color::rgb(0, 0xFF, 0)
   );
   let forced = map.paint(&[css(&format!("/* @mode light */ {both}"))]);
   assert_eq!(
      color(&forced, Base::Midnight, "text_default"),
      Color::rgb(0, 0xFF, 0)
   );
}

#[test]
fn translucent_tokens_keep_alpha_unless_a_shader_was_meant_behind_them() {
   let map = map();
   let theme = ":root { --background-base-lowest: #102030; --background-surface-high: #ffffff80; }";
   let painted = map.paint(&[css(theme)]);
   assert_eq!(
      color(&painted, Base::Dark, "background_surface_high").a,
      0x80
   );
   let shader = map.paint(&[css(&format!("{theme}\n@shader background {{ }}"))]);
   let high = color(&shader, Base::Dark, "background_surface_high");
   assert_eq!(high.a, 0xFF);
   assert!((0x86..=0x89).contains(&high.r), "{high:?}");
}

#[test]
fn every_shorthand_reaches_a_mobile_slot() {
   let map = map();
   let painted = map.paint(&[css(
      ":root { --bg-1: #101010; --bg-2: #202020; --bg-3: #303030; --bg-4: #404040; --accent: \
       #5865f2; --text-1: #303030; --text-3: #808080; --ui-border-color: #505050; \
       --channeltextarea-background: #606060; }",
   )]);
   // Phones have no hover, and mobile has no tab label token.
   let no_slot = [
      "brand_560",
      "button_filled_brand_background_hover",
      "control_icon_only_icon_hover",
      "control_primary_background_hover",
      "tab_label_text_focused",
   ];
   for base in Base::ALL {
      assert_eq!(
         painted.coverage[base.index()].unmatched,
         no_slot,
         "{base:?}"
      );
   }
}

#[test]
fn alias_rows_target_painted_slots_with_the_evidence_they_claim() {
   for alias in ALIASES {
      for to in alias.to {
         let slot = &SLOTS[at(to)];
         assert!(slot.confidence.paints(), "{to}");
         if alias.evidence == Evidence::ValueTwin {
            assert_eq!(
               slot.stock,
               SLOTS[at(alias.from)].stock,
               "{} -> {to}",
               alias.from
            );
         }
      }
   }
}

#[test]
fn raw_aliases_are_sorted_for_binary_search() {
   assert!(RAW_ALIASES.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[test]
fn packs_colors_the_way_the_mobile_bridge_carries_them() {
   let color = Color::rgba(0x11, 0x22, 0x33, 0x44);
   assert_eq!(color.to_argb_u32(), 0x4411_2233);
   assert_eq!(Color::from_argb_u32(0x4411_2233), color);
   assert_eq!(from_rgba(to_rgba(color)), color);
}

#[test]
fn active_spec_takes_the_picked_params() {
   let themes = std::env::temp_dir().join(format!(
      "phoenix-themes-params-{}-{:?}",
      std::process::id(),
      std::thread::current().id()
   ));
   std::fs::create_dir_all(&themes).expect("creates the folder");
   let css = "/**\n * @name Glow\n * @param glow color #ff0000 Glow\n */\n:root { --text-default: \
              var(--param-glow); }\n";
   std::fs::write(themes.join("glow.theme.css"), css).expect("writes the theme");
   let picked = phoenix_themes::Picked::from([("glow".to_owned(), "#00ff00".into())]);
   let config = ThemeConfig {
      active: Some("glow.theme.css".to_owned()),
      settings: [("glow.theme.css".to_owned(), picked.clone())].into(),
      ..ThemeConfig::default()
   };
   let active = load_active_spec(&themes, &config);
   let _ = std::fs::remove_dir_all(&themes);
   assert!(active.is_some_and(|spec| spec.picked == picked));
}
