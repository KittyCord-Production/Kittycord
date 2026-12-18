use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cssparser::{
    AtRuleParser, DeclarationParser, ParseError, Parser, ParserInput, ParserState, QualifiedRuleParser,
    RuleBodyItemParser, RuleBodyParser, StyleSheetParser, Token, parse_important,
};

use super::surface_style::{self as style, PropertyValue, SurfaceStyle};
use super::surface_transition::{self, Property, Timing};
use crate::api::styles::resolve_css_vars;

static REVISION: AtomicU64 = AtomicU64::new(0);
static STYLESHEET: RwLock<Stylesheet> = RwLock::new(Stylesheet {
    rules: Vec::new(),
    variables: Vec::new(),
    root: BTreeMap::new(),
    styles_ids: false,
});
static NEEDS_ANCESTRY: AtomicBool = AtomicBool::new(false);
static NEEDS_HOVER: AtomicBool = AtomicBool::new(false);
static NEEDS_FOCUS: AtomicBool = AtomicBool::new(false);
static HOVER_REQUIRES_ATTRIBUTES: AtomicBool = AtomicBool::new(false);
static FOCUS_REQUIRES_ATTRIBUTES: AtomicBool = AtomicBool::new(false);
static HAS_POINTER_EVENTS: AtomicBool = AtomicBool::new(false);
static HAS_PLACEMENT: AtomicBool = AtomicBool::new(false);
static HAS_TRANSITION: AtomicBool = AtomicBool::new(false);
static HAS_TRANSFORM_TRANSITION: AtomicBool = AtomicBool::new(false);
static TRANSLATION_HOVER: AtomicBool = AtomicBool::new(false);
static VARIABLES_HOVER: AtomicBool = AtomicBool::new(false);
static STYLES_IDS: AtomicBool = AtomicBool::new(false);
static HAS_PICTURES: AtomicBool = AtomicBool::new(false);
const MAX_SELECTOR_DEPTH: usize = 32;
const MAX_PSEUDO_DEPTH: usize = 8;
const MAX_ANCESTORS: usize = 256;

thread_local! {
    static ANCESTORS: RefCell<Vec<Element>> = const { RefCell::new(Vec::new()) };
}

struct Element {
    identity: usize,
    id: String,
    attributes: Variables,
    inline: Variables,
    state: State,
    prepaint_hover: Option<bool>,
    pointer_events: Option<bool>,
    own: bool,
}

pub(super) struct ElementScope(bool);

impl Drop for ElementScope {
    fn drop(&mut self) {
        if self.0 {
            ANCESTORS.with_borrow_mut(|ancestors| {
                ancestors.pop();
            });
        }
    }
}

pub(crate) fn needs_ancestry() -> bool {
    crate::plugin_api::surface_classes::active()
        && (NEEDS_ANCESTRY.load(Ordering::Acquire)
            || crate::plugin_api::surface_classes::has_inline_variables()
            // Fixed and transformed surfaces need the same element ancestry in layout and paint.
            || has_placement()
            || needs_pointer_events())
}

