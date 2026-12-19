use core::ffi::c_void;
use core::mem::transmute;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};

use super::locate::{abi, call_target, decode_arm64, unwrap_arm64_call};
use super::{BASICS, Button, CONTROLS, Callback, CallbackVtable, Div, Gpui, SharedString, anchor, direct_calls};
use crate::api::SharedStringRefusal;
use crate::utils::arguments;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::arm64::{Addressing, Ins};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::fnv::{FNV1A_64_OFFSET, fnv1a_64};
use crate::utils::image::{Image, Slots, Survivors, choose};
use crate::utils::ops::{self, Op, Operand};

#[derive(Clone, Copy, Debug, PartialEq)]
struct EntityLookup {
    function: usize,
    entities: usize,
}

const ENTITY_MAP_MAX: usize = 0x1000;
const MAX_FIELD_TEXT_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
struct EntityRead {
    read: usize,
    workspace: usize,
    lookup: EntityLookup,
}

struct Modals {
    settings: usize,
    entity: Result<EntityRead, String>,
    update: usize,
    api: usize,
    confirm: usize,
    builder: usize,
    wrapper: usize,
    body: usize,
}

#[derive(Debug, PartialEq)]
enum Confirm {
    Labels { cancel: usize, variant: usize },
    Records { cancel_drop: usize, payload_offset: usize },
}

#[repr(C)]
struct IntlRecord {
    key: *const u8,
    key_len: usize,
    text: *const u8,
    text_len: usize,
    hash: u64,
}

impl IntlRecord {
    const fn new(key: &'static str, text: &'static str) -> IntlRecord {
        let hash = fnv1a_64(FNV1A_64_OFFSET, key.as_bytes());
        IntlRecord {
            key: key.as_ptr(),
            key_len: key.len(),
            text: text.as_ptr(),
            text_len: text.len(),
            hash,
        }
    }
}

const CONFIRM_RECORDS_BODY: usize = 0xf0;

// A view modal: our own AnyView whose render fn wraps our Div in Phoenix's Modal.
// See docs/re/view-modal.md.
struct Views {
    open: usize,
    close: usize,
    upgrade: usize,
    unlock_shared_slow: Option<usize>,
    modal_new: usize,
    modal_child: usize,
    modal_any: usize,
    modal_size: usize,
    on_close: usize,
    size_offset: Option<usize>,
}

// Mana's ModalSize enum (Sm=0 ~400px, Md=1 ~480px, Lg=2 ~680px, Xl=3 ~800px+).
// Without setting it, Modal::new leaves size = None (0xff), which defaults to Sm (400px)
// when there is no subtitle/actionbar/footer.
pub const MODAL_SIZE_SM: u8 = 0;
pub const MODAL_SIZE_MD: u8 = 1;
pub const MODAL_SIZE_LG: u8 = 2;
pub const MODAL_SIZE_XL: u8 = 3;
static CURRENT_MODAL_SIZE: AtomicU8 = AtomicU8::new(MODAL_SIZE_LG);

#[repr(C, align(16))]
struct ModalBuffer([u8; 0x400]);

pub(super) type Content = fn(&Gpui, &str) -> Div;

static MODALS: OnceLock<Modals> = OnceLock::new();
static CONFIRM: OnceLock<Confirm> = OnceLock::new();
static VIEWS: OnceLock<Views> = OnceLock::new();
// Mana Button tooltip text (Option<SharedString>) and position (Option<u8>) offsets.
pub(super) static TOOLTIP: OnceLock<(usize, usize)> = OnceLock::new();
// Phoenix's account window scope key fn: {app, entity id} -> (u64, u64) in rax:rdx.
static SCOPE: OnceLock<usize> = OnceLock::new();
// The profile card's View Full Profile: the app API slot that opens a user's full
// profile, the builder of its context argument and the context's "not from a popout"
// flag, and the wrapper Phoenix calls the slot through. See docs/re/user-profile.md.
#[derive(PartialEq)]
struct Profile {
    slot: usize,
    context: usize,
    flag: usize,
    wrapper: usize,
    image: (usize, usize),
}
static PROFILE: OnceLock<Profile> = OnceLock::new();
// Drop of the Option<AnyView> the slot returns, looked up on first use.
static PROFILE_DROP: OnceLock<Option<usize>> = OnceLock::new();
static PROFILE_OPEN_CALLBACK: CallbackVtable = CallbackVtable::new(on_profile_workspace as *const c_void);
// Phoenix's own avatar path: user store lookup, CDN URL, image pipeline and the
// Mana Avatar component. See docs/re/avatars.md.
struct Avatars {
    session: usize,
    url: usize,
    image: usize,
    image_flag: usize,
    new: usize,
    source: usize,
    into_any: usize,
    size: usize,
}
static AVATARS: OnceLock<Avatars> = OnceLock::new();
#[derive(Clone, Copy)]
enum AvatarOutcome {
    Unprepared,
    NoScope,
    OutsideRender,
    NoSession,
    NotCached,
    Built,
}
impl AvatarOutcome {
    fn describe(self) -> &'static str {
        match self {
            AvatarOutcome::Unprepared => "refused, the avatar calls were not found",
            AvatarOutcome::NoScope => "refused, the account scope was not found",
            AvatarOutcome::OutsideRender => "refused, no app or workspace while rendering",
            AvatarOutcome::NoSession => "refused, no session for the workspace account",
            AvatarOutcome::NotCached => "refused, the user is not cached and has no member entry",
            AvatarOutcome::Built => "built from the user store",
        }
    }
}
static AVATAR_OUTCOMES: AtomicU8 = AtomicU8::new(0);
// The EntityId of the view our modal last rendered in, for redraw_view.
static MODAL_VIEW: AtomicU64 = AtomicU64::new(0);
static MODAL_OPEN: AtomicBool = AtomicBool::new(false);
// Mana's text input: a FieldState entity that owns the text and a TextInput element
// built from it on every render. See docs/re/text-input.md.
struct Inputs {
    lookup: EntityLookup,
    field_new: usize,
    field_value: usize,
    value_at: usize,
    field_size: usize,
    input_new: usize,
    input_child: usize,
}
static INPUTS: OnceLock<Inputs> = OnceLock::new();
// TextArea::new and its Div child. The TextArea takes the same FieldState as TextInput.
static AREAS: OnceLock<[usize; 2]> = OnceLock::new();
static PLACEHOLDER: OnceLock<usize> = OnceLock::new();
// The strong FieldState handle is never dropped, so the entity keeps its text and focus.
struct Field {
    handle: [u8; 0x20],
    text: String,
    value: Option<String>,
    oversize_reported: bool,
    placeholder: &'static str,
}
static FIELDS: Mutex<BTreeMap<&'static str, Field>> = Mutex::new(BTreeMap::new());

/// Forget the text inputs whose id starts with `prefix`, so the next view that shows one starts it afresh.
pub fn forget_text_inputs(prefix: &str) {
    FIELDS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|id, _| !id.starts_with(prefix));
}

#[cfg(test)]
pub fn remember_text_input(id: &'static str) {
    FIELDS.lock().unwrap_or_else(|err| err.into_inner()).insert(
        id,
        Field {
            handle: [0; 0x20],
            text: String::new(),
            value: None,
            oversize_reported: false,
            placeholder: "",
        },
    );
}

#[cfg(test)]
pub fn has_text_input(id: &str) -> bool {
    FIELDS.lock().unwrap_or_else(|err| err.into_inner()).contains_key(id)
}
#[repr(C, align(16))]
struct InputBuffer([u8; 0x400]);
#[repr(C, align(16))]
struct AvatarBuffer([u8; 0x200]);
// The app and window while our modal renders, for content that reads Phoenix state.
static RENDER_APP: AtomicUsize = AtomicUsize::new(0);
pub(super) static RENDER_WINDOW: AtomicUsize = AtomicUsize::new(0);
static WORKSPACE: AtomicU64 = AtomicU64::new(0);
static GPUI_BUSY_DEPTH: AtomicUsize = AtomicUsize::new(0);
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
static REDRAW_CALLBACK: CallbackVtable = CallbackVtable::new(on_redraw_workspace as *const c_void);

pub(crate) fn workspace_id() -> u64 {
    WORKSPACE.load(Ordering::Relaxed)
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(super) fn enter_gpui_busy() {
    GPUI_BUSY_DEPTH.fetch_add(1, Ordering::AcqRel);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub(super) fn leave_gpui_busy() {
    GPUI_BUSY_DEPTH.fetch_sub(1, Ordering::AcqRel);
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(super) fn is_gpui_busy() -> bool {
    GPUI_BUSY_DEPTH.load(Ordering::Acquire) != 0
}

#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
unsafe extern "C-unwind" fn on_redraw_workspace(
    _data: *mut c_void,
    _workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    Gpui::notify_current_view(app);
}

/// Safely schedule a GPUI redraw of `UserPanels` from a top-level main-queue callback via
/// `App::update_entity` (which runs `App::flush_effects()` and wakes macOS `CVDisplayLink`).
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub(super) fn trigger_user_panels_redraw(app: *mut c_void) {
    if app.is_null() || is_gpui_busy() {
        return;
    }
    update_workspace(app, core::ptr::null_mut(), &REDRAW_CALLBACK);
}
static UPDATE_TRAMP: AtomicUsize = AtomicUsize::new(0);
// Byte copy of the settings view's api Workspace handle, refreshed on every settings render.
static WEAK: Mutex<[u8; 0x20]> = Mutex::new([0; 0x20]);
static SHOWN: Mutex<Option<(Cow<'static, str>, Content)>> = Mutex::new(None);
const WORKSPACE_TYPE: &str = "discord_desktop_app_api::workspace::Workspace";

static INFO_CALLBACK: CallbackVtable = CallbackVtable::new(on_info as *const c_void);
static CLOSE_CALLBACK: CallbackVtable = CallbackVtable::new(on_close as *const c_void);
static OPEN_CALLBACK: CallbackVtable = CallbackVtable::new(on_workspace as *const c_void);
static VIEW_CALLBACK: CallbackVtable = CallbackVtable::new(on_view as *const c_void);
static OPEN_VIEW_CALLBACK: CallbackVtable = CallbackVtable::new(on_open_view as *const c_void);
static VIEW_CLOSE_CALLBACK: CallbackVtable = CallbackVtable::new(on_view_close as *const c_void);
static CLOSE_VIEW_CALLBACK: CallbackVtable = CallbackVtable::new(on_close_view as *const c_void);
static PROFILE_CALLBACK: CallbackVtable = CallbackVtable::new(on_profile as *const c_void);

unsafe extern "C-unwind" fn on_info(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures a content handler and the &'static str it is called with.
    let (title, message) = unsafe {
        let [content, id, len] = *action;
        let content: fn(&'static str) -> (&'static str, &'static str) = transmute(content);
        content(std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            id as *const u8,
            len,
        )))
    };
    let (Some(modals), id) = (MODALS.get(), WORKSPACE.load(Ordering::Relaxed)) else {
        return;
    };
    if id == 0 {
        return;
    }
    let mut strings = [title, message];
    let name = "discord_desktop_app_api::workspace::Workspace";
    let target = match UPDATE_TRAMP.load(Ordering::Acquire) {
        0 => modals.update,
        tramp => tramp,
    };
    // SAFETY: update_entity leases the workspace and calls our closure with it and the app.
    unsafe {
        let update: extern "C-unwind" fn(
            *mut c_void,
            *const u64,
            *const u8,
            usize,
            *mut &'static str,
            *const CallbackVtable,
        ) = transmute(target);
        update(
            app,
            &id,
            name.as_ptr(),
            name.len(),
            strings.as_mut_ptr(),
            &OPEN_CALLBACK,
        );
    }
}

unsafe extern "C-unwind" fn on_workspace(
    strings: *const [&'static str; 2],
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let (Some(modals), Some(layout)) = (MODALS.get(), CONFIRM.get()) else {
        return;
    };
    let mut body = [0u8; 0x100];
    let mut close = [0usize; 2];
    // SAFETY: the confirm body builder and the app API slot take these buffers and the leased workspace.
    unsafe {
        let [title, message] = *strings;
        match *layout {
            Confirm::Labels { cancel, variant } => {
                let (t, m, c) = (
                    SharedString::new(title),
                    SharedString::new(message),
                    SharedString::new("Close"),
                );
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const SharedString, *const SharedString, *const SharedString) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &t, &m, &c);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &t as *const SharedString as usize,
                        &m as *const SharedString as usize,
                        &c as *const SharedString as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
                body[cancel] = 0xff;
                body[variant] = 0;
            }
            Confirm::Records {
                cancel_drop,
                payload_offset,
            } => {
                let records = [
                    IntlRecord::new("EQUICORD_INFO_TITLE", title),
                    IntlRecord::new("EQUICORD_INFO_BODY", message),
                    IntlRecord::new("EQUICORD_INFO_CLOSE", "Close"),
                ];
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const IntlRecord, *const IntlRecord, *const IntlRecord) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &records[0], &records[1], &records[2]);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &records[0] as *const IntlRecord as usize,
                        &records[1] as *const IntlRecord as usize,
                        &records[2] as *const IntlRecord as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
                let drop: extern "C" fn(*mut u8) = transmute(cancel_drop);
                drop(body.as_mut_ptr().add(payload_offset));
                info_records(&mut body);
            }
        }
        let api: extern "C" fn(*mut c_void) -> *const u8 = transmute(modals.api);
        let table = api(app);
        if table.is_null() {
            return;
        }
        let open: extern "C" fn(*mut c_void, *const u8, *mut Callback, *const CallbackVtable, *mut c_void) =
            transmute(table.add(modals.confirm).cast::<usize>().read());
        Gpui.callback(close.as_mut_ptr().cast(), [0; 3], &CLOSE_CALLBACK);
        open(
            workspace,
            body.as_ptr(),
            close[0] as *mut Callback,
            &CLOSE_CALLBACK,
            app,
        );
    }
}

pub struct Ask {
    pub title: &'static str,
    pub message: &'static str,
    pub confirm: &'static str,
    pub action: fn(),
}

static ASK_CALLBACK: CallbackVtable = CallbackVtable::new(on_ask as *const c_void);
static ASK_OPEN_CALLBACK: CallbackVtable = CallbackVtable::new(on_ask_workspace as *const c_void);
static ASKED_CALLBACK: CallbackVtable = CallbackVtable::new(on_asked as *const c_void);

unsafe extern "C-unwind" fn on_ask(
    action: *const usize,
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures a &'static Ask.
    update_workspace(app, unsafe { *action } as *mut c_void, &ASK_OPEN_CALLBACK);
}

// The confirm modal's body keeps the builder's Cancel and red confirm button.
unsafe extern "C-unwind" fn on_ask_workspace(
    ask: *const Ask,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let (Some(modals), Some(layout)) = (MODALS.get(), CONFIRM.get()) else {
        return;
    };
    let mut body = [0u8; 0x100];
    let mut confirmed = [0usize; 2];
    // SAFETY: the confirm body builder and the app API slot take these buffers and the leased workspace.
    unsafe {
        let ask = &*ask;
        match layout {
            Confirm::Labels { .. } => {
                let (t, m, c) = (
                    SharedString::new(ask.title),
                    SharedString::new(ask.message),
                    SharedString::new(ask.confirm),
                );
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const SharedString, *const SharedString, *const SharedString) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &t, &m, &c);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &t as *const SharedString as usize,
                        &m as *const SharedString as usize,
                        &c as *const SharedString as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
            Confirm::Records { .. } => {
                let records = [
                    IntlRecord::new("EQUICORD_CONFIRM_TITLE", ask.title),
                    IntlRecord::new("EQUICORD_CONFIRM_BODY", ask.message),
                    IntlRecord::new("EQUICORD_CONFIRM_ACTION", ask.confirm),
                ];
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const IntlRecord, *const IntlRecord, *const IntlRecord) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &records[0], &records[1], &records[2]);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &records[0] as *const IntlRecord as usize,
                        &records[1] as *const IntlRecord as usize,
                        &records[2] as *const IntlRecord as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
        }
        let api: extern "C" fn(*mut c_void) -> *const u8 = transmute(modals.api);
        let table = api(app);
        if table.is_null() {
            return;
        }
        let open: extern "C" fn(*mut c_void, *const u8, *mut Callback, *const CallbackVtable, *mut c_void) =
            transmute(table.add(modals.confirm).cast::<usize>().read());
        let action = [ask.action as usize, 0, 0];
        Gpui.callback(confirmed.as_mut_ptr().cast(), action, &ASKED_CALLBACK);
        open(
            workspace,
            body.as_ptr(),
            confirmed[0] as *mut Callback,
            &ASKED_CALLBACK,
            app,
        );
    }
}

unsafe extern "C-unwind" fn on_asked(action: *const usize, _window: *mut c_void, _app: *mut c_void) {
    // SAFETY: our confirm callback captures one function pointer of this type.
    let action: fn() = unsafe { transmute(*action) };
    action();
}

fn info_records(body: &mut [u8; 0x100]) {
    body[..8].fill(0);
    body[CONFIRM_RECORDS_BODY - 8] = 0;
}

unsafe extern "C-unwind" fn on_close(_action: *const usize, _window: *mut c_void, _app: *mut c_void) {}

struct PluginConfirm {
    id: u64,
    owner: &'static str,
    title: &'static str,
    message: &'static str,
    confirm: &'static str,
}

static PLUGIN_CONFIRM_OPEN_CALLBACK: CallbackVtable = CallbackVtable::new(on_plugin_confirm_workspace as *const c_void);
static PLUGIN_CONFIRMED_CALLBACK: CallbackVtable = CallbackVtable::new(on_plugin_confirmed as *const c_void);

unsafe extern "C-unwind" fn on_plugin_confirm_workspace(
    req: *const PluginConfirm,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let (Some(modals), Some(layout)) = (MODALS.get(), CONFIRM.get()) else {
        return;
    };
    let mut body = [0u8; 0x100];
    let mut confirmed = [0usize; 2];
    // SAFETY: the confirm body builder and the app API slot take these buffers and the leased workspace.
    unsafe {
        let req = &*req;
        match layout {
            Confirm::Labels { .. } => {
                let (t, m, c) = (
                    SharedString::new(req.title),
                    SharedString::new(req.message),
                    SharedString::new(req.confirm),
                );
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const SharedString, *const SharedString, *const SharedString) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &t, &m, &c);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &t as *const SharedString as usize,
                        &m as *const SharedString as usize,
                        &c as *const SharedString as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
            Confirm::Records { .. } => {
                let records = [
                    IntlRecord::new("EQUICORD_PLUGIN_CONFIRM_TITLE", req.title),
                    IntlRecord::new("EQUICORD_PLUGIN_CONFIRM_BODY", req.message),
                    IntlRecord::new("EQUICORD_PLUGIN_CONFIRM_ACTION", req.confirm),
                ];
                #[cfg(not(target_arch = "aarch64"))]
                {
                    let builder: extern "C" fn(*mut u8, *const IntlRecord, *const IntlRecord, *const IntlRecord) =
                        transmute(modals.builder);
                    builder(body.as_mut_ptr(), &records[0], &records[1], &records[2]);
                }
                #[cfg(target_arch = "aarch64")]
                arm64::call_sret(
                    modals.builder,
                    body.as_mut_ptr(),
                    [
                        &records[0] as *const IntlRecord as usize,
                        &records[1] as *const IntlRecord as usize,
                        &records[2] as *const IntlRecord as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
        }
        let api: extern "C" fn(*mut c_void) -> *const u8 = transmute(modals.api);
        let table = api(app);
        if table.is_null() {
            return;
        }
        let open: extern "C" fn(*mut c_void, *const u8, *mut Callback, *const CallbackVtable, *mut c_void) =
            transmute(table.add(modals.confirm).cast::<usize>().read());
        let action = [req.id as usize, req.owner.as_ptr() as usize, req.owner.len()];
        Gpui.callback(confirmed.as_mut_ptr().cast(), action, &PLUGIN_CONFIRMED_CALLBACK);
        open(
            workspace,
            body.as_ptr(),
            confirmed[0] as *mut Callback,
            &PLUGIN_CONFIRMED_CALLBACK,
            app,
        );
    }
}

unsafe extern "C-unwind" fn on_plugin_confirmed(action: *const [usize; 3], _window: *mut c_void, _app: *mut c_void) {
    // SAFETY: action captures (id, owner_ptr, owner_len) where owner is a leaked &'static str.
    let (id, owner) = unsafe {
        let [id, ptr, len] = *action;
        (
            id as u64,
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr as *const u8, len)),
        )
    };
    crate::bridge::dispatch_event(
        "equicord:modal-confirm",
        serde_json::json!({ "id": id, "owner": owner }),
    );
}

pub fn open_plugin_info(title: String, message: String) -> bool {
    // Phoenix's native Confirm dialog is non-scrollable and overflows behind buttons on long text.
    // Route multiline/long alerts through our scrollable GPUI View Modal instead.
    if (message.len() > 220 || message.lines().count() > 4)
        && crate::components::plugin_modal::open_scrollable_alert(title.clone(), message.clone())
    {
        return true;
    }
    if MODALS.get().is_none() || CONFIRM.get().is_none() || WORKSPACE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let title: &'static str = Box::leak(title.into_boxed_str());
    let message: &'static str = Box::leak(message.into_boxed_str());
    crate::plugin_api::notifications::run_on_app(move |app| {
        let mut strings = [title, message];
        update_workspace(app, strings.as_mut_ptr().cast(), &OPEN_CALLBACK);
    })
}

pub fn open_plugin_confirm(id: u64, owner: String, title: String, message: String, confirm: String) -> bool {
    // Route plugin confirms through our GPUI View Modal so Cancel/Escape always triggers
    // `on_closed()` -> `equicord:modal-close` and never leaks JS `modalConfirmHandlers`.
    if crate::components::plugin_modal::open_scrollable_confirm(
        id,
        owner.clone(),
        title.clone(),
        message.clone(),
        confirm.clone(),
    ) {
        return true;
    }
    if MODALS.get().is_none() || CONFIRM.get().is_none() || WORKSPACE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let req = PluginConfirm {
        id,
        owner: Box::leak(owner.into_boxed_str()),
        title: Box::leak(title.into_boxed_str()),
        message: Box::leak(message.into_boxed_str()),
        confirm: Box::leak(confirm.into_boxed_str()),
    };
    crate::plugin_api::notifications::run_on_app(move |app| {
        update_workspace(
            app,
            (&req as *const PluginConfirm).cast_mut().cast(),
            &PLUGIN_CONFIRM_OPEN_CALLBACK,
        );
    })
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn eq_call_pair(arg: *const [u64; 2], target: usize, out: *mut [u64; 2]);
}

