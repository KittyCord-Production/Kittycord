pub const MAX_ROUNDNESS: u32 = 20;
pub const DISCORD_ROUNDNESS: u32 = 8;

const SURFACES: [f64; 4] = [0.0, 3.0, 5.0, 8.0];
const DARK_LINE: f64 = 14.0;
const LIGHT_LINE: f64 = -7.0;

#[cfg_attr(not(test), derive(sunbird_sdk::FromJson, sunbird_sdk::ToJson))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
   pub bg:        String,
   pub accent:    String,
   pub text:      String,
   pub muted:     String,
   pub roundness: u32,
   pub light:     bool,
}

impl Base {
   pub fn default_for(light: bool) -> Self {
      let [bg, accent, text, muted] = if light {
         ["#e9e5ec", "#f06ba8", "#1c1820", "#6b6374"]
      } else {
         ["#110a0e", "#ff5fa6", "#f3e6ee", "#9a7389"]
      };
      Self {
         bg: bg.to_owned(),
         accent: accent.to_owned(),
         text: text.to_owned(),
         muted: muted.to_owned(),
         roundness: 14,
         light,
      }
   }

   pub fn is_default(&self) -> bool {
      let default = Self::default_for(self.light);
      [&self.bg, &self.accent, &self.text, &self.muted]
         == [&default.bg, &default.accent, &default.text, &default.muted]
   }

   pub fn valid(&self) -> bool {
      [&self.bg, &self.accent, &self.text, &self.muted]
         .iter()
         .all(|color| hex(color).as_ref() == Some(*color))
   }
}

pub fn hex(text: &str) -> Option<String> {
   let text = text.trim().to_ascii_lowercase();
   let digits = text.strip_prefix('#')?;
   (digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(text)
}

fn channels(hex: &str) -> [f64; 3] {
   let channel =
      |at: usize| f64::from(u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0)) / 255.0;
   [channel(1), channel(3), channel(5)]
}

fn to_hsl(hex: &str) -> [f64; 3] {
   let [r, g, b] = channels(hex);
   let max = r.max(g).max(b);
   let min = r.min(g).min(b);
   let l = (max + min) / 2.0;
   if max == min {
      return [0.0, 0.0, l * 100.0];
   }
   let d = max - min;
   let s = if l > 0.5 {
      d / (2.0 - max - min)
   } else {
      d / (max + min)
   };
   let h = if max == r {
      (g - b) / d + if g < b { 6.0 } else { 0.0 }
   } else if max == g {
      (b - r) / d + 2.0
   } else {
      (r - g) / d + 4.0
   };
   [h * 60.0, s * 100.0, l * 100.0]
}

fn from_hsl(h: f64, s: f64, l: f64) -> String {
   let s = s.clamp(0.0, 100.0) / 100.0;
   let l = l.clamp(0.0, 98.0) / 100.0;
   let a = s * l.min(1.0 - l);
   let f = |n: f64| {
      let k = (n + h / 30.0) % 12.0;
      l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
   };
   let byte = |x: f64| (x * 255.0).round() as u8;
   format!(
      "#{:02x}{:02x}{:02x}",
      byte(f(0.0)),
      byte(f(8.0)),
      byte(f(4.0))
   )
}

pub fn shift(hex: &str, delta: f64) -> String {
   let [h, s, l] = to_hsl(hex);
   from_hsl(h, s, l + delta)
}

pub fn radius_scale(roundness: u32) -> f64 {
   f64::from(roundness.min(MAX_ROUNDNESS)) / f64::from(DISCORD_ROUNDNESS)
}

pub fn variables(base: &Base) -> [(&'static str, String); 9] {
   let line = if base.light { LIGHT_LINE } else { DARK_LINE };
   let surface = |at: usize| shift(&base.bg, SURFACES[at]);
   [
      ("bg-tertiary", surface(0)),
      ("bg-secondary", surface(1)),
      ("bg-primary", surface(2)),
      ("bg-elevated", surface(3)),
      ("accent-color", base.accent.clone()),
      ("text-normal", base.text.clone()),
      ("text-muted", base.muted.clone()),
      ("ui-border-color", shift(&base.bg, line)),
      ("radius-scale", radius_scale(base.roundness).to_string()),
   ]
}

pub fn css(base: &Base) -> String {
   let mode = if base.light { "light" } else { "dark" };
   let mut css = format!("/**\n * @name Kittycord Studio\n * @mode {mode}\n */\n:root {{\n");
   for (name, value) in variables(base) {
      css.push_str(&format!("   --{name}: {value};\n"));
   }
   css.push('}');
   css
}

#[cfg(test)]
mod tests {
   use super::*;

   fn base(bg: &str, light: bool) -> Base {
      Base {
         bg: bg.to_owned(),
         ..Base::default_for(light)
      }
   }

   #[test]
   fn reads_hex() {
      assert_eq!(hex(" #AbCdEf "), Some("#abcdef".to_owned()));
      assert_eq!(hex("abcdef"), None);
      assert_eq!(hex("#abcde"), None);
      assert_eq!(hex("#abcdeg"), None);
   }

   #[test]
   fn shifts_like_the_template() {
      assert_eq!(shift("#110a0e", 0.0), "#110a0e");
      assert_eq!(shift("#110a0e", 3.0), "#1b1016");
      assert_eq!(shift("#110a0e", 5.0), "#21131b");
      assert_eq!(shift("#110a0e", 8.0), "#2b1923");
      assert_eq!(shift("#110a0e", 14.0), "#3e2433");
      assert_eq!(shift("#000000", 14.0), "#242424");
      assert_eq!(shift("#020509", 5.0), "#07111e");
      assert_eq!(shift("#3a6f2c", 14.0), "#55a240");
      assert_eq!(shift("#e9e5ec", -7.0), "#d8d0dd");
      assert_eq!(shift("#e9e5ec", 8.0), "#faf9fb");
   }

   #[test]
   fn derives_dark_variables() {
      let derived = variables(&Base::default_for(false));
      let values: Vec<&str> = derived.iter().map(|(_, value)| value.as_str()).collect();
      assert_eq!(values, [
         "#110a0e", "#1b1016", "#21131b", "#2b1923", "#ff5fa6", "#f3e6ee", "#9a7389", "#3e2433",
         "1.75",
      ]);
   }

   #[test]
   fn derives_light_variables() {
      let derived = variables(&Base::default_for(true));
      let values: Vec<&str> = derived.iter().map(|(_, value)| value.as_str()).collect();
      assert_eq!(values, [
         "#e9e5ec", "#f0eef2", "#f5f4f7", "#faf9fb", "#f06ba8", "#1c1820", "#6b6374", "#d8d0dd",
         "1.75",
      ]);
   }

   #[test]
   fn scales_radius() {
      assert_eq!(radius_scale(0), 0.0);
      assert_eq!(radius_scale(8), 1.0);
      assert_eq!(radius_scale(14), 1.75);
      assert_eq!(radius_scale(24), 2.5);
   }

   #[test]
   fn checks_colors() {
      assert!(Base::default_for(true).valid());
      assert!(Base::default_for(false).is_default());
      assert!(!base("#ABCDEF", false).valid());
      assert!(!base("#110a0f", false).is_default());
   }

   #[test]
   fn writes_css() {
      let css = css(&base("#110a0e", true));
      assert!(css.contains("@mode light"));
      assert!(css.contains("   --radius-scale: 1.75;\n"));
      assert!(css.ends_with('}'));
   }
}