/// Whether a stylesheet names elements by id, which needs no plugin to take part.
pub(crate) fn styles_ids() -> bool {
    STYLES_IDS.load(Ordering::Acquire)
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn has_pictures() -> bool {
    HAS_PICTURES.load(Ordering::Acquire)
}

pub(super) fn needs_hover() -> bool {
    NEEDS_HOVER.load(Ordering::Acquire)
}

pub(super) fn hover_requires_attributes() -> bool {
    HOVER_REQUIRES_ATTRIBUTES.load(Ordering::Acquire)
}

pub(super) fn hover_actor(identity: usize) -> bool {
    ANCESTORS.with_borrow(|path| {
        path.last()
            .is_some_and(|element| element.identity == identity && !element.attributes.is_empty())
    })
}

pub(super) fn focus_requires_attributes() -> bool {
    FOCUS_REQUIRES_ATTRIBUTES.load(Ordering::Acquire)
}

pub(super) fn focus_scope_has_attributes() -> bool {
    focus_requires_attributes() && scope_has_attributes()
}

fn scope_has_attributes() -> bool {
    ANCESTORS.with_borrow(|path| path.iter().any(|element| !element.attributes.is_empty()))
}

pub(super) fn needs_focus() -> bool {
    NEEDS_FOCUS.load(Ordering::Acquire) && crate::plugin_api::surface_classes::active()
}

pub(super) fn needs_pointer_events() -> bool {
    super::surface_hitbox::available()
        && crate::plugin_api::surface_classes::active()
        && (HAS_POINTER_EVENTS.load(Ordering::Acquire)
            || crate::plugin_api::surface_classes::has_inline_pointer_events())
}

pub(super) fn allows_pointer_events(identity: usize) -> bool {
    !needs_pointer_events() || ANCESTORS.with_borrow(|path| pointer_events_in(path, identity))
}

fn pointer_events_in(path: &[Element], identity: usize) -> bool {
    let end = path
        .iter()
        .rposition(|element| element.identity == identity)
        .map_or(path.len(), |index| index + 1);
    path[..end]
        .iter()
        .rev()
        .find_map(|element| element.pointer_events)
        .unwrap_or(true)
}

#[derive(Clone, Copy, Default)]
pub(super) struct State {
    pub(super) hovered: bool,
    pub(super) focus_within: bool,
}

impl From<bool> for State {
    fn from(hovered: bool) -> Self {
        Self {
            hovered,
            focus_within: false,
        }
    }
}

pub(super) fn enter(identity: usize, id: &str) -> ElementScope {
    if ANCESTORS.with_borrow(|ancestors| ancestors.last().is_some_and(|last| last.identity == identity)) {
        return ElementScope(false);
    }
    let (attributes, inline) = crate::plugin_api::surface_classes::visit_style(id, |attributes, styles| {
        (attributes, inline_variables(styles))
    });
    ANCESTORS.with_borrow_mut(|ancestors| {
        ancestors.push(Element {
            identity,
            id: id.to_owned(),
            attributes,
            inline,
            state: State::default(),
            prepaint_hover: None,
            pointer_events: None,
            own: super::surface_refs::is_own(identity),
        })
    });
    ElementScope(true)
}

#[derive(Clone)]
enum AttributeValue {
    Present,
    Equal(String),
    Word(String),
    Language(String),
    Prefix(String),
    Suffix(String),
    Contains(String),
}

#[derive(Clone)]
struct Attribute {
    name: String,
    value: AttributeValue,
    ignore_case: bool,
}

impl Attribute {
    fn matches(&self, props: &BTreeMap<String, String>) -> bool {
        let Some(actual) = props.get(&self.name) else {
            return false;
        };
        let compare = |expected: &str, compare: fn(&str, &str) -> bool| {
            if self.ignore_case {
                compare(&actual.to_ascii_lowercase(), &expected.to_ascii_lowercase())
            } else {
                compare(actual, expected)
            }
        };
        match &self.value {
            AttributeValue::Present => true,
            AttributeValue::Equal(value) => compare(value, |a, b| a == b),
            AttributeValue::Word(value) => compare(value, |a, b| a.split_ascii_whitespace().any(|word| word == b)),
            AttributeValue::Language(value) => compare(value, |a, b| {
                a == b || a.strip_prefix(b).is_some_and(|suffix| suffix.starts_with('-'))
            }),
            AttributeValue::Prefix(value) => !value.is_empty() && compare(value, |a, b| a.starts_with(b)),
            AttributeValue::Suffix(value) => !value.is_empty() && compare(value, |a, b| a.ends_with(b)),
            AttributeValue::Contains(value) => !value.is_empty() && compare(value, |a, b| a.contains(b)),
        }
    }
}

#[derive(Clone)]
enum Pseudo {
    Hover,
    FocusWithin,
    Is(Vec<Compound>),
    Not(Vec<Compound>),
    Where(Vec<Compound>),
}

impl Pseudo {
    fn branches(&self) -> &[Compound] {
        match self {
            Self::Is(branches) | Self::Not(branches) | Self::Where(branches) => branches,
            Self::Hover | Self::FocusWithin => &[],
        }
    }

    fn specificity(&self) -> (usize, usize) {
        match self {
            Self::Hover | Self::FocusWithin => (0, 1),
            Self::Where(_) => (0, 0),
            Self::Is(branches) | Self::Not(branches) => {
                branches.iter().map(Compound::specificity).max().unwrap_or_default()
            }
        }
    }
}

#[derive(Clone, Default)]
struct Compound {
    id: Option<String>,
    attributes: Vec<Attribute>,
    pseudos: Vec<Pseudo>,
}

impl Compound {
    fn matches(&self, id: &str, attributes: &Variables, state: State) -> bool {
        let any = |branches: &[Compound]| branches.iter().any(|branch| branch.matches(id, attributes, state));
        self.id.as_deref().is_none_or(|name| name == id)
            && self.attributes.iter().all(|attribute| attribute.matches(attributes))
            && self.pseudos.iter().all(|pseudo| match pseudo {
                Pseudo::Hover => state.hovered,
                Pseudo::FocusWithin => state.focus_within,
                Pseudo::Is(branches) | Pseudo::Where(branches) => any(branches),
                Pseudo::Not(branches) => !any(branches),
            })
    }

    fn specificity(&self) -> (usize, usize) {
        self.pseudos.iter().map(Pseudo::specificity).fold(
            (usize::from(self.id.is_some()), self.attributes.len()),
            |(ids, others), (a, b)| (ids + a, others + b),
        )
    }

    fn has_data(&self) -> bool {
        !self.attributes.is_empty()
            || self
                .pseudos
                .iter()
                .any(|pseudo| pseudo.branches().iter().any(Self::has_data))
    }

    fn has_id(&self) -> bool {
        // No native element has the id of the web client's root.
        self.id.as_deref().is_some_and(|id| id != "app-mount")
            || self.pseudos.iter().any(|pseudo| {
                matches!(pseudo, Pseudo::Is(branches) | Pseudo::Where(branches)
                if !branches.is_empty() && branches.iter().all(Self::has_id))
            })
    }

    fn requires_attributes(&self) -> bool {
        !self.attributes.is_empty()
            || self.pseudos.iter().any(|pseudo| {
                matches!(pseudo, Pseudo::Is(branches) | Pseudo::Where(branches)
                if !branches.is_empty() && branches.iter().all(Self::requires_attributes))
            })
    }

    fn uses(&self, predicate: fn(&Pseudo) -> bool) -> bool {
        self.pseudos
            .iter()
            .any(|pseudo| predicate(pseudo) || pseudo.branches().iter().any(|branch| branch.uses(predicate)))
    }
}

#[derive(Clone, Copy)]
enum Relation {
    Child,
    Descendant,
}

#[derive(Clone)]
struct Selector {
    target: Compound,
    ancestors: Vec<(Compound, Relation)>,
    specificity: (usize, usize),
    has_data: bool,
}

impl Selector {
    fn uses(&self, predicate: fn(&Pseudo) -> bool) -> bool {
        self.target.uses(predicate) || self.ancestors.iter().any(|(compound, _)| compound.uses(predicate))
    }

    fn pseudo_requires_attributes(&self, predicate: fn(&Pseudo) -> bool) -> bool {
        std::iter::once(&self.target)
            .chain(self.ancestors.iter().map(|(compound, _)| compound))
            .all(|compound| !compound.uses(predicate) || compound.requires_attributes())
    }

    fn matches(&self, id: &str, attributes: &Variables, state: State, ancestors: &[Element]) -> bool {
        if !self.target.matches(id, attributes, state) {
            return false;
        }
        let Some((first, mut relation)) = self.ancestors.first().map(|(node, relation)| (node, *relation)) else {
            return true;
        };
        if ancestors.len() < self.ancestors.len() || ancestors.len() > MAX_ANCESTORS {
            return false;
        }
        if self.ancestors.len() == 1 {
            let matches = |element: &Element| first.matches(&element.id, &element.attributes, element.state);
            return match relation {
                Relation::Child => ancestors.last().is_some_and(matches),
                Relation::Descendant => ancestors.iter().rev().any(matches),
            };
        }
        // Each slot records a match ending at that actual GPUI ancestor. Keeping
        // every candidate matters when a nearer ancestor fails a child relation.
        let mut matches = [false; MAX_ANCESTORS];
        let matches = &mut matches[..ancestors.len()];
        for (slot, ancestor) in matches.iter_mut().zip(ancestors) {
            *slot = first.matches(&ancestor.id, &ancestor.attributes, ancestor.state);
        }
        for (compound, next_relation) in &self.ancestors[1..] {
            let mut previous = false;
            let mut any_before = false;
            for (slot, ancestor) in matches.iter_mut().zip(ancestors) {
                any_before |= previous;
                let fits = match relation {
                    Relation::Child => previous,
                    Relation::Descendant => any_before,
                };
                previous = *slot;
                *slot = fits && compound.matches(&ancestor.id, &ancestor.attributes, ancestor.state);
            }
            relation = *next_relation;
        }
        match relation {
            Relation::Child => matches.last().copied() == Some(true),
            Relation::Descendant => matches.iter().any(|matched| *matched),
        }
    }
}

#[derive(Clone)]
struct Declaration {
    property: String,
    value: DeclarationValue,
    important: bool,
}

#[derive(Clone)]
enum DeclarationValue {
    Property(PropertyValue),
    Custom(String),
}

struct Rule {
    selector: Selector,
    declarations: Vec<Declaration>,
    importance: [bool; 2],
}

impl Rule {
    fn new(selector: Selector, declarations: Vec<Declaration>) -> Self {
        let mut importance = [false; 2];
        for declaration in &declarations {
            importance[usize::from(declaration.important)] = true;
        }
        Self {
            selector,
            declarations,
            importance,
        }
    }

    fn at_importance(&self, important: bool) -> impl Iterator<Item = &Declaration> {
        self.declarations
            .iter()
            .filter(move |declaration| declaration.important == important)
    }
}

type Variables = BTreeMap<String, String>;

#[derive(Default)]
struct Stylesheet {
    rules: Vec<Rule>,
    variables: Vec<Rule>,
    root: Variables,
    styles_ids: bool,
}

enum RuleSelector {
    Root,
    Surface(Selector),
}

struct Css;
struct Declarations;

impl<'i> AtRuleParser<'i> for Css {
    type Prelude = ();
    type AtRule = (Vec<RuleSelector>, Vec<Declaration>);
    type Error = ();
}

fn selector<'i>(input: &mut Parser<'i, '_>) -> Result<Selector, ParseError<'i, ()>> {
    input.skip_whitespace();
    let mut node = compound(input, 0)?;
    let mut ancestors = Vec::new();
    let mut has_data = node.has_data();
    let mut has_id = node.has_id();
    let mut specificity = node.specificity();
    loop {
        let before = input.position();
        input.skip_whitespace();
        let spaced = input.position() != before;
        if input.is_exhausted() {
            break;
        }
        if ancestors.len() == MAX_SELECTOR_DEPTH {
            return Err(input.new_custom_error(()));
        }
        let relation = if input.try_parse(|parser| parser.expect_delim('>')).is_ok() {
            input.skip_whitespace();
            Relation::Child
        } else if spaced {
            Relation::Descendant
        } else {
            return Err(input.new_custom_error(()));
        };
        ancestors.push((node, relation));
        node = compound(input, 0)?;
        let (ids, others) = node.specificity();
        specificity.0 += ids;
        specificity.1 += others;
        has_data |= node.has_data();
        has_id |= node.has_id();
    }
    if !has_data && !has_id {
        return Err(input.new_custom_error(()));
    }
    Ok(Selector {
        target: node,
        ancestors,
        specificity,
        has_data,
    })
}

fn compound<'i>(input: &mut Parser<'i, '_>, depth: usize) -> Result<Compound, ParseError<'i, ()>> {
    if depth == MAX_PSEUDO_DEPTH {
        return Err(input.new_custom_error(()));
    }
    let start = input.position();
    let mut node = Compound::default();
    let _ = input.try_parse(|parser| parser.expect_delim('*'));
    loop {
        let state = input.state();
        match input.next_including_whitespace().cloned() {
            Ok(Token::IDHash(id)) if node.id.is_none() => node.id = Some(id.to_string()),
            Ok(Token::SquareBracketBlock) => node.attributes.push(input.parse_nested_block(attribute)?),
            Ok(Token::Colon) => {
                let pseudo = match input.next_including_whitespace()?.clone() {
                    Token::Ident(name) if name.eq_ignore_ascii_case("hover") => Pseudo::Hover,
                    Token::Ident(name) if name.eq_ignore_ascii_case("focus-within") => Pseudo::FocusWithin,
                    Token::Function(name) => input.parse_nested_block(|input| {
                        let parse_branch = |input: &mut Parser<'i, '_>| {
                            input.skip_whitespace();
                            compound(input, depth + 1)
                        };
                        if name.eq_ignore_ascii_case("not") {
                            return input.parse_comma_separated(parse_branch).map(Pseudo::Not);
                        }
                        let branches = input.parse_comma_separated_ignoring_errors(parse_branch);
                        if name.eq_ignore_ascii_case("is") {
                            Ok(Pseudo::Is(branches))
                        } else if name.eq_ignore_ascii_case("where") {
                            Ok(Pseudo::Where(branches))
                        } else {
                            Err(input.new_custom_error(()))
                        }
                    })?,
                    _ => return Err(input.new_custom_error(())),
                };
                node.pseudos.push(pseudo);
            }
            _ => {
                input.reset(&state);
                break;
            }
        }
    }
    if input.position() == start {
        return Err(input.new_custom_error(()));
    }
    Ok(node)
}

fn attribute<'i>(input: &mut Parser<'i, '_>) -> Result<Attribute, ParseError<'i, ()>> {
    let name = input.expect_ident_cloned()?.to_string();
    if !name.starts_with("data-") {
        return Err(input.new_custom_error(()));
    }
    if input.is_exhausted() {
        return Ok(Attribute {
            name,
            value: AttributeValue::Present,
            ignore_case: false,
        });
    }
    let operator = input.next()?.clone();
    let text = input.expect_ident_or_string()?.to_string();
    let value = match operator {
        Token::Delim('=') => AttributeValue::Equal(text),
        Token::IncludeMatch => AttributeValue::Word(text),
        Token::DashMatch => AttributeValue::Language(text),
        Token::PrefixMatch => AttributeValue::Prefix(text),
        Token::SuffixMatch => AttributeValue::Suffix(text),
        Token::SubstringMatch => AttributeValue::Contains(text),
        _ => return Err(input.new_custom_error(())),
    };
    let ignore_case = input.try_parse(|input| input.expect_ident_matching("i")).is_ok();
    if !ignore_case {
        let _ = input.try_parse(|input| input.expect_ident_matching("s"));
    }
    Ok(Attribute {
        name,
        value,
        ignore_case,
    })
}

impl<'i> QualifiedRuleParser<'i> for Css {
    type Prelude = Vec<RuleSelector>;
    type QualifiedRule = (Vec<RuleSelector>, Vec<Declaration>);
    type Error = ();

    fn parse_prelude<'t>(&mut self, input: &mut Parser<'i, 't>) -> Result<Self::Prelude, ParseError<'i, ()>> {
        Ok(input.parse_comma_separated_ignoring_errors(|input| {
            if input
                .try_parse(|input| {
                    input.expect_colon()?;
                    input.expect_ident_matching("root")?;
                    input.expect_exhausted()
                })
                .is_ok()
            {
                return Ok(RuleSelector::Root);
            }
            selector(input).map(RuleSelector::Surface)
        }))
    }

    fn parse_block<'t>(
        &mut self,
        selectors: Vec<RuleSelector>,
        _: &ParserState,
        input: &mut Parser<'i, 't>,
    ) -> Result<Self::QualifiedRule, ParseError<'i, ()>> {
        if selectors.is_empty() {
            return Err(input.new_custom_error(()));
        }
        Ok((
            selectors,
            RuleBodyParser::new(input, &mut Declarations)
                .filter_map(Result::ok)
                .collect(),
        ))
    }
}

