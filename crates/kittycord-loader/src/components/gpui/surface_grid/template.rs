use cssparser::{ParseError, Parser, ParserInput, Token};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Breadth {
    Auto,
    MinContent,
    MaxContent,
    Pixels(f32),
    Rem(f32),
    Percent(f32),
    Fraction(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Track {
    min: Breadth,
    max: Breadth,
}

#[derive(Debug, PartialEq)]
pub(in crate::components::gpui) struct Template {
    tracks: Vec<Track>,
    // There is one line before the first track and one after every track.
    // A line may have more than one name, which remains case-sensitive.
    lines: Vec<Vec<String>>,
}

impl Template {
    pub(super) fn lines(&self) -> &[Vec<String>] {
        &self.lines
    }

    pub(super) fn tracks(&self, rem_size: f32, scale: f32) -> Option<Vec<[u64; 2]>> {
        self.tracks
            .iter()
            .map(|track| track.to_taffy(rem_size, scale))
            .collect()
    }

    pub(in crate::components::gpui) fn parse(input: &str) -> Option<Self> {
        let mut input = ParserInput::new(input);
        let mut css = Parser::new(&mut input);
        let mut value = Self {
            tracks: Vec::new(),
            lines: vec![Vec::new()],
        };
        if css.try_parse(|p| p.expect_ident_matching("none")).is_ok() {
            return css.is_exhausted().then_some(value);
        }
        while !css.is_exhausted() {
            if css.try_parse(|p| p.expect_square_bracket_block()).is_ok() {
                css.parse_nested_block(|p| {
                    let names = value.lines.last_mut().unwrap();
                    while !p.is_exhausted() {
                        let name = p.expect_ident_cloned()?;
                        if [
                            "auto",
                            "span",
                            "initial",
                            "inherit",
                            "unset",
                            "revert",
                            "revert-layer",
                            "default",
                        ]
                        .iter()
                        .any(|keyword| name.eq_ignore_ascii_case(keyword))
                        {
                            return Err(p.new_custom_error::<_, ()>(()));
                        }
                        names.push(name.to_string());
                    }
                    Ok(())
                })
                .ok()?;
            } else {
                value.tracks.push(Track::parse(&mut css).ok()?);
                value.lines.push(Vec::new());
            }
        }
        (!value.tracks.is_empty()).then_some(value)
    }
}

impl Track {
    fn to_taffy(self, rem_size: f32, scale: f32) -> Option<[u64; 2]> {
        Some([self.min.to_taffy(rem_size, scale)?, self.max.to_taffy(rem_size, scale)?])
    }

    fn parse<'i>(css: &mut Parser<'i, '_>) -> Result<Self, ParseError<'i, ()>> {
        if css.try_parse(|p| p.expect_function_matching("minmax")).is_ok() {
            return css.parse_nested_block(|p| {
                let min = Breadth::parse(p)?;
                if matches!(min, Breadth::Fraction(_)) {
                    return Err(p.new_custom_error(()));
                }
                p.expect_comma()?;
                Ok(Self {
                    min,
                    max: Breadth::parse(p)?,
                })
            });
        }
        let max = Breadth::parse(css)?;
        let min = if matches!(max, Breadth::Fraction(_)) {
            Breadth::Auto
        } else {
            max
        };
        Ok(Self { min, max })
    }
}

impl Breadth {
    fn to_taffy(self, rem_size: f32, scale: f32) -> Option<u64> {
        // Taffy 0.15.1 CompactLength packs the scalar above its keyword tag.
        // Discord applies the window scale to lengths before running layout.
        const LENGTH: u64 = 0x01;
        const AUTO: u64 = 0x03;
        const PERCENT: u64 = 0x05;
        const MIN_CONTENT: u64 = 0x0b;
        const FRACTION: u64 = 0x13;
        const MAX_CONTENT: u64 = 0x1b;
        let (tag, value) = match self {
            Self::Auto => (AUTO, 0.0),
            Self::MinContent => (MIN_CONTENT, 0.0),
            Self::MaxContent => (MAX_CONTENT, 0.0),
            Self::Pixels(value) => (LENGTH, value * scale),
            Self::Rem(value) => (LENGTH, value * rem_size * scale),
            Self::Percent(value) => (PERCENT, value),
            Self::Fraction(value) => (FRACTION, value),
        };
        (value.is_finite() && value >= 0.0).then(|| (u64::from(value.to_bits()) << 32) | tag)
    }

    fn parse<'i>(css: &mut Parser<'i, '_>) -> Result<Self, ParseError<'i, ()>> {
        let token = css.next()?.clone();
        let nonnegative = |value: f32| value.is_finite() && value >= 0.0;
        let value = match &token {
            Token::Ident(text) if text.eq_ignore_ascii_case("auto") => Self::Auto,
            Token::Ident(text) if text.eq_ignore_ascii_case("min-content") => Self::MinContent,
            Token::Ident(text) if text.eq_ignore_ascii_case("max-content") => Self::MaxContent,
            Token::Number { value: 0.0, .. } => Self::Pixels(0.0),
            Token::Percentage { unit_value, .. } if nonnegative(*unit_value) => Self::Percent(*unit_value),
            Token::Dimension { value, unit, .. } if nonnegative(*value) => {
                if unit.eq_ignore_ascii_case("px") {
                    Self::Pixels(*value)
                } else if unit.eq_ignore_ascii_case("rem") {
                    Self::Rem(*value)
                } else if unit.eq_ignore_ascii_case("fr") {
                    Self::Fraction(*value)
                } else {
                    return Err(css.new_unexpected_token_error(token));
                }
            }
            _ => return Err(css.new_unexpected_token_error(token)),
        };
        Ok(value)
    }
}

#[test]
fn surface_grid_parses_collapsible_ui_tracks_and_keeps_named_lines() {
    let rules = [
        (
            "[start] min-content [guildsEnd] 12px [channelsEnd] 1fr [end]",
            12.0,
            false,
        ),
        (
            "[start] min-content [guildsEnd] 312px [channelsEnd] 1fr [end]",
            312.0,
            false,
        ),
        (
            "[start] min-content [guildsEnd] min-content [sidebarEnd] 12px [channelsEnd] 1fr [end]",
            12.0,
            true,
        ),
        (
            "[start] min-content [guildsEnd] min-content [sidebarEnd] 312px [channelsEnd] 1fr [end]",
            312.0,
            true,
        ),
    ];
    for (property, size, has_folders) in rules {
        let parsed = Template::parse(property).unwrap();
        let intrinsic = Track {
            min: Breadth::MinContent,
            max: Breadth::MinContent,
        };
        let mut tracks = vec![intrinsic; if has_folders { 2 } else { 1 }];
        tracks.push(Track {
            min: Breadth::Pixels(size),
            max: Breadth::Pixels(size),
        });
        tracks.push(Track {
            min: Breadth::Auto,
            max: Breadth::Fraction(1.0),
        });
        assert_eq!(parsed.tracks, tracks);
        assert_eq!(parsed.tracks[0].to_taffy(16.0, 2.0), Some([0x0b; 2]));
        let width = (u64::from((size * 2.0).to_bits()) << 32) | 1;
        assert_eq!(
            parsed.tracks[parsed.tracks.len() - 2].to_taffy(16.0, 2.0),
            Some([width; 2])
        );
        assert_eq!(
            parsed.tracks.last().unwrap().to_taffy(16.0, 2.0),
            Some([3, 0x3f80_0000_0000_0013])
        );
        let mut names = vec![vec!["start"], vec!["guildsEnd"]];
        if has_folders {
            names.push(vec!["sidebarEnd"]);
        }
        names.extend([vec!["channelsEnd"], vec!["end"]]);
        assert_eq!(parsed.lines, names);
    }
    let parsed = Template::parse("[start same-line] minmax(0, 1fr) [Middle] 25% 1.5rem [end]").unwrap();
    assert_eq!(
        parsed.lines,
        [vec!["start", "same-line"], vec!["Middle"], vec![], vec!["end"]]
    );
    assert_eq!(
        parsed.tracks[0],
        Track {
            min: Breadth::Pixels(0.0),
            max: Breadth::Fraction(1.0)
        }
    );
    // GPUI's own uniform tracks use this same minmax(0, 1fr) representation.
    assert_eq!(parsed.tracks[0].to_taffy(16.0, 2.0), Some([1, 0x3f80_0000_0000_0013]));
    assert_eq!(parsed.tracks[1].max, Breadth::Percent(0.25));
    assert_eq!(parsed.tracks[2].max, Breadth::Rem(1.5));
    assert_eq!(parsed.tracks[1].to_taffy(16.0, 2.0), Some([0x3e80_0000_0000_0005; 2]));
    assert_eq!(parsed.tracks[2].to_taffy(16.0, 2.0), Some([0x4240_0000_0000_0001; 2]));
    assert_eq!(parsed.tracks[2].to_taffy(f32::MAX, 2.0), None);
    assert!(Template::parse("none").unwrap().tracks.is_empty());
    for invalid in [
        "",
        "[start]",
        "none 1fr",
        "minmax(1fr, 2fr)",
        "[span] 1fr",
        "-2px",
        "1e100px",
    ] {
        assert_eq!(Template::parse(invalid), None, "{invalid}");
    }
}
