pub mod inner {
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Trigger {
        Time { start: String, end: String },
        Guild { guilds: Vec<String> },
        Game { games: Vec<String> },
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Mode {
        pub id: String,
        pub name: String,
        pub css: Option<String>,
        pub theme_file: Option<String>,
        pub trigger: Option<Trigger>,
        pub is_default: bool,
    }

    pub fn valid_time(text: &str) -> bool {
        let Some((hour, minute)) = text.split_once(':') else {
            return false;
        };
        hour.len() == 2
            && minute.len() == 2
            && hour.bytes().all(|byte| byte.is_ascii_digit())
            && minute.bytes().all(|byte| byte.is_ascii_digit())
            && hour.parse::<u32>().is_ok_and(|value| value <= 23)
            && minute.parse::<u32>().is_ok_and(|value| value <= 59)
    }

    pub fn in_window(now: &str, start: &str, end: &str) -> bool {
        if start == end || !valid_time(now) || !valid_time(start) || !valid_time(end) {
            return false;
        }
        if start < end {
            now >= start && now < end
        } else {
            now >= start || now < end
        }
    }

    pub fn matches(trigger: &Trigger, now: &str, guild: Option<&str>, games: &[String]) -> bool {
        match trigger {
            Trigger::Time { start, end } => in_window(now, start, end),
            Trigger::Guild { guilds } => guild.is_some_and(|id| guilds.iter().any(|item| item == id)),
            Trigger::Game { games: wanted } => {
                let running: Vec<String> = games.iter().map(|game| game.to_lowercase()).collect();
                wanted.iter().any(|game| running.contains(&game.trim().to_lowercase()))
            },
        }
    }

    pub fn priority(trigger: &Trigger) -> u8 {
        match trigger {
            Trigger::Game { .. } => 0,
            Trigger::Guild { .. } => 1,
            Trigger::Time { .. } => 2,
        }
    }

    pub fn best_match<'a>(
        modes: &'a [Mode],
        now: &str,
        guild: Option<&str>,
        games: &[String],
    ) -> Option<&'a Mode> {
        modes
            .iter()
            .filter(|mode| mode.trigger.as_ref().is_some_and(|trigger| matches(trigger, now, guild, games)))
            .min_by_key(|mode| priority(mode.trigger.as_ref().unwrap()))
    }

    pub fn default_mode(modes: &[Mode]) -> Option<&Mode> {
        modes.iter().find(|mode| mode.is_default)
    }

    pub fn snowflake(text: &str) -> bool {
        (17..=20).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    }

    pub fn clean_guilds(guilds: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for guild in guilds {
            let guild = guild.trim();
            if snowflake(guild) && !out.iter().any(|item| item == guild) {
                out.push(guild.to_owned());
            }
        }
        out
    }

    pub fn clean_games(games: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for game in games {
            let game = game.trim();
            if !game.is_empty() && !out.iter().any(|item| item.eq_ignore_ascii_case(game)) {
                out.push(game.to_owned());
            }
        }
        out
    }

    pub fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => out.push(ch),
            }
        }
        out
    }

    pub fn to_json(modes: &[Mode], active: Option<&str>) -> String {
        let list = modes
            .iter()
            .map(|mode| {
                let trigger = match &mode.trigger {
                    None => "null".to_owned(),
                    Some(Trigger::Time { start, end }) => format!(
                        "{{\"kind\":\"time\",\"start\":\"{}\",\"end\":\"{}\"}}",
                        escape(start),
                        escape(end)
                    ),
                    Some(Trigger::Guild { guilds }) => format!(
                        "{{\"kind\":\"guild\",\"guilds\":[{}]}}",
                        guilds.iter().map(|guild| format!("\"{}\"", escape(guild))).collect::<Vec<_>>().join(",")
                    ),
                    Some(Trigger::Game { games }) => format!(
                        "{{\"kind\":\"game\",\"games\":[{}]}}",
                        games.iter().map(|game| format!("\"{}\"", escape(game))).collect::<Vec<_>>().join(",")
                    ),
                };
                let text = |value: &Option<String>| match value {
                    Some(value) => format!("\"{}\"", escape(value)),
                    None => "null".to_owned(),
                };
                format!(
                    "{{\"id\":\"{}\",\"name\":\"{}\",\"css\":{},\"themeFile\":{},\"trigger\":{},\"isDefault\":{}}}",
                    escape(&mode.id),
                    escape(&mode.name),
                    text(&mode.css),
                    text(&mode.theme_file),
                    trigger,
                    mode.is_default
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let active = match active {
            Some(active) => format!("\"{}\"", escape(active)),
            None => "null".to_owned(),
        };
        format!("{{\"modes\":[{list}],\"activeId\":{active}}}")
    }

    pub fn trigger_label(mode: &Mode) -> String {
        match &mode.trigger {
            None => String::new(),
            Some(Trigger::Time { start, end }) => format!("{start} to {end}"),
            Some(Trigger::Guild { guilds }) => format!("{} server(s)", guilds.len()),
            Some(Trigger::Game { games }) => games.join(", "),
        }
    }

    pub fn looks_like_css(text: &str) -> bool {
        let trimmed = text.trim();
        (trimmed.starts_with(':') || trimmed.starts_with("/*") || trimmed.contains('{'))
            && trimmed.len() <= 200_000
            && !trimmed.contains('\0')
    }
}


#[cfg(test)]
mod tests {
    use super::inner::{
        Mode,
        Trigger,
        best_match,
        clean_games,
        clean_guilds,
        in_window,
        looks_like_css,
        matches,
        to_json,
        valid_time,
    };

    fn mode(id: &str, trigger: Option<Trigger>) -> Mode {
        Mode {
            id: id.to_owned(),
            name: id.to_owned(),
            css: None,
            theme_file: None,
            trigger,
            is_default: false,
        }
    }

    #[test]
    fn checks_times() {
        assert!(valid_time("07:05"));
        assert!(!valid_time("7:05"));
        assert!(!valid_time("24:00"));
        assert!(!valid_time("12:60"));
        assert!(!valid_time("1200"));
    }

    #[test]
    fn windows_wrap_midnight() {
        assert!(in_window("23:30", "23:00", "07:00"));
        assert!(in_window("03:00", "23:00", "07:00"));
        assert!(!in_window("12:00", "23:00", "07:00"));
        assert!(in_window("09:00", "08:00", "17:00"));
        assert!(!in_window("17:00", "08:00", "17:00"));
        assert!(!in_window("08:00", "08:00", "08:00"));
    }

    #[test]
    fn guild_and_game_match() {
        let guild = Trigger::Guild {
            guilds: vec!["123456789012345678".to_owned()],
        };
        assert!(matches(&guild, "12:00", Some("123456789012345678"), &[]));
        assert!(!matches(&guild, "12:00", None, &[]));
        let game = Trigger::Game {
            games: vec!["League of Legends".to_owned()],
        };
        assert!(matches(&game, "12:00", None, &["league of legends".to_owned()]));
        assert!(!matches(&game, "12:00", None, &[]));
    }

    #[test]
    fn priority_prefers_game_then_guild_then_time() {
        let modes = vec![
            mode(
                "time",
                Some(Trigger::Time {
                    start: "00:00".to_owned(),
                    end: "23:59".to_owned(),
                }),
            ),
            mode(
                "guild",
                Some(Trigger::Guild {
                    guilds: vec!["123456789012345678".to_owned()],
                }),
            ),
            mode(
                "game",
                Some(Trigger::Game {
                    games: vec!["Chess".to_owned()],
                }),
            ),
        ];
        let found = best_match(&modes, "12:00", Some("123456789012345678"), &["Chess".to_owned()]);
        assert_eq!(found.unwrap().id, "game");
        let found = best_match(&modes, "12:00", Some("123456789012345678"), &[]);
        assert_eq!(found.unwrap().id, "guild");
    }

    #[test]
    fn cleans_lists() {
        assert_eq!(
            clean_guilds(&[
                " 123456789012345678 ".to_owned(),
                "bad".to_owned(),
                "123456789012345678".to_owned()
            ]),
            vec!["123456789012345678".to_owned()]
        );
        assert_eq!(
            clean_games(&[" Chess ".to_owned(), "chess".to_owned(), "".to_owned()]),
            vec!["Chess".to_owned()]
        );
    }

    #[test]
    fn writes_json() {
        let modes = vec![Mode {
            id: "a\"b".to_owned(),
            name: "Night".to_owned(),
            css: Some(":root { --bg-primary: #111111; }".to_owned()),
            theme_file: None,
            trigger: Some(Trigger::Time {
                start: "23:00".to_owned(),
                end: "07:00".to_owned(),
            }),
            is_default: true,
        }];
        let json = to_json(&modes, Some("a\"b"));
        assert!(json.contains("\"id\":\"a\\\"b\""));
        assert!(json.contains("\"kind\":\"time\""));
        assert!(json.contains("\"activeId\":\"a\\\"b\""));
    }

    #[test]
    fn detects_css() {
        assert!(looks_like_css(":root { --bg-primary: #111111; }"));
        assert!(looks_like_css("/* @mode light */ :root {}"));
        assert!(!looks_like_css("just text"));
    }
}