impl<'i> AtRuleParser<'i> for Declarations {
    type Prelude = ();
    type AtRule = Declaration;
    type Error = ();
}

impl<'i> QualifiedRuleParser<'i> for Declarations {
    type Prelude = ();
    type QualifiedRule = Declaration;
    type Error = ();
}

impl<'i> DeclarationParser<'i> for Declarations {
    type Declaration = Declaration;
    type Error = ();

    fn parse_value<'t>(
        &mut self,
        name: cssparser::CowRcStr<'i>,
        input: &mut Parser<'i, 't>,
        _: &ParserState,
    ) -> Result<Declaration, ParseError<'i, ()>> {
        let start = input.position();
        let (end, important) = loop {
            let end = input.position();
            if input.try_parse(parse_important).is_ok() {
                input.expect_exhausted()?;
                break (end, true);
            }
            match input.next() {
                Ok(
                    Token::Function(_) | Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock,
                ) => {
                    input.parse_nested_block(|nested| {
                        while nested.next().is_ok() {}
                        Ok(())
                    })?;
                }
                Ok(_) => {}
                Err(_) => break (input.position(), false),
            }
        };
        let text = input.slice(start..end).trim();
        let (property, value) = if name.starts_with("--") {
            (name.to_string(), DeclarationValue::Custom(text.to_owned()))
        } else {
            let property = style::css_property(&name.to_ascii_lowercase());
            let value = DeclarationValue::Property(
                PropertyValue::parse(&property, text).ok_or_else(|| input.new_custom_error(()))?,
            );
            (property, value)
        };
        Ok(Declaration {
            property,
            value,
            important,
        })
    }
}

impl<'i> RuleBodyItemParser<'i, Declaration, ()> for Declarations {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        false
    }
}

fn compile(css: &str) -> Stylesheet {
    let mut input = ParserInput::new(css);
    let mut tokens = Parser::new(&mut input);
    let mut body = Css;
    let mut sheet = Stylesheet::default();
    let mut root_important = Variables::new();
    for (selectors, declarations) in StyleSheetParser::new(&mut tokens, &mut body).filter_map(Result::ok) {
        for selector in selectors {
            match selector {
                RuleSelector::Root => {
                    for declaration in &declarations {
                        let DeclarationValue::Custom(value) = &declaration.value else {
                            continue;
                        };
                        let root = if declaration.important {
                            &mut root_important
                        } else {
                            &mut sheet.root
                        };
                        root.insert(declaration.property.clone(), value.clone());
                    }
                }
                RuleSelector::Surface(selector) => {
                    let (variables, properties): (Vec<_>, Vec<_>) = declarations
                        .iter()
                        .cloned()
                        .partition(|declaration| matches!(declaration.value, DeclarationValue::Custom(_)));
                    if !properties.is_empty() {
                        sheet.rules.push(Rule::new(selector.clone(), properties));
                    }
                    if !variables.is_empty() {
                        sheet.variables.push(Rule::new(selector, variables));
                    }
                }
            }
        }
    }
    sheet.root.extend(root_important);
    let root = std::mem::take(&mut sheet.root);
    inherit_variables(&mut sheet.root, root);
    sheet.rules.sort_by_key(|rule| rule.selector.specificity);
    sheet.variables.sort_by_key(|rule| rule.selector.specificity);
    sheet.styles_ids = sheet.rules.iter().any(|rule| !rule.selector.has_data);
    sheet
}

// An inherited alias keeps the value computed on the element that declared it.
fn inherit_variables(inherited: &mut Variables, mut local: Variables) {
    if local.is_empty() {
        return;
    }
    local.retain(|_, value| !matches!(value.as_str(), "inherit" | "unset"));
    let mut environment = inherited.clone();
    for (name, value) in &local {
        if value == "initial" {
            environment.remove(name);
        } else {
            environment.insert(name.clone(), value.clone());
        }
    }
    for (name, value) in local {
        let resolved = (value != "initial").then(|| resolve_css_vars(&environment, &value, 16));
        if let Some(resolved) = resolved {
            inherited.insert(name, resolved);
        } else {
            inherited.remove(&name);
        }
    }
}

struct StyleMatch<'a> {
    id: &'a str,
    attributes: &'a Variables,
    inline: &'a Variables,
    state: State,
    ancestors: &'a [Element],
}

