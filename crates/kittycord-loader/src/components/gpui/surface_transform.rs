use std::ops::Range;

use cssparser::{ParseError, Parser, ParserInput, Token};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Translation {
    pixels: [f32; 2],
    fractions: [f32; 2],
}

impl Default for Translation {
    fn default() -> Self {
        Self {
            pixels: [0.0; 2],
            fractions: [0.0; 2],
        }
    }
}

impl Translation {
    pub(super) fn interpolate(self, to: Self, progress: f32) -> Self {
        let blend =
            |from: [f32; 2], to: [f32; 2]| std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * progress);
        Self {
            pixels: blend(self.pixels, to.pixels),
            fractions: blend(self.fractions, to.fractions),
        }
    }

    pub(super) fn offset(self, size: impl FnOnce() -> Option<[f32; 2]>) -> Option<[f32; 2]> {
        if self.fractions == [0.0; 2] {
            return Some(self.pixels);
        }
        let size = size()?;
        if !size.iter().all(|&value| value.is_finite() && value >= 0.0) {
            return None;
        }
        let offset = std::array::from_fn(|axis| self.fractions[axis].mul_add(size[axis], self.pixels[axis]));
        offset.iter().all(|value| value.is_finite()).then_some(offset)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Transform {
    scale: [f32; 2],
    translation: Translation,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            scale: [1.0; 2],
            translation: Translation::default(),
        }
    }
}

#[cfg(test)]
pub(super) fn translation(text: &str) -> Option<Translation> {
    let transform = Transform::parse(text)?;
    (transform.scale == [1.0; 2]).then_some(transform.translation)
}

impl Transform {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let mut tokens = ParserInput::new(text);
        let mut css = Parser::new(&mut tokens);
        let mut total = Self::default();
        if css.try_parse(|p| p.expect_ident_matching("none")).is_ok() {
            return css.is_exhausted().then_some(total);
        }
        if css.is_exhausted() {
            return None;
        }
        while !css.is_exhausted() {
            let function = css.expect_function().ok()?.to_ascii_lowercase();
            let next = css.parse_nested_block(|p| Self::parse_function(p, &function)).ok()?;
            for axis in 0..2 {
                total.translation.pixels[axis] += total.scale[axis] * next.translation.pixels[axis];
                total.translation.fractions[axis] += total.scale[axis] * next.translation.fractions[axis];
                total.scale[axis] *= next.scale[axis];
            }
        }
        total
            .scale
            .into_iter()
            .chain(total.translation.pixels)
            .chain(total.translation.fractions)
            .all(f32::is_finite)
            .then_some(total)
    }

    fn parse_function<'i>(p: &mut Parser<'i, '_>, function: &str) -> Result<Self, ParseError<'i, ()>> {
        let mut transform = Self::default();
        if matches!(function, "scale" | "scalex" | "scaley") {
            let first = p.expect_number()?;
            transform.scale = match function {
                "scalex" => [first, 1.0],
                "scaley" => [1.0, first],
                _ if p.is_exhausted() => [first, first],
                _ => {
                    p.expect_comma()?;
                    [first, p.expect_number()?]
                }
            };
            return Ok(transform);
        }
        let first = length(p, true)?;
        let zero = (0.0, 0.0);
        let [x, y] = match function {
            "translatex" => [first, zero],
            "translatey" => [zero, first],
            "translate" if p.is_exhausted() => [first, zero],
            "translate" | "translate3d" => {
                p.expect_comma()?;
                let second = length(p, true)?;
                if function == "translate3d" {
                    p.expect_comma()?;
                    if length(p, false)? != zero {
                        return Err(p.new_custom_error(()));
                    }
                }
                [first, second]
            }
            _ => return Err(p.new_custom_error(())),
        };
        transform.translation = Translation {
            pixels: [x.0, y.0],
            fractions: [x.1, y.1],
        };
        Ok(transform)
    }

    pub(super) fn interpolate(self, to: Self, progress: f32) -> Self {
        let scale = std::array::from_fn(|axis| (to.scale[axis] - self.scale[axis]).mul_add(progress, self.scale[axis]));
        Self {
            scale,
            translation: self.translation.interpolate(to.translation, progress),
        }
    }

    pub(super) fn translation(self) -> Translation {
        self.translation
    }

    pub(super) fn has_scale(self) -> bool {
        self.scale != [1.0; 2]
    }

    pub(super) fn scale_at(self, bounds: [f32; 4], origin: Translation) -> Option<Affine> {
        (self.scale != [1.0; 2])
            .then_some(Self {
                translation: Translation::default(),
                ..self
            })?
            .at(bounds, origin)
    }

    pub(super) fn at(self, bounds: [f32; 4], origin: Translation) -> Option<Affine> {
        let [x, y, width, height] = bounds;
        let size = [width, height];
        let translation = self.translation.offset(|| Some(size))?;
        let pivot = origin.offset(|| Some(size))?;
        let start = [x, y];
        let offset =
            std::array::from_fn(|axis| (1.0 - self.scale[axis]).mul_add(start[axis] + pivot[axis], translation[axis]));
        offset.into_iter().all(f32::is_finite).then_some(Affine {
            scale: self.scale,
            offset,
        })
    }
}

