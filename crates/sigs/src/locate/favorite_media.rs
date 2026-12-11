//! Native media construction and serialized layouts used by the GIF star
//! overlay.

use iced_x86::{
   Instruction,
   Mnemonic,
   OpKind,
   Register,
};

mod flow;

use self::flow::{
   Abi,
   Body,
   Flow,
   Val,
   decode,
};
use crate::{
   Found,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
      Reg,
   },
   locate::{
      self,
      header,
      serde_layout,
   },
   only,
};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct FavoriteMedia {
   pub build:               usize,
   pub string_from_slice:   usize,
   pub accessory:           usize,
   pub gif_format:          u8,
   pub animated_call:       usize,
   /// The embed media helper's call to the same animated format test, which
   /// decides for linked images.
   pub embed_animated_call: usize,
   pub render:              usize,
   pub clickable:           usize,
   pub animation:           usize,
   pub item_size:           usize,
   pub url:                 usize,
   pub favorite:            usize,
   pub width:               usize,
   pub height:              usize,
   pub kind:                usize,
   pub image_kind:          u8,
   pub gif:                 GifLayout,
   pub video:               VideoStar,
   /// `None` where the poster's video builder takes a shape the locator does
   /// not know, leaving the other stars on.
   pub poster:              Option<PosterStar>,
}

/// `GifFavorite { url: String, src: String, width: u32, height: u32, video:
/// bool }`'s field offsets and size.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct GifLayout {
   pub url:    usize,
   pub src:    usize,
   pub width:  usize,
   pub height: usize,
   pub video:  usize,
   pub size:   usize,
}

/// Room the runtime reserves for a `GifFavorite` it builds.
pub const GIF_CAP: usize = 0x80;

impl GifLayout {
   fn new([url, src, width, height, video]: [usize; 5]) -> Found<Self> {
      let mut fields = [(url, 24), (src, 24), (width, 4), (height, 4), (video, 1)];
      let size = fields
         .iter()
         .map(|&(at, len)| at + len)
         .max()
         .unwrap_or_default()
         .next_multiple_of(8);
      validate_ranges(size, &mut fields)?;
      if size > GIF_CAP {
         return Err(format!("GifFavorite is {size:#x} bytes"));
      }
      Ok(Self {
         url,
         src,
         width,
         height,
         video,
         size,
      })
   }
}

pub fn favorite_media(ix: &Index<'_>) -> Found<FavoriteMedia> {
   let abi = Abi::of(ix.isa)?;
   let fields = serde_layout::serializer(ix, b"MediaItem", &[
      b"url",
      b"kind",
      b"playable",
      b"gif_favorite",
   ])?
   .steps();
   let field = |name: &[u8]| serde_layout::offset(ix, &fields, name);
   let (url, favorite, kind, animation) = (
      field(b"url")?,
      field(b"gif_favorite")?,
      field(b"kind")?,
      field(b"animation")?,
   );
   let (width, height) = (field(b"width")?, field(b"height")?);
   let names: [&[u8]; 5] = [b"url", b"src", b"width", b"height", b"video"];
   let gif_fields = serde_layout::serializer(ix, b"GifFavorite", &names)?.steps();
   let mut offsets = [0; 5];
   for (offset, name) in offsets.iter_mut().zip(names) {
      *offset = serde_layout::offset(ix, &gif_fields, name)?;
   }
   let gif = GifLayout::new(offsets)?;
   let string = serde_layout::field_serializer(ix, &gif_fields, b"url")?;
   if serde_layout::field_serializer(ix, &fields, b"url")? != string
      || serde_layout::field_serializer(ix, &gif_fields, b"src")? != string
      || !serde_layout::serializes_string(ix, string)?
   {
      return Err("MediaItem and GifFavorite URLs are not one String layout".to_owned());
   }
   if !fields.windows(4).any(|window| {
      matches!(window[0].op, Op::Load { reg, offset, size: 8, .. }
         if usize::try_from(offset).ok() == Some(favorite)
            && window[1..].iter().any(|s| matches!(s.op,
               Op::Cmp { reg: compared, value: u64::MAX } if compared == reg)))
   }) {
      return Err("MediaItem optional String niche changed".to_owned());
   }

   let (build, attachment, test) = media_builder(ix, &gif)?;
   let string_from_slice = string_constructor(ix, attachment)?;
   let animated_call = animated_check(build, test)?;
   let embed_animated_call = embed_animated_check(ix, build, test)?;
   let (accessory, gif_format, animated) = accessory_selector(ix, abi)?;
   let video = video_star(ix, abi, accessory, animated)?;
   let render = attachment_renderer(ix, animation)?;
   let poster = poster_star(ix, abi, render, &video).ok();
   let clickable = clickable_wrapper(ix, abi, render)?;
   let item_size = item_stride(ix, abi, build)?;
   let image_kind = media_kind(ix, b"image")?;
   validate_ranges(item_size, &mut [
      (url, 24),
      (favorite, gif.size),
      (width, 8),
      (height, 8),
      (kind, 1),
      (animation, 24),
   ])?;
   Ok(FavoriteMedia {
      build: build.start,
      string_from_slice,
      accessory,
      gif_format,
      animated_call,
      embed_animated_call,
      render,
      clickable,
      animation,
      item_size,
      url,
      favorite,
      width,
      height,
      kind,
      image_kind,
      gif,
      video,
      poster,
   })
}

/// Room the runtime reserves for the video player's root `Div` while it adds
/// the star to it.
pub const VIDEO_DIV_CAP: usize = 0x200;