fn inline_variables(styles: &[&SurfaceStyle]) -> Variables {
    styles
        .iter()
        .flat_map(|style| &style.variables)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

impl Stylesheet {
    fn variables_for(&self, target: &StyleMatch<'_>) -> Variables {
        let mut variables = self.root.clone();
        let mut cascade = |id: &str, attributes: &Variables, state, ancestors: &[Element], inline: &Variables| {
            let mut local = Variables::new();
            for important in [false, true] {
                if important {
                    local.extend(inline.clone());
                }
                for rule in &self.variables {
                    if rule.importance[usize::from(important)]
                        && rule.selector.matches(id, attributes, state, ancestors)
                    {
                        for declaration in rule.at_importance(important) {
                            if let DeclarationValue::Custom(value) = &declaration.value {
                                local.insert(declaration.property.clone(), value.clone());
                            }
                        }
                    }
                }
            }
            inherit_variables(&mut variables, local);
        };

        for (index, ancestor) in target.ancestors.iter().enumerate() {
            cascade(
                &ancestor.id,
                &ancestor.attributes,
                ancestor.state,
                &target.ancestors[..index],
                &ancestor.inline,
            );
        }
        cascade(
            target.id,
            target.attributes,
            target.state,
            target.ancestors,
            target.inline,
        );
        variables
    }

    fn matching_rules<'a>(
        &'a self,
        target: &StyleMatch<'_>,
        important: bool,
        mut apply: impl FnMut(&'a str, &'a PropertyValue),
    ) {
        if !self.styles_ids
            && target.attributes.is_empty()
            && !target.ancestors.iter().any(|element| !element.attributes.is_empty())
        {
            return;
        }
        for rule in &self.rules {
            if rule.importance[usize::from(important)]
                && rule
                    .selector
                    .matches(target.id, target.attributes, target.state, target.ancestors)
            {
                for declaration in rule.at_importance(important) {
                    if let DeclarationValue::Property(value) = &declaration.value {
                        apply(&declaration.property, value);
                    }
                }
            }
        }
    }
}

pub(crate) fn refresh(revision: u64) {
    if REVISION.swap(revision, Ordering::AcqRel) == revision {
        return;
    }
    let was_active = crate::plugin_api::surface_classes::active();
    let css = crate::api::styles::active_css(crate::api::styles::host_light_mode());
    let sheet = compile(&css);
    let all_rules = || sheet.rules.iter().chain(&sheet.variables);
    let scoped_variables = !sheet.variables.is_empty();
    let hover = |pseudo: &Pseudo| matches!(pseudo, Pseudo::Hover);
    let focus = |pseudo: &Pseudo| matches!(pseudo, Pseudo::FocusWithin);
    let hovers = |rule: &Rule| rule.selector.uses(hover);
    let needs_focus = all_rules().any(|rule| rule.selector.uses(focus));
    let declarations = || sheet.rules.iter().flat_map(|rule| &rule.declarations);
    let places = |declaration: &Declaration| matches!(declaration.property.as_str(), "transform" | "position");
    let needs_hover = all_rules().any(hovers);
    let hover_requires_attributes =
        needs_hover && all_rules().all(|rule| rule.selector.pseudo_requires_attributes(hover));
    let focus_requires_attributes =
        needs_focus && all_rules().all(|rule| rule.selector.pseudo_requires_attributes(focus));
    let needs_ancestry = scoped_variables
        || hover_requires_attributes
        || focus_requires_attributes
        || all_rules().any(|rule| !rule.selector.ancestors.is_empty());
    let has_placement = declarations().any(places);
    let is_transition = |declaration: &Declaration| {
        declaration.property == "transition" || declaration.property.starts_with("transition-")
    };
    let has_transition = declarations().any(is_transition);
    let has_pointer_events = declarations().any(|declaration| declaration.property == "pointer-events");
    let has_transform_transition = declarations()
        .filter(|declaration| is_transition(declaration))
        .any(|declaration| match &declaration.value {
            DeclarationValue::Property(PropertyValue::Native(style::Value::Transition(declaration))) => {
                declaration.affects(Property::Transform)
            }
            DeclarationValue::Property(PropertyValue::Deferred(_)) => true,
            _ => false,
        });
    let has_pictures = declarations().any(|declaration| match declaration.property.as_str() {
        "background-image" | "content" => true,
        "background" => !matches!(
            declaration.value,
            DeclarationValue::Property(PropertyValue::Native(style::Value::Color(_)))
        ),
        _ => false,
    });
    let styles_ids = sheet.styles_ids;
    let variables_hover = sheet.variables.iter().any(hovers);
    let translation_hover = sheet.rules.iter().filter(|rule| hovers(rule)).any(|rule| {
        rule.declarations.iter().any(|declaration| {
            places(declaration) || (has_placement && style::INSET.contains(&declaration.property.as_str()))
        })
    }) || (has_placement && variables_hover);
    *STYLESHEET.write().unwrap_or_else(|error| error.into_inner()) = sheet;
    NEEDS_ANCESTRY.store(needs_ancestry, Ordering::Release);
    NEEDS_HOVER.store(needs_hover, Ordering::Release);
    HOVER_REQUIRES_ATTRIBUTES.store(hover_requires_attributes, Ordering::Release);
    NEEDS_FOCUS.store(needs_focus, Ordering::Release);
    FOCUS_REQUIRES_ATTRIBUTES.store(focus_requires_attributes, Ordering::Release);
    HAS_PLACEMENT.store(has_placement, Ordering::Release);
    HAS_TRANSITION.store(has_transition, Ordering::Release);
    HAS_POINTER_EVENTS.store(has_pointer_events, Ordering::Release);
    HAS_TRANSFORM_TRANSITION.store(has_transform_transition, Ordering::Release);
    TRANSLATION_HOVER.store(translation_hover, Ordering::Release);
    VARIABLES_HOVER.store(variables_hover, Ordering::Release);
    HAS_PICTURES.store(has_pictures, Ordering::Release);
    STYLES_IDS.store(styles_ids, Ordering::Release);
    if was_active || styles_ids {
        crate::plugin_api::surface_classes::redraw();
    }
}

fn property_resolver<'a>(
    sheet: &'a Stylesheet,
    target: &'a StyleMatch<'_>,
    mut apply: impl FnMut(&str, style::Value) + 'a,
) -> impl FnMut(&str, &PropertyValue) + 'a {
    let mut variables = None;
    move |name, value| {
        let resolved;
        let value = if let PropertyValue::Deferred(value) = value {
            let variables = variables.get_or_insert_with(|| sheet.variables_for(target));
            resolved = PropertyValue::resolve(name, resolve_css_vars(variables, value, 16).trim());
            let Some(resolved) = &resolved else { return };
            resolved
        } else {
            value
        };
        match value {
            PropertyValue::Native(value) => apply(name, value.clone()),
            PropertyValue::Longhands(values) => {
                for (name, value) in values {
                    apply(name, value.clone());
                }
            }
            PropertyValue::Deferred(_) => {}
        }
    }
}

fn apply_cascade(
    sheet: &Stylesheet,
    target: &StyleMatch<'_>,
    inline: &[&SurfaceStyle],
    apply: impl FnMut(&str, style::Value),
) {
    let mut resolve = property_resolver(sheet, target, apply);
    sheet.matching_rules(target, false, &mut resolve);
    for style in inline {
        for (name, value) in &style.properties {
            resolve(name, value);
        }
    }
    sheet.matching_rules(target, true, resolve);
}

#[cfg(test)]
fn visit_rules(
    sheet: &Stylesheet,
    id: &str,
    attributes: &Variables,
    state: impl Into<State>,
    ancestors: &[Element],
    important: bool,
    apply: impl FnMut(&str, style::Value),
) {
    let target = StyleMatch {
        id,
        attributes,
        inline: &Variables::new(),
        state: state.into(),
        ancestors,
    };
    sheet.matching_rules(&target, important, property_resolver(sheet, &target, apply));
}

pub(super) fn has_placement() -> bool {
    crate::plugin_api::surface_classes::active()
        && (HAS_PLACEMENT.load(Ordering::Acquire)
            || crate::plugin_api::surface_classes::has_inline_placement()
            || needs_transform_transition())
}

pub(super) fn needs_translation_hover() -> bool {
    crate::plugin_api::surface_classes::active()
        && (TRANSLATION_HOVER.load(Ordering::Acquire)
            || (VARIABLES_HOVER.load(Ordering::Acquire) && crate::plugin_api::surface_classes::has_inline_placement()))
}

#[derive(Default)]
pub(super) struct FixedInsets([Option<style::Length>; 4]);

impl FixedInsets {
    pub(super) fn offset(&self, viewport: [f32; 2], bounds: [f32; 4]) -> [f32; 2] {
        let [top, right, bottom, left] = self.0;
        let axis = |start: Option<style::Length>, end: Option<style::Length>, i: usize| {
            let extent = viewport[i];
            if let Some(start) = start.and_then(|edge| edge.resolve(extent)) {
                return start - bounds[i];
            }
            end.and_then(|edge| edge.resolve(extent))
                .map_or(0.0, |end| extent - end - bounds[i + 2] - bounds[i])
        };
        [axis(left, right, 0), axis(top, bottom, 1)]
    }
}

