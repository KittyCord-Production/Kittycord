use std::collections::BTreeMap;

use cssparser::{ParseError, Parser, ParserInput, Token};
use serde_json::Value as Json;

use super::surface_style_layout::ComputedFields;

pub(super) const SIZES: [&str; 7] = [
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "flex-basis",
];
pub(super) const GAPS: [&str; 2] = ["column-gap", "row-gap"];
pub(super) const INSET: [&str; 4] = ["top", "right", "bottom", "left"];
pub(super) const PADDING: [&str; 4] = ["padding-top", "padding-right", "padding-bottom", "padding-left"];

pub(super) const BORDERS: [&str; 4] = [
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
];
pub(super) const RADII: [&str; 4] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
];
pub(super) const FLEX: [&str; 2] = ["flex-grow", "flex-shrink"];
pub(super) const OVERFLOW: [&str; 2] = ["overflow-x", "overflow-y"];
pub(super) const ALIGNMENT: [&str; 2] = ["align-items", "justify-content"];

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    Scalar(u32, f32),
    Number(f32),
    Enum(u8),
    Fixed,
    ZIndex(Option<i32>),
    Color([f32; 4]),
    Transform(super::surface_transform::Transform),
    TransformOrigin(Translation),
    Transition(super::surface_transition::Declaration),
    PointerEvents(Option<bool>),
    GridTemplate(std::sync::Arc<super::surface_grid::template::Template>),
    Picture(Option<std::sync::Arc<Picture>>),
}

#[derive(Debug, PartialEq)]
pub(super) struct Picture {
    pub(super) url: String,
    pub(super) tint: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Length {
    Pixels(f32),
    Fraction(f32),
    Auto,
}

impl Length {
    pub(super) fn from_scalar(tag: u32, value: f32) -> Option<Self> {
        match tag {
            0 if value.is_finite() => Some(Self::Pixels(value)),
            2 if value.is_finite() => Some(Self::Fraction(value)),
            u32::MAX => Some(Self::Auto),
            _ => None,
        }
    }

    pub(super) unsafe fn read(slot: *const u8) -> Option<Self> {
        // SAFETY: the caller supplies an initialized length field in native Style.
        let tag = unsafe { slot.cast::<u32>().read_unaligned() };
        match tag {
            0 | 2 => {
                // SAFETY: these two tags carry a float; Auto need not initialize this part.
                let value = unsafe { slot.add(4).cast::<f32>().read_unaligned() };
                Self::from_scalar(tag, value)
            }
            u32::MAX => Some(Self::Auto),
            _ => None,
        }
    }

    pub(super) fn resolve(self, reference: f32) -> Option<f32> {
        let pixels = match self {
            Self::Pixels(pixels) => pixels,
            Self::Fraction(fraction) => reference * fraction,
            Self::Auto => return None,
        };
        pixels.is_finite().then_some(pixels)
    }
}

impl std::fmt::Display for Length {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pixels(value) => write!(f, "{value:.2}px"),
            Self::Fraction(value) => write!(f, "{:.2}%", value * 100.0),
            Self::Auto => f.write_str("auto"),
        }
    }
}

pub(super) fn css_property(name: &str) -> String {
    let mut property = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_uppercase() {
            property.push('-');
            property.push(character.to_ascii_lowercase());
        } else {
            property.push(character);
        }
    }
    match property.as_str() {
        "background-color" => "background".into(),
        // GPUI lays these surfaces out in horizontal writing mode.
        "inline-size" => "width".into(),
        "min-inline-size" => "min-width".into(),
        "max-inline-size" => "max-width".into(),
        "block-size" => "height".into(),
        "min-block-size" => "min-height".into(),
        "max-block-size" => "max-height".into(),
        _ => property,
    }
}

pub(super) fn paint_property(name: &str) -> bool {
    matches!(name, "opacity" | "color" | "background" | "border-color")
}

pub(super) fn field(name: &str, fields: &ComputedFields) -> Option<usize> {
    match name {
        "opacity" => return Some(fields.opacity),
        "font-size" => return fields.font_size,
        "font-weight" => return fields.font_weight,
        "display" => return fields.display,
        "position" => return fields.position,
        "flex-wrap" => return fields.flex_wrap,
        "color" => return fields.foreground,
        "background" => return Some(fields.background),
        "border-color" => return Some(fields.border_color),
        _ => {}
    }
    [
        (&SIZES[..], &fields.sizes[..]),
        (&INSET[..], &fields.inset[..]),
        (&GAPS[..], &fields.gap[..]),
        (&PADDING[..], &fields.padding[..]),
        (&BORDERS[..], &fields.borders[..]),
        (&RADII[..], &fields.radii[..]),
        (&FLEX[..], &fields.flex_factors[..]),
        (&OVERFLOW[..], &fields.overflow[..]),
        (&ALIGNMENT[..], &fields.alignment[..]),
    ]
    .into_iter()
    .find_map(|(names, offsets)| offsets[names.iter().position(|candidate| *candidate == name)?])
}