fn length<'i>(p: &mut Parser<'i, '_>, percent: bool) -> Result<(f32, f32), ParseError<'i, ()>> {
    match p.next().cloned() {
        Ok(Token::Dimension { value, unit, .. }) if unit.eq_ignore_ascii_case("px") && value.is_finite() => {
            Ok((value, 0.0))
        }
        Ok(Token::Percentage { unit_value, .. }) if percent && unit_value.is_finite() => Ok((0.0, unit_value)),
        Ok(Token::Number { value: 0.0, .. }) => Ok((0.0, 0.0)),
        _ => Err(p.new_custom_error(())),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Affine {
    pub(super) scale: [f32; 2],
    pub(super) offset: [f32; 2],
}

impl Affine {
    pub(super) fn then(self, child: Self) -> Self {
        Self {
            scale: std::array::from_fn(|axis| self.scale[axis] * child.scale[axis]),
            offset: std::array::from_fn(|axis| self.scale[axis].mul_add(child.offset[axis], self.offset[axis])),
        }
    }

    pub(super) fn bounds(self, bounds: [f32; 4]) -> Option<[f32; 4]> {
        let mut output = [0.0; 4];
        for axis in 0..2 {
            let first = self.scale[axis].mul_add(bounds[axis], self.offset[axis]);
            let second = self.scale[axis].mul_add(bounds[axis] + bounds[axis + 2], self.offset[axis]);
            // Native hit testing uses an ordered rectangle, including after reflection.
            output[axis] = first.min(second);
            output[axis + 2] = (second - first).abs();
        }
        output.into_iter().all(f32::is_finite).then_some(output)
    }
}

pub(super) fn belongs_to_replay(
    scope: &Range<usize>,
    range: &Range<usize>,
    owner: Option<&[u64]>,
    view: Option<&[u64]>,
    accesses: Option<(&Range<usize>, &Range<usize>)>,
) -> bool {
    let contains = |outer: &Range<usize>, inner: &Range<usize>| outer.start <= inner.start && inner.end <= outer.end;
    if !contains(range, scope) || accesses.is_some_and(|(scope, range)| !contains(range, scope)) {
        return false;
    }
    if scope != range || accesses.is_some_and(|(scope, range)| scope != range) {
        return true;
    }
    // Matching ranges alone are ambiguous: a fresh ancestor can wrap just
    // this cached output. A deeper rendered view proves this scope was inside.
    owner
        .zip(view)
        .is_some_and(|(owner, view)| owner.len() > view.len() && owner.starts_with(view))
}

pub(super) fn center() -> Translation {
    Translation {
        pixels: [0.0; 2],
        fractions: [0.5; 2],
    }
}

pub(super) fn origin(text: &str) -> Option<Translation> {
    #[derive(Clone, Copy)]
    enum Position {
        Center,
        Horizontal(f32),
        Vertical(f32),
        Length(f32, f32),
    }
    impl Position {
        fn parse<'i>(p: &mut Parser<'i, '_>) -> Result<Self, ParseError<'i, ()>> {
            if let Ok(keyword) = p.try_parse(|p| p.expect_ident_cloned()) {
                match keyword.to_ascii_lowercase().as_str() {
                    "center" => return Ok(Self::Center),
                    "left" => return Ok(Self::Horizontal(0.0)),
                    "right" => return Ok(Self::Horizontal(1.0)),
                    "top" => return Ok(Self::Vertical(0.0)),
                    "bottom" => return Ok(Self::Vertical(1.0)),
                    _ => return Err(p.new_custom_error(())),
                }
            }
            let (pixels, fraction) = length(p, true)?;
            Ok(Self::Length(pixels, fraction))
        }

        fn value(self) -> (f32, f32) {
            match self {
                Self::Center => (0.0, 0.5),
                Self::Horizontal(part) | Self::Vertical(part) => (0.0, part),
                Self::Length(pixels, fraction) => (pixels, fraction),
            }
        }
    }
    let mut tokens = ParserInput::new(text);
    let mut css = Parser::new(&mut tokens);
    let first = Position::parse(&mut css).ok()?;
    let second = if css.is_exhausted() {
        Position::Center
    } else {
        Position::parse(&mut css).ok()?
    };
    if !css.is_exhausted() {
        let (z, _) = length(&mut css, false).ok()?;
        if z != 0.0 || !css.is_exhausted() {
            return None;
        }
    }
    let (x, y) = match (first, second) {
        (_, Position::Horizontal(_)) | (Position::Vertical(_), _) => (second, first),
        _ => (first, second),
    };
    if matches!(x, Position::Vertical(_)) || matches!(y, Position::Horizontal(_)) {
        return None;
    }
    let x = x.value();
    let y = y.value();
    Some(Translation {
        pixels: [x.0, y.0],
        fractions: [x.1, y.1],
    })
}

#[test]
fn surface_transform_preserves_collapsible_ui_origin_and_function_order() {
    let bounds = [100.0, 20.0, 40.0, 12.0];
    let right_center = origin("right center").unwrap();
    for (factor, expected) in [
        (0.0, [140.0, 14.0, 0.0, 12.0]),
        (0.5, [120.0, 14.0, 20.0, 12.0]),
        (1.0, [100.0, 14.0, 40.0, 12.0]),
        (-1.0, [140.0, 14.0, 40.0, 12.0]),
    ] {
        let input = format!("translateY(-50%) scaleX({factor})");
        assert_eq!(
            Transform::parse(&input)
                .unwrap()
                .at(bounds, right_center)
                .unwrap()
                .bounds(bounds),
            Some(expected)
        );
    }
    let a = Transform::parse("scaleX(.5) translateX(20px)").unwrap();
    let b = Transform::parse("translateX(20px) scaleX(.5)").unwrap();
    assert_eq!(
        a.at(bounds, right_center).unwrap().bounds(bounds),
        Some([130.0, 20.0, 20.0, 12.0])
    );
    assert_eq!(
        b.at(bounds, right_center).unwrap().bounds(bounds),
        Some([140.0, 20.0, 20.0, 12.0])
    );
    assert_eq!(
        translation("translateY(-50%) scaleX(1)")
            .unwrap()
            .offset(|| Some([40.0, 12.0])),
        Some([0.0, -6.0])
    );
    assert!(Transform::parse("translateY(-50%) scaleX(1e100)").is_none());
}

#[test]
fn surface_transform_composes_descendant_rectangles_and_origin_keywords() {
    let layout = [100.0, 20.0, 40.0, 12.0];
    let child = [108.0, 24.0, 16.0, 6.0];
    let parent = Transform::parse("scaleX(.5)")
        .unwrap()
        .at(layout, origin("right").unwrap())
        .unwrap();
    let nested = Transform::parse("translateX(2px) scaleX(-1)")
        .unwrap()
        .at(child, origin("bottom right").unwrap())
        .unwrap();
    assert_eq!(parent.then(nested).bounds(child), Some([133.0, 24.0, 8.0, 6.0]));
    assert_eq!(origin("right bottom"), origin("bottom right"));
    assert_eq!(
        origin("15px 100%").unwrap().offset(|| Some([20.0, 40.0])),
        Some([15.0, 40.0])
    );
    assert!(origin("left right").is_none());
    assert!(origin("bottom top").is_none());
}
