//! Element rules ([`phoenix_themes::elements`]) applied to Discord's elements
//! as each is laid out or painted.
//!
//! What the rules need is located in `install`, as Discord starts, and a
//! function is hooked only while the rules in effect need it: the UI thread's
//! theme flush puts each hook in or takes it out. A hook whose rules went out
//! of effect before it did passes its call straight on.
//!
//! `mana_theme` publishes the active theme's rules here with its tokens, from
//! whatever thread applied the theme, and the font files they bring are read
//! off its lock. The UI thread's theme flush puts the newest in effect for
//! Discord's mode and hands the fonts to GPUI. Layout and painting run on that
//! thread too, so the hooks read the rules in effect without a lock. The
//! fonts need no hook and are handed over on every platform.
//!
//! If anything of element rules fails, a locator, a hook or a panic inside
//! one, they are off for the rest of the run: every hook passes its calls on,
//! and the theme's tokens and the rest of Sunbird carry on.

/// A [`Hook`] whose detour hands its [`Call`] to `$run`.
#[cfg(not(all(windows, target_arch = "x86_64")))]
macro_rules! hook {
   ($what:literal, $run:expr) => {{
      unsafe extern "C-unwind" fn detour(
         x0: usize,
         x1: usize,
         x2: usize,
         x3: usize,
         x4: usize,
         x5: usize,
         x6: usize,
         x7: usize,
         d0: f64,
         d1: f64,
         d2: f64,
         d3: f64,
         d4: f64,
         d5: f64,
         d6: f64,
         d7: f64,
      ) -> usize {
         let call = $crate::elements::Call {
            x: [x0, x1, x2, x3, x4, x5, x6, x7],
            d: [d0, d1, d2, d3, d4, d5, d6, d7],
         };
         // SAFETY: Discord's own call of the hooked function.
         unsafe { $run(call) }
      }
      $crate::elements::Hook {
         what: $what,
         detour,
         original: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
         inline: std::sync::Mutex::new(None),
      }
   }};
}

/// A [`Hook`] whose detour hands its [`Call`] to `$run`, through
/// [`win64::enter`].
#[cfg(all(windows, target_arch = "x86_64"))]
macro_rules! hook {
   ($what:literal, $run:expr) => {{
      unsafe extern "C-unwind" fn run(call: &$crate::elements::Call) -> usize {
         // SAFETY: Discord's own call of the hooked function.
         unsafe { $run(*call) }
      }
      #[unsafe(naked)]
      unsafe extern "C" fn detour() {
         core::arch::naked_asm!(
            "lea rax, [rip + {run}]",
            "jmp {enter}",
            run = sym run,
            enter = sym $crate::elements::win64::enter,
         );
      }
      $crate::elements::Hook {
         what: $what,
         detour,
         original: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
         inline: std::sync::Mutex::new(None),
      }
   }};
}

mod layout;
mod paint;
mod path;
#[cfg(all(windows, target_arch = "x86_64"))]
mod win64;

use std::{
   cell::RefCell,
   collections::BTreeMap,
   ffi::c_void,
   fs,
   ops::Deref,
   panic::{
      self,
      AssertUnwindSafe,
   },
   path::Path,
   ptr::NonNull,
   rc::Rc,
   sync::{
      Arc,
      Mutex,
      Once,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         AtomicPtr,
         Ordering,
      },
   },
   time::Duration,
};

use phoenix_hook::{
   Hook as _,
   Inline,
   image::Image,
};
use phoenix_sigs::{
   index::Isa,
   locate::{
      elements::{
         ElementLayout,
         ElementStyles,
         NodeLayout,
      },
      elements_target,
      gpui_layout::GpuiLayout,
      paint::Paints,
      svg::SvgLayout,
   },
};
use phoenix_themes::{
   Color,
   ThemeMode,
   elements::{
      Elements,
      Face,
      Sheet,
      Src,
      props::{
         Len,
         Prop,
      },
      selector::Target,
   },
};

use crate::{
   gpui_font::Handed,
   mana_theme::color_to_hsla,
   notices,
};

/// What the hooks need from the binary, found in `install`.
struct Found {
   layout: ElementLayout,
   styles: ElementStyles,
   gpui:   &'static GpuiLayout,
   paints: Paints,
   nodes:  NodeLayout,
   svg:    SvgLayout,
   names:  path::Names,
}

impl Found {
   /// The ID stack of `window`, unless it is null.
   ///
   /// # Safety
   /// `window` is null or the live `Window` Discord is laying out or painting
   /// in.
   unsafe fn stack(&self, window: usize) -> Option<path::Stack<'_>> {
      // SAFETY: forwarded from the caller.
      (window != 0).then(|| unsafe {
         path::Stack::of(window as *const u8, &self.layout.id_stack, &self.names)
      })?
   }
}