pub(super) fn enum_values(name: &str) -> &'static [(u8, &'static str)] {
    const ALIGN: &[(u8, &str)] = &[
        (0, "start"),
        (1, "end"),
        (2, "flex-start"),
        (3, "flex-end"),
        (4, "center"),
        (6, "space-between"),
        (7, "space-evenly"),
    ];
    match name {
        "display" => &[(0, "block"), (1, "flex"), (2, "grid"), (3, "none")],
        "position" => &[(0, "relative"), (1, "absolute")],
        "background-size" | "object-fit" => &[(1, "contain"), (2, "cover")],
        "flex-wrap" => &[(0, "nowrap"), (1, "wrap"), (2, "wrap-reverse")],
        "overflow-x" | "overflow-y" => &[(0, "visible"), (2, "hidden")],
        "align-items" => &ALIGN[..5],
        "justify-content" => ALIGN,
        _ => &[],
    }
}

pub(super) fn parse(name: &str, text: &str) -> Option<Value> {
    if matches!(name, "grid-template-rows" | "grid-template-columns") {
        return super::surface_grid::template::Template::parse(text)
            .map(std::sync::Arc::new)
            .map(Value::GridTemplate);
    }
    if matches!(name, "background-image" | "content") || (name == "background" && text.contains("url(")) {
        return picture(text).map(Value::Picture);
    }
    if name == "pointer-events" {
        return match text.to_ascii_lowercase().as_str() {
            "none" => Some(Value::PointerEvents(Some(false))),
            "auto" | "initial" => Some(Value::PointerEvents(Some(true))),
            "inherit" | "unset" => Some(Value::PointerEvents(None)),
            _ => None,
        };
    }
    if name == "transition" || name.starts_with("transition-") {
        return super::surface_transition::parse(name, text).map(Value::Transition);
    }
    if name == "transform" {
        return super::surface_transform::Transform::parse(text).map(Value::Transform);
    }
    if name == "transform-origin" {
        return super::surface_transform::origin(text).map(Value::TransformOrigin);
    }
    if name == "opacity" {
        let value: f32 = text.parse().ok()?;
        return (0.0..=1.0).contains(&value).then_some(Value::Scalar(1, value));
    }
    if name == "font-size" {
        let (tag, value) = text
            .strip_suffix("rem")
            .map_or((0, text.trim_end_matches("px")), |text| (1, text));
        let value: f32 = value.trim().parse().ok()?;
        let max = if tag == 0 { 1024.0 } else { 64.0 };
        return (value > 0.0 && value <= max).then_some(Value::Scalar(tag, value));
    }
    if name == "font-weight" {
        let value: f32 = text.parse().ok()?;
        return (1.0..=1000.0).contains(&value).then_some(Value::Scalar(1, value));
    }
    if paint_property(name) {
        let color = if text.eq_ignore_ascii_case("transparent") {
            [0.0; 4]
        } else {
            crate::api::styles::parse_css_color(text)?.0
        };
        return Some(Value::Color(color));
    }
    if name == "z-index" {
        return if text.eq_ignore_ascii_case("auto") {
            Some(Value::ZIndex(None))
        } else {
            text.parse::<i32>().ok().map(|value| Value::ZIndex(Some(value)))
        };
    }
    if name == "position" && text.eq_ignore_ascii_case("fixed") {
        return Some(Value::Fixed);
    }
    let variants = enum_values(name);
    if !variants.is_empty() {
        return variants
            .iter()
            .find_map(|&(tag, label)| (text == label).then_some(Value::Enum(tag)));
    }
    if FLEX.contains(&name) {
        let value: f32 = text.parse().ok()?;
        return (value.is_finite() && value >= 0.0).then_some(Value::Number(value));
    }
    if text == "normal" && GAPS.contains(&name) {
        return Some(Value::Scalar(0, 0.0));
    }
    if text == "auto" {
        return (SIZES.contains(&name) || INSET.contains(&name)).then_some(Value::Scalar(u32::MAX, 0.0));
    }
    let (text, tag, scale) = if let Some(value) = text.strip_suffix('%') {
        if BORDERS.contains(&name) || RADII.contains(&name) {
            return None;
        }
        (value, 2, 0.01)
    } else {
        (text.trim_end_matches("px"), 0, 1.0)
    };
    let value: f32 = text.trim().parse().ok()?;
    (value.is_finite() && (value >= 0.0 || INSET.contains(&name))).then_some(Value::Scalar(tag, value * scale))
}