pub(super) struct Placement {
    pub(super) transform: super::surface_transform::Transform,
    pub(super) origin: style::Translation,
    pub(super) fixed: Option<FixedInsets>,
    pub(super) fill: Option<[f32; 4]>,
}

pub(super) unsafe fn placement(
    window: usize,
    app: usize,
    identity: usize,
    id: &str,
    key: Option<u64>,
    state: State,
) -> Option<Placement> {
    // Native style resolution can run before this Div has a new hitbox.
    // Keep its known hover state available to descendants during prepaint.
    if needs_translation_hover() {
        ANCESTORS.with_borrow_mut(|path| {
            if let Some(element) = path.last_mut().filter(|element| element.identity == identity) {
                element.prepaint_hover = Some(state.hovered);
            }
        });
    }
    let mut transform = None;
    let mut origin = None;
    let mut timing = Timing::default();
    let mut fixed = false;
    let mut insets = FixedInsets::default();
    let mut fill = None;
    apply(identity, id, state, |property, value| match value {
        style::Value::Transform(value) => transform = Some(value),
        style::Value::TransformOrigin(value) => origin = Some(value),
        style::Value::Transition(declaration) => declaration.apply(Property::Transform, &mut timing),
        style::Value::Fixed => fixed = true,
        style::Value::Enum(_) if property == "position" => fixed = false,
        value if property == "background" => {
            fill = match value {
                style::Value::Color(color) => Some(color),
                _ => None,
            }
        }
        style::Value::Scalar(tag, value) => {
            if let Some(index) = style::INSET.iter().position(|&edge| edge == property) {
                insets.0[index] = style::Length::from_scalar(tag, value);
            }
        }
        _ => {}
    });
    let mut placement = Placement {
        transform: transform.unwrap_or_default(),
        origin: origin.unwrap_or_else(super::surface_transform::center),
        fixed: fixed.then_some(insets),
        fill,
    };
    let element = needs_transform_transition()
        .then(|| super::surface_refs::transition_target(window, identity, id, key))
        .flatten();
    let Some(element) = element else {
        return (transform.is_some() || fixed).then_some(placement);
    };
    // SAFETY: the Drawable prepaint caller holds the live App and Window.
    timing.applies &= !unsafe { super::surface_animation::reduce_motion(app) };
    let (value, running) = surface_transition::animate_transform(element, placement.transform, timing);
    if running {
        unsafe { request_transition_frame(window, element) };
    }
    placement.transform = value;
    Some(placement)
}

/// Evaluate the styles available while Phoenix constructs a root surface.
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(super) fn layer_priority(id: &str) -> Option<usize> {
    if !crate::plugin_api::surface_classes::active() {
        return None;
    }
    let mut fixed = false;
    let mut index = None;
    apply(0, id, State::default(), |property, value| match value {
        style::Value::Fixed => fixed = true,
        style::Value::Enum(_) if property == "position" => fixed = false,
        style::Value::ZIndex(value) => index = value,
        _ => {}
    });
    // GPUI draws deferred layers after ordinary content. Keep negative
    // CSS indices out of that queue.
    let index = index.unwrap_or_default();
    (index > 0 || (fixed && index == 0)).then_some(index as usize)
}

pub(super) fn account_reopens_sidebar(attributes: &std::collections::BTreeMap<String, String>) -> bool {
    attributes.contains_key("data-vc-collapsible-ui-sidebar-account-reveal")
        && !super::surface_layers::account_foreground_available()
}

pub(super) fn apply(identity: usize, id: &str, state: State, mut apply: impl FnMut(&str, style::Value)) {
    crate::plugin_api::surface_classes::visit_style(id, |attributes, styles| {
        let inline = inline_variables(styles);
        let attributes = if account_reopens_sidebar(&attributes) {
            let mut attributes = attributes;
            attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
            attributes
        } else {
            attributes
        };
        #[cfg(all(windows, target_arch = "x86_64"))]
        let (attributes, inline) = {
            let mut attributes = attributes;
            let mut inline = inline;
            if matches!(id, "app-title" | "window-controls")
                && let Some(progress) = super::surface_hooks::native_title_progress()
            {
                if id == "app-title" {
                    attributes.insert("data-vc-collapsible-ui-native-title".into(), String::new());
                }
                if progress <= 0.0 {
                    attributes.insert("data-vc-collapsible-ui-native-title-hidden".into(), String::new());
                }
            }
            if attributes.contains_key("data-vc-collapsible-ui-enabled")
                && super::surface_hooks::uses_native_collapse_layout(id)
            {
                attributes.insert("data-vc-collapsible-ui-native-layout".into(), String::new());
                if id != "side-panel-members"
                    && let Some(opacity) = super::surface_hooks::collapse_width_opacity(id)
                {
                    attributes.insert("data-vc-collapsible-ui-native-width-motion".into(), String::new());
                    if opacity == 0.0 {
                        attributes.insert("data-vc-collapsible-ui-native-width-hidden".into(), String::new());
                    }
                }
            }
            if id == "rail-nav"
                && attributes.contains_key("data-vc-collapsible-ui-guild-bar")
                && (super::surface_refs::guild_menu_pinned()
                    || super::surface_hooks::collapse_reveal_hovered("guildBar"))
            {
                attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
            }
            if id == "sidebar-nav"
                && attributes.contains_key("data-vc-collapsible-ui-channel-list")
                && attributes.contains_key("data-vc-collapsible-ui-native-layout")
            {
                if attributes.contains_key("data-vc-collapsible-ui-sidebar-focus")
                    || account_reopens_sidebar(&attributes)
                    || super::surface_refs::channel_popup_pinned()
                    || super::surface_hooks::collapse_reveal_hovered("sidebar")
                {
                    attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
                } else {
                    attributes.remove("data-vc-collapsible-ui-interaction-expanded");
                }
            }
            if id == "channel-header"
                && attributes.contains_key("data-vc-collapsible-ui-header-bar")
                && (crate::plugin_api::collapsible_menu::toolbar_open()
                    || super::surface_refs::header_popup_pinned()
                    || super::surface_hooks::collapse_reveal_hovered("headerBar"))
            {
                attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
            }
            if id == "side-panel-members"
                && attributes.contains_key("data-vc-collapsible-ui-members-list")
                && (super::surface_refs::member_popup_pinned()
                    || super::surface_hooks::collapse_reveal_hovered("membersList"))
            {
                attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
            }
            if id == "account-row" && attributes.contains_key("data-vc-collapsible-ui-user-area") {
                if let Some([_, width]) = super::surface_hooks::account_indicator() {
                    attributes.insert("data-vc-collapsible-ui-native-indicator".into(), String::new());
                    inline.insert("--vc-cui-indicator-width".into(), format!("{width}px"));
                }
                if super::surface_refs::account_popup_pinned() && super::surface_layers::account_foreground_available()
                {
                    attributes.insert("data-vc-collapsible-ui-interaction-expanded".into(), String::new());
                    attributes.insert("data-vc-collapsible-ui-account-reveal".into(), String::new());
                }
                if (attributes.contains_key("data-vc-collapsible-ui-account-reveal")
                    || super::surface_hooks::account_reveal().is_some())
                    && super::surface_layers::account_foreground_available()
                {
                    attributes.insert("data-vc-collapsible-ui-account-foreground".into(), String::new());
                    if let Some(progress) = super::surface_hooks::account_reveal().filter(|progress| *progress < 1.0) {
                        let opacity = ((progress - 0.44) / 0.42).clamp(0.0, 1.0);
                        inline.insert("--vc-cui-account-content-opacity".into(), opacity.to_string());
                        if opacity == 0.0 {
                            attributes.insert("data-vc-collapsible-ui-account-content-hidden".into(), String::new());
                        }
                    }
                    if let Some(width) = super::surface_hooks::account_width() {
                        inline.insert("--vc-cui-account-width".into(), format!("{width}px"));
                    }
                }
            }
            // The Quest card can render as its own view without the dock in its style ancestry.
            if matches!(id, "user-panels-host" | "user-panels" | "quest-bar") {
                let account = crate::plugin_api::surface_classes::data("userArea");
                let foreground = super::surface_layers::account_foreground_available();
                let collapsed = account.contains_key("data-vc-collapsible-ui-user-area")
                    && (foreground || !account.contains_key("data-vc-collapsible-ui-interaction-expanded"));
                if collapsed || (foreground && account.contains_key("data-vc-collapsible-ui-user-area-detached")) {
                    attributes.insert("data-vc-collapsible-ui-dock-collapsed".into(), String::new());
                }
                if id != "quest-bar"
                    && foreground
                    && (account.contains_key("data-vc-collapsible-ui-user-area-detached")
                        || account.contains_key("data-vc-collapsible-ui-account-reveal")
                        || super::surface_hooks::account_reveal().is_some()
                        || (collapsed && super::surface_refs::account_popup_pinned()))
                {
                    attributes.insert("data-vc-collapsible-ui-dock-foreground".into(), String::new());
                }
            }
            (attributes, inline)
        };
        ANCESTORS.with_borrow_mut(|path| {
            if path.iter().any(|element| element.own) {
                return;
            }
            let current = path.iter().rposition(|element| element.identity == identity);
            let state = current.map_or(state, |index| {
                let element = &mut path[index];
                if element.attributes != attributes {
                    element.attributes.clone_from(&attributes);
                }
                if element.inline != inline {
                    element.inline.clone_from(&inline);
                }
                element.state = State {
                    hovered: element.prepaint_hover.unwrap_or(state.hovered),
                    ..state
                };
                element.state
            });
            let ancestors = &path[..current.unwrap_or(path.len())];
            if styles.is_empty()
                && !styles_ids()
                && attributes.is_empty()
                && !ancestors.iter().any(|element| !element.attributes.is_empty())
            {
                return;
            }
            let target = StyleMatch {
                id,
                attributes: &attributes,
                inline: &inline,
                state,
                ancestors,
            };
            apply_cascade(
                &STYLESHEET.read().unwrap_or_else(|error| error.into_inner()),
                &target,
                styles,
                &mut apply,
            );
            #[cfg(all(windows, target_arch = "x86_64"))]
            if id == "account-row"
                && (attributes.contains_key("data-vc-collapsible-ui-account-foreground")
                    || attributes.contains_key("data-vc-collapsible-ui-user-area-detached"))
                && let Some(fill) = super::surface_hooks::account_dock_fill()
            {
                apply("background", style::Value::Color(fill));
            }
        });
    });
}

