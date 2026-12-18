use std::collections::BTreeMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::Value;

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::components::gpui::surface_hooks as native;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use crate::components::gpui::surface_style::SurfaceStyle;

const NATIVE_IDS: &[(&str, &str)] = &[
    ("base", "workspace"),
    ("sidebar", "sidebar-nav"),
    ("guildBar", "rail-nav"),
    ("channelList", "channel-list"),
    // The outer panel stays mounted when the native list content is culled.
    ("membersList", "side-panel-members"),
    ("titleBar", "app-title"),
    ("headerBar", "channel-header"),
    ("userArea", "account-row"),
];

type Strings = BTreeMap<String, String>;

#[derive(Default)]
struct Props {
    data: Strings,
    observe_ref: bool,
    events: u8,
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    style: SurfaceStyle,
}

struct Entry {
    owner: String,
    provider: u32,
    surface: &'static str,
    props: Props,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static REF_REVISION: AtomicU64 = AtomicU64::new(0);
static HAS_REFS: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_FOCUS: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_MOUSE: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_INLINE_PLACEMENT: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_INLINE_TRANSITION: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_INLINE_POINTER_EVENTS: AtomicBool = AtomicBool::new(false);
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
static HAS_INLINE_VARIABLES: AtomicBool = AtomicBool::new(false);

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) const PREVENT_DEFAULT: u8 = 1;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) const STOP_PROPAGATION: u8 = 2;
static ENTRIES: RwLock<Vec<Entry>> = RwLock::new(Vec::new());

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone, Copy)]
pub(crate) enum SurfaceEvent {
    Down = 0,
    Over = 1,
    Out = 2,
    Focus = 3,
    Blur = 4,
    Move = 5,
    Enter = 6,
    Leave = 7,
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone, Copy, Default)]
pub(crate) struct MouseData {
    pub position: [f32; 2],
    pub button: u8,
    pub buttons: u8,
    pub detail: u32,
    pub modifiers: u8,
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ElementId {
    Surface(u64),
    Descendant(u64),
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl std::fmt::Display for ElementId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Surface(id) => write!(f, "{id}"),
            Self::Descendant(id) => write!(f, "hit:{id:016x}"),
        }
    }
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone)]
pub(crate) struct PointerTarget {
    pub id: ElementId,
    pub native_id: String,
    pub suppresses_hitbox: bool,
    pub hover_actor: bool,
    pub surface: &'static str,
    pub bounds: [f32; 4],
    pub parent: Option<std::sync::Arc<Self>>,
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl PointerTarget {
    pub(crate) fn ancestors(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(self.parent.as_deref(), |parent| parent.parent.as_deref())
    }
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone, Default)]
pub(crate) struct PointerTargets {
    pub target: Option<PointerTarget>,
    pub related: Option<PointerTarget>,
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[derive(Clone)]
pub(crate) struct FocusTarget {
    pub key: [u32; 2],
    pub element: Option<PointerTarget>,
    pub focus_visible: bool,
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
impl SurfaceEvent {
    pub(crate) const FOCUS_MASK: u8 = (1 << Self::Focus as u8) | (1 << Self::Blur as u8);
    pub(crate) const MOTION_MASK: u8 = (1 << Self::Over as u8)
        | (1 << Self::Out as u8)
        | (1 << Self::Move as u8)
        | (1 << Self::Enter as u8)
        | (1 << Self::Leave as u8);
    pub(crate) const MOUSE_MASK: u8 = (1 << Self::Down as u8) | Self::MOTION_MASK;
    pub(crate) fn mask(self) -> u8 {
        1 << self as u8
    }

    pub(crate) fn property(self) -> &'static str {
        match self {
            Self::Down => "onMouseDownCapture",
            Self::Over => "onMouseOverCapture",
            Self::Out => "onMouseOutCapture",
            Self::Focus => "onFocusCapture",
            Self::Blur => "onBlurCapture",
            Self::Move => "onMouseMoveCapture",
            Self::Enter => "onMouseEnterCapture",
            Self::Leave => "onMouseLeaveCapture",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Down => "mousedown",
            Self::Over => "mouseover",
            Self::Out => "mouseout",
            Self::Focus => "focus",
            Self::Blur => "blur",
            Self::Move => "mousemove",
            Self::Enter => "mouseenter",
            Self::Leave => "mouseleave",
        }
    }
}

impl Props {
    fn tracks_element(&self) -> bool {
        self.observe_ref || self.events != 0
    }
}

pub(crate) fn native_id(surface: &str) -> Option<&'static str> {
    NATIVE_IDS
        .iter()
        .find_map(|&(name, id)| (name == surface).then_some(id))
}

