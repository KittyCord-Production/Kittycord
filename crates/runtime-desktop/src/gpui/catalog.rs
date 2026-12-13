//! The Plugin Catalog tab: the site's plugins and those of the repositories
//! the user added, with their install buttons.

use std::collections::HashSet;

use phoenix_runtime::{
   repos::{
      self,
      Fetch,
      Repo,
   },
   update::{
      self,
      Catalog,
      Listed,
   },
};

use super::{
   Action,
   BtnSize,
   BtnVariant,
   Builder,
   CatalogGroup,
   DesktopCompat,
   Installed,
   RawDiv,
   SWITCH_FN_VTBL,
   UiState,
   matches_query,
   register_action,
};

/// The filters, the user's repositories, then the site's plugins and theirs
/// as a grid of cards, each with its install button.
pub(super) fn render_tab(
   b: &Builder,
   root: RawDiv,
   installed: &HashSet<String>,
   ui: &UiState,
   search: Option<crate::modal::PageField>,
) -> RawDiv {
   const GROUPS: [Option<CatalogGroup>; 4] = [
      None,
      Some(CatalogGroup::Desktop),
      Some(CatalogGroup::Partial),
      Some(CatalogGroup::Other),
   ];
   let dropdown = super::page::Dropdown {
      label:   CatalogGroup::label(ui.catalog_filter),
      open:    ui.catalog_filter_open,
      toggle:  Action::ToggleCatalogFilterMenu,
      options: GROUPS
         .into_iter()
         .map(|group| {
            (
               CatalogGroup::label(group),
               group == ui.catalog_filter,
               Action::SetCatalogFilter(group),
            )
         })
         .collect(),
   };
   let mut buttons = b.h_row(6.0, false);
   buttons = b.push_button(
      buttons,
      "sunbird-catalog-add-repo",
      "+ Repository",
      BtnVariant::Secondary,
      BtnSize::Small,
      Action::AddRepository,
   );
   buttons = b.push_button(
      buttons,
      "sunbird-catalog-refresh",
      "Refresh",
      BtnVariant::Secondary,
      BtnSize::Small,
      Action::RefreshCatalog,
   );
   let root = super::general::section(
      b,
      root,
      "Plugin Catalog",
      "Plugins you can install with one click, from Kittycord and repositories you add.",
   );
   let mut actions = b.h_row(12.0, false);
   actions = hide_installed(b, actions, ui.catalog_installed);
   actions = b.push_div(actions, buttons);
   let (mut root, query) = super::page::toolbar(b, root, search, &dropdown, actions);

   repos::fetch_all(false);
   let added = repos::list();
   if !added.is_empty() {
      root = b.push_div(root, repositories(b, &added));
   }

   let (root, official) = official_items(b, root);
   let listed = added.iter().flat_map(|repo| {
      match &repo.state {
         Fetch::Loaded(items) => items.as_slice(),
         Fetch::Unfetched | Fetch::Loading | Fetch::Failed(_) => &[],
      }
   });
   let mut items = official.iter().chain(listed).peekable();
   if items.peek().is_none() && official.is_empty() {
      return root;
   }

   // A plugin counts as this entry's only when it came from the same
   // catalog, so the official card of a plugin installed from a repository
   // still offers the official one.
   let sources = repos::sources();
   let cards = items
      .filter(|item| {
         ui.catalog_filter
            .is_none_or(|group| CatalogGroup::of(item) == group)
            && matches_query(&item.name, Some(&item.description), &query)
      })
      .filter_map(|item| {
         let ours = installed.contains(&item.name) && sources.get(&item.name) == item.repo.as_ref();
         (!ours || ui.catalog_installed == Installed::Shown).then(|| item_card(b, item, ours))
      })
      .collect();
   b.push_div(
      root,
      super::plugins::grid(b, cards, "No plugins match the current filters."),
   )
}

/// Adds the Hide Installed tick box to `row`, or on a build without
/// Discord's `Checkbox` a button that does the same.
fn hide_installed(b: &Builder, row: RawDiv, installed: Installed) -> RawDiv {
   const ID: &str = "sunbird-catalog-hide-installed";
   let (hidden, press) = match installed {
      Installed::Shown => (false, Action::SetCatalogInstalled(Installed::Hidden)),
      Installed::Hidden => (true, Action::SetCatalogInstalled(Installed::Shown)),
   };
   if b.sym.div_push_any.is_some()
      && let Some(mut tick) = super::hosted::checkbox(
         ID,
         "Hide Installed",
         hidden,
         &raw const SWITCH_FN_VTBL,
         register_action(press.clone()),
      )
   {
      let mut wrap = b.h_row(0.0, false);
      if b.push_any(&mut wrap, &mut tick) {
         return b.push_div(row, wrap);
      }
   }
   b.push_button(
      row,
      ID,
      if hidden {
         "Show Installed"
      } else {
         "Hide Installed"
      },
      BtnVariant::Secondary,
      BtnSize::Small,
      press,
   )
}