pub(super) fn needs_transitions() -> bool {
    super::surface_animation::available()
        && crate::plugin_api::surface_classes::active()
        && (HAS_TRANSITION.load(Ordering::Acquire) || crate::plugin_api::surface_classes::has_inline_transition())
}

fn needs_transform_transition() -> bool {
    needs_transitions()
        && (HAS_TRANSFORM_TRANSITION.load(Ordering::Acquire)
            || crate::plugin_api::surface_classes::has_inline_transition())
}

/// The caller still borrows the native Window. At most one request is needed
/// per element in a draw even when both opacity and translation are changing.
unsafe fn request_transition_frame(window: usize, element: crate::plugin_api::surface_classes::ElementId) {
    if super::surface_refs::mark_transition_request(element)
        && !unsafe { super::surface_animation::request_frame(window) }
    {
        crate::plugin_api::surface_classes::redraw();
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Uses the live resolver arguments and verified element identity"
)]
pub(super) unsafe fn apply_native(
    out: *mut u8,
    fields: &super::surface_style_layout::ComputedFields,
    window: usize,
    app: usize,
    identity: usize,
    id: &str,
    key: Option<u64>,
    state: State,
) {
    let mut timing = Timing::default();
    let mut transform = super::surface_transform::Transform::default();
    let mut pointer_events = None;
    let mut grid = [None, None];
    let mut fixed = false;
    apply(identity, id, state, |property, value| {
        if property == "position" {
            fixed = matches!(value, style::Value::Fixed);
        }
        match value {
            style::Value::Transition(declaration) => declaration.apply(Property::Opacity, &mut timing),
            style::Value::Transform(value) => transform = value,
            style::Value::PointerEvents(allowed) => pointer_events = allowed,
            style::Value::Fixed => {}
            style::Value::GridTemplate(template) => {
                let axis = usize::from(property == "grid-template-columns");
                grid[axis] = Some(template);
            }
            _ => {
                // SAFETY: the native resolver initialized out using the verified Style layout.
                unsafe { style::apply(out, fields, property, value) };
            }
        }
    });
    if fixed {
        // SAFETY: this resolver owns the initialized Style and borrows its Window.
        unsafe {
            if let Some(viewport) = super::surface_scene::viewport_size(window) {
                style::apply_fixed_layout(out, fields, viewport);
            }
        }
    }
    if grid.iter().any(Option::is_some) {
        // SAFETY: this callback owns the resolver's initialized GPUI Style.
        unsafe { super::surface_grid::remember(identity, out, grid) };
    }
    if needs_pointer_events() {
        ANCESTORS.with_borrow_mut(|path| {
            if let Some(element) = path.iter_mut().rfind(|element| element.identity == identity) {
                element.pointer_events = pointer_events;
            }
        });
    }
    if !needs_transitions() || window == 0 {
        return;
    }
    let Some(element) = super::surface_refs::transition_target(window, identity, id, key) else {
        return;
    };
    if needs_transform_transition() {
        surface_transition::remember_transform(element, transform);
    }
    // SAFETY: the computed Style's opacity field is the tagged native float.
    let slot = unsafe { out.add(fields.opacity) };
    let value = unsafe {
        if slot.cast::<u32>().read_unaligned() == 1 {
            slot.add(4).cast::<f32>().read_unaligned()
        } else {
            1.0
        }
    };
    if !value.is_finite() {
        return;
    }
    // SAFETY: the style resolver also borrows the live App.
    timing.applies &= !unsafe { super::surface_animation::reduce_motion(app) };
    let (alpha, running) = surface_transition::animate_opacity(element, value.clamp(0.0, 1.0), timing);
    if running {
        // SAFETY: the live Style and Window are still borrowed by this resolver call.
        unsafe { style::apply(out, fields, "opacity", style::Value::Scalar(1, alpha)) };
        unsafe { request_transition_frame(window, element) };
    }
}

#[test]
fn surface_fixed_insets_use_viewport_edges_and_keep_auto_axes() {
    let viewport = [800.0, 600.0];
    let bounds = [220.0, 375.0, 140.0, 30.0];
    let top_left = FixedInsets([
        Some(style::Length::Pixels(0.0)),
        None,
        None,
        Some(style::Length::Pixels(0.0)),
    ]);
    assert_eq!(top_left.offset(viewport, bounds), [-220.0, -375.0]);

    let right_only = FixedInsets([None, Some(style::Length::Fraction(0.25)), None, None]);
    assert_eq!(right_only.offset(viewport, bounds), [240.0, 0.0]);

    let bottom_left = FixedInsets([
        None,
        None,
        Some(style::Length::Pixels(10.0)),
        Some(style::Length::Fraction(0.5)),
    ]);
    assert_eq!(bottom_left.offset(viewport, bounds), [180.0, 185.0]);
}

#[test]
fn attribute_rules_use_live_values_specificity_and_importance() {
    let rules = compile(
        r#"
        [data-mode] { opacity: .25 }
        #rail-nav[data-mode="OPEN" i] { opacity: .5; }
        [data-mode][data-mode^="op"], [data-alternate] { opacity: .75; }
        [data-mode] { opacity: 1 !important; }
        [data-mode] #child { opacity: 0; }
    "#,
    );
    let data = BTreeMap::from([("data-mode".into(), "open".into())]);
    let mut applied = Vec::new();
    visit_rules(&rules, "rail-nav", &data, false, &[], false, |_, value| {
        applied.push(value)
    });
    assert_eq!(
        applied,
        [
            style::Value::Scalar(1, 0.25),
            style::Value::Scalar(1, 0.75),
            style::Value::Scalar(1, 0.5)
        ]
    );
    applied.clear();
    visit_rules(&rules, "rail-nav", &data, false, &[], true, |_, value| {
        applied.push(value)
    });
    assert_eq!(applied, [style::Value::Scalar(1, 1.0)]);
    applied.clear();
    visit_rules(&rules, "rail-nav", &BTreeMap::new(), false, &[], false, |_, value| {
        applied.push(value)
    });
    assert!(applied.is_empty());
}

#[test]
fn selector_ancestry_keeps_child_boundaries_and_considers_farther_matches() {
    let rules = compile(
        r#"
        [data-layout="compact"] > #rail-nav #item { opacity: .5; }
        [data-layout="compact"] > #item { opacity: .25; }
        [data-layout] * { opacity: .75; }
    "#,
    );
    let node = |id: &str, attributes| Element {
        identity: 0,
        id: id.to_owned(),
        attributes,
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    };
    let outer = node("workspace", BTreeMap::from([("data-layout".into(), "compact".into())]));
    let rail = node("rail-nav", BTreeMap::new());
    let unnamed = node("", BTreeMap::new());
    let other_rail = node("rail-nav", BTreeMap::new());
    let mut applied = Vec::new();
    visit_rules(
        &rules,
        "item",
        &BTreeMap::new(),
        false,
        &[outer, rail, unnamed, other_rail],
        false,
        |_, value| applied.push(value),
    );
    assert_eq!(applied, [style::Value::Scalar(1, 0.75), style::Value::Scalar(1, 0.5)]);
}