static FOUND: OnceLock<Found> = OnceLock::new();
/// Why element rules are off for this run.
static OFF: Mutex<Option<String>> = Mutex::new(None);
/// Whether the debug shell is recording the IDs of the containers Discord
/// lays out.
static RECORDING: AtomicBool = AtomicBool::new(false);
/// The ID paths recorded, root first, with how many times each was laid out.
static SEEN: Mutex<BTreeMap<Vec<String>, u64>> = Mutex::new(BTreeMap::new());
/// How many paths a recording keeps: some IDs carry a number, such as a
/// message's.
const MOST_SEEN: usize = 4096;
/// The ID path the debug shell paints over, while one is set.
static LIT: Mutex<Option<Vec<String>>> = Mutex::new(None);
/// Whether `LIT` holds a path, so a layout checks it without the lock.
static LIGHTING: AtomicBool = AtomicBool::new(false);
/// A highlight changed since the last flush, which then redraws.
static LIT_CHANGED: AtomicBool = AtomicBool::new(false);
static PUBLISHED: Mutex<Published> = Mutex::new(Published {
   read:     None,
   elements: None,
   fonts:    Vec::new(),
   new:      false,
});

/// The newest rules `apply` was given, and the font files they bring.
struct Published {
   /// As read, problems and all, though it holds no rule.
   read:     Option<Arc<Elements>>,
   elements: Option<Arc<Elements>>,
   /// Empty until the files are read.
   fonts:    Fonts,
   /// Not yet taken by a flush.
   new:      bool,
}

/// Each `url()` of the faces whose file was read, with the families in it.
type Fonts = Vec<(String, Vec<String>)>;

thread_local! {
   /// The rules in effect, on the UI thread.
   static IN_EFFECT: RefCell<Option<Rc<InEffect>>> = const { RefCell::new(None) };
   static FLUSHED: RefCell<Flushed> = RefCell::default();
}

/// What a recording has seen, for the debug shell's `/themes/elements`.
#[derive(serde::Serialize)]
pub struct Recorded {
   /// Whether this build's containers can be hooked, as element rules need.
   pub supported: bool,
   pub recording: bool,
   /// The ID path painted over, if any.
   pub lit:       Option<Vec<String>>,
   /// The ID of each container laid out with one, most often first.
   pub elements:  Vec<SeenId>,
}

#[derive(serde::Serialize)]
pub struct SeenId {
   pub id:    String,
   /// The IDs from the window's root down to it, its own last.
   pub path:  Vec<String>,
   /// How many times it was laid out while recording.
   pub count: u64,
}

/// Starts or stops recording the IDs of the containers Discord lays out,
/// forgetting what was recorded on `reset`. The hook goes in or out at the
/// next flush.
pub fn record(on: bool, reset: bool) -> Recorded {
   if reset {
      SEEN.lock().unwrap_or_else(PoisonError::into_inner).clear();
   }
   RECORDING.store(on, Ordering::Release);
   crate::mana_theme::request_apply();
   recorded()
}

/// Paints over each container laid out at the ID path `lit`, root first, or
/// stops with none.
pub fn light(lit: Option<Vec<String>>) -> Recorded {
   let lit = lit.filter(|path| !path.is_empty());
   LIGHTING.store(lit.is_some(), Ordering::Release);
   *LIT.lock().unwrap_or_else(PoisonError::into_inner) = lit;
   LIT_CHANGED.store(true, Ordering::Release);
   crate::mana_theme::request_apply();
   recorded()
}

/// What the recording has seen so far.
pub fn recorded() -> Recorded {
   let mut elements = SEEN
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .map(|(path, &count)| {
         SeenId {
            id: path.last().cloned().unwrap_or_default(),
            path: path.clone(),
            count,
         }
      })
      .collect::<Vec<_>>();
   elements.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.path.cmp(&b.path)));
   Recorded {
      supported: FOUND.get().is_some() && OFF.lock().unwrap_or_else(PoisonError::into_inner).is_none(),
      recording: RECORDING.load(Ordering::Acquire),
      lit: LIT.lock().unwrap_or_else(PoisonError::into_inner).clone(),
      elements,
   }
}

/// Whether the debug shell records or paints containers, which needs the
/// layout hook.
fn inspecting() -> bool {
   (RECORDING.load(Ordering::Acquire) || LIGHTING.load(Ordering::Acquire))
      && OFF.lock().unwrap_or_else(PoisonError::into_inner).is_none()
}

