use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use cssparser::{Parser, ParserInput, Token};

#[cfg(test)]
use super::surface_style::Translation;
use super::surface_transform::Transform;
use crate::plugin_api::surface_classes::ElementId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Curve(pub(super) [f32; 4]);

impl Curve {
    const EASE: Self = Self([0.25, 0.1, 0.25, 1.0]);

    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "ease" => Self::EASE,
            "linear" => Self([0.0, 0.0, 1.0, 1.0]),
            "ease-in" => Self([0.42, 0.0, 1.0, 1.0]),
            "ease-out" => Self([0.0, 0.0, 0.58, 1.0]),
            "ease-in-out" => Self([0.42, 0.0, 0.58, 1.0]),
            _ => return None,
        })
    }

    fn sample(self, fraction: f32) -> f32 {
        if fraction <= 0.0 || fraction >= 1.0 {
            return fraction.clamp(0.0, 1.0);
        }
        let [x1, y1, x2, y2] = self.0;
        let bezier = |t: f32, p1: f32, p2: f32| {
            let u = 1.0 - t;
            3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
        };
        let (mut lower, mut upper) = (0.0, 1.0);
        for _ in 0..14 {
            let t = (lower + upper) / 2.0;
            if bezier(t, x1, x2) < fraction {
                lower = t;
            } else {
                upper = t;
            }
        }
        bezier((lower + upper) / 2.0, y1, y2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Timing {
    pub(super) applies: bool,
    pub(super) duration: f32,
    pub(super) delay: f32,
    pub(super) curve: Curve,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            applies: true,
            duration: 0.0,
            delay: 0.0,
            curve: Curve::EASE,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Property {
    Opacity,
    Transform,
}

impl Property {
    fn name(self) -> &'static str {
        match self {
            Self::Opacity => "opacity",
            Self::Transform => "transform",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Declaration {
    Transition { opacity: Timing, transform: Timing },
    Delay(f32),
    Duration(f32),
    Property { opacity: bool, transform: bool },
    Easing(Curve),
}

impl Declaration {
    pub(super) fn apply(self, property: Property, timing: &mut Timing) {
        match self {
            Self::Transition { opacity, transform } => {
                *timing = match property {
                    Property::Opacity => opacity,
                    Property::Transform => transform,
                };
            }
            Self::Delay(delay) => timing.delay = delay,
            Self::Duration(duration) => timing.duration = duration,
            Self::Property { opacity, transform } => {
                timing.applies = match property {
                    Property::Opacity => opacity,
                    Property::Transform => transform,
                };
            }
            Self::Easing(curve) => timing.curve = curve,
        }
    }

    pub(super) fn affects(self, property: Property) -> bool {
        let mut timing = Timing::default();
        self.apply(property, &mut timing);
        timing.applies
    }
}

fn seconds(token: &Token<'_>) -> Option<f32> {
    let Token::Dimension { value, unit, .. } = token else {
        return None;
    };
    let scale = if unit.eq_ignore_ascii_case("ms") {
        0.001
    } else if unit.eq_ignore_ascii_case("s") {
        1.0
    } else {
        return None;
    };
    value.is_finite().then_some(value * scale)
}

fn easing<'i>(token: &Token<'i>, input: &mut Parser<'i, '_>) -> Result<Curve, cssparser::ParseError<'i, ()>> {
    match token {
        Token::Ident(name) => Curve::named(name).ok_or_else(|| input.new_custom_error(())),
        Token::Function(name) if name.eq_ignore_ascii_case("cubic-bezier") => input.parse_nested_block(|input| {
            let x1 = input.expect_number()?;
            input.expect_comma()?;
            let y1 = input.expect_number()?;
            input.expect_comma()?;
            let x2 = input.expect_number()?;
            input.expect_comma()?;
            let y2 = input.expect_number()?;
            if (0.0..=1.0).contains(&x1) && (0.0..=1.0).contains(&x2) && y1.is_finite() && y2.is_finite() {
                Ok(Curve([x1, y1, x2, y2]))
            } else {
                Err(input.new_custom_error(()))
            }
        }),
        _ => Err(input.new_custom_error(())),
    }
}

fn single_transition<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<(Timing, Option<cssparser::CowRcStr<'i>>), cssparser::ParseError<'i, ()>> {
    let mut timing = Timing::default();
    let mut property = None;
    let mut has_curve = false;
    let mut times = 0;
    while !input.is_exhausted() {
        let token = input.next()?.clone();
        if let Some(value) = seconds(&token) {
            match times {
                0 if value >= 0.0 => timing.duration = value,
                1 => timing.delay = value,
                _ => return Err(input.new_custom_error(())),
            }
            times += 1;
        } else if let Ok(curve) = input.try_parse(|input| easing(&token, input)) {
            if has_curve {
                return Err(input.new_custom_error(()));
            }
            timing.curve = curve;
            has_curve = true;
        } else if let Token::Ident(name) = token {
            if property.replace(name).is_some() {
                return Err(input.new_custom_error(()));
            }
        } else {
            return Err(input.new_custom_error(()));
        }
    }
    if property.is_none() && !has_curve && times == 0 {
        return Err(input.new_custom_error(()));
    }
    Ok((timing, property))
}

pub(super) fn parse(name: &str, text: &str) -> Option<Declaration> {
    let mut source = ParserInput::new(text);
    let mut input = Parser::new(&mut source);
    input
        .parse_entirely(|input| {
            Ok(match name {
                "transition" => {
                    let list = input.parse_comma_separated(single_transition)?;
                    if list.len() > 1 && list.iter().any(|(_, name)| name.as_deref() == Some("none")) {
                        return Err(input.new_custom_error(()));
                    }
                    let timing_for = |property: Property| {
                        list.iter()
                            .rev()
                            .find(|(_, name)| {
                                name.as_deref().is_none_or(|name| {
                                    name.eq_ignore_ascii_case("all") || name.eq_ignore_ascii_case(property.name())
                                })
                            })
                            .map(|(timing, _)| *timing)
                            .unwrap_or_else(|| Timing {
                                applies: false,
                                ..Timing::default()
                            })
                    };
                    Declaration::Transition {
                        opacity: timing_for(Property::Opacity),
                        transform: timing_for(Property::Transform),
                    }
                }
                "transition-delay" | "transition-duration" => {
                    let token = input.next()?.clone();
                    let time = seconds(&token).ok_or_else(|| input.new_custom_error(()))?;
                    if name == "transition-delay" {
                        Declaration::Delay(time)
                    } else if time >= 0.0 {
                        Declaration::Duration(time)
                    } else {
                        return Err(input.new_custom_error(()));
                    }
                }
                "transition-property" => {
                    let names = input.parse_comma_separated(|input| Ok(input.expect_ident_cloned()?))?;
                    if names.len() > 1 && names.iter().any(|name| name.eq_ignore_ascii_case("none")) {
                        return Err(input.new_custom_error(()));
                    }
                    let matches = |property: Property| {
                        names
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case("all") || name.eq_ignore_ascii_case(property.name()))
                    };
                    Declaration::Property {
                        opacity: matches(Property::Opacity),
                        transform: matches(Property::Transform),
                    }
                }
                "transition-timing-function" => {
                    let token = input.next()?.clone();
                    Declaration::Easing(easing(&token, input)?)
                }
                _ => return Err(input.new_custom_error(())),
            })
        })
        .ok()
}

#[derive(Clone, Copy)]
struct Transition<T> {
    before: T,
    reversing_start: T,
    shortening: f32,
    started: Instant,
    timing: Timing,
}

impl<T> Transition<T> {
    fn progress(self, now: Instant) -> (f32, bool) {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32() - self.timing.delay;
        if elapsed < 0.0 {
            (0.0, true)
        } else if elapsed >= self.timing.duration {
            (1.0, false)
        } else {
            (self.timing.curve.sample(elapsed / self.timing.duration), true)
        }
    }
}

pub(super) struct Animated<T> {
    target: T,
    fade: Option<Transition<T>>,
    seen: Instant,
}

impl<T: Copy + PartialEq> Animated<T> {
    pub(super) fn new(target: T, now: Instant) -> Self {
        Self {
            target,
            fade: None,
            seen: now,
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) fn target(&self) -> T {
        self.target
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(super) fn start_at(&mut self, now: Instant) {
        if let Some(fade) = &mut self.fade {
            fade.started = now;
        }
    }

    pub(super) fn update(
        &mut self,
        now: Instant,
        target: T,
        mut timing: Timing,
        interpolate: fn(T, T, f32) -> T,
    ) -> (T, bool) {
        self.seen = now;
        let mut current = self.target;
        let mut reversing_start = current;
        let mut shortening = 1.0;
        if let Some(fade) = self.fade {
            let (progress, running) = fade.progress(now);
            if running {
                current = interpolate(fade.before, self.target, progress);
                if target == fade.reversing_start {
                    reversing_start = self.target;
                    shortening = (progress * fade.shortening + 1.0 - fade.shortening)
                        .abs()
                        .clamp(0.0, 1.0);
                }
                if target == self.target && timing.applies {
                    return (current, true);
                }
            }
            self.fade = None;
        }
        self.target = target;
        if !timing.applies || target == current {
            return (target, false);
        }
        timing.duration *= shortening;
        if timing.delay < 0.0 {
            timing.delay *= shortening;
        }
        if timing.duration + timing.delay <= 0.0 {
            return (target, false);
        }
        let fade = Transition {
            before: current,
            reversing_start,
            shortening,
            started: now,
            timing,
        };
        let (progress, running) = fade.progress(now);
        self.fade = running.then_some(fade);
        (interpolate(current, target, progress), running)
    }
}

thread_local! {
    static OPACITY: RefCell<HashMap<ElementId, Animated<f32>>> = RefCell::new(HashMap::new());
    static TRANSFORMS: RefCell<HashMap<ElementId, Animated<Transform>>> = RefCell::new(HashMap::new());
}

fn remembered<T: Copy + PartialEq>(
    entries: &mut HashMap<ElementId, Animated<T>>,
    id: ElementId,
    value: T,
    now: Instant,
) -> &mut Animated<T> {
    const CAPACITY: usize = 1024;
    const TRIM: usize = CAPACITY / 4;
    if entries.len() >= CAPACITY && !entries.contains_key(&id) {
        // Native view rebuilds can churn through many IDs. Trim a batch and
        // keep transitions that are still running ahead of idle entries.
        let mut ages: Vec<_> = entries
            .iter()
            .map(|(&key, entry)| {
                let running = entry.fade.is_some_and(|fade| fade.progress(now).1);
                (key, (running, entry.seen))
            })
            .collect();
        let (oldest, _, _) = ages.select_nth_unstable_by_key(TRIM, |&(_, age)| age);
        for &(key, _) in oldest.iter() {
            entries.remove(&key);
        }
    }
    entries.entry(id).or_insert_with(|| Animated::new(value, now))
}

fn opacity_lerp(start: f32, end: f32, progress: f32) -> f32 {
    (start + (end - start) * progress).clamp(0.0, 1.0)
}

pub(super) fn animate_opacity(id: ElementId, value: f32, timing: Timing) -> (f32, bool) {
    let now = Instant::now();
    OPACITY.with_borrow_mut(|entries| remembered(entries, id, value, now).update(now, value, timing, opacity_lerp))
}

// Style resolution has the exact mounted ID even on an element's first
// prepaint. Use it to initialize history without retargeting an active animation.
pub(super) fn remember_transform(id: ElementId, value: Transform) {
    TRANSFORMS.with_borrow_mut(|entries| {
        remembered(entries, id, value, Instant::now());
    });
}

pub(super) fn animate_transform(id: ElementId, value: Transform, timing: Timing) -> (Transform, bool) {
    let now = Instant::now();
    TRANSFORMS.with_borrow_mut(|entries| {
        remembered(entries, id, value, now).update(now, value, timing, Transform::interpolate)
    })
}

#[test]
fn surface_transition_history_keeps_running_animations_when_it_trims() {
    use std::time::Duration;

    let start = Instant::now();
    let now = start + Duration::from_millis(50);
    let mut history = HashMap::new();
    let running = ElementId::Surface(0);
    let animation = remembered(&mut history, running, 0.0, start);
    let timing = Timing {
        applies: true,
        duration: 0.2,
        ..Timing::default()
    };
    assert!(animation.update(start, 1.0, timing, opacity_lerp).1);

    for id in 1..=1024 {
        remembered(&mut history, ElementId::Surface(id), 1.0, now);
    }

    assert!(history.contains_key(&running));
    assert!(history.contains_key(&ElementId::Surface(1024)));
    assert!(history.len() <= 1024);
}

#[test]
fn surface_opacity_transition_honours_delay_reversal_and_cancellation() {
    use std::time::Duration;
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let mut opacity = Animated {
        target: 0.0,
        fade: None,
        seen: start,
    };
    let timing = Timing {
        duration: 0.1,
        delay: 0.02,
        curve: Curve::named("linear").unwrap(),
        ..Timing::default()
    };
    assert_eq!(opacity.update(at(0), 1.0, timing, opacity_lerp), (0.0, true));
    assert_eq!(opacity.update(at(10), 1.0, timing, opacity_lerp), (0.0, true));
    let (half, running) = opacity.update(at(70), 1.0, timing, opacity_lerp);
    assert!(running);
    assert!((half - 0.5).abs() < 0.001);

    let reversing = Timing { delay: 0.0, ..timing };
    let (reversed_from, running) = opacity.update(at(70), 0.0, reversing, opacity_lerp);
    assert!(running);
    assert!((reversed_from - half).abs() < 0.001);
    assert_eq!(opacity.update(at(130), 0.0, reversing, opacity_lerp), (0.0, false));

    let negative_delay = Timing { delay: -0.02, ..timing };
    let (advanced, running) = opacity.update(at(140), 1.0, negative_delay, opacity_lerp);
    assert!(running);
    assert!((advanced - 0.2).abs() < 0.001);
    assert_eq!(
        opacity.update(
            at(150),
            1.0,
            Timing {
                applies: false,
                ..timing
            },
            opacity_lerp,
        ),
        (1.0, false)
    );
}

#[test]
fn surface_transform_transition_uses_its_own_timing_and_live_bounds() {
    use super::surface_style::{self, Value};
    use std::time::Duration;
    let declaration = parse("transition", "opacity 80ms ease, transform 160ms linear").unwrap();
    let mut opacity = Timing::default();
    let mut transform = Timing::default();
    declaration.apply(Property::Opacity, &mut opacity);
    declaration.apply(Property::Transform, &mut transform);
    assert!((opacity.duration - 0.08).abs() < 0.00001);
    assert!((transform.duration - 0.16).abs() < 0.00001);

    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let initial = Translation::default();
    let Value::Transform(target) = surface_style::parse("transform", "translate(50%, 12px)").unwrap() else {
        panic!("expected a translation");
    };
    let target = target.translation();
    let mut state = Animated {
        target: initial,
        fade: None,
        seen: start,
    };
    assert_eq!(
        state.update(at(0), target, transform, Translation::interpolate),
        (initial, true)
    );
    let (half, running) = state.update(at(80), target, transform, Translation::interpolate);
    assert!(running);
    let [x, y] = half.offset(|| Some([120.0, 40.0])).unwrap();
    assert!((x - 30.0).abs() < 0.01 && (y - 6.0).abs() < 0.01);
    let [x, _] = half.offset(|| Some([200.0, 40.0])).unwrap();
    assert!((x - 50.0).abs() < 0.01);
    assert_eq!(
        state.update(at(170), target, transform, Translation::interpolate),
        (target, false)
    );
    let immediate = Timing {
        applies: false,
        ..transform
    };
    assert_eq!(
        state.update(at(180), initial, immediate, Translation::interpolate),
        (initial, false)
    );

    let mut transform = Timing::default();
    parse("transition", "opacity 120ms")
        .unwrap()
        .apply(Property::Transform, &mut transform);
    assert!(!transform.applies);
}

#[test]
fn surface_transform_transition_reverses_the_same_painted_and_interactive_scale() {
    use super::surface_transform::{Transform, origin};
    use std::time::Duration;

    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let closed = Transform::parse("translateY(-50%) scaleX(0)").unwrap();
    let open = Transform::parse("translateY(-50%) scaleX(1)").unwrap();
    let right = origin("right center").unwrap();
    let bounds = [100.0, 20.0, 40.0, 12.0];
    let mut animation = Animated {
        target: closed,
        fade: None,
        seen: start,
    };
    let timing = Timing {
        duration: 0.2,
        curve: Curve::named("linear").unwrap(),
        ..Timing::default()
    };
    let project = |value: Transform| value.at(bounds, right).unwrap().bounds(bounds).unwrap();
    let (initial, running) = animation.update(at(0), open, timing, Transform::interpolate);
    assert!(running);
    assert_eq!(project(initial), [140.0, 14.0, 0.0, 12.0]);
    let (half, running) = animation.update(at(100), closed, timing, Transform::interpolate);
    assert!(running);
    let [left, top, width, height] = project(half);
    assert!((left - 120.0).abs() < 0.01 && (width - 20.0).abs() < 0.01);
    assert_eq!([top, height], [14.0, 12.0]);
    let (closing, running) = animation.update(at(150), closed, timing, Transform::interpolate);
    assert!(running);
    let [left, top, width, height] = project(closing);
    assert!((left - 130.0).abs() < 0.01 && (width - 10.0).abs() < 0.01);
    assert_eq!([top, height], [14.0, 12.0]);
    let (done, running) = animation.update(at(205), closed, timing, Transform::interpolate);
    assert!(!running);
    assert_eq!(project(done), [140.0, 14.0, 0.0, 12.0]);
}