/// The site's plugins, or under `root` a card saying why there are none yet.
/// One unreachable catalog leaves the others listed.
fn official_items(b: &Builder, root: RawDiv) -> (RawDiv, Vec<Listed>) {
   let catalog = update::catalog();
   if matches!(catalog, Catalog::Unfetched) {
      update::fetch_catalog();
   }
   match catalog {
      Catalog::Unfetched | Catalog::Loading => {
         let mut message = b.card(8.0, 14.0, 8.0, 0.18);
         message = b.push_div(
            message,
            b.text_block(
               "Fetching catalog...",
               "Loading official plugins from github.com.",
            ),
         );
         (b.push_div(root, message), Vec::new())
      },
      Catalog::Failed(err) => {
         let mut message = b.card(8.0, 14.0, 8.0, 0.22);
         message = b.push_div(
            message,
            b.action_row(
               "sunbird-catalog-retry",
               "Could not reach catalog",
               &err,
               "Retry",
               BtnVariant::Primary,
               BtnSize::Small,
               Action::RefreshCatalog,
            ),
         );
         (b.push_div(root, message), Vec::new())
      },
      Catalog::Loaded(items) => (root, items),
   }
}

/// The repositories the user added, each with what its last fetch found and
/// a button that removes it.
fn repositories(b: &Builder, added: &[Repo]) -> RawDiv {
   let mut card = b.card(10.0, 14.0, 8.0, 0.22);
   card = b.push_div(
      card,
      b.text_block(
         "Plugin Repositories",
         "Kittycord does not review plugins from these. Install only from people you trust.",
      ),
   );
   for (index, repo) in added.iter().enumerate() {
      let label = repo.label();
      let (status, color) = match &repo.state {
         Fetch::Unfetched | Fetch::Loading => ("Loading...".to_owned(), b.theme.muted),
         Fetch::Loaded(items) => {
            (
               format!(
                  "{} plugin{}",
                  items.len(),
                  if items.len() == 1 { "" } else { "s" }
               ),
               b.theme.muted,
            )
         },
         Fetch::Failed(err) => (format!("Could not load: {err}"), b.theme.danger),
      };
      let mut text = b.v_stack(2.0);
      match (
         b.text_line_weighted(&label, b.theme.text, 14.0, Some(600.0)),
         b.text_line(&status, color, 13.0),
      ) {
         (Some(title), Some(line)) => {
            text = b.push_div(text, title);
            text = b.push_div(text, line);
         },
         _ => text = b.push_div(text, b.text_block(&label, &status)),
      }
      b.style_div(&mut text, |s| {
         s.length(s.at.min_size[0], super::gpui_px(0.0));
         s.float(s.at.flex_shrink, 1.0);
      });
      let mut row = b.h_row(12.0, true);
      row = b.push_div(row, text);
      row = b.push_button(
         row,
         &format!("sunbird-repo-remove-{index}"),
         "Remove",
         BtnVariant::Critical,
         BtnSize::Small,
         Action::RemoveRepository(repo.url.clone()),
      );
      card = b.push_div(card, row);
   }
   card
}

/// A listed plugin's card: its name, description and note, and its install
/// button over its desktop support and, for a repository's, a warning that
/// it is not official.
fn item_card(b: &Builder, item: &Listed, installed: bool) -> RawDiv {
   let mut desc = item.description.clone();
   if let Some(note) = item.warning.as_deref().filter(|note| !note.is_empty()) {
      desc.push_str(" · Note: ");
      desc.push_str(note);
   }

   let compat = b.compat_badge(DesktopCompat::of(&item.name, &item.platform));
   let unofficial = item.repo.as_deref().map(|repo| {
      let label = format!("Unofficial repository: {}", repos::label(repo));
      let chip = b.chip(&label, b.theme.danger, 0.16);
      // Without the styled line, the description carries the warning.
      if chip.is_none() {
         desc = format!("{label} · {desc}");
      }
      chip
   });
   let badge = match (compat, unofficial.flatten()) {
      (Some(compat), Some(chip)) => {
         let mut row = b.h_row(6.0, false);
         row = b.push_div(row, chip);
         Some(b.push_div(row, compat))
      },
      (compat, chip) => chip.or(compat),
   };
   let text = super::plugins::card_text(b, &item.name, &desc, badge);

   let variant = if installed {
      BtnVariant::Secondary
   } else {
      BtnVariant::Primary
   };
   // Nothing this platform cannot run offers an install.
   let mut controls = b.h_row(8.0, false);
   if item.platform.supported() {
      controls = b.push_button(
         controls,
         &format!("sunbird-cat-{}", item.name),
         if installed { "Reinstall" } else { "Install" },
         variant,
         BtnSize::Small,
         item.repo.as_ref().map_or_else(
            || Action::InstallCatalog(item.name.clone()),
            |repo| Action::InstallFromRepo(repo.clone(), item.name.clone()),
         ),
      );
   }
   super::plugins::frame(b, text, controls)
}