/// Counts one layout of a container at `path`, its own ID last, while
/// recording. Whether `path` is the one painted over.
fn seen(path: &[&[u8]]) -> bool {
   let lit = LIGHTING.load(Ordering::Acquire)
      && LIT
         .lock()
         .unwrap_or_else(PoisonError::into_inner)
         .as_ref()
         .is_some_and(|lit| {
            lit.len() == path.len()
               && lit
                  .iter()
                  .zip(path)
                  .all(|(lit, name)| lit.as_bytes() == *name)
         });
   if RECORDING.load(Ordering::Acquire) {
      let path = path
         .iter()
         .map(|name| String::from_utf8_lossy(name).into_owned())
         .collect::<Vec<_>>();
      let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
      if let Some(count) = seen.get_mut(&path) {
         *count += 1;
      } else if seen.len() < MOST_SEEN {
         seen.insert(path, 1);
      }
   }
   lit
}

/// Locates what element rules hook where they run, and says nothing elsewhere
/// until a theme brings them.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   if !elements_target(Isa::HOST, image.format) {
      *OFF.lock().unwrap_or_else(PoisonError::into_inner) =
         Some("element rules need macOS on Apple silicon or x86-64 Linux or Windows".to_owned());
      return;
   }
   let found = (|| {
      let layout = crate::located::ELEMENT_LAYOUT.get(ix)?;
      Ok::<_, String>(Found {
         layout,
         styles: crate::located::ELEMENT_STYLES.get(ix)?,
         gpui:   crate::gpui::layout().ok_or("GPUI layouts did not decode")?,
         paints: crate::located::ELEMENT_PAINTS.get(ix)?,
         nodes: crate::located::ELEMENT_NODES.get(ix)?,
         svg: crate::located::ELEMENT_SVG.get(ix)?,
         names: path::Names::new(layout.names, image),
      })
   })();
   let found = found.and_then(|found| {
      let outside = found.targets().into_iter().find(|&target| !image.is_code(target));
      outside.map_or(Ok(found), |target| Err(format!("{target:#x} is not in Discord's code")))
   });
   match found {
      Ok(found) => {
         let _ = FOUND.set(found);
      },
      Err(err) => off(err),
   }
}

impl Found {
   /// Where each of [`hooks`] goes.
   const fn targets(&self) -> [usize; 7] {
      [
         self.layout.div_layout,
         self.nodes.request,
         self.svg.layout,
         self.paints.glyph,
         self.paints.image,
         self.paints.svg,
         self.paints.quad,
      ]
   }
}