/// Discord's video component and the parts of its render that add the GIF
/// star to the inline player, whose own branch never draws one.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct VideoStar {
   /// `render(out, component, window, cx)`.
   pub render:       usize,
   /// The player branch's `into_any(out, root)` call.
   pub finish:       usize,
   /// `children(out, root, Option<AnyElement>)`, moving `root` into `out`.
   pub children:     usize,
   pub div_size:     usize,
   /// Component offsets: the accessory context, whose `no_accessory` tag
   /// means Discord draws none, the optional `GifFavorite`, the media id, the
   /// source `String` and the `f32` width then height.
   pub context:      usize,
   pub no_accessory: u32,
   pub favorite:     usize,
   pub id:           usize,
   pub src:          usize,
   pub size:         usize,
}

/// The render's return slot and component, after the hidden return pointer.
const SRET: usize = 0;
const COMPONENT: usize = 1;

/// The other caller of the star selector besides the animated media render,
/// which passes it `(out, &component.context, component.favorite,
/// component.id, ...)`.
fn video_star(ix: &Index<'_>, abi: Abi, accessory: usize, animated: usize) -> Found<VideoStar> {
   let sites = ix
      .call_sites(accessory)
      .into_iter()
      .filter_map(|site| Some((ix.function(site)?.start, site)))
      .filter(|&(start, _)| start != animated)
      .collect();
   let (render, select) = only(sites, "video accessory callers")?;
   let body = Body::at(ix, abi, render).ok_or("video render is unreadable")?;
   let flow = body.flow(ix);
   let call = flow
      .calls
      .iter()
      .find(|c| body.code[c.index].ip() == select as u64)
      .ok_or("video accessory call is not an instruction")?;
   let field_addr = |n| {
      match call.int(n) {
         Some(Val::FieldAddr(COMPONENT, at)) => Some(at),
         _ => None,
      }
   };
   let context = field_addr(1).ok_or("video accessory has no context")?;
   let favorite = field_addr(2).ok_or("video accessory has no metadata")?;
   let Some(Val::Frame(out)) = call.int(0) else {
      return Err("video accessory has no slot".to_owned());
   };
   let Some(Val::Field(COMPONENT, id)) = call.int(3) else {
      return Err("video accessory id is not a field".to_owned());
   };
   let no_accessory = flow
      .compares
      .iter()
      .find(|c| c.value == Some(Val::Field(COMPONENT, context)))
      .and_then(|c| u32::try_from(c.imm?).ok())
      .ok_or("video render does not test its context")?;
   let (finish, children) = player_finish(&body, &flow, out)?;
   let (src, size) = media_args(&flow, id)?;
   Ok(VideoStar {
      render,
      finish,
      children,
      div_size: div_size(ix, children)?,
      context: at_offset(context)?,
      no_accessory,
      favorite: at_offset(favorite)?,
      id: at_offset(id)?,
      src,
      size,
   })
}

fn at_usize(value: u64) -> Found<usize> {
   usize::try_from(value).map_err(|_| format!("{value:#x} is out of range"))
}

fn at_offset(value: i64) -> Found<usize> {
   usize::try_from(value).map_err(|_| format!("{value:#x} is not a field offset"))
}

/// The source `String` and the `f32` width, height and radius one of the
/// render's calls takes: the String's pointer and length as consecutive
/// integer arguments, the floats as consecutive float arguments. The media
/// id travels next to a pointer the same way, so no String holds it. Only the
/// calls taking the size are searched for the String, since the stack
/// arguments read past a call's own can hold stale field copies (Linux
/// 2.0.100825).
fn media_args(flow: &Flow, id: i64) -> Found<(usize, usize)> {
   let field = |v: Option<Val>| {
      match v {
         Some(Val::Field(COMPONENT, at)) => Some(at),
         _ => None,
      }
   };
   let sized = |c: &flow::Call| {
      c.floats()
         .windows(3)
         .filter_map(|w| {
            let width = field(w[0])?;
            (field(w[1]) == Some(width + 4) && field(w[2]) == Some(width + 8)).then_some(width)
         })
         .collect::<Vec<_>>()
   };
   let size = only(flow.calls.iter().flat_map(sized).collect(), "video sizes")?;
   let src = flow
      .calls
      .iter()
      .filter(|c| sized(c).contains(&size))
      .flat_map(|c| c.ints().windows(2))
      .filter_map(|w| {
         let (ptr, len) = (field(w[0])?, field(w[1])?);
         (len == ptr + 8 && id != len)
            .then(|| ptr.checked_sub(8))
            .flatten()
      })
      .collect();
   Ok((at_offset(only(src, "video sources")?)?, at_offset(size)?))
}

/// The render's `into_any(out, root)` calls on its return slot each follow
/// a `children` call. The animated branch's pushes the accessory from the
/// selector's `out` slot; the player branch's never reads it.
fn player_finish(body: &Body, flow: &Flow, out: i64) -> Found<(usize, usize)> {
   let mut player = Vec::new();
   let mut animated = 0;
   for (at, call) in flow.calls.iter().enumerate() {
      if call.int(0) != Some(Val::Arg(SRET)) || !matches!(call.int(1), Some(Val::Frame(_))) {
         continue;
      }
      let (Some(earlier), Some(last)) = (
         at.checked_sub(2).and_then(|n| flow.calls.get(n)),
         at.checked_sub(1).and_then(|n| flow.calls.get(n)),
      ) else {
         continue;
      };
      if (earlier.index..last.index).any(|n| body.slot(n) == Some(out)) {
         animated += 1;
      } else {
         player.push((body.code[call.index].ip(), last.target));
      }
   }
   if animated != 1 {
      return Err(format!("{animated} animated video finishes"));
   }
   let (finish, children) = crate::one("video player finish", &player)?;
   Ok((
      at_usize(finish)?,
      children.ok_or("video children call has no target")?,
   ))
}