fn picture(text: &str) -> Option<Option<std::sync::Arc<Picture>>> {
    if text.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let mut input = ParserInput::new(text);
    let mut layers = Parser::new(&mut input);
    let mut tint = None;
    loop {
        let url = match layers.next().ok()?.clone() {
            Token::UnquotedUrl(url) => url,
            Token::Function(name) => {
                let parsed: Result<_, ParseError<()>> = layers.parse_nested_block(|block| {
                    if name.eq_ignore_ascii_case("url") {
                        return Ok(Some(block.expect_string_cloned()?));
                    }
                    if name.eq_ignore_ascii_case("linear-gradient") {
                        let stops = block.parse_comma_separated(|stop| {
                            let start = stop.position();
                            while stop.next().is_ok() {}
                            Ok(stop.slice_from(start).trim())
                        })?;
                        // One colour all the way through is how CSS dims the picture below it.
                        if stops.iter().all(|stop| stop == &stops[0]) {
                            tint = crate::api::styles::parse_css_color(stops[0]).map(|(hsla, _)| hsla);
                        }
                    }
                    Ok(None)
                });
                match parsed.ok()? {
                    Some(url) => url,
                    None => continue,
                }
            }
            _ => continue,
        };
        return url.starts_with("https://").then(|| {
            Some(std::sync::Arc::new(Picture {
                url: url.to_string(),
                tint,
            }))
        });
    }
}