// Calls a one argument function that returns a pair in rax:rdx.
#[cfg(all(target_arch = "x86_64", windows))]
core::arch::global_asm!(
    ".globl eq_call_pair",
    ".p2align 4",
    "eq_call_pair:",
    "    push rbx",
    "    sub rsp, 0x20",
    "    mov rbx, r8",
    "    call rdx",
    "    mov [rbx], rax",
    "    mov [rbx + 8], rdx",
    "    add rsp, 0x20",
    "    pop rbx",
    "    ret",
);
#[cfg(all(target_arch = "x86_64", not(windows)))]
core::arch::global_asm!(
    ".globl eq_call_pair",
    ".p2align 4",
    "eq_call_pair:",
    "    push rbx",
    "    mov rbx, rdx",
    "    call rsi",
    "    mov [rbx], rax",
    "    mov [rbx + 8], rdx",
    "    pop rbx",
    "    ret",
);
#[cfg(target_arch = "aarch64")]
unsafe fn eq_call_pair(arg: *const [u64; 2], target: usize, out: *mut [u64; 2]) {
    let pair = crate::utils::arm64::call_sret(target, std::ptr::null_mut(), [arg as usize, 0, 0, 0, 0, 0, 0, 0]);
    *out = [pair.0 as u64, pair.1 as u64];
}

unsafe extern "C-unwind" fn on_profile(
    action: *const usize,
    _event: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    let mut data = [unsafe { *action }, window as usize];
    update_workspace(app, data.as_mut_ptr().cast(), &PROFILE_OPEN_CALLBACK);
}