pub(crate) fn surface_name(native: &str) -> Option<&'static str> {
    NATIVE_IDS.iter().find_map(|&(name, id)| (id == native).then_some(name))
}

pub(crate) fn available(surface: Option<String>) -> bool {
    if surface.as_deref().is_some_and(|name| native_id(name).is_none()) {
        return false;
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    return native::surface_styles_ready();
    #[cfg(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    return crate::components::gpui::surface_native::available();
    #[cfg(not(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    false
}

fn parse(json: &str) -> Result<Props, String> {
    if json.len() > 32 * 1024 {
        return Err("surface props exceed 32 KiB".into());
    }
    let values: BTreeMap<String, Value> = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let mut props = Props::default();
    for (name, value) in values {
        if name == "style" {
            #[cfg(any(
                all(any(windows, target_os = "linux"), target_arch = "x86_64"),
                all(target_os = "macos", target_arch = "aarch64")
            ))]
            {
                let invalid = |_| "expected CSS property names and values";
                let properties = if value.is_array() {
                    serde_json::from_value::<Vec<(String, Value)>>(value).map_err(invalid)?
                } else {
                    serde_json::from_value::<BTreeMap<String, Value>>(value)
                        .map_err(invalid)?
                        .into_iter()
                        .collect()
                };
                props.style = SurfaceStyle::parse(properties);
            }
        } else if name == "observeRef" {
            props.observe_ref = value == true;
        } else if name == "observeEvents" {
            props.events = value.as_u64().and_then(|mask| u8::try_from(mask).ok()).unwrap_or(0);
        } else if name.starts_with("data-")
            && let Value::String(value) = value
        {
            props.data.insert(name, value);
        }
    }
    Ok(props)
}

pub(crate) fn publish(owner: &str, surface: &str, provider: u32, json: &str) -> Result<(), String> {
    let surface = native_id(surface).ok_or_else(|| format!("unknown surface {surface}"))?;
    let props = parse(json)?;
    let mut entries = ENTRIES.write().unwrap_or_else(|error| error.into_inner());
    if let Some(entry) = entries
        .iter_mut()
        .find(|entry| entry.owner == owner && entry.surface == surface && entry.provider == provider)
    {
        if entry.props.tracks_element() != props.tracks_element() {
            REF_REVISION.fetch_add(1, Ordering::Release);
        }
        entry.props = props;
    } else {
        if props.tracks_element() {
            REF_REVISION.fetch_add(1, Ordering::Release);
        }
        entries.push(Entry {
            owner: owner.into(),
            surface,
            provider,
            props,
        });
    }
    ACTIVE.store(true, Ordering::Release);
    update_observers(&entries);
    Ok(())
}

pub(crate) fn remove(owner: &str, surface: &str, provider: u32) {
    if let Some(surface) = native_id(surface) {
        let mut entries = ENTRIES.write().unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| !(entry.owner == owner && entry.surface == surface && entry.provider == provider));
        ACTIVE.store(!entries.is_empty(), Ordering::Release);
        update_observers(&entries);
    }
}