fn shorthand(name: &str, text: &str) -> Option<Box<[(&'static str, Value)]>> {
    let parts: Vec<_> = text.split_ascii_whitespace().take(5).collect();
    match name {
        "flex" => {
            let (grow, shrink, basis) = match parts.as_slice() {
                ["none"] => ("0", "0", "auto"),
                ["auto"] => ("1", "1", "auto"),
                ["initial"] => ("0", "1", "auto"),
                [grow] if parse("flex-grow", grow).is_some() => (*grow, "1", "0%"),
                [basis] => ("1", "1", *basis),
                [grow, shrink] if parse("flex-shrink", shrink).is_some() => (*grow, *shrink, "0%"),
                [grow, basis] => (*grow, "1", *basis),
                [grow, shrink, basis] => (*grow, *shrink, *basis),
                _ => return None,
            };
            // A unitless number in the basis position is valid only when it is zero.
            if basis.parse::<f32>().is_ok_and(|value| value != 0.0) {
                return None;
            }
            expand(["flex-grow", "flex-shrink", "flex-basis"], [grow, shrink, basis])
        }
        "gap" | "overflow" | "padding-block" | "padding-inline" => {
            let (first, second) = match parts.as_slice() {
                [value] => (*value, *value),
                [first, second] => (*first, *second),
                _ => return None,
            };
            let names = match name {
                "gap" => ["row-gap", "column-gap"],
                "overflow" => OVERFLOW,
                "padding-block" => ["padding-top", "padding-bottom"],
                _ => ["padding-left", "padding-right"],
            };
            expand(names, [first, second])
        }
        "padding" | "inset" | "border-width" | "border-radius" => {
            let values = match parts.as_slice() {
                [a] => [*a; 4],
                [a, b] => [*a, *b, *a, *b],
                [a, b, c] => [*a, *b, *c, *b],
                [a, b, c, d] => [*a, *b, *c, *d],
                _ => return None,
            };
            let names = match name {
                "padding" => PADDING,
                "inset" => INSET,
                "border-width" => BORDERS,
                _ => RADII,
            };
            expand(names, values)
        }
        _ => None,
    }
}

fn expand<const N: usize>(names: [&'static str; N], values: [&str; N]) -> Option<Box<[(&'static str, Value)]>> {
    names
        .into_iter()
        .zip(values)
        .map(|(name, value)| Some((name, parse(name, value)?)))
        .collect()
}

pub(super) use super::surface_transform::Translation;
#[cfg(test)]
use super::surface_transform::translation;

pub(super) unsafe fn apply(out: *mut u8, fields: &ComputedFields, name: &str, value: Value) {
    let Some(at) = field(name, fields) else { return };
    // SAFETY: the native resolver initialized out and the locator verified these fields.
    unsafe {
        let slot = out.add(at);
        match value {
            Value::Scalar(tag, value) => {
                slot.cast::<u32>().write_unaligned(tag);
                slot.add(4).cast::<f32>().write_unaligned(value);
            }
            Value::Number(value) => slot.cast::<f32>().write_unaligned(value),
            Value::Enum(value) => slot.write(value),
            Value::Color(color) if name == "background" => {
                // Match GPUI's solid background builder, including a previously absent fill.
                slot.cast::<u64>().write_unaligned(0);
                slot.add(8).cast::<[f32; 4]>().write_unaligned(color);
            }
            Value::ZIndex(_)
            | Value::Fixed
            | Value::Transform(_)
            | Value::TransformOrigin(_)
            | Value::Transition(_)
            | Value::PointerEvents(_)
            | Value::GridTemplate(_)
            | Value::Picture(_) => {}
            Value::Color(color) => {
                slot.cast::<u32>().write_unaligned(1);
                slot.add(4).cast::<[f32; 4]>().write_unaligned(color);
            }
        }
    }
}

/// Resolve fixed lengths against the original viewport before native layout.
pub(super) unsafe fn apply_fixed_layout(out: *mut u8, fields: &ComputedFields, viewport: [f32; 2]) {
    let Some(position) = fields.position else { return };
    // SAFETY: all mapped fields refer to the initialized Style returned by GPUI.
    unsafe {
        // GPUI's absolute mode removes the surface from the parent's flow.
        out.add(position).write(1);
        let resolve_fraction = |offset: Option<usize>, reference| -> Option<Length> {
            let slot = out.add(offset?);
            let length = Length::read(slot)?;
            if matches!(length, Length::Fraction(_)) {
                let pixels = length.resolve(reference)?;
                write_pixels(slot, pixels);
                return Some(Length::Pixels(pixels));
            }
            Some(length)
        };
        for (axis, (start, end)) in [(3, 1), (0, 2)].into_iter().enumerate() {
            let extent = viewport[axis];
            let start = resolve_fraction(fields.inset[start], extent);
            let end = resolve_fraction(fields.inset[end], extent);
            if matches!(resolve_fraction(fields.sizes[axis], extent), Some(Length::Auto))
                && let (Some(start), Some(end), Some(size)) = (start, end, fields.sizes[axis])
                && let (Some(start), Some(end)) = (start.resolve(extent), end.resolve(extent))
            {
                let pixels = extent - start - end;
                if pixels.is_finite() {
                    write_pixels(out.add(size), pixels.max(0.0));
                }
            }
            resolve_fraction(fields.sizes[axis + 2], extent);
            resolve_fraction(fields.sizes[axis + 4], extent);
        }
        for padding in fields.padding {
            resolve_fraction(padding, viewport[0]);
        }
    }
}

unsafe fn write_pixels(slot: *mut u8, value: f32) {
    // SAFETY: the caller owns an initialized native length slot.
    unsafe {
        slot.cast::<u32>().write_unaligned(0);
        slot.add(4).cast::<f32>().write_unaligned(value);
    }
}

#[test]
fn surface_style_serializes_supported_native_inputs() {
    assert_eq!(parse("width", "120px"), Some(Value::Scalar(0, 120.0)));
    assert_eq!(parse("width", "50%"), Some(Value::Scalar(2, 0.5)));
    assert_eq!(parse("width", "auto"), Some(Value::Scalar(u32::MAX, 0.0)));
    assert_eq!(parse("position", "fixed"), Some(Value::Fixed));
    assert_eq!(parse("position", "absolute"), Some(Value::Enum(1)));
    assert_eq!(parse("column-gap", "auto"), None);
    assert_eq!(parse("opacity", "0.15"), Some(Value::Scalar(1, 0.15)));
    assert_eq!(parse("opacity", "1.1"), None);
    assert_eq!(
        parse("border-color", "#ff0000"),
        Some(Value::Color([0.0, 1.0, 0.5, 1.0]))
    );
    assert_eq!(parse("height", "NaN"), None);
    assert_eq!(parse("height", "-2px"), None);
    assert_eq!(parse("top", "-2px"), Some(Value::Scalar(0, -2.0)));
    assert_eq!(parse("left", "auto"), Some(Value::Scalar(u32::MAX, 0.0)));
    assert_eq!(parse("font-size", "18px"), Some(Value::Scalar(0, 18.0)));
    assert_eq!(parse("font-size", "1.5rem"), Some(Value::Scalar(1, 1.5)));
    assert_eq!(parse("font-size", "150%"), None);
    assert_eq!(parse("font-weight", "700"), Some(Value::Scalar(1, 700.0)));
    assert_eq!(parse("border-top-width", "2px"), Some(Value::Scalar(0, 2.0)));
    assert_eq!(parse("border-top-left-radius", "25%"), None);
    assert_eq!(parse("flex-grow", "2"), Some(Value::Number(2.0)));
    assert_eq!(parse("flex-grow", "2px"), None);
    assert_eq!(parse("display", "grid"), Some(Value::Enum(2)));
    assert_eq!(parse("flex-wrap", "wrap"), Some(Value::Enum(1)));
    assert_eq!(parse("justify-content", "space-between"), Some(Value::Enum(6)));
    assert_eq!(parse("align-items", "space-between"), None);
    assert_eq!(
        translation("translate3d(12px, -4px, 0)").unwrap().offset(|| None),
        Some([12.0, -4.0])
    );
    let mixed = translation("translateX(4px) translate3d(25%, -50%, 0)").unwrap();
    assert_eq!(mixed.offset(|| Some([40.0, 60.0])), Some([14.0, -30.0]));
    assert_eq!(mixed.offset(|| Some([80.0, 30.0])), Some([24.0, -15.0]));
    assert_eq!(mixed.offset(|| None), None);
    assert_eq!(translation("translate3d(12px, 0, 1px)"), None);
    assert_eq!(translation("translate3d(12px, 0, 0%)"), None);
    assert_eq!(translation("translate(2px) scale(2)"), None);
}

#[test]
fn surface_style_reads_pictures_with_one_flat_tint() {
    let read = |name: &str, text: &str| match parse(name, text) {
        Some(Value::Picture(Some(picture))) => Some((picture.url.clone(), picture.tint)),
        _ => None,
    };
    let url = || "https://a.test/a.png".to_owned();
    assert_eq!(
        read("background-image", "url(https://a.test/a.png)"),
        Some((url(), None))
    );
    assert_eq!(
        read("content", "url('https://a.test/a.png') / \"home\""),
        Some((url(), None))
    );
    assert_eq!(
        read(
            "background",
            "linear-gradient(rgba(0, 0, 0, .5), rgba(0, 0, 0, .5)), url(\"https://a.test/a.png\") center / cover"
        ),
        Some((url(), Some([0.0, 0.0, 0.0, 0.5])))
    );
    assert_eq!(
        read(
            "background-image",
            "linear-gradient(red, blue), url(https://a.test/a.png)"
        ),
        Some((url(), None))
    );
    assert_eq!(parse("background-image", "none"), Some(Value::Picture(None)));
    assert_eq!(parse("background-image", "url(file:///c:/a.png)"), None);
    assert_eq!(parse("background", "#000"), Some(Value::Color([0.0, 0.0, 0.0, 1.0])));
}

#[derive(Default)]
pub(crate) struct SurfaceStyle {
    pub(super) properties: Vec<(String, PropertyValue)>,
    pub(super) variables: BTreeMap<String, String>,
}

#[derive(Clone)]
pub(super) enum PropertyValue {
    Native(Value),
    Longhands(Box<[(&'static str, Value)]>),
    Deferred(String),
}

impl PropertyValue {
    pub(super) fn parse(property: &str, value: &str) -> Option<Self> {
        if value.contains("var(") {
            Some(Self::Deferred(value.to_owned()))
        } else {
            Self::resolve(property, value)
        }
    }

    pub(super) fn resolve(property: &str, value: &str) -> Option<Self> {
        match property {
            "flex" | "gap" | "overflow" | "inset" | "padding" | "padding-block" | "padding-inline" | "border-width"
            | "border-radius" => shorthand(property, value).map(Self::Longhands),
            _ => parse(property, value).map(Self::Native),
        }
    }
}

impl SurfaceStyle {
    pub(crate) fn parse(properties: impl IntoIterator<Item = (String, Json)>) -> Self {
        let mut style = Self::default();
        for (name, value) in properties {
            let value = match value {
                Json::String(value) => value,
                Json::Number(value) => value.to_string(),
                _ => continue,
            };
            if name.starts_with("--") {
                style.variables.insert(name, value.trim().to_owned());
            } else {
                let name = css_property(&name);
                if let Some(value) = PropertyValue::parse(&name, value.trim()) {
                    style.properties.push((name, value));
                }
            }
        }
        style
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.properties.is_empty() && self.variables.is_empty()
    }

    pub(crate) fn has_pointer_events(&self) -> bool {
        self.properties.iter().any(|(name, _)| name == "pointer-events")
    }

    pub(crate) fn has_transition(&self) -> bool {
        self.properties
            .iter()
            .any(|(name, _)| name == "transition" || name.starts_with("transition-"))
    }

    pub(crate) fn has_placement(&self) -> bool {
        self.properties
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "transform" | "position"))
    }

    pub(crate) fn has_variables(&self) -> bool {
        !self.variables.is_empty()
    }
}