unsafe extern "C-unwind" fn on_profile_workspace(
    data: *mut [usize; 2],
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    #[repr(C, align(16))]
    struct Buffer([u8; 0x100]);
    let Some(profile) = PROFILE.get() else { return };
    let Some(open) = api_slot(app, profile.slot) else {
        return;
    };
    let [user, window] = unsafe { *data };
    let (mut context, mut view) = (Buffer([0; 0x100]), Buffer([0; 0x100]));
    // SAFETY: what the profile card's View Full Profile does: an empty context, then
    // the slot in mode 0, which opens the profile and returns its view to drop.
    unsafe {
        #[cfg(not(target_arch = "aarch64"))]
        {
            let build: extern "C" fn(*mut u8, u8, *const u8) = transmute(profile.context);
            build(context.0.as_mut_ptr(), 0, std::ptr::null());
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(profile.context, context.0.as_mut_ptr(), [0; 8]);
        context.0[profile.flag] = 1;
        #[cfg(not(target_arch = "aarch64"))]
        {
            let open: extern "C" fn(*mut u8, *mut c_void, *const u8, u64, u64, u64, u8, *mut c_void, *mut c_void) =
                transmute(open);
            open(
                view.0.as_mut_ptr(),
                workspace,
                context.0.as_ptr(),
                user as u64,
                0,
                0,
                0,
                window as *mut c_void,
                app,
            );
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            open,
            view.0.as_mut_ptr(),
            [
                workspace as usize,
                context.0.as_ptr() as usize,
                user,
                0,
                0,
                0,
                window,
                app as usize,
            ],
        );
        if view.0.as_ptr().cast::<u32>().read_unaligned() == 0 {
            return;
        }
        if let Some(drop) = *PROFILE_DROP.get_or_init(|| profile_drop(profile)) {
            let drop: extern "C" fn(*mut u8) = transmute(drop);
            drop(view.0.as_mut_ptr());
        }
    }
}

// Phoenix drops the returned view right after its calls to the wrapper. Only run on
// first use, since it scans all code for those calls.
fn profile_drop(profile: &Profile) -> Option<usize> {
    let image = Image::loaded(profile.image.0, profile.image.1);
    let found = profile_drop_in(&image, profile);
    image.release_tables();
    crate::utils::sys::release_memory_pressure();
    found
}

fn profile_drop_in(image: &Image, profile: &Profile) -> Option<usize> {
    let abi = arguments::abi(image).ok()?;
    let (output, first) = (flow::output_register(abi), flow::argument_registers(abi)[0]);
    // Other callers pass the view on instead; the drop is the next call, its first argument formed right before
    // it as the stack slot the wrapper returned into. Canary checks the view's tag before the drop, where older
    // builds check it inside.
    let mut drops: Vec<(bool, usize)> = callers(image, profile.wrapper)
        .into_iter()
        .filter_map(|at| {
            let start = image.function_start(at)?;
            let (mut slot, mut tag, mut previous) = (None, None, None);
            let (mut tested, mut guarded) = (false, false);
            flow::walk(image, start, at + 0x40, |insn, state| {
                let before = previous.replace(*insn);
                if insn.at == at {
                    slot = Some(state.value(output)).filter(|slot| matches!(slot, Value::Stack(_)));
                    return match (insn.op, slot) {
                        (Op::Call(_), Some(_)) => ControlFlow::Continue(()),
                        _ => ControlFlow::Break(None),
                    };
                }
                let Some(slot) = slot else {
                    return ControlFlow::Continue(());
                };
                let of_slot = |operand| match operand {
                    Operand::Mem(mem) => state.address(mem, 0) == slot,
                    Operand::Reg(reg) => tag == Some(reg),
                    Operand::Imm(_) => false,
                };
                if let ops::Flags::Compared(compared) = insn.flags {
                    tested = !compared.and && of_slot(compared.lhs) && compared.rhs == Operand::Imm(0);
                }
                match insn.op {
                    Op::Call(_) => {
                        if state.argument(0) != slot
                            || before.is_none_or(|before: ops::Insn| before.writes & first.bit() == 0)
                        {
                            return ControlFlow::Break(None);
                        }
                        let drop = direct_calls(image, insn.at, insn.len, false)
                            .ok()
                            .and_then(|calls| calls.first().copied());
                        return ControlFlow::Break(drop.map(|drop| (guarded, drop)));
                    }
                    Op::Branch(_) => {
                        let guard = match insn.condition {
                            Some(ops::Condition::Flags(ops::Cond::Equal)) => tested,
                            Some(ops::Condition::Compared(compared, ops::Cond::Equal)) => {
                                !compared.and && of_slot(compared.lhs) && compared.rhs == Operand::Imm(0)
                            }
                            _ => false,
                        };
                        if !guard || guarded {
                            return ControlFlow::Break(None);
                        }
                        guarded = true;
                    }
                    _ => {}
                }
                if insn.writes & tag.map_or(0, |tag: ops::Reg| tag.bit()) != 0 {
                    tag = None;
                }
                if let Op::Load { dst, mem, .. } = insn.op
                    && state.address(mem, 0) == slot
                {
                    tag = Some(dst);
                }
                ControlFlow::Continue(())
            })
            .flatten()
        })
        .collect();
    drops.sort_unstable();
    drops.dedup();
    if drops.first().is_some_and(|&(guarded, _)| !guarded) {
        drops.retain(|&(guarded, _)| !guarded);
    }
    let same_size = drops.first().and_then(|&(_, first)| {
        if drops.len() == 1 {
            return Some(first);
        }
        let (start, end) = image.function_bounds(first)?;
        drops
            .iter()
            .all(|&(_, drop)| image.function_bounds(drop).is_some_and(|(s, e)| e - s == end - start))
            .then_some(first)
    });
    if same_size.is_none() {
        crate::log("settings: profile view drop not found, opened profiles leak their view");
    }
    same_size
}

extern "C-unwind" fn detour_update_entity(
    app: *mut c_void,
    entity_id: *const u64,
    type_name: *const u8,
    type_len: usize,
    data: *mut c_void,
    vtable: *const CallbackVtable,
) {
    if type_len == WORKSPACE_TYPE.len() && !entity_id.is_null() && !type_name.is_null() {
        // SAFETY: `type_name` points to a valid UTF-8 type name of `type_len` bytes, and `entity_id`
        // points to a live GPUI `EntityId` (u64) passed to `App::update_entity`.
        unsafe {
            let slice = std::slice::from_raw_parts(type_name, type_len);
            if slice == WORKSPACE_TYPE.as_bytes() {
                let id = entity_id.read_unaligned();
                if id != 0 {
                    let prev = WORKSPACE.swap(id, Ordering::Relaxed);
                    if prev == 0 {
                        crate::log(&format!("modals: captured live Workspace entity id {id:#x}"));
                    }
                }
            }
        }
    }
    // SAFETY: Phoenix passes its &Entity, the type name as a &str and the closure's data.
    unsafe { crate::patches::open_channel::remember(entity_id, type_name, type_len, data.cast()) };
    let tramp = UPDATE_TRAMP.load(Ordering::Acquire);
    if tramp != 0 {
        struct BusyGuard;
        impl Drop for BusyGuard {
            fn drop(&mut self) {
                GPUI_BUSY_DEPTH.fetch_sub(1, Ordering::AcqRel);
            }
        }
        GPUI_BUSY_DEPTH.fetch_add(1, Ordering::AcqRel);
        let _busy = BusyGuard;
        // SAFETY: `tramp` is the relocated original `App::update_entity` entry point.
        unsafe {
            let orig: extern "C-unwind" fn(
                *mut c_void,
                *const u64,
                *const u8,
                usize,
                *mut c_void,
                *const CallbackVtable,
            ) = transmute(tramp);
            orig(app, entity_id, type_name, type_len, data, vtable);
        }
    }
}

fn update_workspace(app: *mut c_void, data: *mut c_void, vtable: &'static CallbackVtable) {
    let (Some(modals), id) = (MODALS.get(), WORKSPACE.load(Ordering::Relaxed)) else {
        return;
    };
    if id == 0 {
        return;
    }
    let target = match UPDATE_TRAMP.load(Ordering::Acquire) {
        0 => modals.update,
        tramp => tramp,
    };
    // SAFETY: update_entity leases the workspace and calls the closure with it and the app.
    unsafe {
        let update: extern "C-unwind" fn(
            *mut c_void,
            *const u64,
            *const u8,
            usize,
            *mut c_void,
            *const CallbackVtable,
        ) = transmute(target);
        update(app, &id, WORKSPACE_TYPE.as_ptr(), WORKSPACE_TYPE.len(), data, vtable);
    }
}

// Direct calls of target and, on Linux, calls through its GOT slot.
// On arm64, also expands calls through LLVM machine-outlined tail-call thunks (`b target`).
pub(super) fn callers(image: &Image, target: usize) -> Vec<usize> {
    if image.arm64 {
        let mut out = Vec::new();
        for at in image.call_refs(target) {
            let Ok(word) = decode_arm64(image, at, 4) else {
                continue;
            };
            match word.first().copied() {
                Some((_, Ins::Bl(_))) => out.push(at),
                Some((_, Ins::B(_))) => {
                    // Walk back across any short outlined prefix ending in `b target`.
                    for back in 0..10 {
                        let thunk = at.saturating_sub(back * 4);
                        if back > 0 {
                            let Ok(prev) = decode_arm64(image, thunk, 4) else {
                                break;
                            };
                            if matches!(
                                prev.first().map(|&(_, ins)| ins),
                                Some(
                                    Ins::Ret
                                        | Ins::B(_)
                                        | Ins::Bl(_)
                                        | Ins::Br(_)
                                        | Ins::Blr(_)
                                        | Ins::BCond { .. }
                                        | Ins::Cbz { .. }
                                        | Ins::Tbz { .. }
                                        | Ins::StorePair { rt: 29, rt2: 30, .. }
                                )
                            ) {
                                break;
                            }
                        }
                        for site in image.call_refs(thunk) {
                            if let Ok(insns) = decode_arm64(image, site, 4)
                                && matches!(insns.first(), Some((_, Ins::Bl(_))))
                                && unwrap_arm64_call(image, site, thunk) == Some(target)
                            {
                                out.push(site);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out.sort_unstable();
        out.dedup();
        return out;
    }
    image.callers(target)
}

fn api_slot(app: *mut c_void, slot: usize) -> Option<usize> {
    // SAFETY: the getter returns null off the main thread or before the table is filled.
    unsafe {
        let api: extern "C" fn(*mut c_void) -> *const u8 = transmute(MODALS.get()?.api);
        let table = api(app);
        (!table.is_null()).then(|| table.add(slot).cast::<usize>().read())
    }
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub enum ViewRefusal {
    NotLocated,
    NoWorkspace,
    NotHooked,
    Busy,
    NotOpen,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
impl ViewRefusal {
    pub fn describe(&self) -> &'static str {
        match self {
            ViewRefusal::NotLocated => "the modal view functions were not located on this build",
            ViewRefusal::NoWorkspace => "no workspace yet, open Kittycord's Plugins page once first",
            ViewRefusal::NotHooked => "App::push_effect is not hooked, nothing runs on the main thread",
            ViewRefusal::Busy => "too many requests are waiting for the main thread",
            ViewRefusal::NotOpen => "no plugin modal is open",
        }
    }
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn queued(refused: crate::plugin_api::notifications::AppRefusal) -> ViewRefusal {
    match refused {
        crate::plugin_api::notifications::AppRefusal::NotHooked => ViewRefusal::NotHooked,
        crate::plugin_api::notifications::AppRefusal::Full => ViewRefusal::Busy,
    }
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn views_ready() -> Result<(), ViewRefusal> {
    if VIEWS.get().is_none() || entity_read().is_none() {
        return Err(ViewRefusal::NotLocated);
    }
    match WORKSPACE.load(Ordering::Relaxed) {
        0 => Err(ViewRefusal::NoWorkspace),
        _ => Ok(()),
    }
}

// Draws our modal again on the main thread, for content that arrived after its last render.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub fn redraw_view() -> Result<(), ViewRefusal> {
    views_ready()?;
    if super::DISMISS.get().is_none() {
        return Err(ViewRefusal::NotLocated);
    }
    if !MODAL_OPEN.load(Ordering::Relaxed) || MODAL_VIEW.load(Ordering::Relaxed) == 0 {
        return Err(ViewRefusal::NotOpen);
    }
    crate::plugin_api::notifications::on_app(|app| {
        let (Some(&(_, _, _, notify)), view) = (super::DISMISS.get(), MODAL_VIEW.load(Ordering::Relaxed)) else {
            return;
        };
        // SAFETY: App::notify takes the app and the EntityId's two u32 halves.
        unsafe {
            let notify: extern "C" fn(*mut c_void, u32, u32) = transmute(notify);
            notify(app, view as u32, (view >> 32) as u32);
        }
    })
    .map_err(queued)
}

#[allow(dead_code)]
pub fn open_view_modal(app: *mut c_void, name: &'static str, content: Content) -> bool {
    crate::components::settings::tabs::plugins::forget_rejected();
    if app.is_null() || VIEWS.get().is_none() || entity_read().is_none() {
        return false;
    }
    CURRENT_MODAL_SIZE.store(MODAL_SIZE_LG, Ordering::Relaxed);
    *SHOWN.lock().unwrap_or_else(|err| err.into_inner()) = Some((Cow::Borrowed(name), content));
    update_workspace(app, std::ptr::null_mut(), &OPEN_VIEW_CALLBACK);
    true
}

/// Opens a GPUI View Modal from any thread (via `notifications::run_on_app`), using `size`
/// (`MODAL_SIZE_SM`..`MODAL_SIZE_XL`). Works even before Settings has been opened.
pub fn open_custom_view_modal(name: impl Into<Cow<'static, str>>, size: u8, content: Content) -> bool {
    if VIEWS.get().is_none() || entity_read().is_none() || WORKSPACE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    CURRENT_MODAL_SIZE.store(size.min(MODAL_SIZE_XL), Ordering::Relaxed);
    *SHOWN.lock().unwrap_or_else(|err| err.into_inner()) = Some((name.into(), content));
    crate::plugin_api::notifications::run_on_app(move |app| {
        update_workspace(app, std::ptr::null_mut(), &OPEN_VIEW_CALLBACK);
    })
}

pub fn set_view_modal_meta(name: impl Into<Cow<'static, str>>, size: Option<u8>) {
    if let Some(s) = size {
        CURRENT_MODAL_SIZE.store(s.min(MODAL_SIZE_XL), Ordering::Relaxed);
    }
    let mut guard = SHOWN.lock().unwrap_or_else(|err| err.into_inner());
    if let Some((shown, _)) = guard.as_mut() {
        *shown = name.into();
    }
}

pub fn close_view_modal() -> bool {
    if VIEWS.get().is_none() || WORKSPACE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    crate::plugin_api::notifications::run_on_app(move |app| {
        update_workspace(app, std::ptr::null_mut(), &CLOSE_VIEW_CALLBACK);
    })
}

/// Fallback when Settings hasn't been visited yet: read `EntityMap::entity_ref_counts` (`Arc<RwLock<EntityRefCounts>>`)
/// at `app + entities_offset + 0x40` and verify the exact invariants `WeakEntity::upgrade` checks for `WORKSPACE`.
unsafe fn synthesize_weak_workspace(app: *mut c_void) -> Option<[u8; 0x20]> {
    let ws = WORKSPACE.load(Ordering::Relaxed);
    if app.is_null() || ws == 0 {
        return None;
    }
    let entities_off = entity_read()?.lookup.entities;
    let cand = unsafe {
        (app as *const u8)
            .add(entities_off + 0x40)
            .cast::<usize>()
            .read_unaligned()
    };
    if cand < 0x1000_0000 || (cand & 7) != 0 || cand == usize::MAX {
        return None;
    }
    let generation = ws as u32;
    let slot = (ws >> 32) as usize;
    let ptr = cand as *const usize;
    // ArcInner<RwLock<EntityRefCounts>>: [strong, weak, rwlock_state, pad, vec_ptr, vec_len, ...]
    let strong = unsafe { ptr.read_unaligned() };
    let weak_cnt = unsafe { ptr.add(1).read_unaligned() };
    if strong == 0 || strong > 1_000_000 || weak_cnt == 0 || weak_cnt > 1_000_000 {
        return None;
    }
    // parking_lot::RawRwLock bit layout (verified against Phoenix's WeakEntity::upgrade):
    // bit 1 (0x2) = WRITERS_PARKED_BIT, bit 3 (0x8) = WRITER_BIT, bit 4+ (0x10) = ONE_READER.
    const WRITER_PARKED_BIT: usize = 0x2;
    const WRITER_BIT: usize = 0x8;
    const WRITER_MASK: usize = WRITER_BIT | WRITER_PARKED_BIT;
    const ONE_READER: usize = 0x10;
    const UNLOCK_SLOW_MASK: usize = !0xd;
    const UNLOCK_SLOW_MATCH: usize = ONE_READER | WRITER_PARKED_BIT;

    struct RwReadGuard<'a> {
        lock: &'a AtomicUsize,
        unlock_slow: usize,
    }
    impl Drop for RwReadGuard<'_> {
        fn drop(&mut self) {
            let prev = self.lock.fetch_sub(ONE_READER, Ordering::Release);
            if (prev & UNLOCK_SLOW_MASK) == UNLOCK_SLOW_MATCH {
                // SAFETY: `unlock_slow` is Phoenix's `RawRwLock::unlock_shared_slow`, resolved
                // from `WeakEntity::upgrade`; pass `force_fair = false` (0) as second arg which
                // is harmlessly ignored if the host compiled a 1-arg specialization.
                unsafe {
                    let unlock: extern "C-unwind" fn(*const AtomicUsize, u8) = transmute(self.unlock_slow);
                    unlock(self.lock as *const AtomicUsize, 0);
                }
            }
        }
    }

    let rwlock = unsafe { &*ptr.add(2).cast::<AtomicUsize>() };
    let _read_guard = if let Some(unlock_slow) = VIEWS.get().and_then(|v| v.unlock_shared_slow) {
        let mut state = rwlock.load(Ordering::Relaxed);
        let mut acquired = false;
        for _ in 0..8 {
            if (state & WRITER_MASK) != 0 {
                return None;
            }
            let next = state.checked_add(ONE_READER)?;
            match rwlock.compare_exchange_weak(state, next, Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => {
                    acquired = true;
                    break;
                }
                Err(actual) => state = actual,
            }
        }
        if !acquired {
            return None;
        }
        Some(RwReadGuard {
            lock: rwlock,
            unlock_slow,
        })
    } else {
        // Without `unlock_shared_slow`, never mutate the lock word (avoiding stuck
        // WRITER_PARKED_BIT deadlocks); verify no writer holds or is parked read-only.
        if (rwlock.load(Ordering::Acquire) & WRITER_MASK) != 0 {
            return None;
        }
        None
    };
    let vec_ptr = unsafe { ptr.add(4).read_unaligned() };
    let vec_len = unsafe { ptr.add(5).read_unaligned() };
    if vec_ptr < 0x1000_0000 || (vec_ptr & 7) != 0 || vec_len <= slot || vec_len > 10_000_000 {
        return None;
    }
    let entry = unsafe { (vec_ptr as *const u8).add(slot * 16) };
    let ent_strong = unsafe { entry.cast::<usize>().read_unaligned() };
    let ent_gen = unsafe { entry.add(8).cast::<u32>().read_unaligned() };
    if ent_gen != generation || ent_strong == 0 || ent_strong >= 100_000 {
        return None;
    }
    let mut out = [0u8; 0x20];
    out[0..8].copy_from_slice(&ws.to_le_bytes());
    out[8..16].copy_from_slice(&(cand as u64).to_le_bytes());
    Some(out)
}

unsafe extern "C-unwind" fn on_view(
    action: *const [usize; 3],
    _event: *const c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    // SAFETY: our GPUI closure captures a content builder and the &'static str it is called with.
    unsafe {
        let [content, name, len] = *action;
        let name = std::str::from_utf8_unchecked(std::slice::from_raw_parts(name as *const u8, len));
        CURRENT_MODAL_SIZE.store(MODAL_SIZE_LG, Ordering::Relaxed);
        *SHOWN.lock().unwrap_or_else(|err| err.into_inner()) =
            Some((Cow::Borrowed(name), transmute::<usize, Content>(content)));
    }
    update_workspace(app, std::ptr::null_mut(), &OPEN_VIEW_CALLBACK);
}

unsafe extern "C-unwind" fn on_open_view(
    _data: *mut c_void,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let views = VIEWS.get().unwrap();
    let Some(open) = api_slot(app, views.open) else { return };
    let mut weak = *WEAK.lock().unwrap_or_else(|err| err.into_inner());
    if weak[..16].iter().all(|&b| b == 0) {
        // Use a transient synthesized handle without clobbering `WEAK`, so the real
        // Settings-captured handle (with valid `TypeId`) always wins once visited.
        if let Some(synth) = unsafe { synthesize_weak_workspace(app) } {
            weak = synth;
        } else {
            return;
        }
    }
    // AnyView: the strong entity handle, our render fn, then the type name.
    let mut view = [0usize; 7];
    // SAFETY: upgrade writes an Option<AnyEntity>, a zero first word is None. The
    // modal takes ownership of the strong handle and drops it when it closes.
    unsafe {
        #[cfg(not(target_arch = "aarch64"))]
        {
            let upgrade: extern "C" fn(*mut usize, *const [u8; 0x20]) = transmute(views.upgrade);
            upgrade(view.as_mut_ptr(), &weak);
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            views.upgrade,
            view.as_mut_ptr().cast(),
            [&weak as *const [u8; 0x20] as usize, 0, 0, 0, 0, 0, 0, 0],
        );
        if view[0] == 0 {
            return;
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            view[4] = render_view as *const () as usize;
        }
        #[cfg(target_arch = "aarch64")]
        {
            view[4] = eq_render_view_entry as *const () as usize;
        }
        view[5] = WORKSPACE_TYPE.as_ptr() as usize;
        view[6] = WORKSPACE_TYPE.len();
        let open: extern "C" fn(*mut c_void, *const SharedString, *const usize, *mut c_void) = transmute(open);
        open(
            workspace,
            &SharedString::new("equicord-plugin-modal"),
            view.as_ptr(),
            app,
        );
    }
    MODAL_OPEN.store(true, Ordering::Relaxed);
}

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn eq_render_view_entry();
}

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".globl _eq_render_view_entry",
    ".p2align 2",
    "_eq_render_view_entry:",
    "    mov x3, x8",
    "    b _eq_render_view_arm64",
);

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
unsafe extern "C-unwind" fn eq_render_view_arm64(
    view: *const u8,
    window: *mut c_void,
    app: *mut c_void,
    sret: *mut u8,
) {
    render_view(sret, view, window, app);
}

unsafe extern "C-unwind" fn render_view(
    sret: *mut u8,
    view: *const u8,
    window: *mut c_void,
    _app: *mut c_void,
) -> *mut u8 {
    struct RenderCtxGuard;
    impl Drop for RenderCtxGuard {
        fn drop(&mut self) {
            RENDER_APP.store(0, Ordering::Relaxed);
            RENDER_WINDOW.store(0, Ordering::Relaxed);
        }
    }
    let views = VIEWS.get().unwrap();
    if let Some(entity) = entity_read().map(|entity| entity.lookup) {
        // SAFETY: the AnyView starts with its entity id, which Entity::read passes to this
        // lookup the same way. Reading the entity in render lets its notify redraw the modal.
        unsafe {
            let [generation, slot] = view.cast::<[u32; 2]>().read_unaligned();
            MODAL_VIEW.store(u64::from(generation) | u64::from(slot) << 32, Ordering::Relaxed);
            let lookup: extern "C" fn(usize, u32, u32) -> *const u8 = transmute(entity.function);
            lookup(_app as usize + entity.entities, generation, slot);
        }
    }
    let (name, content) = SHOWN
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
        .unwrap_or((Cow::Borrowed(""), |g, _| g.div()));
    let mut modal = ModalBuffer([0; 0x400]);
    let mut built = ModalBuffer([0; 0x400]);
    RENDER_APP.store(_app as usize, Ordering::Relaxed);
    RENDER_WINDOW.store(window as usize, Ordering::Relaxed);
    let _render_guard = RenderCtxGuard;
    let mut body = super::render_with_app(_app, || Gpui.block_presses_behind(content(&Gpui, &name)));
    drop(_render_guard);
    // SAFETY: the Modal builders move their inputs; both buffers fit the Modal.
    unsafe {
        let title = SharedString::owned(&name);
        #[cfg(not(target_arch = "aarch64"))]
        {
            let new: extern "C" fn(*mut u8, *const SharedString) = transmute(views.modal_new);
            new(modal.0.as_mut_ptr(), &title);
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            views.modal_new,
            modal.0.as_mut_ptr(),
            [&title as *const SharedString as usize, 0, 0, 0, 0, 0, 0, 0],
        );
        if let Some(offset) = views.size_offset {
            modal.0[offset] = CURRENT_MODAL_SIZE.load(Ordering::Relaxed);
        }
        Gpui.callback(modal.0.as_mut_ptr().add(views.on_close), [0; 3], &VIEW_CLOSE_CALLBACK);
        #[cfg(not(target_arch = "aarch64"))]
        {
            let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(views.modal_child);
            child(built.0.as_mut_ptr(), modal.0.as_mut_ptr(), body.0.as_mut_ptr());
            let into_any: extern "C" fn(*mut u8, *mut u8) = transmute(views.modal_any);
            into_any(sret, built.0.as_mut_ptr());
        }
        #[cfg(target_arch = "aarch64")]
        {
            arm64::call_sret(
                views.modal_child,
                built.0.as_mut_ptr(),
                [
                    modal.0.as_mut_ptr() as usize,
                    body.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            arm64::call_sret(
                views.modal_any,
                sret,
                [built.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
            );
        }
    }
    sret
}

unsafe extern "C-unwind" fn on_view_close(_action: *const usize, _window: *mut c_void, app: *mut c_void) {
    update_workspace(app, std::ptr::null_mut(), &CLOSE_VIEW_CALLBACK);
}

unsafe extern "C-unwind" fn on_close_view(
    _data: *mut c_void,
    workspace: *mut c_void,
    _vtable: *const c_void,
    app: *mut c_void,
) {
    let Some(close) = api_slot(app, VIEWS.get().unwrap().close) else {
        return;
    };
    // SAFETY: the close slot takes the leased api Workspace and the app.
    let close: extern "C" fn(*mut c_void, *mut c_void) = unsafe { transmute(close) };
    close(workspace, app);
    MODAL_OPEN.store(false, Ordering::Relaxed);
    crate::components::plugin_modal::on_closed();
}

// The host key thunk passes what the Workspace reader returns to a leaf that returns two words of it, a field and
// what a call makes of a pointer into it.
fn prepare_scope(image: &Image) -> Result<usize, String> {
    let mut readers: Vec<usize> = image
        .find(WORKSPACE_TYPE.as_bytes())
        .into_iter()
        .flat_map(|name| image.lea_refs(name))
        .filter_map(|site| image.function_start(site))
        .collect();
    readers.sort_unstable();
    readers.dedup();
    let reads_app_and_id = |function: usize| {
        let mut loads = Vec::new();
        flow::walk(image, function, function + SCOPE_HEAD, |insn, state| {
            match insn.op {
                Op::Call(_) | Op::Jump(_) | Op::Return => return ControlFlow::Break(()),
                Op::Load { pair, mem, size, .. } => {
                    if let Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        size,
                    } = state.load(mem, 0, size)
                    {
                        loads.push((offset, size));
                        loads.extend(pair.map(|_| (offset + i64::from(size), size)));
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        loads.contains(&(0, 8)) && (loads.contains(&(8, 8)) || loads.contains(&(8, 4)) && loads.contains(&(12, 4)))
    };
    choose(readers, Survivors::One, |reader| {
        let lookup = *direct_calls(image, reader, SCOPE_HEAD, false)?
            .first()
            .ok_or("no entity lookup")?;
        if !reads_app_and_id(reader) && !reads_app_and_id(lookup) {
            return Err(format!("{lookup:#x} does not read an app and an entity id"));
        }
        choose(callers(image, reader), Survivors::One, |site| {
            host_key_thunk(image, reader, site)
        })
        .named("host key thunk")
    })
    .named("workspace host key fn")
}

const SCOPE_HEAD: usize = 0x40;

fn host_key_thunk(image: &Image, reader: usize, site: usize) -> Result<usize, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("host key thunk"))?;
    let high = match abi {
        arguments::Abi::Win64 | arguments::Abi::SysV => ops::Reg(2),
        arguments::Abi::Arm64 => ops::Reg(1),
    };
    let (start, end) = image.function_bounds(site).ok_or("thunk outside a function")?;
    let frame = ops::Reg::SP.bit() | flow::frame_register(abi).bit();
    let jumped = |target: ops::Target| match target {
        ops::Target::Direct(at) => Some(at),
        ops::Target::Slot(slot) => image.slot(slot, Slots::InCode),
        _ => None,
    };
    let leaf = flow::walk(image, start, end, |insn, state| match insn.op {
        _ if insn.at < site && insn.writes & !frame == 0 && !matches!(insn.op, Op::Call(_)) => {
            ControlFlow::Continue(())
        }
        Op::Call(_) if insn.at == site => ControlFlow::Continue(()),
        Op::Jump(target) if insn.at > site && state.argument(0) == Value::Returned(Some(reader)) => {
            ControlFlow::Break(jumped(target))
        }
        Op::Call(_) | Op::Jump(_) | Op::Branch(_) | Op::Return | Op::Trap => ControlFlow::Break(None),
        _ if insn.at < site => ControlFlow::Break(None),
        _ => ControlFlow::Continue(()),
    })
    .flatten()
    .ok_or_else(|| format!("{site:#x} is not a read then jump thunk"))?;
    let ends = |function: usize| {
        let (mut passed, mut fresh, mut called) = (Vec::new(), false, false);
        flow::walk(image, function, function + 0x40, |insn, state| {
            match insn.op {
                Op::Call(_) => {
                    passed.push(state.argument(0));
                    (fresh, called) = (true, false);
                }
                Op::Return => return ControlFlow::Break((None, state.value(ops::Reg(0)), called, passed.clone())),
                Op::Jump(target) => {
                    let tail = Some((target, state.argument(1)));
                    return ControlFlow::Break((tail, state.argument(0), false, passed.clone()));
                }
                Op::Move { dst, src: ops::Reg(0) } if dst == high => called = fresh,
                _ => {
                    called &= insn.writes & high.bit() == 0;
                    fresh &= insn.writes & ops::Reg(0).bit() == 0;
                }
            }
            ControlFlow::Continue(())
        })
    };
    let field = |value: Value| {
        matches!(
            value,
            Value::Loaded {
                from: Holder::Argument(0),
                size: 8,
                ..
            }
        )
    };
    let inside = |value: &Value| {
        matches!(
            value,
            Value::Offset {
                from: Holder::Argument(0),
                ..
            }
        )
    };
    let pair = match ends(leaf) {
        Some((None, first, true, passed)) => field(first) && passed.iter().any(inside),
        Some((Some((target, second)), first, _, _)) if field(first) && inside(&second) => jumped(target)
            .and_then(ends)
            .is_some_and(|(tail, first, called, passed)| {
                tail.is_none() && called && first == Value::Argument(0) && passed.contains(&Value::Argument(1))
            }),
        _ => false,
    };
    if !pair {
        return Err(format!("{leaf:#x} is not a Workspace field leaf returning a pair"));
    }
    let used = callers(image, start).into_iter().any(|caller| {
        flow::walk_outlined(
            image,
            flow::Returns::InRegister,
            caller,
            caller + 0x20,
            |insn, state| {
                let read = (0..64u8)
                    .map(ops::Reg)
                    .any(|reg| insn.reads & reg.bit() != 0 && state.value(reg) == Value::SecondReturned(Some(start)));
                if read {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        )
        .is_some()
    });
    if !used {
        return Err(format!("no caller of {start:#x} reads the second word of the key"));
    }
    Ok(start)
}

fn prepare_avatars(image: &Image) -> Result<Avatars, String> {
    // Avatar::new(&str) is called right before this lea, then the image calls.
    let site = anchor(image, b"a11y-preview-status")?;
    let (start, end) = image.function_bounds(site).ok_or("avatar preview function missing")?;
    let (before, after): (Vec<_>, Vec<_>) = ops::code(image, start, end)
        .iter()
        .filter(|insn| matches!(insn.op, Op::Call(_)))
        .filter_map(|insn| Some((insn.at, *direct_calls(image, insn.at, insn.len, false).ok()?.first()?)))
        .filter(|&(_, target)| !(start..end).contains(&target))
        .partition(|&(at, _)| at < site);
    let (Some(&(_, new)), [_, setters @ ..]) = (before.last(), after.as_slice()) else {
        return Err("avatar preview calls missing".to_owned());
    };
    // Avatar::new sets the ring (none) and the size index (3, 32px) with one 16-bit store of 0x3ff; the size is
    // its high byte.
    let size = flow::walk_with_output(image, new, new + 0x100, |insn, state| match insn.op {
        Op::Store { src, mem, size: 2, .. } if state.operand(src) == Value::Constant(0x3ff) => {
            match state.address(mem, 1) {
                Value::Offset {
                    from: Holder::Output,
                    offset,
                } if offset > 0 => ControlFlow::Break(offset as usize),
                _ => ControlFlow::Continue(()),
            }
        }
        _ => ControlFlow::Continue(()),
    })
    .ok_or("Avatar size field missing")?;
    let name = b"mana_gpui::components::avatar::Avatar";
    let mut converts: Vec<usize> = after
        .iter()
        .map(|&(_, target)| target)
        .filter(|&at| {
            flow::addresses(image, at, at + 0xc0)
                .iter()
                .any(|&(_, to)| image.read(to, name.len()) == Some(&name[..]))
        })
        .collect();
    converts.sort_unstable();
    converts.dedup();
    let [into_any] = converts.as_slice() else {
        return Err(format!(
            "Avatar into AnyElement not unique ({} matches)",
            converts.len()
        ));
    };
    let into_any = *into_any;
    let copied_len = |setter: usize| {
        let body = setter..setter + 0x100;
        flow::walk_outlined(
            image,
            flow::Returns::InRegister,
            setter,
            body.end,
            |insn, state| match (insn.op, state.argument(2)) {
                (Op::Jump(ops::Target::Direct(at)), _) if body.contains(&at) => ControlFlow::Continue(()),
                (Op::Call(_) | Op::Jump(_), Value::Constant(len)) => ControlFlow::Break(len as usize),
                _ => ControlFlow::Continue(()),
            },
        )
    };
    let (from_string, flag, source, avatar_len) = setters
        .windows(4)
        .find_map(|calls| Some((calls[0].1, calls[2].1, calls[3].1, copied_len(calls[3].1)?)))
        .ok_or("Avatar size missing from its source setter")?;
    if size >= avatar_len || avatar_len > size_of::<AvatarBuffer>() {
        return Err(format!(
            "Avatar is 0x{avatar_len:x} bytes with its size index at 0x{size:x}, expected at most 0x{:x}",
            size_of::<AvatarBuffer>()
        ));
    }
    let url = crate::api::users::avatar_url_builder(image)?;
    let one = Value::Constant(u64::from(1.0f32.to_bits()));
    let options = callers(image, url).into_iter().any(|site| {
        let Some(start) = image.function_start(site) else {
            return false;
        };
        let code = ops::code(image, start, site);
        let near = code.len().checked_sub(16).map_or(start, |first| code[first].at);
        let (mut outer, mut scales, mut flags) = (start, Vec::new(), Vec::new());
        flow::walk_outlined::<()>(image, flow::Returns::InRegister, start, site, |insn, state| {
            if (start..site).contains(&insn.at) {
                outer = insn.at;
            }
            if let Op::Store { src, pair, mem, size } = insn.op
                && outer >= near
            {
                if size == 4 && state.operand(src) == one {
                    scales.push(state.address(mem, 4));
                }
                if size == 4 && pair.is_some_and(|pair| state.value(pair) == one) {
                    scales.push(state.address(mem, 8));
                }
                if size == 2 {
                    flags.push(state.address(mem, 0));
                }
            }
            ControlFlow::Continue(())
        });
        scales
            .iter()
            .any(|scale| *scale != Value::Unknown && flags.contains(scale))
    });
    if !options {
        return Err("avatar url options changed".to_owned());
    }
    let mut sessions: Vec<usize> = image
        .find(b"call for an ended sign-in; using its connection")
        .into_iter()
        .flat_map(|string| image.lea_refs(string))
        .filter_map(|site| image.function_start(site))
        .collect();
    sessions.dedup();
    let [session] = sessions[..] else {
        return Err(format!("session_lookup not unique ({} matches)", sessions.len()));
    };
    Ok(Avatars {
        session,
        url,
        image: from_string,
        image_flag: flag,
        new,
        source,
        into_any,
        size,
    })
}

// The profile card's View Full Profile calls an app API slot through a wrapper that
// reads it right after the getter.
fn prepare_profile(image: &Image, api: usize) -> Result<Profile, String> {
    let found = image
        .choose_site_in_file(&[b"nav/profile/render.rs"], 47, Survivors::One, |site| {
            profile_at(image, api, site)
        })
        .named("profile card");
    if found.is_ok() {
        return found;
    }
    let mut cards: Vec<usize> = image
        .find(b"View Full Profile")
        .into_iter()
        .flat_map(|text| image.lea_refs(text))
        .filter_map(|site| {
            let start = image.function_start(site)?;
            direct_calls(image, start, site - start, false).ok()
        })
        .flat_map(|calls| calls.into_iter().rev().take(4))
        .collect();
    cards.sort_unstable();
    cards.dedup();
    choose(cards, Survivors::One, |card| profile_from_card(image, api, card)).named("profile card")
}

fn profile_at(image: &Image, api: usize, site: usize) -> Result<Profile, String> {
    let calls = direct_calls(image, site, 0x50, false)?;
    let [_, card, ..] = calls.as_slice() else {
        return Err("profile card calls missing".to_owned());
    };
    profile_from_card(image, api, *card)
}

fn profile_from_card(image: &Image, api: usize, card: usize) -> Result<Profile, String> {
    if image.arm64 {
        return profile_from_card_arm64(image, api, card);
    }
    let [context] = direct_calls(image, card, 0x80, true)?[..] else {
        return Err("profile context missing".to_owned());
    };
    let (args, _) = abi(image);
    let body = code(image, context, 0x300)?;
    let store = |ins: &Instruction| {
        ins.op0_kind() == OpKind::Memory && !matches!(ins.memory_base(), Register::RSP | Register::RBP)
    };
    let clears = |ins: &Instruction| {
        store(ins)
            && match ins.mnemonic() {
                Mnemonic::Mov => matches!(ins.op1_kind(), OpKind::Immediate8 | OpKind::Immediate16),
                Mnemonic::And => ins.op1_kind() == OpKind::Immediate8to16 && ins.immediate8to16() == 0,
                _ => false,
            }
    };
    let flag = body
        .windows(2)
        .find(|pair| {
            pair[0].mnemonic() == Mnemonic::Mov
                && store(&pair[0])
                && pair[0].op1_kind() == OpKind::Register
                && pair[0].memory_size() == MemorySize::UInt8
                && clears(&pair[1])
                && pair[1].memory_base() == pair[0].memory_base()
        })
        .ok_or("profile context flag missing")?[1]
        .memory_displacement64() as usize;
    let tests_context = |wrapper: usize| {
        code(image, wrapper, 0x40).is_ok_and(|head| {
            head.iter()
                .take_while(|ins| ins.mnemonic() != Mnemonic::Call)
                .any(|ins| {
                    ins.mnemonic() == Mnemonic::Cmp
                        && ins.memory_base() == args[1]
                        && ins.memory_size() == MemorySize::UInt8
                        && ins.memory_displacement64() as usize == flag + 1
                })
        })
    };
    let mut wrappers: Vec<usize> = callers(image, context)
        .into_iter()
        .filter_map(|at| direct_calls(image, at, 0x40, true).ok()?.get(1).copied())
        .chain(
            callers(image, api)
                .into_iter()
                .filter_map(|at| image.function_start(at))
                .filter(|&wrapper| tests_context(wrapper)),
        )
        .collect();
    wrappers.sort_unstable();
    wrappers.dedup();
    let (wrapper, slot) = choose(wrappers, Survivors::One, |wrapper| {
        profile_slot(image, api, wrapper, args)
    })
    .named("profile card wrapper")?;
    if slot > 0x4000 || flag >= 0x58 {
        return Err("profile layout changed".to_owned());
    }
    Ok(Profile {
        slot,
        context,
        flag,
        wrapper,
        image: (image.base, image.size),
    })
}

fn profile_slot(image: &Image, api: usize, wrapper: usize, args: [Register; 4]) -> Result<(usize, usize), String> {
    let instructions = code(image, wrapper, 0x100)?;
    let getter = instructions
        .iter()
        .position(|ins| direct_calls(image, ins.ip() as usize, ins.len(), false).is_ok_and(|calls| calls == [api]))
        .ok_or("profile getter missing")?;
    let slot = instructions[getter..]
        .iter()
        .find(|ins| {
            (ins.mnemonic() == Mnemonic::Call || ins.mnemonic() == Mnemonic::Mov && ins.op0_register() == Register::RAX)
                && ins.memory_base() == Register::RAX
        })
        .ok_or("profile slot missing")?
        .memory_displacement64() as usize;
    let call = getter
        + 1
        + instructions[getter + 1..]
            .iter()
            .position(|ins| ins.mnemonic() == Mnemonic::Call)
            .ok_or("profile slot call missing")?;
    let sysv = args[0] == Register::RDI;
    let (registers, stack) = if sysv { (6, 0) } else { (4, 0x20) };
    let mut slots: Vec<u64> = instructions[getter..call]
        .iter()
        .filter(|ins| {
            ins.mnemonic() != Mnemonic::Push
                && ins.op0_kind() == OpKind::Memory
                && ins.memory_base() == Register::RSP
                && ins.memory_index() == Register::None
                && (stack..stack + 0x40).contains(&ins.memory_displacement64())
        })
        .map(|ins| ins.memory_displacement64())
        .collect();
    slots.sort_unstable();
    slots.dedup();
    let pushed = if sysv {
        instructions[getter..call]
            .iter()
            .fold(0usize, |depth, ins| match ins.mnemonic() {
                Mnemonic::Push => depth + 1,
                Mnemonic::Pop => depth.saturating_sub(1),
                _ => depth,
            })
    } else {
        0
    };
    if registers + slots.len() + pushed != 9 {
        return Err(format!(
            "profile slot takes {} arguments, expected 9",
            registers + slots.len() + pushed
        ));
    }
    Ok((wrapper, slot))
}

fn profile_from_card_arm64(image: &Image, api: usize, card: usize) -> Result<Profile, String> {
    let [context, ..] = direct_calls(image, card, 0x80, true)?[..] else {
        return Err("profile context missing".to_owned());
    };
    let body = decode_arm64(image, context, 0x300)?;
    let flag = body
        .windows(2)
        .find_map(|pair| {
            let [
                (
                    _,
                    Ins::Store {
                        rt: r0,
                        rn: b0,
                        offset: o0,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
                (
                    _,
                    Ins::Store {
                        rt: 31,
                        rn: b1,
                        offset: o1,
                        size: 1 | 2,
                        mode: Addressing::Offset,
                        simd: false,
                    },
                ),
            ] = pair
            else {
                return None;
            };
            (*r0 < 31 && *b0 < 29 && *b1 == *b0 && *o0 >= 0 && *o1 > *o0).then_some(*o1 as usize)
        })
        .ok_or("profile context flag missing")?;
    let tests_context = |wrapper: usize| {
        decode_arm64(image, wrapper, 0x30).is_ok_and(|head| {
            head.windows(2).any(|w| {
                matches!(
                    w,
                    [(_, Ins::Load {
                        rt,
                        rn: 0,
                        offset,
                        size: 1,
                        mode: Addressing::Offset,
                        simd: false,
                    }), (_, Ins::Cbz {
                        rt: crt,
                        nonzero: true,
                        ..
                    })] if *rt == *crt && *offset as usize == flag + 1
                )
            })
        })
    };
    let mut wrappers: Vec<usize> = callers(image, context)
        .into_iter()
        .filter_map(|at| direct_calls(image, at, 0x40, true).ok()?.get(1).copied())
        .chain(
            callers(image, api)
                .into_iter()
                .filter_map(|at| image.function_start(at))
                .filter(|&wrapper| tests_context(wrapper)),
        )
        .collect();
    wrappers.sort_unstable();
    wrappers.dedup();
    let (wrapper, slot) = choose(wrappers, Survivors::One, |wrapper| {
        profile_slot_arm64(image, api, wrapper)
    })
    .named("profile card wrapper")?;
    if slot > 0x4000 || flag >= 0x58 {
        return Err("profile layout changed".to_owned());
    }
    Ok(Profile {
        slot,
        context,
        flag,
        wrapper,
        image: (image.base, image.size),
    })
}

fn profile_slot_arm64(image: &Image, api: usize, wrapper: usize) -> Result<(usize, usize), String> {
    let insns = decode_arm64(image, wrapper, 0x100)?;
    let getter = insns
        .iter()
        .position(|&(pc, ins)| matches!(ins, Ins::Bl(target) if unwrap_arm64_call(image, pc, target) == Some(api)))
        .ok_or("profile getter missing")?;
    let slot = insns[getter..]
        .iter()
        .find_map(|&(_, ins)| match ins {
            Ins::Load {
                rn: 0,
                offset,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
                ..
            } if offset > 0 => Some(offset as usize),
            _ => None,
        })
        .ok_or("profile slot missing")?;
    let call = getter
        + 1
        + insns[getter + 1..]
            .iter()
            .position(|&(_, ins)| matches!(ins, Ins::Br(_) | Ins::Blr(_)))
            .ok_or("profile slot call missing")?;
    // Verify the wrapper sets x8 (sret) and x3..x7 plus calls an outlined helper for x0..x2 (9 args total).
    let mut regs = [false; 9];
    for &(_, ins) in &insns[getter..call] {
        match ins {
            Ins::MovReg { rd, .. } | Ins::Mov { rd, .. } | Ins::Add { rd, .. } if rd <= 8 => {
                regs[usize::from(rd)] = true;
            }
            Ins::Bl(helper) => {
                if let Ok(h) = decode_arm64(image, helper, 0x24) {
                    for &(_, hi) in &h {
                        match hi {
                            Ins::MovReg { rd, .. } | Ins::Mov { rd, .. } | Ins::Add { rd, .. } if rd <= 8 => {
                                regs[usize::from(rd)] = true;
                            }
                            Ins::Ret | Ins::B(_) => break,
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let count = regs.iter().filter(|&&set| set).count();
    if count != 9 {
        return Err(format!("profile slot takes {count} arguments, expected 9"));
    }
    Ok((wrapper, slot))
}

// Discord sets a tooltip on the devtools "Already subscribed" button with
// tooltip_text then tooltip; their stores give the field offsets.
fn prepare_tooltip(image: &Image) -> Result<(usize, usize), String> {
    let site = anchor(image, b"DESKTOP_DEVTOOLS_PAYMENT_FLOW_ALREADY_SUBSCRIBED")?;
    let calls = direct_calls(image, site, 0x70, false)?;
    let [_, text, position, ..] = calls.as_slice() else {
        return Err("tooltip setters missing".to_owned());
    };
    let text = flow::walk_with_output(image, *text, *text + 0x40, |insn, state| match insn.op {
        Op::Add { src, imm, .. } if imm > 0 && state.value(src) == Value::Argument(0) => {
            ControlFlow::Break(imm as usize)
        }
        _ => ControlFlow::Continue(()),
    });
    let position = flow::walk(image, *position, *position + 0x60, |insn, state| match insn.op {
        Op::Store {
            src,
            pair: None,
            mem:
                ops::Mem {
                    base: Some(base),
                    offset,
                    mode: Addressing::Offset,
                },
            size: 1,
        } if offset > 0
            && state.operand(src) == Value::Constant(0)
            && !matches!(state.value(base), Value::Stack(_)) =>
        {
            ControlFlow::Break(offset as usize)
        }
        _ => ControlFlow::Continue(()),
    });
    match (text, position) {
        (Some(text), Some(position)) => Ok((text, position)),
        _ => Err("tooltip fields missing".to_owned()),
    }
}

fn input_field_anchors(image: &Image) -> Result<(usize, usize, usize), String> {
    if let Ok(picker) = anchor(image, b"8080") {
        // The platform picker creates a FieldState, sets its value and drops its weak handle.
        let start = image.function_start(picker).ok_or("platform picker missing")?;
        let state_new = *direct_calls(image, start, picker - start, false)?
            .last()
            .ok_or("FieldState::new missing")?;
        let [field_value, drop, ..] = direct_calls(image, picker, 0x40, false)?[..] else {
            return Err("FieldState value setter missing".to_owned());
        };
        return Ok((state_new, field_value, drop));
    }

    // The app ID field sets its placeholder before dropping the same weak handle.
    let app_id = anchor(image, b"The build's app id")?;
    let [placeholder, drop, ..] = direct_calls(image, app_id, 0x40, false)?[..] else {
        return Err("app ID field setters missing".to_owned());
    };
    // The perk ID field calls the constructor and value setter before setting that placeholder.
    let mut fields: Vec<_> = image
        .find(b"Perk ID")
        .into_iter()
        .flat_map(|literal| image.lea_refs(literal))
        .filter_map(|site| {
            if direct_calls(image, site, 0x28, false).ok()?.first() != Some(&placeholder) {
                return None;
            }
            let start = image.function_start(site)?;
            let calls = direct_calls(image, start, site - start, false).ok()?;
            let [.., state_new, field_value] = calls[..] else {
                return None;
            };
            Some((state_new, field_value))
        })
        .collect();
    fields.sort_unstable();
    fields.dedup();
    match fields.as_slice() {
        &[(state_new, field_value)] => Ok((state_new, field_value, drop)),
        _ => Err(format!(
            "perk ID FieldState calls not unique ({} matches)",
            fields.len()
        )),
    }
}

fn prepare_inputs(image: &Image, lookup: EntityLookup) -> Result<Inputs, String> {
    let (_, args32) = abi(image);
    let (state_new, field_value, drop) = input_field_anchors(image)?;
    // Each crate keeps an identical copy of cx.new(|cx| FieldState::new(window, cx)),
    // the only callers that drop that handle right after FieldState::new.
    let mut copies: Vec<(usize, usize)> = callers(image, state_new)
        .into_iter()
        .filter(|&at| direct_calls(image, at, 0x40, false).is_ok_and(|calls| calls.get(1) == Some(&drop)))
        .filter_map(|at| image.function_bounds(at))
        .collect();
    copies.sort_unstable();
    copies.dedup();
    let field_new = if image.arm64 {
        // On arm64, LLVM Machine Outliner produces slightly different byte sizes per CGU,
        // so filter to standalone `(app, window) -> handle` wrappers (small functions that
        // call state_new near entry and only read x0, x1, x8).
        let mut arm_copies: Vec<usize> = callers(image, state_new)
            .into_iter()
            .filter(|&at| direct_calls(image, at, 0x40, false).is_ok_and(|calls| calls.get(1) == Some(&drop)))
            .filter_map(|at| {
                let (start, end) = image.function_bounds(at)?;
                if end - start > 0x380 || at - start > 0xc0 {
                    return None;
                }
                let head = decode_arm64(image, start, 0x28).ok()?;
                let mut flat = Vec::new();
                for &(_, ins) in &head {
                    if let Ins::Bl(helper) = ins {
                        if let Ok(h) = decode_arm64(image, helper, 0x24) {
                            for &(_, hi) in &h {
                                if matches!(hi, Ins::Ret | Ins::B(_)) {
                                    break;
                                }
                                flat.push(hi);
                            }
                        }
                        break;
                    }
                    flat.push(ins);
                }
                let saves_args = flat.iter().any(|&i| matches!(i, Ins::MovReg { rm: 0, .. }))
                    && flat.iter().any(|&i| matches!(i, Ins::MovReg { rm: 1, .. }))
                    && flat.iter().any(|&i| matches!(i, Ins::MovReg { rm: 8, .. }))
                    && !flat.iter().any(|&i| matches!(i, Ins::MovReg { rm: 2, .. }));
                saves_args.then_some(start)
            })
            .collect();
        arm_copies.sort_unstable();
        arm_copies.dedup();
        *arm_copies
            .last()
            .ok_or_else(|| format!("FieldState constructor not found ({} matches)", arm_copies.len()))?
    } else {
        match copies.as_slice() {
            [.., (start, end)] if copies.iter().all(|copy| copy.1 - copy.0 == end - start) => *start,
            _ => return Err(format!("FieldState constructor not found ({} matches)", copies.len())),
        }
    };
    let value_at = flow::walk_with_output(image, field_value, field_value + 0x140, |insn, state| {
        let offset = match insn.op {
            Op::Add { src, imm, .. } if state.value(src) == Value::Argument(0) => imm,
            Op::Load {
                mem:
                    ops::Mem {
                        base: Some(base),
                        offset,
                        ..
                    },
                ..
            } if state.value(base) == Value::Argument(0) => offset,
            _ => return ControlFlow::Continue(()),
        };
        match offset > 0 {
            true => ControlFlow::Break(offset as usize),
            false => ControlFlow::Continue(()),
        }
    })
    .ok_or("FieldState value field missing")?;
    let field_size = output_size(image, field_value, 0x140).ok_or("FieldState size missing")?;
    let (input_new, input_child) = match anchor(image, b"ti-helper") {
        // Discord's text input story: its three fields, the layout, TextInput::new, label,
        // description, helper, then the Div child.
        Ok(story) => {
            let story = direct_calls(image, story, 0x260, false)?;
            let [_, _, _, _, _, _, _, _, input_new, _, _, _, input_child, ..] = story[..] else {
                return Err("text input story calls missing".to_owned());
            };
            (input_new, input_child)
        }
        // Without the stories: the login email field's last call before its label is
        // TextInput::new, and a two-call Div child wraps the into_any naming the type.
        Err(_) => {
            let label = anchor(image, b"FORM_LABEL_EMAIL_OR_PHONE_NUMBER")?;
            let start = image.function_start(label).ok_or("login form outside a function")?;
            let input_new = *direct_calls(image, start, label - start, false)?
                .last()
                .ok_or("TextInput::new missing")?;
            let into_any: Vec<usize> = hosted_type(image, "text_input::TextInput")?
                .into_iter()
                .flat_map(|name| image.lea_refs(name))
                .filter_map(|site| image.function_start(site))
                .filter(|&start| {
                    code(image, start, 0x20).is_ok_and(|code| {
                        code.iter().any(|ins| {
                            ins.mnemonic() == Mnemonic::Mov
                                && ins.op0_register() == args32[2]
                                && ins.op1_kind() == OpKind::Immediate32
                        })
                    })
                })
                .collect();
            let [into_any] = into_any[..] else {
                return Err(format!("TextInput into_any not unique ({} matches)", into_any.len()));
            };
            let input_child = callers(image, into_any)
                .into_iter()
                .filter_map(|at| image.function_bounds(at).map(|(start, end)| (at, start, end)))
                .find(|&(at, start, end)| {
                    at - start < 0x40
                        && direct_calls(image, start, end - start, true)
                            .is_ok_and(|calls| calls.len() == 2 && calls[0] == into_any)
                        && code(image, start, end - start).is_ok_and(|code| {
                            code.iter()
                                .any(|ins| ins.op1_kind() == OpKind::Immediate32 && ins.immediate32() == 0x88)
                        })
                })
                .ok_or("TextInput Div child missing")?
                .1;
            (input_new, input_child)
        }
    };
    let input_size = text_input_size(image, input_child)?;
    if value_at + size_of::<SharedString>() > field_size
        || field_size > size_of::<InputBuffer>()
        || input_size > size_of::<InputBuffer>()
    {
        return Err("text input layout changed".to_owned());
    }
    Ok(Inputs {
        lookup,
        field_new,
        field_value,
        value_at,
        field_size,
        input_new,
        input_child,
    })
}

fn text_input_size(image: &Image, input_child: usize) -> Result<usize, String> {
    let into_any = *direct_calls(image, input_child, 0x40, false)?
        .first()
        .ok_or("TextInput into AnyElement missing")?;
    let size =
        flow::argument_registers(arguments::abi(image).map_err(|refusal| refusal.describe("TextInput size"))?)[2];
    ops::code(image, into_any, into_any + 0x30)
        .into_iter()
        .find_map(|insn| match insn.op {
            Op::Immediate { dst, value } if dst == size && value > 0 && value < 0x1000 => Some(value as usize),
            _ => None,
        })
        .ok_or_else(|| "TextInput size missing".to_owned())
}

// The sticker upload form builds its description TextArea right before it names it.
fn prepare_text_area(image: &Image, inputs: &Inputs) -> Result<[usize; 2], String> {
    let site = anchor(image, b"sticker-description")?;
    let (start, end) = image.function_bounds(site).ok_or("sticker form outside a function")?;
    let area_new = *direct_calls(image, start, site - start, false)?
        .last()
        .ok_or("TextArea::new missing")?;
    if direct_calls(image, area_new, 0x40, true)? != direct_calls(image, inputs.input_new, 0x40, true)? {
        return Err("TextArea::new does not clone a FieldState like TextInput::new".to_owned());
    }
    let into_any: Vec<usize> = hosted_type(image, "text_area::TextArea")?
        .into_iter()
        .flat_map(|name| image.lea_refs(name))
        .filter_map(|site| image.function_start(site))
        .collect();
    let area_child = direct_calls(image, site, end - site, false)?
        .into_iter()
        .find(|&call| {
            direct_calls(image, call, 0x40, true)
                .is_ok_and(|calls| calls.first().is_some_and(|first| into_any.contains(first)))
        })
        .ok_or("TextArea Div child missing")?;
    if text_input_size(image, area_child)? > size_of::<InputBuffer>() {
        return Err("TextArea layout changed".to_owned());
    }
    Ok([area_new, area_child])
}

// Phoenix passes this string to the setter as a field's placeholder.
fn prepare_placeholder(image: &Image, inputs: &Inputs) -> Result<usize, String> {
    let site = anchor(image, b"The build's app id")?;
    let setter = *direct_calls(image, site, 0x40, false)?
        .first()
        .ok_or("FieldState placeholder setter missing")?;
    let moves_state = output_size(image, setter, 0x180) == Some(inputs.field_size);
    match setter != inputs.field_value && moves_state {
        true => Ok(setter),
        false => Err("FieldState placeholder setter not found".to_owned()),
    }
}

fn output_size(image: &Image, function: usize, len: usize) -> Option<usize> {
    let (mut copied, mut written) = (None, 0);
    flow::walk_outlined(
        image,
        flow::Returns::ThroughOutput,
        function,
        function + len,
        |insn, state| {
            match insn.op {
                Op::Return => return ControlFlow::Break(()),
                Op::Call(_) if state.argument(0) == Value::Output => {
                    if let Value::Constant(size) = state.argument(2)
                        && (1..0x1000).contains(&size)
                    {
                        copied.get_or_insert(size as usize);
                    }
                }
                Op::Copy { dst, count, size, .. } if state.value(dst) == Value::Output => {
                    if let Value::Constant(count) = state.value(count)
                        && (1..0x1000).contains(&(count * u64::from(size)))
                    {
                        copied.get_or_insert((count * u64::from(size)) as usize);
                    }
                }
                Op::Store { pair, mem, size, .. }
                    if mem.mode == Addressing::Offset
                        && mem.offset >= 0
                        && mem.base.is_some_and(|base| state.value(base) == Value::Output) =>
                {
                    written = written.max(mem.offset as usize + usize::from(size) * if pair.is_some() { 2 } else { 1 });
                }
                _ => {}
            }
            ControlFlow::Continue(())
        },
    );
    copied.or((written > 0).then_some(written))
}

fn prepare_views(image: &Image, api: usize, into_any: usize) -> Result<Views, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("view modals"))?;
    let args = flow::argument_registers(abi);
    // The calls the code in `[start, end)` makes, with the first three arguments each passes. A call into a
    // machine-outlined run is the call the run makes, at the site of the run, and a `rep movs` is a copy of its byte
    // count.
    let calls = |start: usize, end: usize| {
        let (mut found, mut pending, mut next, mut site) = (Vec::new(), None, start, start);
        flow::walk_outlined::<()>(image, flow::Returns::InRegister, start, end, |insn, state| {
            let outer = insn.at == next;
            if let Some(call) = pending.take()
                && outer
            {
                found.push(call);
            }
            if outer {
                (next, site) = (insn.next(), insn.at);
            }
            let passed = [state.argument(0), state.argument(1), state.argument(2)];
            match insn.op {
                Op::Call(_) if outer => {
                    let callee = direct_calls(image, insn.at, insn.len, false)
                        .ok()
                        .and_then(|calls| calls.first().copied());
                    pending = Some((insn.at, callee, passed));
                }
                Op::Call(ops::Target::Direct(callee)) => found.push((site, Some(callee), passed)),
                Op::Copy { dst, src, count, size } => {
                    if let Value::Constant(count) = state.value(count) {
                        let bytes = Value::Constant(count.saturating_mul(u64::from(size)));
                        found.push((site, None, [state.value(dst), state.value(src), bytes]));
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        found.extend(pending);
        found
    };
    let copy_size = |function: usize| {
        calls(function, function + 0x200)
            .into_iter()
            .find_map(|(_, _, passed)| match passed[2] {
                Value::Constant(size) if size > 0 && size < 0x10000 => Some(size as usize),
                _ => None,
            })
    };

    // Modal into AnyElement first copies the Modal into the element, then names its type.
    let mut converts: Vec<(usize, usize)> = hosted_type(image, "modal::Modal")?
        .into_iter()
        .flat_map(|string| image.lea_refs(string))
        .filter_map(|site| {
            let start = image.function_start(site)?;
            if ops::code(image, start, site)
                .iter()
                .any(|insn| matches!(insn.op, Op::Branch(_)))
            {
                return None;
            }
            match calls(start, site).first()?.2[2] {
                Value::Constant(size) if size > 0 && size < 0x10000 => Some((start, size as usize)),
                _ => None,
            }
        })
        .collect();
    converts.sort_unstable();
    converts.dedup();
    let [(modal_any, modal_size)] = converts[..] else {
        return Err(format!("Modal into AnyElement not unique ({} matches)", converts.len()));
    };

    let mut bounds: Vec<(usize, usize)> = callers(image, modal_any)
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let mut any_callees: Vec<usize> = bounds
        .into_iter()
        .filter_map(|(start, end)| direct_calls(image, start, end - start, false).ok())
        .flatten()
        .collect();
    any_callees.sort_unstable();
    any_callees.dedup();

    // Modal::new(&SharedString) is the unique leaf constructor referencing `"mana-modal"` (not `"mana-modal-*"`).
    let ids: Vec<usize> = image
        .find(b"mana-modal")
        .into_iter()
        .filter(|&at| image.read(at + b"mana-modal".len(), 1) != Some(b"-"))
        .collect();
    let mut news: Vec<usize> = any_callees
        .iter()
        .copied()
        .filter(|&callee| {
            let body = ops::code(image, callee, callee + 0x300);
            let Some(ret) = body.iter().position(|insn| matches!(insn.op, Op::Return)) else {
                return false;
            };
            !body[..ret].iter().any(|insn| matches!(insn.op, Op::Call(_)))
                && flow::references(image, callee, body[ret].at)
                    .iter()
                    .any(|(_, to)| ids.contains(to))
        })
        .collect();
    news.sort_unstable();
    news.dedup();
    let [modal_new] = news[..] else {
        return Err(format!("Modal::new not unique ({} matches)", news.len()));
    };

    let mut new_bounds: Vec<(usize, usize)> = callers(image, modal_new)
        .into_iter()
        .filter_map(|site| image.function_bounds(site))
        .collect();
    new_bounds.sort_unstable();
    new_bounds.dedup();
    let mut callees: Vec<usize> = new_bounds
        .iter()
        .copied()
        .filter_map(|(start, end)| direct_calls(image, start, end - start, false).ok())
        .flatten()
        .chain(any_callees)
        .collect();
    callees.sort_unstable();
    callees.dedup();

    // The on_close setter stores the Rc and its vtable as a pair; the vtable's call moves cx into the second
    // argument and jumps to code that reads the close slot from the app API table.
    let code_section = image.code().ok_or("code section missing")?;
    let close_fn = |vtable: usize| {
        let call = usize::from_le_bytes(image.read(vtable + 0x20, 8)?.try_into().ok()?);
        if !(code_section.base..code_section.base + code_section.size).contains(&call) {
            return None;
        }
        match ops::code(image, call, call + 0x10).as_slice() {
            [
                ops::Insn {
                    op: Op::Move { dst, src },
                    ..
                },
                ops::Insn {
                    op: Op::Jump(target), ..
                },
                ..,
            ] if *dst == args[1] && *src == args[2] => match *target {
                ops::Target::Direct(at) => Some(at),
                ops::Target::Slot(slot) => image.slot(slot, Slots::Unchecked),
                _ => None,
            },
            _ => None,
        }
    };
    let on_close_pair = |setter: usize| {
        let mut stores = Vec::new();
        flow::walk_outlined::<()>(
            image,
            flow::Returns::InRegister,
            setter,
            setter + 0x200,
            |insn, state| {
                if let Op::Store { src, mem, size: 8, .. } = insn.op
                    && mem.accessed() > 0
                    && !matches!(state.address(mem, 0), Value::Stack(_) | Value::Unknown)
                {
                    stores.push((
                        mem.accessed() as usize,
                        state.address(mem, 0),
                        state.address(mem, -8),
                        state.operand(src),
                    ));
                }
                ControlFlow::Continue(())
            },
        );
        stores.iter().find_map(|&(field, at, _, _)| {
            stores.iter().find_map(|&(_, _, before, value)| match value {
                Value::Address(vtable) if before == at && close_fn(vtable).is_some() => Some((field, vtable)),
                _ => None,
            })
        })
    };
    let returned_slot = |start: usize, end: usize, from: usize| {
        flow::walk_outlined(image, flow::Returns::InRegister, start, end, |insn, state| {
            if let Some(mem) = insn.mem
                && let Value::Loaded {
                    from: Holder::Returned(Some(table)),
                    offset,
                    ..
                } = state.load(mem, 0, 8)
                && table == api
                && offset as usize >= from
            {
                return ControlFlow::Break((insn.at, offset as usize));
            }
            ControlFlow::Continue(())
        })
    };
    let mut fields = Vec::new();
    let mut closes = Vec::new();
    for &setter in &callees {
        if copy_size(setter) != Some(modal_size) {
            continue;
        }
        if let Some((field, vtable)) = on_close_pair(setter) {
            fields.push(field);
            if let Some((_, slot)) = close_fn(vtable).and_then(|close| returned_slot(close, close + 0x200, 1)) {
                closes.push(slot);
            }
        }
    }
    if closes.is_empty() {
        let mut api_callers: Vec<usize> = callers(image, api)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect();
        api_callers.sort_unstable();
        api_callers.dedup();
        // The close helper upgrades the Workspace lease, checks it and the app API table, then calls the slot with
        // only the lease and cx.
        for &helper in &api_callers {
            let end = helper + 0x140;
            let made = calls(helper, end);
            let Some(getter) = made.iter().position(|&(_, callee, _)| callee == Some(api)) else {
                continue;
            };
            if !made[..getter]
                .iter()
                .any(|&(_, callee, _)| callee.is_some_and(|inner| api_callers.contains(&inner)))
            {
                continue;
            }
            let after = made[getter].0;
            let Some((load, slot)) = returned_slot(after, end, 0x100) else {
                continue;
            };
            let (mut tests, mut checked, mut found) = (0, after, None);
            flow::walk(image, helper, end, |insn, state| {
                if insn.at <= after {
                    return ControlFlow::Continue(());
                }
                if let Some(test) = state.test(insn) {
                    tests |= if test.lhs == Value::Returned(Some(api)) { 1 } else { 2 };
                    if insn.at < load {
                        checked = insn.at;
                    }
                }
                if let Op::Call(target) | Op::Jump(target) = insn.op
                    && insn.at >= load
                {
                    let through = match target {
                        ops::Target::Register(reg) => state.value(reg),
                        ops::Target::Memory(mem) => state.load(mem, 0, 8),
                        _ => Value::Unknown,
                    };
                    found = Some((insn.at, [through, state.value(ops::Reg(0))], state.argument(1)));
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            });
            let Some((call, through, cx)) = found else {
                continue;
            };
            let writes = ops::code(image, checked, call)
                .iter()
                .skip(1)
                .fold(0, |writes, insn| writes | insn.writes);
            // A Windows guard dispatch takes the target in rax.
            let slot_called = through.contains(&Value::Loaded {
                from: Holder::Returned(Some(api)),
                offset: slot as i64,
                size: 8,
            });
            if tests == 3 && slot_called && cx == Value::Argument(1) && writes & (args[2].bit() | args[3].bit()) == 0 {
                closes.push(slot);
            }
        }
    }
    fields.sort_unstable();
    fields.dedup();
    let [on_close] = fields[..] else {
        return Err(format!("Modal on_close field not unique ({} matches)", fields.len()));
    };
    closes.sort_unstable();
    closes.dedup();
    let [close] = closes[..] else {
        return Err(format!("close slot not unique ({} matches)", closes.len()));
    };

    // Modal::child converts the child into an AnyElement and pushes it onto the children: through a call that
    // takes the children and the element on the stack, or inlined, scaling the index by the 32-byte element.
    let is_modal_child = |callee: usize| -> Option<usize> {
        if copy_size(callee) != Some(modal_size) {
            return None;
        }
        let code = ops::code(image, callee, callee + 0x140);
        let ret = code
            .iter()
            .position(|insn| matches!(insn.op, Op::Return))
            .map_or(callee + 0x140, |at| code[at].at);
        let made: Vec<_> = calls(callee, ret)
            .into_iter()
            .filter(|&(_, callee, _)| callee.is_some())
            .collect();
        let [(first_at, Some(first), _), (_, _, passed), ..] = made[..] else {
            return None;
        };
        let calls_into_any = first == into_any
            || ops::code(image, first, first + 0x10)
                .first()
                .is_some_and(|insn| match insn.op {
                    Op::Jump(ops::Target::Direct(to)) => to == into_any,
                    Op::Jump(ops::Target::Slot(slot)) => image.slot(slot, Slots::InCode) == Some(into_any),
                    _ => false,
                });
        if !calls_into_any {
            return None;
        }
        let passes_stack_elem = matches!(passed[1], Value::Stack(_));
        let inlined_push = code.iter().any(|insn| {
            insn.at > first_at
                && insn.at < ret
                && matches!(
                    insn.op,
                    Op::ShiftLeft { by: 5, .. }
                        | Op::Store {
                            src: Operand::Reg(ops::Reg(32..)),
                            pair: Some(_),
                            size: 16,
                            ..
                        }
                )
        });
        if !passes_stack_elem && !inlined_push {
            return None;
        }
        match passed[0] {
            Value::Offset { offset, .. } if offset > 0 => Some(offset as usize),
            _ => None,
        }
    };
    let mut children: Vec<(usize, usize)> = callees
        .iter()
        .copied()
        .filter_map(|callee| is_modal_child(callee).map(|off| (callee, off)))
        .collect();
    children.sort_unstable();
    children.dedup();
    let min_off = children
        .iter()
        .map(|&(_, off)| off)
        .min()
        .ok_or("Modal child missing")?;
    let modal_child = children
        .iter()
        .copied()
        .filter(|&(_, off)| off == min_off)
        .map(|(f, _)| f)
        .max()
        .ok_or("Modal child missing")?;

    // Every view modal wrapper loads the open slot from the app API table right after checking it, before the
    // type name.
    let find_open_slots = |type_name: &[u8]| -> Vec<usize> {
        let mut opens: Vec<usize> = image
            .find(type_name)
            .into_iter()
            .flat_map(|string| image.lea_refs(string))
            .filter_map(|site| {
                let start = image.function_start(site)?;
                let (mut checked, mut last) = (None, None);
                flow::walk::<()>(image, start, site, |insn, state| {
                    if let Some(table) = checked.take()
                        && let Op::Load { mem, size: 8, .. } = insn.op
                        && let Value::Loaded { from, offset, size: 8 } = state.load(mem, 0, 8)
                        && from == table
                        && offset > 0
                    {
                        last = Some(offset as usize);
                    }
                    if let Some(test) = state.test(insn)
                        && let Value::Returned(callee) = test.lhs
                        && test.rhs == Value::Constant(0)
                    {
                        checked = Some(Holder::Returned(callee));
                    }
                    ControlFlow::Continue(())
                });
                last
            })
            .collect();
        opens.sort_unstable();
        opens.dedup();
        opens
    };
    let mut opens =
        find_open_slots(b"discord_desktop_user_settings_view::nav::dm_settings_upsell::DmSettingsUpsellDialog");
    if opens.is_empty() {
        opens = find_open_slots(b"discord_desktop_user_settings::nav::dm_settings_upsell::DmSettingsUpsellDialog");
    }
    if opens.is_empty() {
        opens = find_open_slots(b"discord_desktop_user_settings::nav::download_apps::DownloadAppsModal");
    }
    let [open] = opens[..] else {
        return Err(format!("view slot not unique ({} matches)", opens.len()));
    };
    // Server Settings upgrades its weak Workspace handle before anything else.
    let settings = image
        .function_start(anchor(image, b"Server Settings opened from a live app workspace")?)
        .ok_or("Server Settings opener missing")?;
    let upgrade = *direct_calls(image, settings, 0x100, false)?
        .first()
        .ok_or("upgrade missing")?;

    let size_offset = locate_modal_size_offset(image, modal_size);
    let unlock_shared_slow = image
        .arm64
        .then(|| locate_unlock_shared_slow_arm64(image, upgrade))
        .flatten();
    let views = Views {
        open,
        close,
        upgrade,
        unlock_shared_slow,
        modal_new,
        modal_child,
        modal_any,
        modal_size,
        on_close,
        size_offset,
    };
    if views.modal_size > size_of::<ModalBuffer>()
        || views.on_close + 0x10 > views.modal_size
        || views.size_offset.is_some_and(|off| off >= views.modal_size)
        || open > 0x4000
        || close > 0x4000
    {
        return Err("view modal layout changed".to_owned());
    }
    Ok(views)
}

// Decode `parking_lot::RawRwLock::unlock_shared_slow` from Phoenix's `WeakEntity::upgrade`:
// fast release subtracts `ONE_READER` (0x10), masks `!0xd`, compares against `0x12`
// (`ONE_READER | WRITERS_PARKED_BIT`), and branches on equal (`b.eq`) to `bl unlock_shared_slow`.
fn locate_unlock_shared_slow_arm64(image: &Image, upgrade: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(upgrade).unwrap_or((upgrade, upgrade + 0x300));
    let len = end.saturating_sub(start).min(0x400);
    let insns = decode_arm64(image, start, len).ok()?;
    let first_bl = |addr: usize| -> Option<usize> {
        let block = decode_arm64(image, addr, 0x24).ok()?;
        for &(pc, ins) in &block {
            match ins {
                Ins::Bl(dest) => return unwrap_arm64_call(image, pc, dest),
                Ins::Ret | Ins::B(_) | Ins::Br(_) | Ins::BCond { .. } | Ins::Cbz { .. } | Ins::Tbz { .. } => {
                    return None;
                }
                _ => {}
            }
        }
        None
    };
    let mut hits = Vec::new();
    for win in insns.windows(2) {
        let [
            (
                _,
                Ins::Add {
                    rd: 31,
                    imm: -0x12,
                    flags: true,
                    ..
                },
            ),
            (br_pc, Ins::BCond { cond, target }),
        ] = win
        else {
            continue;
        };
        if *cond == 0 {
            if let Some(callee) = first_bl(*target) {
                hits.push(callee);
            }
        } else if *cond == 1
            && let Some(callee) = first_bl(br_pc + 4)
        {
            hits.push(callee);
        }
    }
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [only] => Some(only),
        _ => None,
    }
}

// Modal::render_once (anchored on "mana-modal-action-bar") reads self.size (Option<ModalSize>,
// niche 0xff = None) once near its start and compares it against 0xff before computing layout.
fn locate_modal_size_offset(image: &Image, modal_size: usize) -> Option<usize> {
    let mut funcs: Vec<usize> = image
        .find(b"mana-modal-action-bar")
        .into_iter()
        .flat_map(|addr| image.lea_refs(addr))
        .filter_map(|site| image.function_start(site))
        .collect();
    funcs.sort_unstable();
    funcs.dedup();
    let [render_once] = funcs[..] else {
        return None;
    };
    let mut hits: Vec<usize> = Vec::new();
    flow::walk_with_output::<()>(image, render_once, render_once + 0x500, |insn, state| {
        let Op::Compare {
            lhs,
            rhs: Operand::Imm(imm),
        } = insn.op
        else {
            return ControlFlow::Continue(());
        };
        let field = match lhs {
            Operand::Mem(mem) => state.load(mem, 0, 1),
            lhs => state.operand(lhs),
        };
        if imm & 0xff == 0xff
            && let Value::Loaded {
                from: Holder::Argument(0),
                offset,
                size: 1,
            } = field
            && offset >= 0
            && (offset as usize) < modal_size
        {
            hits.push(offset as usize);
        }
        ControlFlow::Continue(())
    });
    hits.sort_unstable();
    hits.dedup();
    match hits[..] {
        [offset] => Some(offset),
        _ => None,
    }
}

fn hosted_type(image: &Image, path: &str) -> Result<Vec<usize>, String> {
    const CRATE_NAME: usize = 64;
    let found = image.find(format!("::hosted::{path}").as_bytes());
    if found.is_empty() {
        return Err(format!("hosted type {path} not found"));
    }
    Ok(found
        .into_iter()
        .flat_map(|at| {
            let before = image.read(at - CRATE_NAME, CRATE_NAME).unwrap_or_default();
            let name = before
                .iter()
                .rev()
                .take_while(|&&byte| byte.is_ascii_alphanumeric() || byte == b'_')
                .count();
            at - name..at
        })
        .collect())
}

fn code(image: &Image, start: usize, len: usize) -> Result<Vec<Instruction>, String> {
    let bytes = image.read(start, len).ok_or("modal code outside image")?;
    Ok(Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
        .into_iter()
        .collect())
}

fn modals(image: &Image, settings_section: usize) -> Result<Modals, String> {
    let abi = arguments::abi(image).map_err(|refusal| refusal.describe("settings section"))?;
    let output = flow::output_register(abi);
    let resolved = |insn: &ops::Insn| {
        direct_calls(image, insn.at, insn.len, false)
            .ok()
            .and_then(|calls| calls.first().copied())
            .or(match insn.op {
                Op::Call(ops::Target::Direct(at)) => Some(at),
                _ => None,
            })
    };
    // The settings section reads its user view entity, clones the view's
    // workspace handle and updates that view through update_entity.
    let (start, end) = image
        .function_bounds(settings_section)
        .ok_or("settings section has no unwind info")?;
    let calls: Vec<usize> = ops::code(image, start, end)
        .iter()
        .filter(|insn| matches!(insn.op, Op::Call(_)))
        .filter_map(|insn| direct_calls(image, insn.at, insn.len, false).ok()?.first().copied())
        .collect();
    let settings = calls
        .iter()
        .find_map(|&target| {
            let (mut tested, mut formed) = (Vec::new(), Vec::new());
            flow::walk_with_output::<()>(image, target, target + 0x60, |insn, state| {
                if let Some(test) = state.test(insn)
                    && let Value::Loaded {
                        from: Holder::Argument(0),
                        offset,
                        size: 4,
                    } = test.lhs
                    && test.rhs == Value::Constant(0)
                {
                    tested.push(offset);
                }
                if let Op::Add { src, imm, .. } = insn.op
                    && imm > 0
                    && state.value(src) == Value::Argument(0)
                {
                    formed.push(imm);
                }
                ControlFlow::Continue(())
            });
            tested
                .into_iter()
                .find(|offset| formed.contains(offset))
                .map(|offset| offset as usize)
        })
        .ok_or("settings user view field missing")?;
    let lookup = |read: usize| {
        if image.arm64 {
            entity_lookup_arm64(image, read)
        } else {
            entity_lookup(image, read, super::locate::abi(image).0)
        }
    };
    // Either a thunk that offsets the view and jumps to WeakEntity::clone, or the clone inlined at that offset: it
    // reads the id words and the weak pointer, skips a dangling one and stores it in the handle it returns.
    let (read, workspace) = calls
        .windows(2)
        .find_map(|pair| {
            let (mut index, mut field, mut thunk, mut checked, mut stored) = (0, None, false, false, false);
            flow::walk_with_output(image, pair[1], pair[1] + 0x40, |insn, state| {
                index += 1;
                let weak = field.map(|field| Value::Loaded {
                    from: Holder::Argument(0),
                    offset: field + 8,
                    size: 8,
                });
                if let Some(test) = state.test(insn) {
                    checked |= weak == Some(test.lhs) && test.rhs == Value::Constant(u64::MAX);
                }
                match insn.op {
                    Op::Add { src, imm, .. } if index == 1 && imm > 0 && state.value(src) == Value::Argument(0) => {
                        (field, thunk) = (Some(imm), true);
                    }
                    Op::Load { mem, size: 4, .. } if index == 1 => match state.load(mem, 0, 4) {
                        Value::Loaded {
                            from: Holder::Argument(0),
                            offset,
                            size: 4,
                        } if offset > 0 => field = Some(offset),
                        _ => return ControlFlow::Break(None),
                    },
                    _ if index == 1 => return ControlFlow::Break(None),
                    Op::Jump(_) if thunk => {
                        let view = field.map(|offset| Value::Offset {
                            from: Holder::Argument(0),
                            offset,
                        });
                        let passed = flow::argument_registers(abi)
                            .iter()
                            .any(|&reg| Some(state.value(reg)) == view);
                        return ControlFlow::Break(
                            (index == 2 && passed && state.value(output) == Value::Output).then_some(()),
                        );
                    }
                    _ if thunk => return ControlFlow::Break(None),
                    Op::Store { src, mem, size: 8, .. } => {
                        stored |= weak == Some(state.operand(src))
                            && state.address(mem, 0)
                                == Value::Offset {
                                    from: Holder::Output,
                                    offset: 8,
                                };
                    }
                    Op::Return => return ControlFlow::Break((checked && stored).then_some(())),
                    _ => {}
                }
                ControlFlow::Continue(())
            })
            .flatten()?;
            let field = field? as usize;
            (!thunk || lookup(pair[0]).is_ok()).then_some((pair[0], field))
        })
        .ok_or("settings workspace handle missing")?;
    let entity = lookup(read).map(|lookup| EntityRead {
        read,
        workspace,
        lookup,
    });
    // update_entity takes the view's type name and its length, and a vtable.
    let updating = |function: usize, end: usize, name: Option<&[u8]>| {
        let mut found = Vec::new();
        flow::walk_outlined::<()>(image, flow::Returns::InRegister, function, end, |insn, state| {
            if matches!(insn.op, Op::Call(_))
                && let (Value::Address(at), Value::Constant(len)) = (state.argument(2), state.argument(3))
                && match name {
                    Some(name) => len as usize == name.len() && image.read(at, name.len()) == Some(name),
                    None => (16..=128).contains(&len) && matches!(state.argument(5), Value::Address(_)),
                }
            {
                found.extend(resolved(insn));
            }
            ControlFlow::Continue(())
        });
        found
    };
    let mut updates = updating(start, end, None);
    // Newer builds update the view outside the section, so take the calls that pass its type name and length.
    if updates.is_empty() {
        let name = b"discord_desktop_app_api::nav::settings::user::view::UserSettings";
        let mut functions: Vec<(usize, usize)> = image
            .find(name)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_bounds(site))
            .collect();
        functions.sort_unstable();
        functions.dedup();
        updates = functions
            .into_iter()
            .flat_map(|(start, end)| updating(start, end, Some(&name[..])))
            .collect();
        // A few go through a wrapper that forwards to it, so keep the callee most of them use.
        let count = |target: &usize| updates.iter().filter(|other| *other == target).count();
        let most = updates.iter().map(count).max().unwrap_or(0);
        let mut common: Vec<usize> = updates.iter().copied().filter(|target| count(target) == most).collect();
        common.sort_unstable();
        common.dedup();
        updates = common;
    }
    let update = match updates.as_slice() {
        [first, rest @ ..] if rest.iter().all(|other| other == first) => *first,
        _ => return Err("settings update_entity not unique".to_owned()),
    };

    // Reset Voice and Video Settings and other confirm dialogs build a confirm
    // body, then hand it to the app API's confirm modal slot from a wrapper.
    let resets: Vec<usize> = image
        .find(b"RESET_VOICE_AND_VIDEO_SETTINGS")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .chain(
            [
                &b"RESET_VOICE_SETTINGS_BODY"[..],
                b"SWITCH_SUBSYSTEM_BODY",
                b"USER_SETTINGS_VOICE_SYSTEM_PICKER_RESTART_REQUIRED_BODY",
                b"E2EE_CLEAR_VERIFICATION_CONFIRM_SUBTITLE",
            ]
            .into_iter()
            .flat_map(|body_key| {
                image
                    .find(body_key)
                    .into_iter()
                    .flat_map(|at| image.pointer_refs(at))
                    .filter(|&record| image.read(record + 8, 8) == Some(&body_key.len().to_le_bytes()[..]))
                    .flat_map(|record| image.lea_refs(record))
                    .collect::<Vec<_>>()
            }),
        )
        .collect();
    if resets.is_empty() {
        return Err("reset voice settings not found".to_owned());
    }
    // The wrapper first calls the app API, checks what it returns, loads the confirm slot from it and copies the body: by a call
    // that takes its size, a `rep movs` or vector stores to the stack.
    let opens = |wrapper: usize| {
        let (mut first, mut checked, mut slot, mut zero, mut copied) = (None, None, None, false, 0);
        flow::walk_outlined(
            image,
            flow::Returns::InRegister,
            wrapper,
            wrapper + 0x100,
            |insn, state| {
                if first.is_none()
                    && let Value::Returned(callee) = state.value(ops::Reg(0))
                {
                    first = Some(callee);
                }
                if let Some(test) = state.test(insn)
                    && let Value::Returned(Some(api)) = test.lhs
                    && test.rhs == Value::Constant(0)
                {
                    checked = Some(api);
                }
                let Some((api, confirm)) = slot else {
                    if let Op::Load { mem, size: 8, .. } = insn.op
                        && let Value::Loaded {
                            from: Holder::Returned(Some(api)),
                            offset,
                            size: 8,
                        } = state.load(mem, 0, 8)
                        && offset > 0
                        && checked == Some(api)
                        && first == Some(Some(api))
                    {
                        slot = Some((api, offset as usize));
                    }
                    return ControlFlow::Continue(());
                };
                match insn.op {
                    Op::Call(ops::Target::Register(_)) | Op::Return => {
                        ControlFlow::Break((zero && copied > 0).then_some((api, confirm, copied)))
                    }
                    Op::Call(_) => match state.argument(2) {
                        Value::Constant(size) if size > 0 => ControlFlow::Break(Some((api, confirm, size as usize))),
                        _ => ControlFlow::Continue(()),
                    },
                    Op::Copy { count, size, .. } => match state.value(count) {
                        Value::Constant(count) if count > 0 => {
                            ControlFlow::Break(Some((api, confirm, count as usize * usize::from(size))))
                        }
                        _ => ControlFlow::Continue(()),
                    },
                    Op::Store {
                        src: Operand::Reg(src),
                        pair,
                        mem,
                        size,
                    } if src.0 >= 32 && mem.base == Some(ops::Reg::SP) && mem.mode == Addressing::Offset => {
                        if mem.offset >= 0 {
                            zero |= mem.offset == 0;
                            copied = copied
                                .max(mem.offset as usize + usize::from(size) * if pair.is_some() { 2 } else { 1 });
                        }
                        ControlFlow::Continue(())
                    }
                    _ => ControlFlow::Continue(()),
                }
            },
        )
        .flatten()
    };
    let walked: Vec<(usize, usize, usize, usize, usize)> = resets
        .into_iter()
        .filter_map(|reset| {
            // The opener that calls the builder and then the wrapper may be inlined into the dialog.
            let calls = direct_calls(image, reset, 0x100, false).ok()?;
            let openers = calls
                .iter()
                .filter_map(|&opener| direct_calls(image, opener, 0x80, false).ok());
            [calls.clone()].into_iter().chain(openers).find_map(|calls| {
                calls.windows(2).find_map(|pair| {
                    let [builder, wrapper] = pair else {
                        return None;
                    };
                    let (api, confirm, body) = opens(*wrapper)?;
                    Some((*builder, *wrapper, api, confirm, body))
                })
            })
        })
        .collect();
    let [(builder, wrapper, api, confirm, body), ..] = walked[..] else {
        return Err("confirm modal API missing".to_owned());
    };
    if walked.iter().any(|&(other, _, other_api, other_confirm, other_body)| {
        (other, other_api, other_confirm, other_body) != (builder, api, confirm, body)
    }) {
        return Err("confirm dialogs disagree on the confirm modal API".to_owned());
    }
    if body > 0x100 || confirm > 0x4000 {
        return Err("confirm modal API layout changed".to_owned());
    }
    Ok(Modals {
        settings,
        entity,
        update,
        api,
        confirm,
        builder,
        wrapper,
        body,
    })
}

fn entity_lookup_arm64(image: &Image, read: usize) -> Result<EntityLookup, String> {
    let (_, end) = image
        .function_bounds(read)
        .ok_or_else(|| format!("entity read {read:#x} has no function bounds"))?;
    let insns = decode_arm64(image, read, end - read)?;
    let mut saw_id = false;
    let mut entities = None;
    for &(pc, ins) in &insns {
        match ins {
            Ins::LoadPair {
                rn: 0,
                offset: 0,
                size: 4,
                mode: Addressing::Offset,
                simd: false,
                ..
            } => saw_id = true,
            Ins::Load {
                rn: 0,
                offset: 0 | 4,
                size: 4,
                mode: Addressing::Offset,
                simd: false,
                ..
            } => saw_id = true,
            Ins::Add {
                rn: 1,
                imm,
                flags: false,
                ..
            } if imm > 0 && (imm as usize) < ENTITY_MAP_MAX => entities = Some(imm as usize),
            Ins::Bl(target) => {
                // LLVM may outline the entity-id load, entities-map add, and tail branch into one helper
                // (`ldp w8, w2, [x0]; add x0, x1, #entities; mov x1, x8; b lookup`).
                if (!saw_id || entities.is_none())
                    && let Ok(h) = decode_arm64(image, target, 0x24)
                {
                    for &(_, hi) in &h {
                        match hi {
                            Ins::LoadPair {
                                rn: 0,
                                offset: 0,
                                size: 4,
                                mode: Addressing::Offset,
                                simd: false,
                                ..
                            }
                            | Ins::Load {
                                rn: 0,
                                offset: 0 | 4,
                                size: 4,
                                mode: Addressing::Offset,
                                simd: false,
                                ..
                            } => saw_id = true,
                            Ins::Add {
                                rd: 0,
                                rn: 1,
                                imm,
                                flags: false,
                            } if imm > 0 && (imm as usize) < ENTITY_MAP_MAX => {
                                entities = Some(imm as usize);
                            }
                            Ins::B(dest) if saw_id => {
                                let entities = entities
                                    .ok_or_else(|| format!("entity read {read:#x}: entity map offset missing"))?;
                                let function = unwrap_arm64_call(image, pc, dest)
                                    .ok_or_else(|| format!("entity read {read:#x}: lookup call left code"))?;
                                return Ok(EntityLookup { function, entities });
                            }
                            Ins::Ret => break,
                            _ => {}
                        }
                    }
                }
                if !saw_id {
                    return Err(format!("entity read {read:#x}: call before entity id load"));
                }
                let entities = entities.ok_or_else(|| format!("entity read {read:#x}: entity map offset missing"))?;
                let function = unwrap_arm64_call(image, pc, target)
                    .ok_or_else(|| format!("entity read {read:#x}: lookup call left code"))?;
                return Ok(EntityLookup { function, entities });
            }
            _ => {}
        }
    }
    Err(format!("entity read {read:#x}: no lookup call"))
}

fn entity_lookup(image: &Image, read: usize, args: [Register; 4]) -> Result<EntityLookup, String> {
    let (_, end) = image
        .function_bounds(read)
        .ok_or_else(|| format!("entity read {read:#x} has no function bounds"))?;
    let bytes = image.read(read, end - read).ok_or("modal code outside image")?;
    let read_code = Decoder::with_ip(64, bytes, read as u64, DecoderOptions::NONE);
    let (call, entities) = app_entities(read_code, args).map_err(|err| format!("entity read {read:#x}: {err}"))?;
    let function = lookup_function(image, read, &call)?;
    Ok(EntityLookup { function, entities })
}

fn lookup_function(image: &Image, read: usize, call: &Instruction) -> Result<usize, String> {
    let function = call_target(image, call).ok_or_else(|| {
        format!(
            "entity read {read:#x}: the lookup call at {:#x} goes through an unresolved slot",
            call.ip()
        )
    })?;
    let code = image.code().ok_or("the image has no code section")?;
    if !(code.base..code.base + code.size).contains(&function) {
        return Err(format!(
            "entity read {read:#x}: the lookup call at {:#x} leaves the code",
            call.ip()
        ));
    }
    Ok(function)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Entity,
    App,
    AppPlus(usize),
    IdLow,
    IdHigh,
    Unknown,
}

fn app_entities(
    read: impl IntoIterator<Item = Instruction>,
    args: [Register; 4],
) -> Result<(Instruction, usize), &'static str> {
    let family = |register: Register| match register {
        wide if wide.is_gpr64() => Some(wide as usize - Register::RAX as usize),
        low if low.is_gpr32() => Some(low as usize - Register::EAX as usize),
        _ => None,
    };
    let mut held = [Held::Unknown; 16];
    let at = |held: &[Held; 16], register: Register| family(register).map_or(Held::Unknown, |index| held[index]);
    for (register, value) in [(args[0], Held::Entity), (args[1], Held::App)] {
        if let Some(index) = family(register) {
            held[index] = value;
        }
    }
    for ins in read {
        let to = ins.op0_register();
        let value = match (ins.mnemonic(), ins.op0_kind(), ins.op1_kind()) {
            (Mnemonic::Call, ..) => {
                let got = args[0] == Register::RDI && ins.is_ip_rel_memory_operand();
                if ins.op0_kind() != OpKind::NearBranch64 && !got {
                    return Err("the first call is not a direct near call");
                }
                let Held::AppPlus(entities) = at(&held, args[0]) else {
                    return Err("the first argument is not the app plus an offset");
                };
                if entities >= ENTITY_MAP_MAX {
                    return Err("the entity map offset is not below the map limit");
                }
                if at(&held, args[1]) != Held::IdLow {
                    return Err("the second argument is not the entity's low id word");
                }
                if at(&held, args[2]) != Held::IdHigh {
                    return Err("the third argument is not the entity's high id word");
                }
                return Ok((ins, entities));
            }
            (Mnemonic::Endbr64, ..) => continue,
            (Mnemonic::Push, OpKind::Register, _) if to.is_gpr64() => continue,
            (Mnemonic::Sub, OpKind::Register, OpKind::Immediate8to64 | OpKind::Immediate32to64)
                if to == Register::RSP =>
            {
                continue;
            }
            (Mnemonic::Mov, OpKind::Memory, OpKind::Register)
                if ins.memory_base() == Register::RSP
                    && ins.memory_index() == Register::None
                    && ins.segment_prefix() == Register::None
                    && ins.op1_register().is_gpr64() =>
            {
                continue;
            }
            (Mnemonic::Mov, OpKind::Register, OpKind::Register) => {
                let source = ins.op1_register();
                let from = at(&held, source);
                if to.is_gpr64() && source.is_gpr64() {
                    from
                } else if !(to.is_gpr32() && source.is_gpr32()) {
                    return Err("a register move before the call is narrower than 32 bits");
                } else if matches!(from, Held::IdLow | Held::IdHigh) {
                    from
                } else {
                    Held::Unknown
                }
            }
            (Mnemonic::Mov, OpKind::Register, OpKind::Memory) => {
                if !to.is_gpr32() {
                    return Err("a load before the call is not a 32-bit read");
                }
                if ins.memory_index() != Register::None
                    || ins.segment_prefix() != Register::None
                    || !ins.memory_base().is_gpr64()
                    || at(&held, ins.memory_base()) != Held::Entity
                {
                    return Err("a load before the call reads from somewhere other than the entity");
                }
                match ins.memory_displacement64() {
                    0 => Held::IdLow,
                    4 => Held::IdHigh,
                    _ => return Err("a load before the call reads an entity field other than the id words"),
                }
            }
            (Mnemonic::Lea, OpKind::Register, _) if to.is_gpr64() => match (ins.memory_index(), ins.memory_base()) {
                (Register::None, Register::RSP) => Held::Unknown,
                (Register::None, base) if base.is_gpr64() && at(&held, base) == Held::App => {
                    Held::AppPlus(ins.memory_displacement64() as usize)
                }
                _ => return Err("a lea before the call reads from somewhere other than the app or the stack"),
            },
            _ => {
                return Err(
                    "an instruction other than a push, a stack reservation or spill, a register move, an id load or a lea from the app or the stack sits before the call",
                );
            }
        };
        match family(to) {
            Some(index) if Some(index) == family(Register::RSP) => {
                return Err("the stack pointer is written other than by a push or a stack reservation");
            }
            Some(index) if Some(index) == family(args[3]) => {
                return Err("an argument register past the third is written before the call");
            }
            Some(index) => held[index] = value,
            None => {}
        }
    }
    Err("no call before the function ends")
}

fn confirm_body(image: &Image, modals: &Modals) -> Result<Confirm, String> {
    let labels = 4 * size_of::<SharedString>();
    match modals.body {
        body if body == labels + 8 => confirm_labels(image, modals, labels),
        CONFIRM_RECORDS_BODY => confirm_records(image, modals),
        body => Err(format!(
            "confirm body is 0x{body:x} bytes, expected 0x{:x} for SharedString labels or 0x{CONFIRM_RECORDS_BODY:x} for intl records",
            labels + 8
        )),
    }
}

fn confirm_labels(image: &Image, modals: &Modals, labels: usize) -> Result<Confirm, String> {
    if image.arm64 {
        let builder_code = decode_arm64(image, modals.builder, 0x100)?;
        let (at, variant) = builder_code
            .windows(2)
            .enumerate()
            .find_map(|(i, w)| {
                let [
                    (_, Ins::Mov { rd, imm: 2 }),
                    (
                        _,
                        Ins::Store {
                            rt,
                            rn,
                            offset,
                            size: 1,
                            mode: Addressing::Offset,
                            simd: false,
                        },
                    ),
                ] = w
                else {
                    return None;
                };
                (*rt == *rd && *rn < 29 && *offset > 0).then_some((i + 1, *offset as usize))
            })
            .ok_or("confirm body variant missing")?;
        let cancel = builder_code[..at]
            .iter()
            .filter_map(|&(_, ins)| match ins {
                Ins::Store {
                    rn,
                    offset,
                    size: 16,
                    mode: Addressing::Offset,
                    simd: true,
                    ..
                } if rn < 29 && offset >= 0 && (offset as usize) < variant => Some(offset as usize),
                _ => None,
            })
            .max()
            .ok_or("confirm body cancel missing")?;
        if cancel + size_of::<SharedString>() != variant || variant != labels {
            return Err("confirm modal layout changed".to_owned());
        }
        return Ok(Confirm::Labels { cancel, variant });
    }
    let builder_code = code(image, modals.builder, 0x100)?;
    let at = builder_code
        .iter()
        .position(|ins| {
            ins.mnemonic() == Mnemonic::Mov
                && ins.op0_kind() == OpKind::Memory
                && ins.op1_kind() == OpKind::Immediate8
                && ins.immediate8() == 2
        })
        .ok_or("confirm body variant missing")?;
    let variant = builder_code[at].memory_displacement64() as usize;
    // The cancel label is the last SharedString field before the variant byte.
    let cancel = builder_code[..at]
        .iter()
        .filter(|ins| {
            ins.mnemonic() == Mnemonic::Movups
                && ins.op0_kind() == OpKind::Memory
                && (ins.memory_displacement64() as usize) < variant
        })
        .map(|ins| ins.memory_displacement64() as usize)
        .max()
        .ok_or("confirm body cancel missing")?;
    if cancel + size_of::<SharedString>() != variant || variant != labels {
        return Err("confirm modal layout changed".to_owned());
    }
    Ok(Confirm::Labels { cancel, variant })
}

// The body is Option<Message> at 0, three Messages, then the variant byte. The wrapper drops a body it cannot open
// with a tail jump to the body drop, which drops each Message, then drops the Option, inline or with a tail jump.
fn confirm_records(image: &Image, modals: &Modals) -> Result<Confirm, String> {
    let variant = CONFIRM_RECORDS_BODY - 8;
    let builder = modals.builder..modals.builder + 0x200;
    let own = image
        .function_bounds(modals.builder)
        .map_or(builder.clone(), |(start, end)| start..end);
    let (mut some, mut style, mut makers) = (false, false, Vec::new());
    flow::walk_outlined(
        image,
        flow::Returns::InRegister,
        builder.start,
        builder.end,
        |insn, state| {
            match insn.op {
                Op::Return if builder.contains(&insn.at) => return ControlFlow::Break(()),
                Op::Jump(target)
                    if builder.contains(&insn.at)
                        && !matches!(target, ops::Target::Direct(at) if own.contains(&at)) =>
                {
                    return ControlFlow::Break(());
                }
                Op::Store { src, mem, size, .. }
                    if !matches!(state.address(mem, 0), Value::Stack(_) | Value::Address(_)) =>
                {
                    let value = state.operand(src);
                    some |= size == 8 && mem.accessed() == 0 && value == Value::Constant(1);
                    style |= size == 1 && mem.accessed() as usize == variant && value == Value::Constant(2);
                }
                Op::Call(ops::Target::Register(reg)) if builder.contains(&insn.at) => {
                    if let Value::Static(slot) = state.value(reg) {
                        makers.extend(image.slot(slot, Slots::Unchecked));
                    }
                }
                Op::Call(_) if builder.contains(&insn.at) => {
                    makers.extend(
                        direct_calls(image, insn.at, insn.len, false)
                            .ok()
                            .and_then(|calls| calls.first().copied()),
                    );
                }
                _ => {}
            }
            ControlFlow::Continue(())
        },
    );
    if !some || !style {
        return Err("confirm builder does not set a cancel and the variant".to_owned());
    }
    let calls = makers.len();
    makers.dedup();
    let [maker] = makers[..] else {
        return Err(format!(
            "confirm builder calls {calls} functions, expected one Message maker four times"
        ));
    };
    let reads_hash = flow::walk(image, maker, maker + 0x80, |insn, state| match insn.op {
        Op::Load { mem, size: 8, pair: None, .. }
            if matches!(state.load(mem, 0, 8), Value::Loaded { offset, size: 8, .. } if offset as usize == size_of::<IntlRecord>() - 8) =>
        {
            ControlFlow::Break(())
        }
        _ => ControlFlow::Continue(()),
    })
    .is_some();
    if calls != 4 || !reads_hash {
        return Err("confirm Message maker does not take an intl record".to_owned());
    }
    let unwrap = |mut dest: usize| {
        for _ in 0..3 {
            let tail = ops::code(image, dest, dest + 32)
                .into_iter()
                .find_map(|insn| match insn.op {
                    Op::Jump(ops::Target::Direct(next)) => Some(Some(next)),
                    Op::Load { mem, .. } if mem.base == Some(ops::Reg::SP) => None,
                    Op::Add {
                        dst: ops::Reg::SP,
                        src: ops::Reg::SP,
                        ..
                    } => None,
                    _ => Some(None),
                });
            match tail.flatten() {
                Some(next) => dest = next,
                None => break,
            }
        }
        dest
    };
    let (start, end) = image
        .function_bounds(modals.wrapper)
        .unwrap_or((modals.wrapper, modals.wrapper + 0x200));
    let body_drop = ops::code(image, modals.wrapper, end.min(modals.wrapper + 0x200))
        .into_iter()
        .rev()
        .filter_map(|insn| match insn.op {
            Op::Jump(ops::Target::Direct(target)) if !(start..end).contains(&target) => Some(target),
            _ => None,
        })
        .next()
        .map(unwrap)
        .ok_or_else(|| format!("no tail jump in {:#x}", modals.wrapper))?;
    let (_, drop_end) = image
        .function_bounds(body_drop)
        .filter(|&(start, _)| start == body_drop)
        .ok_or("confirm body drop has no unwind info")?;
    let in_body = |value: Value| match value {
        Value::Offset {
            from: Holder::Argument(0),
            offset,
        } if offset > 0 => Some(offset as usize),
        _ => None,
    };
    let tested = |test: Option<flow::Test>| {
        test.is_some_and(|test| {
            matches!(
                test.lhs,
                Value::Loaded {
                    from: Holder::Argument(0),
                    offset: 0,
                    ..
                }
            ) && test.rhs == Value::Constant(0)
                && test.cond == ops::Cond::Equal
        })
    };
    let mut fields = Vec::new();
    let mut message_drop = None;
    let mut checked = false;
    let (cancel_drop, passed) = flow::walk(image, body_drop, drop_end, |insn, state| {
        match insn.op {
            Op::Jump(ops::Target::Direct(target)) if !(body_drop..drop_end).contains(&target) => {
                return ControlFlow::Break(Ok((unwrap(target), in_body(state.argument(0)).filter(|_| checked))));
            }
            Op::Call(_) => {
                let Some(real) = direct_calls(image, insn.at, insn.len, false)
                    .ok()
                    .and_then(|calls| calls.first().copied())
                else {
                    return ControlFlow::Continue(());
                };
                let Some(field) = in_body(state.argument(0)) else {
                    return ControlFlow::Break(Err(format!("confirm body drop at {:#x} has an unknown call", insn.at)));
                };
                if *message_drop.get_or_insert(real) != real {
                    return ControlFlow::Break(Err("confirm body drop calls two drops".to_owned()));
                }
                fields.push(field);
            }
            Op::Branch(_) => checked |= tested(state.test(insn)),
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .unwrap_or_else(|| Err(format!("no tail jump in {body_drop:#x}")))?;
    let message_drop = message_drop.ok_or("confirm body drop calls nothing")?;
    let (option, payload_offset) = if cancel_drop == message_drop {
        // Newer builds inline Option::drop into body_drop and tail-jump straight to message_drop.
        let inline = passed.ok_or_else(|| format!("{cancel_drop:#x} is not an inlined cancel Option drop"))?;
        (inline, inline)
    } else {
        let mut checked = false;
        let option = flow::walk(image, cancel_drop, cancel_drop + 0x14, |insn, state| match insn.op {
            Op::Branch(_) => {
                checked |= tested(state.test(insn));
                ControlFlow::Continue(())
            }
            Op::Jump(ops::Target::Direct(target)) if target == message_drop && checked => {
                ControlFlow::Break(in_body(state.argument(0)))
            }
            Op::Call(_) | Op::Jump(_) | Op::Return => ControlFlow::Break(None),
            _ => ControlFlow::Continue(()),
        })
        .flatten()
        .ok_or_else(|| format!("{cancel_drop:#x} is not the cancel Option drop"))?;
        (option, 0)
    };
    let message = fields.first().map_or(0, |first| first - option);
    if option != 8
        || fields != [option + message, option + 2 * message, option + 3 * message]
        || option + 4 * message != variant
    {
        return Err(format!(
            "confirm body fields {fields:x?} with the cancel at 0x{option:x} do not fit 0x{CONFIRM_RECORDS_BODY:x} bytes"
        ));
    }
    Ok(Confirm::Records {
        cancel_drop,
        payload_offset,
    })
}

fn prepare_text_inputs(image: &Image, lookup: EntityLookup) -> Result<(), String> {
    if INPUTS.get().is_some() {
        return Ok(());
    }
    let inputs = prepare_inputs(image, lookup)?;
    match prepare_placeholder(image, &inputs) {
        Ok(placeholder) => {
            let _ = PLACEHOLDER.set(placeholder);
        }
        Err(err) => crate::log(&format!("settings: input placeholders unavailable: {err}")),
    }
    match prepare_text_area(image, &inputs) {
        Ok(area) => {
            let _ = AREAS.set(area);
        }
        Err(err) => crate::log(&format!("settings: multiline inputs unavailable: {err}")),
    }
    INPUTS
        .set(inputs)
        .map_err(|_| "text inputs already prepared".to_owned())
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) fn prepare_picker_inputs(image: &Image) -> Result<(), String> {
    if INPUTS.get().is_some() {
        return Ok(());
    }
    let section = super::locate::section_renderer(image)?;
    let modals = modals(image, section)?;
    prepare_text_inputs(image, modals.entity?.lookup)
}

pub fn prepare_modals(image: &Image, settings_section: usize) -> Result<(), String> {
    let modals = modals(image, settings_section)?;
    let api = modals.api;
    match confirm_body(image, &modals) {
        Ok(confirm) => {
            let _ = CONFIRM.set(confirm);
        }
        Err(err) => crate::log(&format!("settings: info modals unavailable: {err}")),
    }
    match prepare_scope(image) {
        Ok(scope) => {
            let _ = SCOPE.set(scope);
        }
        Err(err) => crate::log(&format!("settings: account scope unavailable: {err}")),
    }
    match prepare_avatars(image) {
        Ok(avatars) => {
            let _ = AVATARS.set(avatars);
        }
        Err(err) => crate::log(&format!("settings: native avatars unavailable: {err}")),
    }
    match prepare_profile(image, api) {
        Ok(profile) => {
            let _ = PROFILE.set(profile);
        }
        Err(err) => crate::log(&format!("settings: profiles unavailable: {err}")),
    }
    match prepare_tooltip(image) {
        Ok(tooltip) => {
            let _ = TOOLTIP.set(tooltip);
        }
        Err(err) => crate::log(&format!("settings: tooltips unavailable: {err}")),
    }
    match &modals.entity {
        Ok(entity) => {
            if let Err(err) = prepare_text_inputs(image, entity.lookup) {
                crate::log(&format!("settings: text inputs unavailable: {err}"));
            }
        }
        Err(err) => crate::log(&format!("settings: {err}, so {NEEDS_ENTITY_READ} are off")),
    }
    match BASICS
        .get()
        .ok_or_else(|| "GPUI builders not located".to_owned())
        .and_then(|basics| prepare_views(image, api, basics.into_any))
    {
        Ok(views) => {
            let _ = VIEWS.set(views);
        }
        Err(err) => crate::log(&format!("settings: view modals unavailable: {err}")),
    }
    // SAFETY: `modals.update` is Phoenix's 6-arg `App::update_entity` with standard C ABI;
    // `detour_update_entity` passively captures the Workspace entity ID and forwards all arguments.
    match unsafe {
        crate::utils::hook::Hook::install(modals.update, detour_update_entity as *const () as usize, &UPDATE_TRAMP)
    } {
        Ok(hook) => {
            std::mem::forget(hook);
            crate::log(&format!(
                "modals: hooked App::update_entity at {:#x} for live Workspace capture",
                modals.update - image.base
            ));
        }
        Err(err) => crate::log(&format!("modals: live Workspace capture hook skipped: {err}")),
    }
    MODALS.set(modals).map_err(|_| "modals already prepared".to_owned())
}

const NEEDS_ENTITY_READ: &str =
    "the plugin info and settings modals, with the native avatars, profile opening and text inputs inside them";

fn entity_read() -> Option<&'static EntityRead> {
    MODALS.get()?.entity.as_ref().ok()
}

// For a settings page that uses text inputs, like our modal does.
pub fn with_window<R>(app: *mut c_void, window: *mut c_void, render: impl FnOnce() -> R) -> R {
    RENDER_APP.store(app as usize, Ordering::Relaxed);
    RENDER_WINDOW.store(window as usize, Ordering::Relaxed);
    let rendered = render();
    RENDER_APP.store(0, Ordering::Relaxed);
    RENDER_WINDOW.store(0, Ordering::Relaxed);
    rendered
}

pub fn render_app() -> *mut c_void {
    RENDER_APP.load(Ordering::Relaxed) as *mut c_void
}

pub fn remember_workspace(view: *const u8, app: *mut c_void) {
    let Some((settings, Ok(entity_read))) = MODALS.get().map(|modals| (modals.settings, &modals.entity)) else {
        return;
    };
    // SAFETY: the settings section reads this entity field and its workspace handle the same way.
    unsafe {
        let entity = view.add(settings);
        if entity.cast::<u32>().read_unaligned() == 0 {
            return;
        }
        let read: extern "C" fn(*const u8, *mut c_void) -> *const u8 = transmute(entity_read.read);
        let handle = read(entity, app).add(entity_read.workspace);
        WORKSPACE.store(handle.cast::<u64>().read_unaligned(), Ordering::Relaxed);
        *WEAK.lock().unwrap_or_else(|err| err.into_inner()) = handle.cast::<[u8; 0x20]>().read_unaligned();
    }
}

unsafe fn set_field_placeholder(inputs: &Inputs, state: *mut u8, placeholder: &'static str) {
    let Some(&setter) = PLACEHOLDER.get() else { return };
    let mut moved = InputBuffer([0; 0x400]);
    // SAFETY: the caller supplies a live FieldState. The validated setter moves
    // it to this buffer and stores a borrowed SharedString from the static label.
    unsafe {
        #[cfg(not(target_arch = "aarch64"))]
        {
            let set: extern "C" fn(*mut u8, *mut u8, *const u8, usize) = transmute(setter);
            set(moved.0.as_mut_ptr(), state, placeholder.as_ptr(), placeholder.len());
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            setter,
            moved.0.as_mut_ptr(),
            [
                state as usize,
                placeholder.as_ptr() as usize,
                placeholder.len(),
                0,
                0,
                0,
                0,
                0,
            ],
        );
        std::ptr::copy_nonoverlapping(moved.0.as_ptr(), state, inputs.field_size);
    }
}

fn create_field(inputs: &Inputs, app: usize, window: usize, value: &str, placeholder: &'static str) -> Option<Field> {
    // SAFETY: the native FieldState is created with the current App and Window and the located setters consume its
    // verified buffer. The value setter copies the value, the placeholder setter keeps a pointer, so it is 'static.
    unsafe {
        let mut handle = [0u8; 0x20];
        #[cfg(not(target_arch = "aarch64"))]
        {
            let new: extern "C" fn(*mut u8, usize, usize) = transmute(inputs.field_new);
            new(handle.as_mut_ptr(), app, window);
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(inputs.field_new, handle.as_mut_ptr(), [app, window, 0, 0, 0, 0, 0, 0]);
        let [generation, slot] = [0, 4].map(|at| u32::from_le_bytes(handle[at..at + 4].try_into().unwrap()));
        let lookup: extern "C" fn(usize, u32, u32) -> *mut u8 = transmute(inputs.lookup.function);
        let state = lookup(app + inputs.lookup.entities, generation, slot);
        if state.is_null() {
            return None;
        }
        let mut moved = InputBuffer([0; 0x400]);
        #[cfg(not(target_arch = "aarch64"))]
        {
            let set: extern "C" fn(*mut u8, *mut u8, *const u8, usize) = transmute(inputs.field_value);
            set(moved.0.as_mut_ptr(), state, value.as_ptr(), value.len());
        }
        #[cfg(target_arch = "aarch64")]
        arm64::call_sret(
            inputs.field_value,
            moved.0.as_mut_ptr(),
            [state as usize, value.as_ptr() as usize, value.len(), 0, 0, 0, 0, 0],
        );
        std::ptr::copy_nonoverlapping(moved.0.as_ptr(), state, inputs.field_size);
        if !placeholder.is_empty() {
            set_field_placeholder(inputs, state, placeholder);
        }
        Some(Field {
            handle,
            text: value.to_owned(),
            value: Some(value.to_owned()),
            oversize_reported: false,
            placeholder,
        })
    }
}

impl Gpui {
    // Phoenix's own avatar for a user it has cached, at a Mana size index (1 = 20px).
    // Only inside our modal's render, which provides the app.
    pub fn native_avatar(&self, user: u64, name: &str, size: u8) -> Option<Div> {
        let built = self.build_native_avatar(user, name, size);
        let outcome = built.as_ref().map_or_else(|&outcome| outcome, |_| AvatarOutcome::Built);
        let bit = 1u8 << outcome as u8;
        if AVATAR_OUTCOMES.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
            crate::log(&format!("settings: native avatar for {user} {}", outcome.describe()));
        }
        built.ok()
    }

    fn build_native_avatar(&self, user: u64, name: &str, size: u8) -> Result<Div, AvatarOutcome> {
        #[repr(C)]
        struct Options {
            px: u32,
            scale: f32,
            flags: u16,
        }
        let avatars = AVATARS.get().ok_or(AvatarOutcome::Unprepared)?;
        let &scope = SCOPE.get().ok_or(AvatarOutcome::NoScope)?;
        let (app, id) = (RENDER_APP.load(Ordering::Relaxed), WORKSPACE.load(Ordering::Relaxed));
        if app == 0 || id == 0 {
            return Err(AvatarOutcome::OutsideRender);
        }
        let basics = BASICS.get().unwrap();
        // SAFETY: the same calls Phoenix's user avatar helper makes, on our buffers. The
        // URL String comes from Phoenix and image_from_string consumes it. The avatar
        // constructor copies the name, so it only has to live for the call.
        unsafe {
            let mut key = [0u64; 2];
            eq_call_pair(&[app as u64, id], scope, &mut key);
            let session: extern "C" fn(u64, u64, usize) -> usize = transmute(avatars.session);
            let entry = session(key[0], key[1], app);
            if entry == 0 {
                return Err(AvatarOutcome::NoSession);
            }
            let mut url = [0u64; 3];
            let options = Options {
                px: 80,
                scale: 1.0,
                flags: 0,
            };
            #[cfg(not(target_arch = "aarch64"))]
            {
                let avatar_url: extern "C" fn(*mut u64, u64, u64, u64, usize, *const Options) = transmute(avatars.url);
                avatar_url(url.as_mut_ptr(), user, 0, 0, entry + 0x20, &options);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                avatars.url,
                url.as_mut_ptr().cast(),
                [
                    user as usize,
                    0,
                    0,
                    entry + 0x20,
                    &options as *const Options as usize,
                    0,
                    0,
                    0,
                ],
            );
            if url[0] == u64::MAX {
                return Err(AvatarOutcome::NotCached);
            }
            let image: extern "C" fn(*mut u64) -> usize = transmute(avatars.image);
            let flag: extern "C" fn(usize, u8) -> usize = transmute(avatars.image_flag);
            let source = flag(image(url.as_mut_ptr()), 1);
            let (mut avatar, mut built) = (AvatarBuffer([0; 0x200]), AvatarBuffer([0; 0x200]));
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize) = transmute(avatars.new);
                new(avatar.0.as_mut_ptr(), name.as_ptr(), name.len());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                avatars.new,
                avatar.0.as_mut_ptr(),
                [name.as_ptr() as usize, name.len(), 0, 0, 0, 0, 0, 0],
            );
            avatar.0[avatars.size] = size;
            let mut element = [0u64; 4];
            #[cfg(not(target_arch = "aarch64"))]
            {
                let set_source: extern "C" fn(*mut u8, *mut u8, usize) = transmute(avatars.source);
                set_source(built.0.as_mut_ptr(), avatar.0.as_mut_ptr(), source);
                let into_any: extern "C" fn(*mut u64, *mut u8) = transmute(avatars.into_any);
                into_any(element.as_mut_ptr(), built.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            {
                arm64::call_sret(
                    avatars.source,
                    built.0.as_mut_ptr(),
                    [avatar.0.as_mut_ptr() as usize, source, 0, 0, 0, 0, 0, 0],
                );
                arm64::call_sret(
                    avatars.into_any,
                    element.as_mut_ptr().cast(),
                    [built.0.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, 0],
                );
            }
            let mut div = self.div();
            let push: extern "C" fn(*mut u8, *mut u64) = transmute(basics.push);
            push(div.0.as_mut_ptr().add(basics.children), element.as_mut_ptr());
            Ok(div)
        }
    }

    // A Mana text input showing value, or placeholder while empty. edited gets the text
    // after each change the user makes. Only inside our modal's render, which provides
    // the app and window.
    #[cfg(windows)]
    pub(crate) fn prepare_text_input(&self, id: &'static str, value: &str, placeholder: &'static str) {
        let (app, window) = (
            RENDER_APP.load(Ordering::Relaxed),
            RENDER_WINDOW.load(Ordering::Relaxed),
        );
        let Some(inputs) = INPUTS.get() else { return };
        if app != 0
            && window != 0
            && let Some(field) = create_field(inputs, app, window, value, placeholder)
        {
            FIELDS.lock().unwrap_or_else(|err| err.into_inner()).insert(id, field);
        }
    }

    #[cfg(windows)]
    pub(crate) fn prepared_search_input(
        &self,
        id: &'static str,
        value: &str,
        edited: fn(&'static str, &str),
    ) -> Option<(Div, bool)> {
        if !FIELDS.lock().unwrap_or_else(|err| err.into_inner()).contains_key(id) {
            return None;
        }
        self.text_input(|| self.div(), id, value, "", edited)
            .map(|input| (input, false))
    }

    pub fn text_input(
        &self,
        parent: impl FnOnce() -> Div,
        id: &'static str,
        value: &str,
        placeholder: &'static str,
        edited: fn(&'static str, &str),
    ) -> Option<Div> {
        let inputs = INPUTS.get()?;
        self.field_input(
            parent,
            id,
            value,
            placeholder,
            edited,
            [inputs.input_new, inputs.input_child],
        )
    }

    pub fn text_area(
        &self,
        parent: impl FnOnce() -> Div,
        id: &'static str,
        value: &str,
        placeholder: &'static str,
        edited: fn(&'static str, &str),
    ) -> Option<Div> {
        self.field_input(parent, id, value, placeholder, edited, *AREAS.get()?)
    }

    fn field_input(
        &self,
        parent: impl FnOnce() -> Div,
        id: &'static str,
        value: &str,
        placeholder: &'static str,
        edited: fn(&'static str, &str),
        [element_new, element_child]: [usize; 2],
    ) -> Option<Div> {
        let inputs = INPUTS.get()?;
        let (app, window) = (
            RENDER_APP.load(Ordering::Relaxed),
            RENDER_WINDOW.load(Ordering::Relaxed),
        );
        if app == 0 || window == 0 {
            return None;
        }
        let mut fields = FIELDS.lock().unwrap_or_else(|err| err.into_inner());
        let mut changed = None;
        let mut out = Div([0; 0x88]);
        // SAFETY: the calls Discord's text input story makes, with the value set right
        // after the FieldState is inserted. FieldState::new defers moving the value into
        // its editor, so it still shows. Nothing leases the entity during our render. The
        // FieldState and TextInput writes fit InputBuffer because prepare_inputs refuses a
        // field_size or TextInput size above its 0x400 bytes.
        unsafe {
            let lookup: extern "C" fn(usize, u32, u32) -> *mut u8 = transmute(inputs.lookup.function);
            let state = |handle: &[u8; 0x20]| {
                let [generation, slot] = [0, 4].map(|at| u32::from_le_bytes(handle[at..at + 4].try_into().unwrap()));
                lookup(app + inputs.lookup.entities, generation, slot)
            };
            if let Some(field) = fields.get_mut(id) {
                let state = state(&field.handle);
                if state.is_null() {
                    return None;
                }
                let text = match SharedString::bytes_at(state.add(inputs.value_at), MAX_FIELD_TEXT_BYTES) {
                    Ok(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                    Err(SharedStringRefusal::TooLong { len }) => {
                        let first = !std::mem::replace(&mut field.oversize_reported, true);
                        drop(fields);
                        if first {
                            crate::log(&format!(
                                "settings: text input {id} not drawn, its text is {len} bytes, over the {MAX_FIELD_TEXT_BYTES} byte cap"
                            ));
                        }
                        return None;
                    }
                    Err(SharedStringRefusal::UnknownTag | SharedStringRefusal::NullPointer) => return None,
                };
                if placeholder != field.placeholder {
                    field.placeholder = placeholder;
                    set_field_placeholder(inputs, state, placeholder);
                }
                if text != field.text {
                    field.text = text.clone();
                    field.value = None;
                    changed = Some(text);
                } else if field.value.get_or_insert_with(|| value.to_owned()).as_str() != value {
                    // Changed elsewhere, like Reset. The editor only takes a value when created.
                    fields.remove(id);
                }
            }
            if !fields.contains_key(id) {
                fields.insert(id, create_field(inputs, app, window, value, placeholder)?);
            }
            let mut input = InputBuffer([0; 0x400]);
            let mut parent = parent();
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const [u8; 0x20]) = transmute(element_new);
                new(input.0.as_mut_ptr(), &fields[id].handle);
                let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(element_child);
                child(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), input.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            {
                arm64::call_sret(
                    element_new,
                    input.0.as_mut_ptr(),
                    [&fields[id].handle as *const [u8; 0x20] as usize, 0, 0, 0, 0, 0, 0, 0],
                );
                arm64::call_sret(
                    element_child,
                    out.0.as_mut_ptr(),
                    [
                        parent.0.as_mut_ptr() as usize,
                        input.0.as_mut_ptr() as usize,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                );
            }
        }
        drop(fields);
        if let Some(text) = changed {
            edited(id, &text);
        }
        Some(out)
    }

    // Shows the user's name as a tooltip and opens their profile on click.
    pub fn profile_button(&self, parent: impl FnOnce() -> Div, id: &'static str, text: &str, user: u64) -> Option<Div> {
        let &(tooltip, position) = TOOLTIP.get()?;
        let controls = CONTROLS.get().unwrap();
        let builders = &controls.builders;
        if tooltip + size_of::<SharedString>() > builders.button_size || position >= builders.button_size {
            return None;
        }
        let mut button = Button([0; 0x400]);
        let mut out = Div([0; 0x88]);
        let label = SharedString::new("\u{2003}");
        // SAFETY: prepared builders consume native button and div buffers. On a fresh
        // button both tooltip fields are None, so writing them drops nothing. The tooltip
        // text field is an owned Option<SharedString> the button drops, so it takes ours.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize, &SharedString) = transmute(builders.button_new);
                new(button.0.as_mut_ptr(), id.as_ptr(), id.len(), &label);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                builders.button_new,
                button.0.as_mut_ptr(),
                [
                    id.as_ptr() as usize,
                    id.len(),
                    &label as *const SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            button
                .0
                .as_mut_ptr()
                .add(tooltip)
                .cast::<SharedString>()
                .write_unaligned(SharedString::owned(text));
            button.0[position] = 0;
            button.0[builders.button_variant] = 3;
            button.0[controls.button_scale] = 1;
            self.callback(
                button.0.as_mut_ptr().add(builders.button_click),
                [user as usize, 0, 0],
                &PROFILE_CALLBACK,
            );
            let mut parent = parent();
            #[cfg(not(target_arch = "aarch64"))]
            {
                let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(BASICS.get().unwrap().div_child_button);
                child(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), button.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_child_button,
                out.0.as_mut_ptr(),
                [
                    parent.0.as_mut_ptr() as usize,
                    button.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        Some(out)
    }

    // Opens Phoenix's modal with content(name) as its body.
    pub fn modal_button(
        &self,
        parent: impl FnOnce() -> Div,
        id: &'static str,
        name: &'static str,
        content: Content,
    ) -> Option<Div> {
        VIEWS.get()?;
        entity_read()?;
        let controls = CONTROLS.get().unwrap();
        let builders = &controls.builders;
        let mut button = Button([0; 0x400]);
        let mut out = Div([0; 0x88]);
        let text = SharedString::new("\u{2003}");
        // SAFETY: prepared builders consume native button and div buffers.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize, &SharedString) = transmute(builders.button_new);
                new(button.0.as_mut_ptr(), id.as_ptr(), id.len(), &text);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                builders.button_new,
                button.0.as_mut_ptr(),
                [
                    id.as_ptr() as usize,
                    id.len(),
                    &text as *const SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            button.0[builders.button_variant] = 3;
            button.0[controls.button_scale] = 1;
            self.callback(
                button.0.as_mut_ptr().add(builders.button_click),
                [content as usize, name.as_ptr() as usize, name.len()],
                &VIEW_CALLBACK,
            );
            let mut parent = parent();
            #[cfg(not(target_arch = "aarch64"))]
            {
                let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(BASICS.get().unwrap().div_child_button);
                child(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), button.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_child_button,
                out.0.as_mut_ptr(),
                [
                    parent.0.as_mut_ptr() as usize,
                    button.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        Some(out)
    }

    // A button that asks with Phoenix's confirm modal before running ask.action.
    // Needs remember_workspace on this page.
    #[allow(clippy::too_many_arguments)]
    pub fn confirm_button(
        &self,
        parent: impl FnOnce() -> Div,
        label: &'static str,
        variant: u8,
        size: u8,
        icon: Option<&'static str>,
        disabled: bool,
        ask: &'static Ask,
    ) -> Option<Div> {
        CONFIRM.get()?;
        entity_read()?;
        let action = [ask as *const Ask as usize, 0, 0];
        Some(self.any_button_with(
            parent(),
            label,
            label,
            variant,
            size,
            false,
            icon,
            disabled,
            false,
            action,
            &ASK_CALLBACK,
        ))
    }

    pub fn info_button(
        &self,
        parent: impl FnOnce() -> Div,
        id: &'static str,
        name: &'static str,
        content: fn(&'static str) -> (&'static str, &'static str),
    ) -> Option<Div> {
        CONFIRM.get()?;
        entity_read()?;
        let controls = CONTROLS.get().unwrap();
        let builders = &controls.builders;
        let mut button = Button([0; 0x400]);
        let mut out = Div([0; 0x88]);
        let text = SharedString::new("\u{2003}");
        // SAFETY: prepared builders consume native button and div buffers.
        unsafe {
            #[cfg(not(target_arch = "aarch64"))]
            {
                let new: extern "C" fn(*mut u8, *const u8, usize, &SharedString) = transmute(builders.button_new);
                new(button.0.as_mut_ptr(), id.as_ptr(), id.len(), &text);
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                builders.button_new,
                button.0.as_mut_ptr(),
                [
                    id.as_ptr() as usize,
                    id.len(),
                    &text as *const SharedString as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            button.0[builders.button_variant] = 3;
            button.0[controls.button_scale] = 1;
            self.callback(
                button.0.as_mut_ptr().add(builders.button_click),
                [content as usize, name.as_ptr() as usize, name.len()],
                &INFO_CALLBACK,
            );
            let mut parent = parent();
            #[cfg(not(target_arch = "aarch64"))]
            {
                let child: extern "C" fn(*mut u8, *mut u8, *mut u8) = transmute(BASICS.get().unwrap().div_child_button);
                child(out.0.as_mut_ptr(), parent.0.as_mut_ptr(), button.0.as_mut_ptr());
            }
            #[cfg(target_arch = "aarch64")]
            arm64::call_sret(
                BASICS.get().unwrap().div_child_button,
                out.0.as_mut_ptr(),
                [
                    parent.0.as_mut_ptr() as usize,
                    button.0.as_mut_ptr() as usize,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            );
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::{Offset, Pins, Size};

    #[test]
    fn forgetting_modal_inputs_keeps_the_others() {
        let field = || Field {
            handle: [0; 0x20],
            text: String::new(),
            value: None,
            oversize_reported: false,
            placeholder: "",
        };
        let mut fields = FIELDS.lock().unwrap();
        fields.insert("modal\x1fnobody\x1fname\x1finput", field());
        fields.insert("settings nobody", field());
        drop(fields);
        forget_text_inputs("modal\x1f");
        let fields = FIELDS.lock().unwrap();
        assert!(!fields.contains_key("modal\x1fnobody\x1fname\x1finput"));
        assert!(fields.contains_key("settings nobody"));
    }

    fn locates(variable: &str) {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            return;
        };
        let m = modals(&image, super::super::locate::section_renderer(&image).unwrap()).unwrap();
        let entity = m.entity.clone().unwrap();
        let refused = |what: &str, refusal: String| -> ! { panic!("{variable}: {what}: {refusal}") };
        let mut pins = Pins::open(&image, "modal.functions");
        pins.pin("settings_offset", Offset(m.settings));
        pins.address("entity.read", entity.read);
        pins.address("entity.lookup", entity.lookup.function);
        pins.pin("entity.entities_offset", Offset(entity.lookup.entities));
        pins.pin("entity.workspace_offset", Offset(entity.workspace));
        pins.address("update", m.update);
        pins.address("api", m.api);
        pins.pin("confirm_offset", Offset(m.confirm));
        pins.address("builder", m.builder);
        pins.pin("body_offset", Offset(m.body));

        let (text, position) = prepare_tooltip(&image).unwrap_or_else(|refusal| refused("tooltip", refusal));
        pins.pin("tooltip.text_offset", Offset(text));
        pins.pin("tooltip.position_offset", Offset(position));

        let into_any = super::super::locate::basics(&image)
            .unwrap_or_else(|refusal| refused("basics", refusal))
            .into_any;
        let v = prepare_views(&image, m.api, into_any).unwrap_or_else(|refusal| refused("views", refusal));
        pins.pin("views.open_offset", Offset(v.open));
        pins.pin("views.close_offset", Offset(v.close));
        pins.address("views.upgrade", v.upgrade);
        pins.address("views.modal_new", v.modal_new);
        pins.address("views.modal_child", v.modal_child);
        pins.address("views.modal_any", v.modal_any);
        pins.pin("views.modal_size", Size(v.modal_size));
        pins.pin("views.on_close_offset", Offset(v.on_close));
        let size_offset = v
            .size_offset
            .unwrap_or_else(|| panic!("{variable}: views.size_offset not found"));
        pins.pin("views.size_offset", Offset(size_offset));

        match confirm_body(&image, &m).unwrap_or_else(|refusal| refused("confirm", refusal)) {
            Confirm::Records { cancel_drop, .. } => pins.address("confirm_body.cancel_drop", cancel_drop),
            Confirm::Labels { cancel, variant } => {
                pins.pin("confirm_body.cancel_offset", Offset(cancel));
                pins.pin("confirm_body.variant_offset", Offset(variant));
            }
        }

        let scope = prepare_scope(&image).unwrap_or_else(|refusal| refused("scope", refusal));
        pins.address("scope", scope);

        let a = prepare_avatars(&image).unwrap_or_else(|refusal| refused("avatars", refusal));
        pins.address("avatars.session", a.session);
        pins.address("avatars.url", a.url);
        pins.address("avatars.image", a.image);
        pins.address("avatars.image_flag", a.image_flag);
        pins.address("avatars.new", a.new);
        pins.address("avatars.source", a.source);
        pins.address("avatars.into_any", a.into_any);
        pins.pin("avatars.size_index_offset", Offset(a.size));

        let p = prepare_profile(&image, m.api).unwrap_or_else(|refusal| refused("profile", refusal));
        pins.pin("profile.slot_offset", Offset(p.slot));
        pins.address("profile.context", p.context);
        pins.pin("profile.flag_offset", Offset(p.flag));
        pins.address("profile.wrapper", p.wrapper);
        pins.address("profile.drop", profile_drop(&p).unwrap());

        let i = prepare_inputs(&image, entity.lookup).unwrap_or_else(|refusal| refused("inputs", refusal));
        pins.address("inputs.lookup", i.lookup.function);
        pins.address("inputs.field_new", i.field_new);
        pins.address("inputs.field_value", i.field_value);
        pins.address("inputs.input_new", i.input_new);
        pins.address("inputs.input_child", i.input_child);
        pins.pin("inputs.value_offset", Offset(i.value_at));
        pins.pin("inputs.field_size", Size(i.field_size));
        pins.pin(
            "inputs.input_size",
            Size(text_input_size(&image, i.input_child).unwrap()),
        );
    }

    #[test]
    fn an_info_records_body_has_no_cancel_and_the_neutral_style() {
        let mut body = [0x5a; 0x100];
        body[..8].copy_from_slice(&1u64.to_le_bytes());
        body[0xe8] = 2;
        info_records(&mut body);
        let mut expected = [0x5a; 0x100];
        expected[..8].fill(0);
        expected[0xe8] = 0;
        assert_eq!(body, expected);
    }

    #[test]
    fn hides_the_settings_button_without_an_entity_read() {
        fn content(_: &Gpui, _: &str) -> Div {
            Div([0; 0x88])
        }
        VIEWS.get_or_init(|| Views {
            open: 0,
            close: 0,
            upgrade: 0,
            unlock_shared_slow: None,
            modal_new: 0,
            modal_child: 0,
            modal_any: 0,
            modal_size: 0,
            on_close: 0,
            size_offset: None,
        });
        modals_without_an_entity_read();
        assert!(
            Gpui.modal_button(|| Div([0; 0x88]), "settings", "Plugin", content)
                .is_none()
        );
    }

    #[test]
    fn hides_the_info_button_without_an_entity_read() {
        fn content(_: &'static str) -> (&'static str, &'static str) {
            ("Plugin", "About.")
        }
        CONFIRM.get_or_init(|| Confirm::Records {
            cancel_drop: 0,
            payload_offset: 0,
        });
        modals_without_an_entity_read();
        assert!(Gpui.info_button(|| Div([0; 0x88]), "info", "Plugin", content).is_none());
    }

    fn modals_without_an_entity_read() {
        let modals = MODALS.get_or_init(|| Modals {
            settings: 0,
            entity: Err("no entity read".to_owned()),
            update: 0,
            api: 0,
            confirm: 0,
            builder: 0,
            wrapper: 0,
            body: 0,
        });
        assert_eq!(modals.entity, Err("no entity read".to_owned()));
    }

    const WINDOWS: [Register; 4] = [Register::RCX, Register::RDX, Register::R8, Register::R9];
    const SYSV: [Register; 4] = [Register::RDI, Register::RSI, Register::RDX, Register::RCX];
    const OTHER: &str = "an instruction other than a push, a stack reservation or spill, a register move, an id load or a lea from the app or the stack sits before the call";

    fn entities(bytes: &[u8], args: [Register; 4]) -> Result<(u64, usize), &'static str> {
        let read = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
        app_entities(read, args).map(|(call, entities)| (call.ip(), entities))
    }

    fn profile_wrapper(wrapper: &[u8], args: [Register; 4]) -> Result<usize, String> {
        let mut memory = vec![0xcc; 0x200];
        memory[..wrapper.len()].copy_from_slice(wrapper);
        let image = Image::new(memory.as_ptr() as usize, memory.len());
        profile_slot(&image, image.base + 0x180, image.base, args).map(|(_, slot)| slot)
    }

    #[test]
    fn a_windows_wrapper_loads_a_register_with_push_and_pop() {
        // ASM: call api, mov [rsp+0x20] rcx, mov [rsp+0x28] rdx, mov [rsp+0x30] r8, mov [rsp+0x38] r9, mov [rsp+0x40] rsi, push 3, pop r9, mov rax [rax+0x58], call rax.
        let wrapper = [
            0xe8, 0x7b, 0x01, 0, 0, 0x48, 0x89, 0x4c, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x28, 0x4c, 0x89, 0x44, 0x24,
            0x30, 0x4c, 0x89, 0x4c, 0x24, 0x38, 0x48, 0x89, 0x74, 0x24, 0x40, 0x6a, 0x03, 0x41, 0x59, 0x48, 0x8b, 0x40,
            0x58, 0xff, 0xd0,
        ];
        assert_eq!(profile_wrapper(&wrapper, WINDOWS), Ok(0x58));
    }

    #[test]
    fn a_windows_wrapper_passes_nothing_by_push() {
        // ASM: call api, mov [rsp+0x20] rcx, mov [rsp+0x28] rdx, mov [rsp+0x30] r8, mov [rsp+0x38] r9, mov [rsp+0x40] rsi, push rbx, mov rax [rax+0x58], call rax.
        let wrapper = [
            0xe8, 0x7b, 0x01, 0, 0, 0x48, 0x89, 0x4c, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x28, 0x4c, 0x89, 0x44, 0x24,
            0x30, 0x4c, 0x89, 0x4c, 0x24, 0x38, 0x48, 0x89, 0x74, 0x24, 0x40, 0x53, 0x48, 0x8b, 0x40, 0x58, 0xff, 0xd0,
        ];
        assert_eq!(profile_wrapper(&wrapper, WINDOWS), Ok(0x58));
    }

    #[test]
    fn a_sysv_wrapper_passes_the_last_arguments_by_push() {
        // ASM: call api, push rbx, push r12, push 5, mov rax [rax+0x58], call rax.
        let wrapper = [
            0xe8, 0x7b, 0x01, 0, 0, 0x53, 0x41, 0x54, 0x6a, 0x05, 0x48, 0x8b, 0x40, 0x58, 0xff, 0xd0,
        ];
        assert_eq!(profile_wrapper(&wrapper, SYSV), Ok(0x58));
    }

    #[test]
    fn a_sysv_push_popped_into_a_register_is_not_an_argument() {
        // ASM: call api, push rbx, push r12, push 5, push 1, pop rdx, mov rax [rax+0x58], call rax.
        let wrapper = [
            0xe8, 0x7b, 0x01, 0, 0, 0x53, 0x41, 0x54, 0x6a, 0x05, 0x6a, 0x01, 0x5a, 0x48, 0x8b, 0x40, 0x58, 0xff, 0xd0,
        ];
        assert_eq!(profile_wrapper(&wrapper, SYSV), Ok(0x58));
    }

    #[test]
    fn reads_the_entity_map_offset_from_the_real_entity_read() {
        // ASM: push rsi, push rdi, sub rsp 0x48, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89,
            0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Ok((0x1013, 0x28)));
    }

    #[test]
    fn reads_another_entity_map_offset() {
        // ASM: push rsi, push rdi, sub rsp 0x48, lea rax [rdx+0x30], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x56, 0x57, 0x48, 0x83, 0xec, 0x48, 0x48, 0x8d, 0x42, 0x30, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89,
            0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Ok((0x1013, 0x30)));
    }

    #[test]
    fn reads_the_ids_before_the_lea() {
        // ASM: mov eax [rcx], mov r8d [rcx+4], lea rcx [rdx+0x28], mov edx eax, call.
        let read = [
            0x8b, 0x01, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x8d, 0x4a, 0x28, 0x89, 0xc2, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Ok((0x100c, 0x28)));
    }

    #[test]
    fn reads_the_sysv_entity_read() {
        // ASM: mov eax [rdi], mov edx [rdi+4], lea rdi [rsi+0x28], mov esi eax, call.
        let read = [
            0x8b, 0x07, 0x8b, 0x57, 0x04, 0x48, 0x8d, 0x7e, 0x28, 0x89, 0xc6, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, SYSV), Ok((0x100b, 0x28)));
    }

    #[test]
    fn reads_the_sysv_entity_read_through_a_got_slot() {
        // ASM: mov eax [rdi], mov edx [rdi+4], lea rdi [rsi+0x28], mov esi eax, call [rip+0].
        let read = [
            0x8b, 0x07, 0x8b, 0x57, 0x04, 0x48, 0x8d, 0x7e, 0x28, 0x89, 0xc6, 0xff, 0x15, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, SYSV), Ok((0x100b, 0x28)));
    }

    #[test]
    fn names_a_sysv_lookup_through_a_slot_holding_zero() {
        // ASM: mov eax [rdi], mov edx [rdi+4], lea rdi [rsi+0x28], mov esi eax, call [rip+0x1f].
        let mut memory = [0u8; 0x40];
        memory[..0x11].copy_from_slice(&[
            0x8b, 0x07, 0x8b, 0x57, 0x04, 0x48, 0x8d, 0x7e, 0x28, 0x89, 0xc6, 0xff, 0x15, 0x1f, 0, 0, 0,
        ]);
        let image = Image::new(memory.as_ptr() as usize, memory.len());
        let read = Decoder::with_ip(64, &memory, image.base as u64, DecoderOptions::NONE);
        let (call, _) = app_entities(read, SYSV).unwrap();
        assert_eq!(
            lookup_function(&image, image.base, &call),
            Err(format!(
                "entity read {:#x}: the lookup call at {:#x} goes through an unresolved slot",
                image.base,
                image.base + 0xb
            ))
        );
    }

    #[test]
    fn reads_the_ids_through_temporaries() {
        // ASM: lea r8 [rdx+0x28], mov edx [rcx], mov eax [rcx+4], mov rcx r8, mov r8d eax, call.
        let read = [
            0x4c, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x8b, 0x41, 0x04, 0x4c, 0x89, 0xc1, 0x41, 0x89, 0xc0, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Ok((0x100f, 0x28)));
    }

    #[test]
    fn refuses_a_call_without_the_ids() {
        // ASM: lea rcx [rdx+0x28], call.
        let read = [0x48, 0x8d, 0x4a, 0x28, 0xe8, 0, 0, 0, 0];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the second argument is not the entity's low id word")
        );
    }

    #[test]
    fn refuses_swapped_id_words() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx+4], mov r8d [rcx], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x51, 0x04, 0x44, 0x8b, 0x01, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the second argument is not the entity's low id word")
        );
    }

    #[test]
    fn refuses_an_id_read_from_the_map() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov rcx rax, mov r8d [rcx+4], call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x48, 0x89, 0xc1, 0x44, 0x8b, 0x41, 0x04, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call reads from somewhere other than the entity")
        );
    }

    #[test]
    fn refuses_an_entity_field_past_the_id() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+8], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x08, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call reads an entity field other than the id words")
        );
    }

    #[test]
    fn refuses_a_64_bit_id_load() {
        // ASM: lea rax [rdx+0x28], mov rdx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x48, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call is not a 32-bit read")
        );
    }

    #[test]
    fn refuses_a_high_id_overwritten_by_the_map() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, mov r8 rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x49, 0x89, 0xc0, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the third argument is not the entity's high id word")
        );
    }

    #[test]
    fn refuses_a_map_left_outside_the_first_argument() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the first argument is not the app plus an offset")
        );
    }

    #[test]
    fn refuses_a_map_truncated_to_32_bits() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov ecx eax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the first argument is not the app plus an offset")
        );
    }

    #[test]
    fn refuses_a_lea_from_the_entity() {
        // ASM: lea rax [rcx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x41, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a lea before the call reads from somewhere other than the app or the stack")
        );
    }

    #[test]
    fn refuses_a_far_entity_map() {
        // ASM: lea rax [rdx+0x1000], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x82, 0x00, 0x10, 0x00, 0x00, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the entity map offset is not below the map limit")
        );
    }

    #[test]
    fn refuses_a_call_through_a_slot() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call [rip].
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xff, 0x15, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the first call is not a direct near call")
        );
    }

    #[test]
    fn refuses_a_read_without_a_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1,
        ];
        assert_eq!(entities(&read, WINDOWS), Err("no call before the function ends"));
    }

    #[test]
    fn refuses_a_16_bit_move() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, mov cx ax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x66, 0x89, 0xc1, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a register move before the call is narrower than 32 bits")
        );
    }

    #[test]
    fn refuses_a_window_past_the_function_end() {
        // ASM: ret, int3, int3, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0xc3, 0xcc, 0xcc, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_cwd_before_the_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, cwd, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x66, 0x99, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_rdtsc_before_the_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, rdtsc, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x0f, 0x31, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_rep_movsb_before_the_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, rep movsb, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xf3, 0xa4, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_xadd_before_the_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, xadd eax edx, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x0f, 0xc1, 0xd0, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_mul_before_the_call() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, mul rsi, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0x48, 0xf7, 0xe6, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_an_immediate_low_id() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, mov edx 1, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xba, 0x01, 0, 0, 0, 0xe8, 0,
            0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_move_into_the_stack_pointer() {
        // ASM: mov rsp rdx, sub rsp 8, mov rax rsp, mov edx [rcx], mov r8d [rcx+4], lea rcx [rax+0x30], call.
        let read = [
            0x48, 0x89, 0xd4, 0x48, 0x83, 0xec, 0x08, 0x48, 0x89, 0xe0, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x8d,
            0x48, 0x30, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("the stack pointer is written other than by a push or a stack reservation")
        );
    }

    #[test]
    fn refuses_a_write_to_the_fourth_windows_argument() {
        // ASM: lea rax [rdx+0x28], mov r9 rdx, mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x49, 0x89, 0xd1, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("an argument register past the third is written before the call")
        );
    }

    #[test]
    fn refuses_a_write_to_the_fourth_sysv_argument() {
        // ASM: lea rax [rsi+0x28], mov rcx rsi, mov esi [rdi], mov edx [rdi+4], mov rdi rax, call.
        let read = [
            0x48, 0x8d, 0x46, 0x28, 0x48, 0x89, 0xf1, 0x8b, 0x37, 0x8b, 0x57, 0x04, 0x48, 0x89, 0xc7, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, SYSV),
            Err("an argument register past the third is written before the call")
        );
    }

    #[test]
    fn reads_past_a_frame_setup_and_a_spill() {
        // ASM: endbr64, push rbp, sub rsp 0x30, lea rbp [rsp+0x30], mov [rsp+8] rbx, lea rax [rdx+0x28],
        // ASM: mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0xf3, 0x0f, 0x1e, 0xfa, 0x55, 0x48, 0x83, 0xec, 0x30, 0x48, 0x8d, 0x6c, 0x24, 0x30, 0x48, 0x89, 0x5c, 0x24,
            0x08, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Ok((0x1020, 0x28)));
    }

    #[test]
    fn refuses_a_spill_off_the_stack() {
        // ASM: mov [rcx+8] rbx, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x89, 0x59, 0x08, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8,
            0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_spill_through_an_index() {
        // ASM: mov [rsp+rbx+8] rbx, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x89, 0x5c, 0x1c, 0x08, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1,
            0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_spill_through_a_segment() {
        // ASM: mov gs:[rsp+8] rbx, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x65, 0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89,
            0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_32_bit_spill() {
        // ASM: mov [rsp+8] ebx, lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x89, 0x5c, 0x24, 0x08, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8,
            0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_sub_from_the_map() {
        // ASM: lea rax [rdx+0x28], sub rax 8, mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x48, 0x83, 0xe8, 0x08, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8,
            0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_an_8_bit_id_load() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov dl [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x8a, 0x51, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0,
            0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call is not a 32-bit read")
        );
    }

    #[test]
    fn refuses_an_id_load_through_an_index() {
        // ASM: lea rax [rdx+0x28], mov edx [rcx+rbx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x8b, 0x14, 0x19, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call reads from somewhere other than the entity")
        );
    }

    #[test]
    fn refuses_an_id_load_through_a_segment() {
        // ASM: lea rax [rdx+0x28], mov edx gs:[rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x65, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call reads from somewhere other than the entity")
        );
    }

    #[test]
    fn refuses_an_id_load_through_a_32_bit_base() {
        // ASM: lea rax [rdx+0x28], mov edx [ecx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x42, 0x28, 0x67, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a load before the call reads from somewhere other than the entity")
        );
    }

    #[test]
    fn refuses_a_32_bit_lea() {
        // ASM: lea eax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(entities(&read, WINDOWS), Err(OTHER));
    }

    #[test]
    fn refuses_a_lea_through_an_index() {
        // ASM: lea rax [rdx+rbx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x48, 0x8d, 0x44, 0x1a, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a lea before the call reads from somewhere other than the app or the stack")
        );
    }

    #[test]
    fn refuses_a_lea_through_a_32_bit_base() {
        // ASM: lea rax [edx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call.
        let read = [
            0x67, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0, 0, 0,
        ];
        assert_eq!(
            entities(&read, WINDOWS),
            Err("a lea before the call reads from somewhere other than the app or the stack")
        );
    }

    #[test]
    fn reads_a_lookup_call_past_0x20_bytes_into_the_function() {
        let mut memory = vec![0u8; 0x3000];
        let mut put = |at: usize, bytes: &[u8]| memory[at..at + bytes.len()].copy_from_slice(bytes);
        put(0x3c, &0x80u32.to_le_bytes());
        put(0x80, b"PE\0\0");
        put(0x9c, &0x1000u32.to_le_bytes());
        put(0xac, &0x1000u32.to_le_bytes());
        put(0x120, &0x2000u32.to_le_bytes());
        put(0x124, &12u32.to_le_bytes());
        put(0x2000, &[0x1000u32, 0x1040, 0x2100].map(u32::to_le_bytes).concat());
        // ASM: push rbx, push rbp, push rsi, push rdi, push r12, push r13, push r14, push r15, sub rsp 0x1000,
        // ASM: lea rax [rdx+0x28], mov edx [rcx], mov r8d [rcx+4], mov rcx rax, call +0.
        put(
            0x1000,
            &[
                0x53, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x48, 0x81, 0xec, 0x00, 0x10,
                0x00, 0x00, 0x48, 0x8d, 0x42, 0x28, 0x8b, 0x11, 0x44, 0x8b, 0x41, 0x04, 0x48, 0x89, 0xc1, 0xe8, 0, 0,
                0, 0,
            ],
        );
        let image = Image::loaded(memory.as_ptr() as usize, memory.len());
        assert_eq!(
            entity_lookup(&image, image.base + 0x1000, WINDOWS),
            Ok(EntityLookup {
                function: image.base + 0x1025,
                entities: 0x28
            })
        );
    }

    #[test]
    fn locates_modal_functions() {
        locates("KITTYCORD_TEST_PE");
    }

    #[test]
    fn locates_linux_modal_functions() {
        locates("KITTYCORD_TEST_ELF");
    }

    #[test]
    fn locates_macos_modal_functions() {
        locates("KITTYCORD_TEST_MACHO");
    }

    #[test]
    fn locates_the_multiline_text_area() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let refused = |what: &str, refusal: String| -> ! { panic!("{variable}: {what}: {refusal}") };
            let m = modals(&image, super::super::locate::section_renderer(&image).unwrap()).unwrap();
            let inputs =
                prepare_inputs(&image, m.entity.unwrap().lookup).unwrap_or_else(|refusal| refused("inputs", refusal));
            let [area_new, area_child] =
                prepare_text_area(&image, &inputs).unwrap_or_else(|refusal| refused("text area", refusal));
            let mut pins = Pins::open(&image, "modal.text_area");
            pins.address("new", area_new);
            pins.address("child", area_child);
            pins.pin("size", Size(text_input_size(&image, area_child).unwrap()));
        }
    }

    #[test]
    fn names_a_hosted_type_under_any_crate() {
        let mut memory = vec![0u8; 0x300];
        memory[0x200..0x222].copy_from_slice(b"Inputleyline::hosted::modal::Modal");
        let image = Image::new(memory.as_ptr() as usize, memory.len());
        let starts: Vec<usize> = (0x200..0x20c).map(|at| image.base + at).collect();
        assert_eq!(hosted_type(&image, "modal::Modal"), Ok(starts));
    }

    #[test]
    fn a_missing_hosted_type_has_its_own_reason() {
        let mut memory = vec![0u8; 0x300];
        memory[0x200..0x21f].copy_from_slice(b"leyline::hosted::text::TextView");
        let image = Image::new(memory.as_ptr() as usize, memory.len());
        assert_eq!(
            hosted_type(&image, "modal::Modal"),
            Err("hosted type modal::Modal not found".to_owned())
        );
    }

    #[test]
    fn names_the_referenced_hosted_types_of_the_real_image() {
        let Some((_memory, image)) = crate::utils::image::testing::load("KITTYCORD_TEST_PE") else {
            return;
        };
        let mut pins = Pins::open(&image, "modal.hosted_types");
        for (name, path) in [("modal", "modal::Modal"), ("text_input", "text_input::TextInput")] {
            let found: Vec<usize> = hosted_type(&image, path)
                .unwrap()
                .into_iter()
                .map(|at| at - image.base)
                .collect();
            let refs: Vec<usize> = found
                .into_iter()
                .filter(|&at| !image.lea_refs(image.base + at).is_empty())
                .collect();
            assert!(!refs.is_empty(), "{path}");
            pins.addresses(name, refs.into_iter().map(|at| image.base + at));
        }
    }

    #[test]
    fn locates_the_placeholder_setter() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF", "KITTYCORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let m = modals(&image, super::super::locate::section_renderer(&image).unwrap()).unwrap();
            let inputs = prepare_inputs(&image, m.entity.unwrap().lookup).unwrap();
            let setter = prepare_placeholder(&image, &inputs).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            Pins::open(&image, "modal.placeholder").address("setter", setter);
        }
    }
}