/// `children` moves the root with one fixed-size copy, its length in the
/// third integer argument register.
fn div_size(ix: &Index<'_>, children: usize) -> Found<usize> {
   let len = ix.isa.arg(2).ok_or("no third argument register")?;
   let sizes = ix
      .function(children)
      .filter(|func| func.size() <= 256)
      .ok_or("video children is not a small function")?
      .steps()
      .iter()
      .filter_map(|s| {
         match s.op {
            Op::Imm { reg, value }
               if reg == len && matches!(s.native, Native::X86(Mnemonic::Mov)) =>
            {
               usize::try_from(value).ok()
            },
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   match sizes[..] {
      [size] if size <= VIDEO_DIV_CAP => Ok(size),
      _ => Err(format!("video root copies {sizes:?} bytes")),
   }
}

/// `MediaKind`'s discriminant for `name`, from its one serializer that also
/// names `embed_thumbnail`.
fn media_kind(ix: &Index<'_>, name: &[u8]) -> Found<u8> {
   let kinds = serde_layout::serializers(ix, b"MediaKind", &[])?
      .into_iter()
      .filter(|func| {
         func.steps().iter().any(|s| {
            matches!(s.op, Op::Addr { target, .. }
               if ix.image.read(target, 15) == Some(b"embed_thumbnail"))
         })
      })
      .collect::<Vec<_>>();
   let value = serde_layout::variant(ix, crate::one("MediaKind serializer", &kinds)?, name)?;
   u8::try_from(value).map_err(|_| format!("MediaKind discriminant {value} is not a byte"))
}

fn validate_ranges(size: usize, ranges: &mut [(usize, usize)]) -> Found<()> {
   ranges.sort_unstable_by_key(|&(start, _)| start);
   let mut end = 0;
   for &(start, len) in ranges.iter() {
      if start < end {
         return Err("media fields overlap".to_owned());
      }
      end = start
         .checked_add(len)
         .filter(|&end| end <= size)
         .ok_or("media fields extend outside their allocation")?;
   }
   Ok(())
}

/// The GIF accessory selector, its GIF format and the animated media renderer
/// that calls it.
fn accessory_selector(ix: &Index<'_>, abi: Abi) -> Found<(usize, u8, usize)> {
   let render = ix.literal(b"media-anim-").one("animated media renderer")?;
   let selectors = render
      .calls()
      .into_iter()
      .filter_map(|target| Some((target, accessory_format(ix, abi, ix.function(target)?)?)))
      .collect();
   let (target, format) = only(selectors, "GIF accessory selectors")?;
   Ok((target, format, render.start))
}

/// Discord's attachment media renderer. Its thirteenth argument asks for
/// animated playback, the only route to the animated component that draws the
/// GIF star; without it every item becomes a plain image.
fn attachment_renderer(ix: &Index<'_>, animation: usize) -> Found<usize> {
   Ok(ix
      .literal(b"media-{}")
      .filter(|func| renderer_abi(ix, *func, animation))
      .one("attachment media renderer")?
      .start)
}

/// The renderer's media wrapper takes `!playing` as its first byte argument:
/// media playing inline get no click to open the viewer. Found in the
/// renderer's wrapper closure as the call after loading the playback flag's
/// byte into that argument's register and inverting it with `xor reg, 1`.
fn clickable_wrapper(ix: &Index<'_>, abi: Abi, render: usize) -> Found<usize> {
   let flag = abi.reg(1);
   let writes = |insn: &Instruction| {
      insn.op0_kind() == OpKind::Register && insn.op0_register().full_register() == flag
   };
   let render = ix
      .function(render)
      .ok_or("attachment renderer is not a function")?;
   let found = render
      .calls()
      .into_iter()
      .filter_map(|callee| {
         let code = ix
            .function(callee)
            .filter(|func| func.size() <= 1024)
            .and_then(|func| decode(ix, func))?;
         code.iter().enumerate().find_map(|(at, load)| {
            let loads_byte = writes(load)
               && load.op1_kind() == OpKind::Memory
               && load.memory_size().size() == 1
               && matches!(load.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx);
            if !loads_byte {
               return None;
            }
            let rest = &code[at + 1..];
            let invert = rest.iter().position(|i| writes(i) || flow::is_call(i))?;
            let inverts = rest[invert].mnemonic() == Mnemonic::Xor
               && writes(&rest[invert])
               && rest[invert].try_immediate(1).is_ok_and(|imm| imm == 1);
            if !inverts {
               return None;
            }
            // The flag must still be in its register at the next call.
            let rest = &rest[invert + 1..];
            let call = rest.iter().position(|i| writes(i) || flow::is_call(i))?;
            flow::callee(ix, &rest[call])
         })
      })
      .collect();
   only(found, "attachment media click wrappers")
}

/// The renderer takes seventeen arguments, three of them floats: it reads the
/// last from the stack, a byte from the thirteenth (the playback flag) and
/// tests the `MediaItem`'s optional animation.
fn renderer_abi(ix: &Index<'_>, func: Func<'_>, animation: usize) -> bool {
   let (ints, play) = match ix.isa {
      Isa::X86_64 { win64: true } => (17, 0x68),
      _ => (14, 0x20),
   };
   let steps = func.steps();
   let mut reads_play = false;
   crate::index::flow::walk(ix.isa, &steps, |_, step, vals| {
      if let Op::Load {
         base,
         offset,
         size: 1,
         ..
      } = step.op
         && let crate::index::flow::Val::Stack(at) = vals[usize::from(base)]
      {
         reads_play |= at + offset == play && matches!(step.native, Native::X86(Mnemonic::Mov));
      }
   });
   reads_play
      && locate::stack_arity(ix, &func) == Some(ints)
      && steps.iter().any(|s| {
         matches!(s.op, Op::CmpMem { offset, size: 8, value: u64::MAX, .. }
            if usize::try_from(offset).ok() == Some(animation))
      })
}

/// The selector `(out, window, metadata, id, format, allowed, selected,
/// context)` draws nothing unless `format` is the GIF one it compares with,
/// returns an empty accessory for null metadata, and otherwise hands its
/// arguments but the format and visibility on to the accessory's builder.
fn accessory_format(ix: &Index<'_>, abi: Abi, func: Func<'_>) -> Option<u8> {
   const OUT: usize = 0;
   const METADATA: usize = 2;
   const FORMAT: usize = 4;
   const SELECTED: usize = 6;
   const CONTEXT: usize = 7;
   if func.size() > 256 {
      return None;
   }
   let body = Body::new(ix, abi, func)?;
   let flow = body.flow(ix);
   let branch = |n: usize, mnemonic| {
      body
         .code
         .get(n + 1)
         .filter(|insn| insn.mnemonic() == mnemonic)
         .map(Instruction::near_branch_target)
   };
   let gate = flow.compares.iter().find(|c| {
      c.value == Some(Val::Arg(FORMAT)) && c.size == 1 && branch(c.index, Mnemonic::Jne).is_some()
   })?;
   let skipped = branch(gate.index, Mnemonic::Jne)?;
   let forwards = flow.calls.iter().any(|c| {
      (0..4).all(|n| c.int(n) == Some(Val::Arg(n)))
         && c.int(4) == Some(Val::Arg(SELECTED))
         && c.int(5) == Some(Val::Arg(CONTEXT))
   });
   let null = flow.compares.iter().any(|c| {
      c.imm.is_none()
         && c.value == Some(Val::Arg(METADATA))
         && branch(c.index, Mnemonic::Je) == Some(skipped)
   });
   let empty = flow.stores.iter().any(|s| {
      body.code[s.index].ip() == skipped
         && s.base == Some(Val::Arg(OUT))
         && s.offset == 0
         && s.size == 8
         && s.value == 0
   });
   (forwards && null && empty)
      .then(|| u8::try_from(gate.imm?).ok())
      .flatten()
}

fn loads_prefix(ix: &Index<'_>, func: &Func<'_>, prefix: &[u8]) -> bool {
   func
      .loads()
      .into_iter()
      .any(|at| ix.image.read(at, prefix.len()) == Some(prefix))
}

/// The media list builder, its callee building an attachment's favorite and
/// its animated format test. The last two check the URL's extension: up to
/// build 2383 each loads `gif`, `webp` and `avif` itself (Windows merges them
/// into one literal, Linux keeps them apart), while 2498 checks only `gif`, in
/// one `(url, animated)` helper the favorite builder calls and the test jumps
/// to after picking the URL. The favorite builder clears its `video` flag. The
/// builder calls both and names `.gif`.
fn media_builder<'a>(ix: &'a Index<'a>, gif: &GifLayout) -> Found<(Func<'a>, Func<'a>, usize)> {
   let checks = ix
      .literal(b"gif")
      .filter(|func| loads_prefix(ix, func, b"gif"));
   let starts = checks.iter().map(|func| func.start).collect::<Vec<_>>();
   let mut formats = checks
      .callers()
      .into_iter()
      .chain(checks)
      .collect::<Vec<_>>();
   formats.sort_unstable_by_key(|func| func.start);
   formats.dedup_by_key(|func| func.start);
   let attachment = formats
      .iter()
      .filter(|func| fills_favorite(ix, func, gif))
      .copied()
      .collect::<Vec<_>>();
   let attachment = crate::one("attachment favorite builder", &attachment)?;
   // Callers of a check that merely call it go on to do more than test.
   let tests = formats
      .iter()
      .filter(|func| {
         func.start != attachment.start
            && func.size() < 256
            && (starts.contains(&func.start)
               || func
                  .steps()
                  .iter()
                  .any(|s| matches!(s.op, Op::Jump(to) if starts.contains(&to))))
      })
      .map(|func| func.start)
      .collect::<Vec<_>>();
   let build = attachment
      .callers()
      .filter(|func| {
         loads_prefix(ix, func, b".gif") && func.calls().iter().any(|c| tests.contains(c))
      })
      .one("media list builder")?;
   let calls = build.calls();
   let test = tests
      .into_iter()
      .filter(|test| calls.contains(test))
      .collect();
   Ok((build, attachment, only(test, "animated format check")?))
}

/// Whether `func` stores a cleared `video` flag beside a `GifFavorite`'s width
/// and height through one base register. Other bytes at the flag's offset,
/// such as a stack argument, come without those.
fn fills_favorite(ix: &Index<'_>, func: &Func<'_>, gif: &GifLayout) -> bool {
   let steps = func.steps();
   let stores = |at: usize, len: u8, on: Reg| {
      steps.iter().any(|s| {
         matches!(s.op, Op::Store { offset, size, base, .. }
            if base == on && size == len && usize::try_from(offset).ok() == Some(at))
      })
   };
   steps.iter().any(|s| {
      matches!(s.op, Op::Store { offset, size: 1, value, base }
         if usize::try_from(offset).ok() == Some(gif.video)
            && base != ix.isa.sp()
            && ix.isa.is_zero(value)
            && stores(gif.width, 4, base)
            && stores(gif.height, 4, base))
   })
}

/// The builder's one call to its animated format test for an attachment
/// (both URLs and the attachment's animated flag), which decides whether it
/// builds an animation. Embed paths call the test elsewhere.
fn animated_check(build: Func<'_>, test: usize) -> Found<usize> {
   let sites = build
      .steps()
      .iter()
      .filter(|s| s.op == Op::Call(test))
      .map(|s| s.at)
      .collect::<Vec<_>>();
   crate::one("builder call to the animated format check", &sites)
}

/// The one helper of the builder that runs the animated format test, for
/// embed media such as linked images, and its call to it.
fn embed_animated_check(ix: &Index<'_>, build: Func<'_>, test: usize) -> Found<usize> {
   let sites = build
      .calls()
      .into_iter()
      .filter(|&callee| callee != test && callee != build.start)
      .filter_map(|callee| ix.function(callee))
      .flat_map(|func| func.steps())
      .filter(|s| s.op == Op::Call(test))
      .map(|s| s.at)
      .collect();
   only(sites, "embed calls to the animated format check")
}

/// Room the runtime reserves for a keyed component element.
pub const POSTER_ELEMENT_CAP: usize = 0x200;
/// Room the runtime reserves for a cloned accessory context.
pub const POSTER_CONTEXT_CAP: usize = 0x400;

/// What the runtime needs to put a keyed component, an `Rc<dyn Fn(&mut
/// Window, &mut App) -> AnyElement>`, into an unplayed video's play cover.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PosterStar {
   /// Where the runtime adds the star to the node the renderer names
   /// `attachment-play-cover`, a call returning that node: the last
   /// `child(cover, node)` where the renderer adds the poster image and play
   /// overlay to the cover after naming it (a star added before them paints
   /// under the image), else the naming call `(node, id, len)` itself.
   pub cover:         usize,
   /// `() -> node`, a fresh node.
   pub node_new:      usize,
   /// `(out, key, len, rc, vtable, node) -> out`: a keyed component around
   /// the closure in `rc`, holding `node` as its fallback.
   pub component:     usize,
   /// `(node, &component) -> node`, moving the component into `node`.
   pub push:          usize,
   pub element_size:  usize,
   /// The accessory context's `clone(out, &context)` and `drop(&mut
   /// context)`.
   pub context_clone: usize,
   pub context_drop:  usize,
   pub context_size:  usize,
}

/// [`FavoriteMedia::poster`] with why it is `None`, for `sigscan check`.
pub fn poster(ix: &Index<'_>, found: &FavoriteMedia) -> Found<PosterStar> {
   poster_star(ix, Abi::of(ix.isa)?, found.render, &found.video)
}

fn poster_star(ix: &Index<'_>, abi: Abi, render: usize, video: &VideoStar) -> Found<PosterStar> {
   let body = Body::at(ix, abi, render).ok_or("attachment renderer is unreadable")?;
   let flow = body.flow(ix);
   let at = video_builder_call(ix, &body, &flow)?;
   let Some(Val::Frame(out)) = flow.calls[at].int(0) else {
      return Err("video builder has no return slot".to_owned());
   };
   // The node takes the component from the builder's slot next.
   let push = flow
      .calls
      .get(at + 1)
      .filter(|c| c.int(1) == Some(Val::Frame(out)))
      .and_then(|c| c.target)
      .ok_or("video component is not pushed into a node")?;
   let builder_at = flow.calls[at].target.ok_or("video builder is unreadable")?;
   let builder = Body::at(ix, abi, builder_at).ok_or("video builder is unreadable")?;
   let builder_flow = builder.flow(ix);
   let (context_clone, context_size) =
      context_clone(&builder_flow).map_err(|err| format!("{err} ({builder_at:#x})"))?;
   if context_size > POSTER_CONTEXT_CAP {
      return Err(format!("accessory context is {context_size:#x} bytes"));
   }
   // Its last call before returning wraps the closure in a component; the
   // calls after the return unwind.
   let ret = builder
      .code
      .iter()
      .rposition(|i| i.mnemonic() == Mnemonic::Ret)
      .ok_or("video builder never returns")?;
   let wrapper = builder_flow
      .calls
      .iter()
      .rev()
      .find(|c| c.index < ret)
      .and_then(|c| c.target)
      .ok_or("video builder makes no component")?;
   let (keyed, vtable) = keyed_component(ix, abi, wrapper)?;
   let shared = ix
      .function(keyed)
      .and_then(|f| f.calls().first().copied())
      .ok_or("keyed component constructor makes no calls")?;
   Ok(PosterStar {
      cover: play_cover(ix, abi, &body, &flow, shared)?,
      node_new: node_new(ix, render)?,
      component: node_component(ix, abi, keyed)?,
      push,
      element_size: element_size(ix, push)?,
      context_clone,
      context_drop: context_drop(ix, vtable, video.context)?,
      context_size,
   })
}

/// `cmp kind, 4; sete al; or al, playing; je cover`: the renderer builds the
/// video component for a clip or a playing video and otherwise draws the
/// poster under a play cover. The fall-through calls the component's builder,
/// the one helper that names it `media-{}-{}`. Returns that call's index in
/// `flow.calls`.
fn video_builder_call(ix: &Index<'_>, body: &Body, flow: &Flow) -> Found<usize> {
   let creators = ix
      .literal(b"media-{}-{}")
      .into_iter()
      .map(|f| f.start)
      .collect::<Vec<_>>();
   let code = &body.code;
   let found = code
      .windows(4)
      .enumerate()
      .filter(|(_, w)| {
         let ors_al = (w[2].op0_register() == Register::AL && w[2].op1_kind() == OpKind::Register)
            || (w[2].op1_kind() == OpKind::Register
               && w[2].op1_register() == Register::AL
               && w[2].op0_kind() == OpKind::Register);
         w[0].mnemonic() == Mnemonic::Cmp
            && w[0].op1_kind() == OpKind::Immediate8
            && w[0].immediate8() == 4
            && w[1].mnemonic() == Mnemonic::Sete
            && w[1].op0_register() == Register::AL
            && w[2].mnemonic() == Mnemonic::Or
            && ors_al
            && w[2].op0_register() != w[2].op1_register()
            && (w[0].op0_kind() != OpKind::Register
               || ![w[2].op0_register(), w[2].op1_register()].contains(&w[0].op0_register()))
            && w[3].mnemonic() == Mnemonic::Je
      })
      .filter_map(|(at, _)| {
         let end = code[at + 4..]
            .iter()
            .take(80)
            .position(|i| matches!(i.mnemonic(), Mnemonic::Ret | Mnemonic::Jmp))
            .map_or(at + 84, |n| at + 4 + n);
         flow.calls.iter().position(|c| {
            c.index > at + 3
               && c.index < end.min(code.len())
               && c.target.is_some_and(|t| creators.contains(&t))
         })
      })
      .collect();
   only(found, "video builder calls")
}

/// Where the renderer's cover gets its last child, see [`cover`]. 2.0.100825
/// builds the cover in a helper the renderer calls, which loads the id.
fn play_cover(ix: &Index<'_>, abi: Abi, body: &Body, flow: &Flow, shared: usize) -> Found<usize> {
   let inline = cover_id(ix, abi, flow, shared).and_then(|id| cover(body, flow, id));
   if inline.is_ok() {
      return inline;
   }
   let called = flow
      .calls
      .iter()
      .filter_map(|c| c.target)
      .collect::<Vec<_>>();
   let mut helpers = ix
      .text(PLAY_COVER)
      .into_iter()
      .flat_map(|at| ix.loads_of(at..at + 1))
      .filter_map(|(site, _)| ix.function(site).map(|func| func.start))
      .filter(|start| called.contains(start))
      .collect::<Vec<_>>();
   helpers.sort_unstable();
   helpers.dedup();
   let sites = helpers
      .into_iter()
      .filter_map(|helper| {
         let body = Body::at(ix, abi, helper)?;
         let flow = body.flow(ix);
         cover(&body, &flow, cover_id(ix, abi, &flow, shared).ok()?).ok()
      })
      .collect::<Vec<_>>();
   if sites.is_empty() {
      return inline;
   }
   only(sites, "play cover helpers")
}

const PLAY_COVER: &[u8] = b"attachment-play-cover";

/// The renderer's call naming its cover: `(node, "attachment-play-cover",
/// len)`, through a helper that first makes the id a `SharedString` with
/// `shared`. The cover's children name it too, as the group whose hover they
/// follow, through helpers that take more arguments. Returns the call's index
/// in `flow.calls`.
fn cover_id(ix: &Index<'_>, abi: Abi, flow: &Flow, shared: usize) -> Found<usize> {
   const ID: &[u8] = PLAY_COVER;
   let more = abi.reg(3);
   let sites = flow
      .calls
      .iter()
      .enumerate()
      .filter(|(_, c)| {
         matches!(c.int(1), Some(Val::Addr(at))
            if usize::try_from(at).is_ok_and(|at| ix.image.read(at, ID.len()) == Some(ID)))
            && c.int(2) == Some(Val::Imm(ID.len() as u64))
      })
      .filter_map(|(at, c)| {
         let callee = ix.function(c.target?)?;
         let head = decode(ix, callee)?;
         let head = &head[..head.iter().position(flow::is_call)?];
         let three = !head.iter().any(|i| {
            (0..i.op_count()).any(|n| {
               i.op_kind(n) == OpKind::Register && i.op_register(n).full_register() == more
            })
         });
         let makes_id = callee.calls().iter().position(|&call| call == shared);
         three.then_some((at, makes_id?))
      })
      .collect::<Vec<_>>();
   // 2.0.100825 looks the node up before making the id, where the group's
   // helpers make it first.
   let first = sites
      .iter()
      .filter(|&&(_, made)| made == 0)
      .map(|&(at, _)| at)
      .collect();
   let second = sites
      .iter()
      .filter(|&&(_, made)| made == 1)
      .map(|&(at, _)| at)
      .collect();
   only(first, "play cover ids").or_else(|err| only(second, "play cover ids").map_err(|_| err))
}

/// The cover's last `child(cover, node)`: of the calls on the cover's handle
/// after its id that take another node, those to the callee made more than
/// once, the image's and the overlay's, else the last of them. Without such
/// calls, the id's.
fn cover(body: &Body, flow: &Flow, id: usize) -> Found<usize> {
   let Some(cover @ Val::Ret(_)) = flow.calls[id].int(0) else {
      return Err("play cover is not a node handle".to_owned());
   };
   let adds = flow.calls[id + 1..]
      .iter()
      .filter(|c| c.int(0) == Some(cover) && matches!(c.int(1), Some(Val::Ret(_))))
      .filter(|c| c.int(1) != Some(cover))
      .collect::<Vec<_>>();
   let mut targets = adds.iter().filter_map(|c| c.target).collect::<Vec<_>>();
   targets.sort_unstable();
   let repeated = targets
      .chunk_by(|a, b| a == b)
      .filter(|calls| calls.len() >= 2)
      .map(|calls| calls[0])
      .collect::<Vec<_>>();
   let child = match (&repeated[..], &adds[..]) {
      ([], []) => return at_usize(body.code[flow.calls[id].index].ip()),
      // 2.0.100825 adds the image from its source through another call, and
      // only the overlay as a node.
      ([], [.., last]) => return at_usize(body.code[last.index].ip()),
      (&[child], _) => child,
      (..) => return Err(format!("{} play cover child adders", repeated.len())),
   };
   let last = adds
      .iter()
      .rev()
      .find(|c| c.target == Some(child))
      .ok_or("play cover gets no children")?;
   at_usize(body.code[last.index].ip())
}

/// Discord's node constructor, which the renderer calls at least twice with
/// no arguments.
fn node_new(ix: &Index<'_>, render: usize) -> Found<usize> {
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let steps = ix
      .function(render)
      .ok_or("attachment renderer is not a function")?
      .steps();
   let calls = steps
      .iter()
      .enumerate()
      .filter_map(|(at, s)| {
         match s.op {
            Op::Call(callee) => Some((at, callee)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   // Pointer helpers share the shape but take their pointer first.
   let sets_first = |at: usize| {
      steps[at.saturating_sub(3)..at]
         .iter()
         .any(|s| s.writes & 1 << this != 0)
   };
   let mut targets = calls
      .iter()
      .map(|&(_, callee)| callee)
      .filter(|&callee| {
         calls
            .iter()
            .filter(|&&(_, other)| other == callee)
            .all(|&(at, _)| !sets_first(at))
      })
      .collect::<Vec<_>>();
   targets.sort_unstable();
   let found = targets
      .chunk_by(|a, b| a == b)
      .filter(|calls| calls.len() >= 2)
      .map(|calls| calls[0])
      .filter(|&callee| pooled(ix, callee))
      .collect::<Vec<_>>();
   crate::one("node constructor", &found)
}

/// Whether `func`, past leading jumps (build 2383 chains two thunks), takes
/// nothing and first tries its pool, `call; test rax, rax`. macOS keeps frame
/// pointers, so its thunks push and pop `rbp` around the jump.
fn pooled(ix: &Index<'_>, mut func: usize) -> bool {
   const THUNKS: usize = 4;
   for _ in 0..THUNKS {
      let Ok(head) = ix.func(func).map(|f| f.head(4)) else {
         break;
      };
      let Some((jump, target)) = head.iter().enumerate().find_map(|(at, s)| {
         match s.op {
            Op::Jump(target) => Some((at, target)),
            _ => None,
         }
      }) else {
         break;
      };
      let frame = head[..jump].iter().all(|s| {
         matches!(s.native, Native::X86(Mnemonic::Push | Mnemonic::Pop))
            || matches!(s.op, Op::Move { src, .. } if src == ix.isa.sp())
      });
      if !frame {
         break;
      }
      func = target;
   }
   let Ok(head) = ix.func(func).map(|f| f.head(24)) else {
      return false;
   };
   header::takes_nothing(ix, func)
      && head
         .iter()
         .position(|s| matches!(s.op, Op::Call(_)))
         .and_then(|call| head.get(call + 1))
         .is_some_and(|s| matches!(s.native, Native::X86(Mnemonic::Test)))
}

/// The builder's first call cloning one of its arguments into a frame slot,
/// `clone(&mut slot, arg)`, whose slot it later copies whole with `rep
/// movsb`. Build 2383 passes the context on the stack, takes it as an
/// `Option<&Context>` (null for the no-accessory tag) and clones that, so its
/// clone writes the tag for null and otherwise clones the context the same
/// way.
fn context_clone(flow: &Flow) -> Found<(usize, usize)> {
   flow
      .calls
      .iter()
      .find_map(|call| {
         let (Some(Val::Frame(slot)), Some(Val::Arg(_) | Val::Ret(_))) = (call.int(0), call.int(1))
         else {
            return None;
         };
         let size = flow.copies.iter().find_map(|copy| {
            match (copy.src, copy.len) {
               (Some(Val::Frame(from)), Some(Val::Imm(len)))
                  if from == slot && copy.index > call.index =>
               {
                  usize::try_from(len).ok()
               },
               _ => None,
            }
         })?;
         Some((call.target?, size))
      })
      .ok_or_else(|| "video builder does not clone its accessory context".to_owned())
}

/// The video's component wrapper calls the keyed component constructor with
/// its closure vtable as the fifth argument. Returns `(constructor,
/// vtable)`.
fn keyed_component(ix: &Index<'_>, abi: Abi, wrapper: usize) -> Found<(usize, usize)> {
   const VTABLE: usize = 4;
   let body = Body::at(ix, abi, wrapper).ok_or("video component wrapper is unreadable")?;
   body
      .flow(ix)
      .calls
      .iter()
      .find_map(|c| {
         match c.int(VTABLE) {
            Some(Val::Addr(vtable)) => Some((c.target?, usize::try_from(vtable).ok()?)),
            _ => None,
         }
      })
      .ok_or_else(|| "video component wrapper passes no closure vtable".to_owned())
}

/// The functions `func` calls before its last return. Linux builds put
/// unwind cleanup after it, Windows builds in separate funclets.
fn returning_calls(func: Func<'_>) -> Vec<usize> {
   let end = func
      .steps()
      .iter()
      .rev()
      .find(|s| s.op == Op::Ret)
      .map_or(func.end, |s| s.at);
   func
      .calls_at()
      .into_iter()
      .filter(|&(site, _)| site < end)
      .map(|(_, callee)| callee)
      .collect()
}

/// The keyed constructor's sibling that takes its key as a `&str` like it but
/// boxes a node as its fallback: it calls the same key and element helpers
/// and one more, which allocates the node's 8 bytes. Linux builds keep
/// several byte-for-byte equivalent copies of it where Windows folds them,
/// so the copy nearest the keyed constructor, from the same codegen unit,
/// stands for them all.
fn node_component(ix: &Index<'_>, abi: Abi, keyed: usize) -> Found<usize> {
   let calls = returning_calls(
      ix.function(keyed)
         .ok_or("keyed component constructor is not a function")?,
   );
   let (Some(&key), Some(&element)) = (calls.first(), calls.last()) else {
      return Err("keyed component constructor makes no calls".to_owned());
   };
   let boxes_node = |boxer: usize| {
      Body::at(ix, abi, boxer).is_some_and(|body| {
         body
            .flow(ix)
            .calls
            .iter()
            .any(|c| c.int(0) == Some(Val::Imm(8)))
      })
   };
   let mut found = ix
      .call_sites(element)
      .into_iter()
      .filter_map(|site| ix.function(site))
      .filter(|f| f.start != keyed)
      .filter(|f| {
         let mut calls = returning_calls(*f);
         calls.sort_unstable();
         calls.dedup();
         calls.len() == 3
            && calls.contains(&key)
            && calls.contains(&element)
            && calls
               .iter()
               .find(|&&c| c != key && c != element)
               .is_some_and(|&boxer| boxes_node(boxer))
      })
      .map(|f| f.start)
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   found
      .into_iter()
      .min_by_key(|&start| start.abs_diff(keyed))
      .ok_or_else(|| "node component constructors matched 0 times".to_owned())
}

/// The closure's drop releases the component's accessory context with
/// `drop(&mut self.context)`.
fn context_drop(ix: &Index<'_>, vtable: usize, context: usize) -> Found<usize> {
   const RBP: Reg = 5;
   let this = ix.isa.arg(0).ok_or("no first argument register")?;
   let drop = ix
      .image
      .read_usize(vtable)
      .and_then(|drop| ix.function(drop))
      .ok_or("video closure drop is unreadable")?;
   let found = drop
      .steps()
      .windows(2)
      .filter_map(|w| {
         match (w[0].op, w[1].op) {
            (Op::Offset { reg, base, offset }, Op::Call(callee))
               if reg == this
                  && base != ix.isa.sp()
                  && base != RBP
                  && usize::try_from(offset).ok() == Some(context) =>
            {
               Some(callee)
            },
            _ => None,
         }
      })
      .collect();
   only(found, "accessory context drops")
}

/// The push boxes the component by copying it whole with `rep movsb` in its
/// first callee.
fn element_size(ix: &Index<'_>, push: usize) -> Found<usize> {
   let steps = ix
      .function(push)
      .and_then(|f| ix.function(*f.calls().first()?))
      .ok_or("component push makes no calls")?
      .steps();
   locate::copies(ix, &steps, &locate::regs_of(ix, &steps))
      .first()
      .map(|copy| copy.len)
      .filter(|&size| (0x20..=POSTER_ELEMENT_CAP).contains(&size))
      .ok_or_else(|| "component element size is unknown".to_owned())
}

/// The one callee of `attachment` called exactly twice by it and its callees,
/// making the favorite's two Strings: both from `attachment` up to build
/// 2383, the source through a media proxy helper that falls back to the
/// constructor on 2498. Linux and macOS builds put unwind cleanup after the
/// return, so only calls before it count.
fn string_constructor(ix: &Index<'_>, attachment: Func<'_>) -> Found<usize> {
   let direct = returning_calls(attachment);
   let calls = direct
      .iter()
      .filter_map(|&callee| ix.function(callee))
      .flat_map(returning_calls)
      .chain(direct.iter().copied())
      .collect::<Vec<_>>();
   let twice = direct
      .iter()
      .copied()
      .filter(|callee| calls.iter().filter(|other| *other == callee).count() == 2)
      .collect();
   only(twice, "twice-called String constructor")
}

/// The media `Vec`'s stride: an `imul reg, reg, size` in a small callee of the
/// builder that also loads `size` as an argument.
fn item_stride(ix: &Index<'_>, abi: Abi, build: Func<'_>) -> Found<usize> {
   let args = abi
      .regs()
      .iter()
      .filter_map(|reg| u8::try_from(reg.number()).ok())
      .collect::<Vec<_>>();
   let mut sizes = Vec::new();
   for func in build
      .calls()
      .into_iter()
      .filter_map(|callee| ix.function(callee))
   {
      if func.size() > 160 {
         continue;
      }
      let steps = func.steps();
      for insn in decode(ix, func).into_iter().flatten() {
         if insn.mnemonic() != Mnemonic::Imul
            || !matches!(
               insn.op2_kind(),
               OpKind::Immediate32 | OpKind::Immediate32to64
            )
         {
            continue;
         }
         let size = insn.immediate32();
         if size > 128
            && steps.iter().any(|s| {
               matches!(s.op, Op::Imm { reg, value } if value == u64::from(size) && args.contains(&reg))
            })
         {
            sizes.push(size as usize);
         }
      }
   }
   only(sizes, "media vector strides")
}

#[cfg(test)]
mod tests {
   use super::{
      GifLayout,
      validate_ranges,
   };

   #[test]
   fn media_fields_cannot_overlap_or_leave_the_allocation() {
      assert!(validate_ranges(32, &mut [(24, 8), (0, 24)]).is_ok());
      assert!(validate_ranges(32, &mut [(0, 24), (16, 8)]).is_err());
      assert!(validate_ranges(32, &mut [(24, 9)]).is_err());
      assert!(validate_ranges(usize::MAX, &mut [(usize::MAX - 3, 8)]).is_err());
   }

   #[test]
   fn gif_favorite_size_covers_its_last_field() {
      assert_eq!(GifLayout::new([0, 24, 48, 52, 56]).unwrap().size, 64);
      assert!(GifLayout::new([0, 16, 48, 52, 56]).is_err());
   }
}