#[test]
fn surface_css_scopes_interaction_only_when_each_actor_requires_attributes() {
    for (selector, hover_scope, focus_scope) in [
        ("[data-panel]:hover > *", true, true),
        (
            ":is([data-rail], [data-sidebar]):not(:hover, :focus-within)",
            true,
            true,
        ),
        ("[data-parent] > #item:hover", false, true),
        ("#root:hover [data-panel]", false, true),
        (":is([data-panel], #root):hover [data-item]", false, true),
        (":not([data-panel]):hover [data-item]", false, true),
        ("#root:focus-within [data-panel]", true, false),
        ("[data-panel]:focus-within", true, true),
    ] {
        let sheet = compile(&format!("{selector} {{ opacity: 0; }}"));
        assert_eq!(sheet.rules.len(), 1, "{selector}");
        let selector = &sheet.rules[0].selector;
        assert_eq!(
            selector.pseudo_requires_attributes(|pseudo| matches!(pseudo, Pseudo::Hover)),
            hover_scope
        );
        assert_eq!(
            selector.pseudo_requires_attributes(|pseudo| matches!(pseudo, Pseudo::FocusWithin)),
            focus_scope
        );
    }
}

#[test]
fn hover_rules_require_native_hover_on_the_selected_element() {
    let rules = compile("[data-layout]:hover > #item { opacity: .5 } #item[data-hover]:hover { opacity: .25 }");
    let mut parent = [Element {
        identity: 1,
        id: "workspace".into(),
        attributes: BTreeMap::from([("data-layout".into(), "".into())]),
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    }];
    let data = BTreeMap::from([("data-hover".into(), "".into())]);
    let mut applied = Vec::new();
    visit_rules(&rules, "item", &data, false, &parent, false, |_, value| {
        applied.push(value)
    });
    assert!(applied.is_empty());
    parent[0].state.hovered = true;
    visit_rules(&rules, "item", &data, false, &parent, false, |_, value| {
        applied.push(value)
    });
    assert_eq!(applied, [style::Value::Scalar(1, 0.5)]);
    applied.clear();
    parent[0].state.hovered = false;
    visit_rules(&rules, "item", &data, true, &parent, false, |_, value| {
        applied.push(value)
    });
    assert_eq!(applied, [style::Value::Scalar(1, 0.25)]);

    let _scope = enter(1, "workspace");
    ANCESTORS.with_borrow_mut(|path| path[0].prepaint_hover = Some(true));
    apply(1, "workspace", State::default(), |_, _| {});
    ANCESTORS.with_borrow(|path| assert!(path[0].state.hovered));
}

#[test]
fn surface_css_custom_properties_follow_their_declaring_surface() {
    let sheet = compile(
        r#"
        :root { --Open-Size: 60px; --spacing: 8px !important; }
        :root { --spacing: 2px; }
        [data-panel] {
            --Open-Size: 32px;
            --peek: var(--Open-Size);
            --unset-on-child: 20px;
        }
        [data-panel]:hover { --Open-Size: 40px; }
        [data-panel] > #child {
            --Open-Size: 48px;
            --unset-on-child: initial;
            width: var(--peek);
            height: var(--Open-Size);
            min-width: var(--unset-on-child, var(--spacing));
            max-width: var(--unknown);
        }
        [data-sibling] { width: var(--peek, var(--Open-Size)); }
    "#,
    );
    let mut parent = [Element {
        identity: 1,
        id: "channel-list".into(),
        attributes: BTreeMap::from([("data-panel".into(), "".into())]),
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    }];
    let mut values = BTreeMap::new();
    for (hovered, expected_width) in [(false, "32px"), (true, "40px")] {
        parent[0].state.hovered = hovered;
        values.clear();
        visit_rules(
            &sheet,
            "child",
            &BTreeMap::new(),
            false,
            &parent,
            false,
            |name, value| {
                values.insert(name.to_owned(), value);
            },
        );
        assert_eq!(values.get("width").cloned(), style::parse("width", expected_width));
        assert_eq!(values.get("height").cloned(), style::parse("height", "48px"));
        assert_eq!(values.get("min-width").cloned(), style::parse("min-width", "8px"));
        assert!(!values.contains_key("max-width"));
    }
    let sibling = BTreeMap::from([("data-sibling".into(), "".into())]);
    values.clear();
    visit_rules(&sheet, "sibling", &sibling, false, &[], false, |name, value| {
        values.insert(name.to_owned(), value);
    });
    assert_eq!(values.get("width").cloned(), style::parse("width", "60px"));
}

