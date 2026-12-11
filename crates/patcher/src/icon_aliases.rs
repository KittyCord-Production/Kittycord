//! Older Sunbird icon names that Discord's redesigned drawable set dropped.
use std::{
   collections::{
      HashMap,
      HashSet,
   },
   fmt::Write,
   str,
};

pub const PATH: &str = "assets/phoenix_fat_client_aliases.txt";
/// iOS's alias table, by the suffix of its archive path.
pub const IOS_PATH: &str = "PhoenixFatClient.framework/Res/image_aliases.txt";
/// iOS's table of images it has, beside [`IOS_PATH`]'s directory.
pub const IOS_SHARED: &str = "PhoenixFatClient.framework/rn_shared_images.txt";

const FALLBACKS: &[(&str, &str)] = &[
   ("angle_brackets", "embed"),
   ("emoji_smiling_face_with_smiling_eyes", "emoji_slightly_smiling_face"),
   ("image_file_up", "file_up"),
   ("image_spoiler", "spoiler"),
   ("panel_closed", "channel_list"),
   ("panel_open", "window_top"),
   ("paper_lock", "lock"),
   ("puzzle_piece_minus", "circle_minus"),
   ("puzzle_piece_plus", "puzzle_piece"),
   ("puzzle_piece_retry", "retry"),
   ("x_small", "x_small_bold"),
];

#[derive(Clone, Copy)]
pub enum Format<'a> {
   /// `drawable ic_mana_<name> <resource>`, resolved to the resource directly.
   Android,
   /// `ic_mana_<name>\t<image>`, where the image may be any shared image name.
   /// `shared` is [`IOS_SHARED`], whose images an alias must not shadow.
   Ios { shared: &'a str },
}

impl Format<'_> {
   fn parse(self, line: &str) -> Option<(&str, &str)> {
      match self {
         Self::Android => line.strip_prefix("drawable ic_mana_")?.split_once(' '),
         Self::Ios { .. } => {
            let (name, target) = line.split_once('\t')?;
            Some((name.strip_prefix("ic_mana_")?, target))
         },
      }
   }
}

pub fn restore(data: &[u8], format: Format) -> Option<Vec<u8>> {
   let source = str::from_utf8(data).ok()?;
   let aliases = source
      .lines()
      .filter_map(|line| format.parse(line))
      .collect::<HashMap<_, _>>();
   let shared = match format {
      Format::Android => HashSet::new(),
      Format::Ios { shared } => {
         shared
            .lines()
            .filter_map(|line| format.parse(line))
            .map(|(name, _)| name)
            .collect()
      },
   };
   let mut result = None;
   for &(name, fallback) in FALLBACKS {
      if aliases.contains_key(name) || shared.contains(name) {
         continue;
      }
      let output = match (format, aliases.get(fallback)) {
         (Format::Android, None) => continue,
         // Android looks up the backing resource directly and does not follow alias chains.
         (Format::Android, Some(target)) => format!("drawable ic_mana_{name} {target}"),
         (Format::Ios { .. }, Some(target)) => format!("ic_mana_{name}\t{target}"),
         (Format::Ios { .. }, None) => format!("ic_mana_{name}\tic_mana_{fallback}"),
      };
      let text = result.get_or_insert_with(|| source.trim_end().to_owned());
      let _ = write!(text, "\n{output}");
   }
   result.map(String::into_bytes)
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn falls_back_to_backing_drawables_and_keeps_host_aliases() {
      let input = b"drawable ic_mana_puzzle_piece renamed_puzzle\n\
                    drawable ic_mana_angle_brackets original_console\n\
                    drawable ic_mana_embed renamed_embed\n";
      let expected = b"drawable ic_mana_puzzle_piece renamed_puzzle\n\
                       drawable ic_mana_angle_brackets original_console\n\
                       drawable ic_mana_embed renamed_embed\n\
                       drawable ic_mana_puzzle_piece_plus renamed_puzzle";
      assert_eq!(
         restore(input, Format::Android).as_deref(),
         Some(expected.as_slice())
      );
      assert_eq!(restore(expected, Format::Android), None);
   }
}