fn update_observers(entries: &[Entry]) {
    HAS_REFS.store(
        entries.iter().any(|entry| entry.props.tracks_element()),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_FOCUS.store(
        entries
            .iter()
            .any(|entry| entry.props.events & SurfaceEvent::FOCUS_MASK != 0),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_MOUSE.store(
        entries
            .iter()
            .any(|entry| entry.props.events & SurfaceEvent::MOUSE_MASK != 0),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_INLINE_PLACEMENT.store(
        entries.iter().any(|entry| entry.props.style.has_placement()),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_INLINE_VARIABLES.store(
        entries.iter().any(|entry| entry.props.style.has_variables()),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_INLINE_TRANSITION.store(
        entries.iter().any(|entry| entry.props.style.has_transition()),
        Ordering::Release,
    );
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    HAS_INLINE_POINTER_EVENTS.store(
        entries.iter().any(|entry| entry.props.style.has_pointer_events()),
        Ordering::Release,
    );
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_focus() -> bool {
    HAS_FOCUS.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_mouse() -> bool {
    HAS_MOUSE.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_inline_placement() -> bool {
    HAS_INLINE_PLACEMENT.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_inline_transition() -> bool {
    HAS_INLINE_TRANSITION.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_inline_pointer_events() -> bool {
    HAS_INLINE_POINTER_EVENTS.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_inline_variables() -> bool {
    HAS_INLINE_VARIABLES.load(Ordering::Acquire)
}

pub(crate) fn owners(surface: &str) -> std::collections::BTreeSet<String> {
    let Some(native_id) = native_id(surface) else {
        return Default::default();
    };
    let entries = ENTRIES.read().unwrap_or_else(|error| error.into_inner());
    entries
        .iter()
        .filter(|entry| entry.surface == native_id)
        .map(|entry| entry.owner.clone())
        .collect()
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn ref_owners() -> std::collections::BTreeSet<String> {
    ENTRIES
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .filter(|entry| entry.props.tracks_element())
        .map(|entry| entry.owner.clone())
        .collect()
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn event_mask(surface: &str) -> u8 {
    let Some(native) = native_id(surface) else { return 0 };
    ENTRIES
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .filter(|entry| entry.surface == native)
        .fold(0, |mask, entry| mask | entry.props.events)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn event_providers(surface: &str, event: SurfaceEvent) -> Vec<(String, u32)> {
    let Some(native) = native_id(surface) else {
        return Vec::new();
    };
    ENTRIES
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .filter(|entry| entry.surface == native && entry.props.events & event.mask() != 0)
        .map(|entry| (entry.owner.clone(), entry.provider))
        .collect()
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_refs() -> bool {
    HAS_REFS.load(Ordering::Acquire)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn ref_revision() -> u64 {
    REF_REVISION.load(Ordering::Acquire)
}

pub(crate) fn release(owner: &str) -> std::collections::BTreeSet<&'static str> {
    let mut surfaces = std::collections::BTreeSet::new();
    {
        let mut entries = ENTRIES.write().unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| {
            if entry.owner != owner {
                return true;
            }
            surfaces.extend(surface_name(entry.surface));
            false
        });
        ACTIVE.store(!entries.is_empty(), Ordering::Release);
        update_observers(&entries);
    }
    if !surfaces.is_empty() {
        redraw();
    }
    surfaces
}

pub(crate) fn redraw() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    native::redraw_surfaces();
    #[cfg(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    crate::components::gpui::surface_native::redraw();
}

pub(crate) fn data(surface: &str) -> Strings {
    let Some(native_id) = native_id(surface) else {
        return Strings::new();
    };
    let entries = ENTRIES.read().unwrap_or_else(|error| error.into_inner());
    entries
        .iter()
        .filter(|entry| entry.surface == native_id)
        .flat_map(|entry| entry.props.data.clone())
        .collect()
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire) || crate::components::gpui::surface_css::styles_ids()
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn has_provider(native: &str) -> bool {
    ENTRIES
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .any(|entry| entry.surface == native)
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) fn visit_style<T>(id: &str, visit: impl FnOnce(Strings, &[&SurfaceStyle]) -> T) -> T {
    if surface_name(id).is_none() {
        return visit(Strings::new(), &[]);
    }
    let entries = ENTRIES.read().unwrap_or_else(|error| error.into_inner());
    let mut attributes = Strings::new();
    let mut styles = Vec::new();
    for entry in entries.iter().filter(|entry| entry.surface == id) {
        attributes.extend(
            entry
                .props
                .data
                .iter()
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        if !entry.props.style.is_empty() {
            styles.push(&entry.props.style);
        }
    }
    visit(attributes, &styles)
}

pub(crate) fn refresh_stylesheets(revision: u64) {
    #[cfg(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    ))]
    crate::components::gpui::surface_css::refresh(revision);
    #[cfg(not(any(
        all(any(windows, target_os = "linux"), target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    let _ = revision;
}

#[test]
fn surface_data_filters_props_and_restores_earlier_providers() {
    publish(
        "test_first_surface",
        "guildBar",
        1,
        r#"{"data-test":"first","data-number":3,"className":"ignored"}"#,
    )
    .unwrap();
    publish("test_second_surface", "guildBar", 1, r#"{"data-test":"second"}"#).unwrap();
    publish("test_first_surface", "guildBar", 2, r#"{"data-test":"third"}"#).unwrap();
    publish("test_first_surface", "guildBar", 1, r#"{"data-test":"first-updated"}"#).unwrap();
    assert_eq!(data("guildBar")["data-test"], "third");
    remove("test_first_surface", "guildBar", 2);
    assert_eq!(
        data("guildBar"),
        BTreeMap::from([("data-test".into(), "second".into())])
    );
    assert!(data("channelList").is_empty());
    assert_eq!(release("test_second_surface"), ["guildBar"].into_iter().collect());
    assert_eq!(
        data("guildBar"),
        BTreeMap::from([("data-test".into(), "first-updated".into())])
    );
    assert_eq!(release("test_first_surface"), ["guildBar"].into_iter().collect());
    assert!(data("guildBar").is_empty());
}