/// Every hook, in the order of [`Found::targets`], and whether `sheet` needs
/// it.
fn hooks(sheet: Option<&Sheet>) -> [(&'static Hook, bool); 7] {
   let ending = |target| sheet.is_some_and(|sheet| sheet.index.any_ending_in(target));
   let [glyph, picture, svg, quad] = &paint::HOOKS;
   [
      (&layout::DIV, sheet.is_some_and(lays_out) || inspecting()),
      // The request also reads the rem size, which painted `px` follow.
      (&layout::NODE, ending(Target::Node) || sheet.is_some_and(paints_px)),
      (&layout::SVG, ending(Target::Svg)),
      (glyph, ending(Target::Text)),
      (picture, ending(Target::Image)),
      (svg, ending(Target::Icon)),
      (quad, ending(Target::Box)),
   ]
}

/// Puts in the hooks `sheet` needs and takes out the others. On the UI thread
/// at the flush only. If one does not go in, element rules go off and every
/// hook comes out.
fn sync(sheet: Option<&Sheet>) {
   let Some(found) = FOUND.get() else {
      return;
   };
   let mut changed = Vec::new();
   for ((hook, wanted), target) in hooks(sheet).into_iter().zip(found.targets()) {
      match hook.set(target, wanted) {
         Ok(false) => {},
         Ok(true) => {
            let way = if wanted { "in" } else { "out" };
            changed.push(format!("{} {target:#x} {way}", hook.what));
         },
         Err(err) if wanted => {
            off(format!("{} did not hook: {err}", hook.what));
            return sync(None);
         },
         Err(err) => log::warn!("element rules: {} did not come out: {err}", hook.what),
      }
   }
   if !changed.is_empty() {
      log::info!("element rules: hooks {}", changed.join(", "));
   }
}

/// Whether a part `sheet` paints has a `px` length, which follows the rem size
/// only the layout request reads.
fn paints_px(sheet: &Sheet) -> bool {
   sheet.rules.iter().any(|rule| {
      matches!(rule.target(), Target::Box | Target::Icon | Target::Image)
         && rule.props.iter().any(|prop| matches!(prop, Prop::Edge(_, _, Len::Px(_))))
   })
}

/// Switches element rules off for the rest of the run, at once on the UI
/// thread and everywhere at the next flush.
fn off(why: String) {
   let mut off = OFF.lock().unwrap_or_else(PoisonError::into_inner);
   if off.is_some() {
      return;
   }
   log::warn!("element rules: off for this run: {why}");
   *off = Some(why);
   drop(off);
   let _ = IN_EFFECT.try_with(RefCell::take);
   crate::mana_theme::request_apply();
}

/// Tells the user once that the theme's element rules are not applied.
fn tell(why: &str) {
   static TOLD: Once = Once::new();
   TOLD.call_once(|| {
      let body = format!("{why}. The theme's colors still apply.");
      let _ = std::thread::Builder::new().spawn(move || {
         let notice = notices::Notice::plain("Kittycord", "Element rules are off", Some(&body));
         notices::show_when_ready(notice, Duration::from_secs(30));
      });
   });
}

/// Runs a hook's own work, and switches element rules off if it panics.
fn guard(what: &str, work: impl FnOnce()) {
   if panic::catch_unwind(AssertUnwindSafe(work)).is_err() {
      off(format!("a panic while {what}"));
   }
}

/// Publishes `elements`, the rules of the active theme `file`, for the next
/// flush, and reports what reading them left out, rules or none. Their font
/// files are read on a thread of their own, since `apply` runs under the
/// theme's lock, and published when they are.
pub fn apply(elements: Option<&Arc<Elements>>, file: &str, home: Option<&Path>) {
   let mut published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
   if published.read.as_ref() == elements {
      return;
   }
   published.read = elements.cloned();
   for problem in elements.iter().flat_map(|elements| &elements.problems) {
      let from = if problem.text == 0 { file } else { "quick CSS" };
      log::warn!("element rules: {from}: {problem}");
   }
   let elements = elements.filter(|elements| !elements.is_empty());
   if published.elements.as_ref() == elements {
      return;
   }
   published.elements = elements.cloned();
   published.fonts = Vec::new();
   published.new = true;
   drop(published);
   let Some(elements) = elements.filter(|elements| {
      elements
         .faces
         .iter()
         .any(|face| matches!(face.src, Src::Url(_)))
   }) else {
      return;
   };
   let (elements, file, home) = (
      Arc::clone(elements),
      file.to_owned(),
      home.map(Path::to_owned),
   );
   let read = move || {
      let fonts = fonts(&elements.faces, &file, home.as_deref());
      let mut published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
      if published
         .elements
         .as_ref()
         .is_some_and(|now| Arc::ptr_eq(now, &elements))
      {
         published.fonts = fonts;
         published.new = true;
         drop(published);
         crate::mana_theme::request_apply();
      }
   };
   // A test reads them at once, under no lock of the UI's.
   if cfg!(test) {
      read();
   } else if let Err(err) = std::thread::Builder::new()
      .name("sunbird-fonts".into())
      .spawn(read)
   {
      log::warn!("element rules: no thread to read a theme's fonts: {err}");
   }
}

/// Reads the font files of `faces`, those inside the themes folder. None is
/// taken back: Discord keeps the fonts it looked up, and may look for their
/// family again.
fn fonts(faces: &[Face], file: &str, home: Option<&Path>) -> Fonts {
   let themes = home.map(|home| home.join("themes"));
   let contained = |url: &str| {
      let themes = themes.as_deref()?;
      let path = fs::canonicalize(themes.join(url)).ok()?;
      path.starts_with(fs::canonicalize(themes).ok()?).then_some(path)
   };
   let families = |url: &str| {
      let path = contained(url).ok_or_else(|| format!("no font file {url} in the themes folder"))?;
      crate::gpui_font::load(&path)
   };
   faces
      .iter()
      .filter_map(|face| {
         let Src::Url(url) = &face.src else {
            return None;
         };
         families(url)
            .inspect_err(|err| log::warn!("element rules: {file}: line {}: {err}", face.line))
            .ok()
            .map(|families| (url.clone(), families))
      })
      .collect()
}

/// Puts the newest published rules in effect for Discord's `mode`: whether
/// Discord has to draw everything again. On the UI thread only.
pub fn flush(mode: ThemeMode) -> bool {
   FLUSHED.try_with(|flushed| flushed.borrow_mut().flush(mode)).unwrap_or(false)
}

/// What the flush keeps from one to the next.
#[derive(Default)]
struct Flushed {
   elements:   Option<Arc<Elements>>,
   fonts:      Fonts,
   /// What the last flush put in effect, which `off` may have taken since.
   showing:    Option<(Arc<Elements>, ThemeMode)>,
   generation: u64,
   /// Whether the hooks went in for the debug shell.
   recording:  bool,
}

impl Flushed {
   fn flush(&mut self, mode: ThemeMode) -> bool {
      let taken = {
         let mut published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
         std::mem::take(&mut published.new)
            .then(|| (published.elements.clone(), published.fonts.clone()))
      };
      let taken = taken.is_some_and(|(elements, fonts)| {
         (self.elements, self.fonts) = (elements, fonts);
         self.fonts(self.elements.as_deref())
      });
      let handed = match crate::gpui_font::add_loaded() {
         Handed::Taken => true,
         Handed::Later => {
            crate::mana_theme::request_apply();
            false
         },
         Handed::Nothing => false,
      };
      let fonts = taken || handed;
      let why = OFF.lock().unwrap_or_else(PoisonError::into_inner).clone();
      if let (Some(why), Some(elements)) = (&why, &self.elements)
         && !(elements.dark.rules.is_empty() && elements.light.rules.is_empty())
      {
         tell(why);
      }
      let showing = self.elements.clone().filter(|_| why.is_none());
      let same = match (&self.showing, &showing) {
         (Some((before, was)), Some(now)) => Arc::ptr_eq(before, now) && *was == mode,
         (None, None) => true,
         _ => false,
      };
      let recording = inspecting();
      let lit = LIT_CHANGED.swap(false, Ordering::AcqRel);
      if same {
         if recording != self.recording {
            self.recording = recording;
            sync(sheet(|_| true).as_deref().map(Deref::deref));
         }
         return fonts || lit;
      }
      self.recording = recording;
      self.generation += 1;
      let generation = self.generation;
      let repaint = fonts || self.showing.is_some() || showing.is_some();
      self.showing = showing.clone().map(|elements| (elements, mode));
      IN_EFFECT.set(showing.map(|elements| {
         Rc::new(InEffect {
            elements,
            mode,
            generation,
         })
      }));
      // Cloned, since a hook that does not go in takes it.
      let now = sheet(|_| true);
      sync(now.as_deref().map(Deref::deref));
      repaint
   }

   /// Makes Discord's families stand for those the faces of `elements` name: a
   /// `local()` family, or the one family in a `url()`'s file. A `url()` face
   /// named for its file's own family only registers it. A `local()` face
   /// naming a family the theme brings in files, none of which was read, is
   /// left out unless that family is installed, as CSS leaves out a `local()`
   /// font that is not there. Without `elements`, Discord's families are their
   /// own. Whether that changed a family.
   fn fonts(&self, elements: Option<&Elements>) -> bool {
      let Some(elements) = elements else {
         return crate::gpui_font::set_theme([]).0;
      };
      let in_file = |url: &str| {
         self.fonts.iter().find(|(known, _)| known == url).map(|(_, families)| families)
      };
      let installed = std::cell::OnceCell::new();
      let missing = |family: &str| {
         let mut urls = elements
            .faces
            .iter()
            .filter_map(|face| {
               match &face.src {
                  Src::Url(url) if face.family.eq_ignore_ascii_case(family) => Some(url),
                  Src::Url(_) | Src::Local(_) => None,
               }
            })
            .peekable();
         urls.peek().is_some()
            && urls.all(|url| in_file(url).is_none())
            && !installed
               .get_or_init(crate::gpui_font::families)
               .iter()
               .any(|name| name.eq_ignore_ascii_case(family))
      };
      let named = elements.faces.iter().filter_map(|face| {
         let family = match &face.src {
            Src::Local(family) if missing(family) => return None,
            Src::Local(family) => family,
            Src::Url(url) => {
               let families = in_file(url)?;
               if families.contains(&face.family) {
                  return None;
               }
               match families.as_slice() {
                  [only] if crate::gpui_font::is_discords(&face.family) => only,
                  _ => {
                     let holds = families.join(", ");
                     log::warn!("element rules: line {}: {url} holds {holds}, not {}", face.line, face.family);
                     return None;
                  },
               }
            },
         };
         (*family != face.family).then_some((face.family.as_str(), family.as_str()))
      });
      let (changed, unknown) = crate::gpui_font::set_theme(named);
      for name in unknown {
         log::warn!("element rules: @font-face for {name}: only Discord's families take another");
      }
      changed
   }
}

/// Every register an argument can be in: the integer ones, then the float
/// ones whole.
#[cfg(not(all(windows, target_arch = "x86_64")))]
type PassFn = unsafe extern "C-unwind" fn(
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   usize,
   f64,
   f64,
   f64,
   f64,
   f64,
   f64,
   f64,
   f64,
) -> usize;
/// Called through [`win64::forward`], which fills every place.
#[cfg(all(windows, target_arch = "x86_64"))]
type PassFn = unsafe extern "C" fn();

/// Win64 has four float registers, each standing for an argument's place.
const FLOATS: usize = if cfg!(all(windows, target_arch = "x86_64")) { 4 } else { 8 };

/// The registers of one call, so that a hook passes on whatever the function
/// takes, and not only what the hook reads: the first eight integer
/// arguments, or on Win64 the first eight places ([`win64`]), and the float
/// registers.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
struct Call {
   x: [usize; 8],
   d: [f64; FLOATS],
}

impl Call {
   /// Float argument `index`, which comes after `ints` integer ones, as an
   /// `f32`: Win64 places it after them, as `Isa::int_arg` counts.
   fn float(&self, index: usize, ints: usize) -> f32 {
      let at = if cfg!(all(windows, target_arch = "x86_64")) { index + ints } else { index };
      let bits = self.d.get(at).map_or_else(|| self.x.get(at).map_or(0, |&x| x as u64), |d| d.to_bits());
      f32::from_bits(u32::try_from(bits & u64::from(u32::MAX)).unwrap_or(0))
   }

   /// Integer argument `index`, which comes after `floats` float ones: Win64
   /// places it after them too.
   fn int(&self, index: usize, floats: usize) -> usize {
      let at = if cfg!(all(windows, target_arch = "x86_64")) { index + floats } else { index };
      self.x.get(at).copied().unwrap_or(0)
   }

   /// Calls `target` with these registers.
   ///
   /// # Safety
   /// `target` takes the arguments this call holds.
   unsafe fn invoke(&self, target: PassFn) -> usize {
      #[cfg(all(windows, target_arch = "x86_64"))]
      // SAFETY: forwarded from the caller.
      return unsafe { win64::forward(target, self) };
      #[cfg(not(all(windows, target_arch = "x86_64")))]
      {
         let Self {
            x: [x0, x1, x2, x3, x4, x5, x6, x7],
            d: [d0, d1, d2, d3, d4, d5, d6, d7],
         } = *self;
         // SAFETY: forwarded from the caller.
         unsafe { target(x0, x1, x2, x3, x4, x5, x6, x7, d0, d1, d2, d3, d4, d5, d6, d7) }
      }
   }
}

/// A function element rules run in front of while they need it.
struct Hook {
   what:     &'static str,
   detour:   PassFn,
   /// The entry that runs the original, which sunhook writes before the jump
   /// to the detour, and which stays for a detour still running after the
   /// hook comes out.
   original: AtomicPtr<c_void>,
   /// The hook while it is in.
   inline:   Mutex<Option<Inline>>,
}

impl Hook {
   /// Runs the original function.
   ///
   /// # Safety
   /// `call` is Discord's own call of it, or has the arguments it takes, and
   /// the hook went in.
   unsafe fn pass(&self, call: &Call) -> usize {
      let original = self.original.load(Ordering::Acquire);
      // SAFETY: an entry of the hooked function, which went in before its
      // detour could run.
      let original = unsafe { std::mem::transmute::<*mut c_void, PassFn>(original) };
      // SAFETY: forwarded from the caller.
      unsafe { call.invoke(original) }
   }

   /// Puts the hook on `target` in or takes it out: whether that changed it.
   fn set(&'static self, target: usize, wanted: bool) -> Result<bool, String> {
      let mut inline = self.inline.lock().unwrap_or_else(PoisonError::into_inner);
      let was = inline.is_some();
      match (inline.take(), wanted) {
         (Some(hook), true) => *inline = Some(hook),
         (None, false) => {},
         (None, true) => {
            let target = NonNull::new(target as *mut c_void).ok_or("no function")?;
            let detour = NonNull::new(self.detour as *mut c_void).ok_or("no detour")?;
            // SAFETY: `target` starts a function in Discord's code (`install`
            // checked) whose arguments the detour passes on, as `passes_on`
            // checked. Only Discord's UI thread runs the hooked functions,
            // and the flush that runs this is on it, so no thread is in the
            // first instructions sunhook rewrites. The UI thread can be
            // further inside one: a flush runs from a view's render, inside
            // the layout of the `Div`s around that view, which returns into
            // code left as it was.
            let hook = unsafe { Inline::attach_into(target, detour, &self.original) };
            *inline = Some(hook.map_err(|err| err.to_string())?);
         },
         (Some(hook), false) => {
            // SAFETY: as above, the UI thread is the only one in the hooked
            // function, and runs this. A detour it is still inside returns
            // through the trampoline it called, which sunhook frees 15 seconds
            // after the hook comes out, and `original` stays for it.
            unsafe { hook.detach() }.map_err(|err| err.to_string())?;
         },
      }
      drop(inline);
      Ok(was != wanted)
   }
}

/// The rules of the mode in effect.
struct InEffect {
   elements:   Arc<Elements>,
   mode:       ThemeMode,
   /// Counts what the flush put in effect, for what is kept per sheet.
   generation: u64,
}

impl Deref for InEffect {
   type Target = Sheet;

   fn deref(&self) -> &Sheet {
      self.elements.get(self.mode)
   }
}

/// Whether `sheet` has rules applied as an element is laid out, which the
/// layout hooks need to follow the path: `::before` and `::after` are
/// elements added to a container as it is.
fn lays_out(sheet: &Sheet) -> bool {
   let ending = |target| sheet.index.any_ending_in(target);
   sheet.index.has_containers()
      || [Target::Node, Target::Svg, Target::Before, Target::After]
         .into_iter()
         .any(ending)
}

/// What `background-tint: by` makes of Discord's solid color `under`.
fn tint(under: [f32; 4], by: Color) -> [f32; 4] {
   let [hue, saturation, lightness, alpha] = color_to_hsla(by, None);
   [hue, saturation, lightness, under[3] * alpha]
}

/// The rules in effect, if there are any and they are `wanted`. Asked for
/// every glyph painted, so it clones nothing to say no.
fn sheet(wanted: impl FnOnce(&Sheet) -> bool) -> Option<Rc<InEffect>> {
   IN_EFFECT
      .try_with(|now| now.borrow().as_ref().filter(|sheet| wanted(sheet)).cloned())
      .ok()
      .flatten()
}

#[cfg(test)]
mod tests {
   use std::sync::{
      Arc,
      PoisonError,
   };

   use phoenix_themes::{
      Color,
      ThemeConfig,
      ThemeMode,
      ThemeSpec,
      save_config,
   };

   use super::{
      Call,
      OFF,
      PUBLISHED,
      Published,
      apply,
      flush,
      guard,
      off,
      sheet,
   };
   use crate::mana_theme::{
      self,
      tests::{
         TEST_LOCK,
         reset_for_test,
         shown,
      },
   };

   #[test]
   fn a_recording_counts_each_path_most_often_first_up_to_its_limit_and_lights_one() {
      let clear = || super::SEEN.lock().unwrap_or_else(PoisonError::into_inner).clear();
      clear();
      super::RECORDING.store(true, std::sync::atomic::Ordering::Release);
      let [chat, rail]: [&[&[u8]]; 2] = [&[b"app", b"chat"], &[b"app", b"rail"]];
      for path in [chat, rail, chat] {
         assert!(!super::seen(path));
      }
      let seen = super::recorded().elements;
      let ids = seen
         .iter()
         .map(|seen| (seen.id.as_str(), seen.path.join(" "), seen.count))
         .collect::<Vec<_>>();
      assert_eq!(ids, [("chat", "app chat".to_owned(), 2), ("rail", "app rail".to_owned(), 1)]);
      super::light(Some(vec!["app".to_owned(), "rail".to_owned()]));
      assert!(super::seen(rail) && !super::seen(chat) && !super::seen(&[b"rail"]));
      super::light(None);
      assert!(!super::seen(rail));
      for at in 0..super::MOST_SEEN {
         super::seen(&[format!("message-{at}").as_bytes()]);
      }
      assert_eq!(super::recorded().elements.len(), super::MOST_SEEN);
      super::RECORDING.store(false, std::sync::atomic::Ordering::Release);
      clear();
   }

   fn reset() {
      *OFF.lock().unwrap_or_else(PoisonError::into_inner) = None;
      *PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner) = Published {
         read:     None,
         elements: None,
         fonts:    Vec::new(),
         new:      true,
      };
      flush(ThemeMode::Dark);
   }

   /// Rules applied from another thread take effect only when the UI thread
   /// flushes, in Discord's mode; a mode switch redraws only when the theme
   /// has rules.
   #[test]
   fn rules_take_effect_at_the_flush_in_discords_mode() {
      let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
      reset();
      let css = "#a { gap: 1px; }\n.theme-light { #b { gap: 2px; } }";
      let elements = Arc::new(ThemeSpec::parse_css(css).elements());
      std::thread::scope(|scope| scope.spawn(|| apply(Some(&elements), "t", None)).join())
         .expect("apply");
      assert!(sheet(|_| true).is_none(), "nothing in effect before the flush");
      for (mode, rules) in [(ThemeMode::Dark, 1), (ThemeMode::Light, 2)] {
         assert!(flush(mode), "{mode:?} redraws");
         assert_eq!(sheet(|_| true).map(|sheet| sheet.rules.len()), Some(rules), "{mode:?}");
         assert!(!flush(mode), "{mode:?} again draws nothing");
      }
      apply(None, "t", None);
      assert!(flush(ThemeMode::Light));
      assert!(sheet(|_| true).is_none());
      assert!(!flush(ThemeMode::Dark), "a mode switch without rules draws nothing");
      reset();
   }

   /// A panic in a hooked function unwinds through the hook to its caller,
   /// as Discord's Rust expects of a call.
   #[test]
   fn a_panic_unwinds_through_a_hook() {
      unsafe fn panics(_: Call) -> usize {
         panic!("in the hooked function");
      }
      let hook = hook!("panics", panics);
      let call = Call {
         x: [0; 8],
         d: [0.0; super::FLOATS],
      };
      // SAFETY: the detour reads nothing.
      let unwound = std::panic::catch_unwind(|| unsafe { call.invoke(hook.detour) });
      assert!(unwound.is_err());
   }

   /// However element rules fail, they go off as a whole, stay off when the
   /// theme is applied again, and the theme's tokens show as before.
   #[test]
   fn failing_element_rules_leave_the_tokens_alone() {
      let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
      let home = std::env::temp_dir().join(format!("sunbird-off-test-{}", std::process::id()));
      std::fs::create_dir_all(home.join("themes")).expect("themes folder");
      std::fs::write(
         home.join("themes/t.theme.css"),
         ":root { --radius-scale: 1.2; --background-base-low: #102030; }\n#nav { gap: 4px; }",
      )
      .expect("theme");
      let config = ThemeConfig {
         active: Some("t.theme.css".to_owned()),
         ..ThemeConfig::default()
      };
      save_config(&home.join("themes.json"), &config).expect("themes.json");
      let causes: [(&str, fn()); 2] = [
         ("a locator misses", || off("element layout: no div layout".to_owned())),
         ("a hook panics", || guard("styling a container", || panic!("in a hook"))),
      ];
      for (cause, fail) in causes {
         reset_for_test();
         reset();
         mana_theme::load_persisted(&home);
         flush(ThemeMode::Dark);
         assert!(sheet(|_| true).is_some_and(|sheet| sheet.rules.len() == 1), "{cause}");
         fail();
         assert!(sheet(|_| true).is_none(), "{cause}: off at once");
         mana_theme::load_persisted(&home);
         flush(ThemeMode::Dark);
         assert!(sheet(|_| true).is_none(), "{cause}: element rules stay off");
         assert_eq!(mana_theme::radius_scale(), Some(1.2), "{cause}");
         assert_eq!(shown("background-base-low"), Some(Color::rgb(0x10, 0x20, 0x30)), "{cause}");
      }
      reset_for_test();
      reset();
      let _ = std::fs::remove_dir_all(&home);
   }

   /// A url face's name stands for the family in its file, so a theme can
   /// make `gg sans` a font it brings.
   #[cfg(target_os = "macos")]
   #[test]
   fn a_url_face_makes_its_name_the_family_in_its_file() {
      let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
      reset();
      let home = std::env::temp_dir().join(format!("sunbird-font-test-{}", std::process::id()));
      std::fs::create_dir_all(home.join("themes/fonts")).expect("fonts folder");
      std::fs::copy("/System/Library/Fonts/Geneva.ttf", home.join("themes/fonts/g.ttf"))
         .expect("a font file");
      let css = "@font-face { font-family: \"gg sans\"; src: url(\"fonts/g.ttf\"); }";
      let elements = Arc::new(ThemeSpec::parse_css(css).elements());
      apply(Some(&elements), "t", Some(&home));
      flush(ThemeMode::Dark);
      assert_eq!(crate::gpui_font::theme().0, "Geneva");
      reset();
      assert_eq!(crate::gpui_font::theme().0, "");
      let _ = std::fs::remove_dir_all(&home);
   }

   /// A `local()` face naming a family the theme's files were to bring, none
   /// of them there, leaves Discord's family its own.
   #[test]
   fn a_local_face_needs_its_family_there() {
      let _guard = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
      reset();
      let home =
         std::env::temp_dir().join(format!("sunbird-local-face-test-{}", std::process::id()));
      std::fs::create_dir_all(home.join("themes")).expect("themes folder");
      let css = "@font-face { font-family: \"Sunbird Missing\"; src: url(\"fonts/missing.ttf\"); }
                 @font-face { font-family: \"gg sans\"; src: local(\"sunbird missing\"); }
                 @font-face { font-family: \"gg sans mono\"; src: local(\"Menlo\"); }";
      let elements = Arc::new(ThemeSpec::parse_css(css).elements());
      apply(Some(&elements), "t", Some(&home));
      flush(ThemeMode::Dark);
      assert_eq!(crate::gpui_font::theme(), ("", "Menlo"));
      reset();
      let _ = std::fs::remove_dir_all(&home);
   }
}