#[test]
fn surface_css_focus_within_composes_with_hover_and_selector_lists() {
    let sheet = compile(
        r#"
        [data-panel]:where(#panel):is(:hover, :focus-within):not([data-disabled]) > #child { opacity: .5 }
        [data-panel]:is(:hover, :focus-within) > #child { opacity: .6 }
        #child[data-state]:is(:hover, :focus-within) { opacity: .9 }
        "#,
    );
    let mut parent = [Element {
        identity: 1,
        id: "panel".into(),
        attributes: BTreeMap::from([("data-panel".into(), "".into())]),
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    }];
    let focus = State {
        focus_within: true,
        ..Default::default()
    };
    let attrs = BTreeMap::from([("data-state".into(), "ready".into())]);
    let values = |state, ancestors: &[Element]| {
        let mut values = Vec::new();
        visit_rules(&sheet, "child", &attrs, state, ancestors, false, |_, value| {
            values.push(value)
        });
        values
    };
    assert!(values(State::default(), &parent).is_empty());
    assert_eq!(values(focus, &parent), [style::Value::Scalar(1, 0.9)]);
    parent[0].state = focus;
    assert_eq!(
        values(State::default(), &parent),
        [style::Value::Scalar(1, 0.6), style::Value::Scalar(1, 0.5)]
    );
    parent[0].attributes.insert("data-disabled".into(), "".into());
    assert_eq!(values(State::default(), &parent), [style::Value::Scalar(1, 0.6)]);
    parent[0].state = true.into();
    assert_eq!(values(State::default(), &parent), [style::Value::Scalar(1, 0.6)]);
}

#[test]
fn surface_css_inline_custom_properties_cascade_across_providers_and_children() {
    use serde_json::json;

    let sheet = compile(
        r#"
        :root { --Offset: 4px; }
        [data-mode] { --Offset: 8px; --Size: 12px !important; }
        [data-mode] > #child { width: var(--Offset); }
        [data-mode] { height: var(--Size); }
        [data-mode] { opacity: .75 !important; }
    "#,
    );
    let first = SurfaceStyle::parse(BTreeMap::from([
        ("--Offset".into(), json!("16px")),
        ("--Size".into(), json!("99px")),
        ("transform".into(), json!("translateX(var(--Offset))")),
        ("minHeight".into(), json!("var(--Size)")),
    ]));
    let second = SurfaceStyle::parse(BTreeMap::from([
        ("--Offset".into(), json!("24px")),
        ("opacity".into(), json!(0.25)),
    ]));
    let attributes = Variables::from([("data-mode".into(), "open".into())]);
    for (styles, expected) in [(vec![&first, &second], "24px"), (vec![&first], "16px")] {
        let inline = inline_variables(&styles);
        let panel = StyleMatch {
            id: "channel-list",
            attributes: &attributes,
            inline: &inline,
            state: State::default(),
            ancestors: &[],
        };
        let mut values = BTreeMap::new();
        apply_cascade(&sheet, &panel, &styles, |name, value| {
            values.insert(name.to_owned(), value);
        });
        assert_eq!(values["opacity"], style::Value::Scalar(1, 0.75));
        assert_eq!(values.get("height").cloned(), style::parse("height", "12px"));
        assert_eq!(values.get("min-height").cloned(), style::parse("min-height", "12px"));
        assert_eq!(
            values.get("transform").cloned(),
            style::parse("transform", &format!("translateX({expected})"))
        );

        let parent = [Element {
            identity: 1,
            id: panel.id.into(),
            attributes: attributes.clone(),
            inline,
            state: State::default(),
            prepaint_hover: None,
            pointer_events: None,
            own: false,
        }];
        let mut widths = Vec::new();
        visit_rules(
            &sheet,
            "child",
            &Variables::new(),
            false,
            &parent,
            false,
            |name, value| {
                if name == "width" {
                    widths.push(value);
                }
            },
        );
        assert_eq!(widths, [style::parse("width", expected).unwrap()]);
    }
}

#[test]
fn surface_css_shorthands_use_native_longhands_in_cascade_order() {
    let sheet = compile(
        r#"
        :root { --peek: 12px; }
        [data-collapse] {
            flex: 0 0 var(--peek);
            gap: 9px 5px;
            row-gap: 8px !important;
            column-gap: 7px;
            padding-block: 4px 6px;
            overflow: hidden visible;
            inset: 3px 5px 7px;
            min-inline-size: 0;
            border-radius: 2px 4px;
        }
        [data-collapse] { row-gap: 10px; gap: 99px broken; padding-block: -2px 9px; }
    "#,
    );
    let attrs = Variables::from([("data-collapse".into(), "".into())]);
    let target = StyleMatch {
        id: "rail-nav",
        attributes: &attrs,
        inline: &Variables::new(),
        state: State::default(),
        ancestors: &[],
    };
    let mut values = BTreeMap::new();
    apply_cascade(&sheet, &target, &[], |name, value| {
        values.insert(name.to_owned(), value);
    });
    for (name, value) in [
        ("flex-grow", "0"),
        ("flex-shrink", "0"),
        ("flex-basis", "12px"),
        ("row-gap", "8px"),
        ("column-gap", "7px"),
        ("padding-top", "4px"),
        ("padding-bottom", "6px"),
        ("overflow-x", "hidden"),
        ("overflow-y", "visible"),
        ("top", "3px"),
        ("right", "5px"),
        ("bottom", "7px"),
        ("left", "5px"),
        ("min-width", "0"),
        ("border-top-left-radius", "2px"),
        ("border-bottom-left-radius", "4px"),
    ] {
        assert_eq!(values.get(name).cloned(), style::parse(name, value), "{name}");
    }

    let owner = "SurfaceShorthandOrderTest";
    crate::plugin_api::surface_classes::publish(
        owner,
        "titleBar",
        1,
        r#"{"style":[["paddingTop","15px"],["padding","3px"],["paddingBottom","8px"]]}"#,
    )
    .unwrap();
    let mut values = BTreeMap::new();
    let title = crate::plugin_api::surface_classes::native_id("titleBar").expect("registered Title Bar surface");
    apply(1, title, State::default(), |name, value| {
        values.insert(name.to_owned(), value);
    });
    crate::plugin_api::surface_classes::release(owner);
    assert_eq!(values.get("padding-top").cloned(), style::parse("padding-top", "3px"));
    assert_eq!(
        values.get("padding-bottom").cloned(),
        style::parse("padding-bottom", "8px")
    );
}

#[test]
fn surface_css_opacity_transition_uses_the_hover_cascade_and_custom_properties() {
    let sheet = compile(
        r#"
        :root { --fade: 140ms cubic-bezier(.25, .1, .25, 1); --delay: 80ms; }
        [data-collapse] { transition: transform 2s, opacity var(--fade); transition-delay: var(--delay); }
        [data-collapse]:hover { transition-delay: 0ms !important; }
    "#,
    );
    let attrs = Variables::from([("data-collapse".into(), "".into())]);
    for (hovered, expected_delay) in [(false, 0.08), (true, 0.0)] {
        let target = StyleMatch {
            id: "sidebar-nav",
            attributes: &attrs,
            inline: &Variables::new(),
            state: hovered.into(),
            ancestors: &[],
        };
        let mut timing = super::surface_transition::Timing::default();
        apply_cascade(&sheet, &target, &[], |_, value| {
            if let style::Value::Transition(declaration) = value {
                declaration.apply(Property::Opacity, &mut timing);
            }
        });
        assert!(timing.applies);
        assert!((timing.duration - 0.14).abs() < 0.0001);
        assert!((timing.delay - expected_delay).abs() < 0.0001);
    }
    assert!(super::surface_transition::parse("transition", "opacity -2s ease").is_none());
}

#[test]
fn surface_pointer_events_inherit_and_explicit_auto_restores_hit_testing() {
    let rules = compile(
        r#"
        [data-hidden] { pointer-events: none }
        [data-hidden] > #control { pointer-events: auto !important }
        [data-hidden] > #control { pointer-events: none }
    "#,
    );
    let hidden = Variables::from([("data-hidden".into(), "".into())]);
    let element = |identity, id: &str, attributes| Element {
        identity,
        id: id.into(),
        attributes,
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    };
    let mut panel = element(1, "channel-header", hidden);
    let mut pointer_events = None;
    visit_rules(&rules, &panel.id, &panel.attributes, false, &[], false, |_, value| {
        if let style::Value::PointerEvents(value) = value {
            pointer_events = value;
        }
    });
    panel.pointer_events = pointer_events;
    let anonymous = element(2, "", BTreeMap::new());
    let mut path = vec![panel, anonymous];
    assert!(!pointer_events_in(&path, 1));
    assert!(!pointer_events_in(&path, 2));
    assert!(!pointer_events_in(&path, 3));

    let mut control = element(3, "control", BTreeMap::new());
    let target = StyleMatch {
        id: &control.id,
        attributes: &control.attributes,
        inline: &control.inline,
        state: State::default(),
        ancestors: &path[..1],
    };
    apply_cascade(&rules, &target, &[], |_, value| {
        if let style::Value::PointerEvents(value) = value {
            control.pointer_events = value;
        }
    });
    assert_eq!(control.pointer_events, Some(true));
    path.push(control);
    assert!(pointer_events_in(&path, 3));
    assert!(pointer_events_in(&path, 4));
    assert!(!pointer_events_in(&path, 1));
}

#[test]
fn surface_grid_uses_scoped_variables_and_important_cascade_order() {
    let sheet = compile(
        "
        :root { --peek-size: 12px; }
        [data-collapse] { grid-template-columns: [start] 50px [end]; }
        [data-collapse]:hover { --peek-size: 312px; }
        [data-collapse] { grid-template-columns: [start] var(--peek-size) 1fr [end] !important; }
    ",
    );
    let attributes = [("data-collapse".into(), String::new())].into_iter().collect();
    let provider = SurfaceStyle::parse([("gridTemplateColumns".into(), serde_json::json!("100px"))]);
    for (hovered, expected) in [(false, "12px"), (true, "312px")] {
        let inline = inline_variables(&[&provider]);
        let target = StyleMatch {
            id: "workspace",
            attributes: &attributes,
            inline: &inline,
            state: State {
                hovered,
                focus_within: false,
            },
            ancestors: &[],
        };
        let mut columns = None;
        apply_cascade(&sheet, &target, &[&provider], |name, value| {
            assert_eq!(name, "grid-template-columns");
            columns = Some(value);
        });
        assert_eq!(
            columns,
            style::parse("grid-template-columns", &format!("[start] {expected} 1fr [end]"))
        );
    }
}

#[test]
fn surface_css_names_elements_by_id_without_plugin_attributes() {
    let sheet = compile(
        r##"
        #rail-home { opacity: .5; background-image: url("https://a.test/a.png"); }
        #chat-pane > * { background: transparent; }
        * { opacity: 0; }
        :not(#rail-home) { opacity: 0; }
        #app-mount { opacity: 0; }
        .theme-dark #rail-home { opacity: 0; }
    "##,
    );
    assert!(sheet.styles_ids);
    assert_eq!(sheet.rules.len(), 2);
    assert!(!compile("[data-mode] { opacity: 0; }").styles_ids);
    let styled = |id: &str, ancestors: &[Element]| {
        let mut names = Vec::new();
        visit_rules(&sheet, id, &Variables::new(), false, ancestors, false, |name, _| {
            names.push(name.to_owned())
        });
        names
    };
    let pane = [Element {
        identity: 1,
        id: "chat-pane".into(),
        attributes: Variables::new(),
        inline: Variables::new(),
        state: State::default(),
        prepaint_hover: None,
        pointer_events: None,
        own: false,
    }];
    assert_eq!(styled("rail-home", &[]), ["opacity", "background-image"]);
    assert_eq!(styled("", &pane), ["background"]);
    assert!(styled("rail-guild", &[]).is_empty());
}
