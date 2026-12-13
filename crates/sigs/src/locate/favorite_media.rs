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
      debug_layout::{
         self,
         Field,
      },
      header,
      serde_layout,
   },
   only,
};

/// What the builder's animated format calls take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AnimatedTest {
   /// `(url, len, proxy, proxy_len, flagged) -> bool`, testing the first
   /// non-empty URL.
   Pick,
   /// `(url, len, ext, ext_len) -> bool` with `gif`, after the caller picks
   /// the URL, and the caller ORs in the animated flag (101557).
   Extension,
}

/// How the click wrapper `clickable` takes the renderer's `!playing` flag.
#[derive(
   Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum ClickFlag {
   /// `(builder, clickable, captures)`, the captures holding the item second.
   Byte,
   /// `(builder, &(&clickable, captures...))`, the item third (101557).
   Pointer,
}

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
   pub animated_test:       AnimatedTest,
   pub render:              usize,
   pub clickable:           usize,
   pub click_flag:          ClickFlag,
   pub animation:           usize,
   pub item_size:           usize,
   pub url:                 usize,
   pub favorite:            usize,
   pub width:               usize,
   pub height:              usize,
   pub kind:                usize,
   pub image_kind:          u8,
   pub gif:                 GifLayout,
   /// `None` where the video render takes a shape the locator does not know
   /// (from build 101321 it reaches the accessory through a trait object),
   /// leaving the inline player without a star.
   pub video:               Option<VideoStar>,
   /// `None` where the poster's video builder takes a shape the locator does
   /// not know, leaving the other stars on.
   pub poster:              Option<PosterStar>,
}

/// `GifFavorite { url: String, src: String, width: u32, height: u32, video:
/// bool }`'s field offsets and size. From build 101321 it also carries the
/// picker's `gif_src: String`.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct GifLayout {
   pub url:     usize,
   pub src:     usize,
   pub gif_src: Option<usize>,
   pub width:   usize,
   pub height:  usize,
   pub video:   usize,
   pub size:    usize,
}

/// Room the runtime reserves for a `GifFavorite` it builds.
pub const GIF_CAP: usize = 0x80;

/// `GifFavorite`'s layout from its `Debug` impl, its Strings checked against
/// the String `Debug` shape.
pub fn gif_favorite(ix: &Index<'_>) -> Found<GifLayout> {
   let names: [&[u8]; 5] = [b"url", b"src", b"width", b"height", b"video"];
   let [url, src, width, height, video] =
      <[Field; 5]>::try_from(debug_layout::fields(ix, b"GifFavorite", &names)?)
         .map_err(|_| "GifFavorite Debug fields miscounted".to_owned())?;
   let gif_src = debug_layout::fields(ix, b"GifFavorite", &[b"gif_src"])
      .ok()
      .and_then(|found| found.first().copied());
   for string in [Some(url), Some(src), gif_src].into_iter().flatten() {
      if !debugs_string(ix, string) {
         return Err("GifFavorite's Strings are not the String layout".to_owned());
      }
   }
   let mut fields = vec![
      (url.offset, 24),
      (src.offset, 24),
      (width.offset, 4),
      (height.offset, 4),
      (video.offset, 1),
   ];
   fields.extend(gif_src.map(|field| (field.offset, 24)));
   let size = gif_size(&mut fields)?;
   Ok(GifLayout {
      url: url.offset,
      src: src.offset,
      gif_src: gif_src.map(|field| field.offset),
      width: width.offset,
      height: height.offset,
      video: video.offset,
      size,
   })
}

/// The size of a `GifFavorite` with `fields`, as `(offset, len)`, rounded to
/// its 8-byte alignment.
fn gif_size(fields: &mut [(usize, usize)]) -> Found<usize> {
   let size = fields
      .iter()
      .map(|&(at, len)| at + len)
      .max()
      .unwrap_or_default()
      .next_multiple_of(8);
   validate_ranges(size, fields)?;
   if size > GIF_CAP {
      return Err(format!("GifFavorite is {size:#x} bytes"));
   }
   Ok(size)
}

/// Whether `field`'s `Debug` vtable formats a `String { cap, ptr, len }`: it
/// passes the words at 8 and 16 of one pointer on to `str`'s.
fn debugs_string(ix: &Index<'_>, field: Field) -> bool {
   let steps = field.fmt_head(ix);
   steps.iter().any(|ptr| {
      matches!(ptr.op, Op::Load { base, offset: 8, size: 8, .. }
      if steps.iter().any(|len| {
         matches!(len.op, Op::Load { base: other, offset: 16, size: 8, .. } if other == base)
      }))
   })
}

/// Whether `field`'s `Debug` vtable formats an `Option` whose `None` is a
/// first word of `u64::MAX`, the niche the runtime tests and fills.
fn debugs_max_niche(ix: &Index<'_>, field: Field) -> bool {
   field.fmt_head(ix).iter().any(|step| {
      matches!(step.op, Op::CmpMem {
         offset: 0,
         size: 8,
         value: u64::MAX,
         ..
      })
   })
}

/// `MediaItem`'s field offsets, `MediaKind::Image` and `GifFavorite`'s layout.
struct MediaLayout {
   url:        usize,
   favorite:   usize,
   kind:       usize,
   animation:  usize,
   width:      usize,
   height:     usize,
   image_kind: u8,
   gif:        GifLayout,
}

/// The layout from the `Debug` impls, else from the serde impls that builds
/// before 101321 keep and whose `Debug` impls do not decode.
fn media_layout(ix: &Index<'_>) -> Found<MediaLayout> {
   debug_media_layout(ix).or_else(|debug| {
      serde_media_layout(ix).map_err(|serde| format!("{debug}, and from serde: {serde}"))
   })
}

fn debug_media_layout(ix: &Index<'_>) -> Found<MediaLayout> {
   let names: [&[u8]; 6] = [
      b"url",
      b"gif_favorite",
      b"kind",
      b"animation",
      b"width",
      b"height",
   ];
   let [url, favorite, kind, animation, width, height] =
      <[Field; 6]>::try_from(debug_layout::fields(ix, b"MediaItem", &names)?)
         .map_err(|_| "MediaItem Debug fields miscounted".to_owned())?;
   let gif = gif_favorite(ix)?;
   if !debugs_string(ix, url) {
      return Err("MediaItem's url is not the String layout".to_owned());
   }
   if favorite.size(ix) != Some(gif.size) || !debugs_max_niche(ix, favorite) {
      return Err(
         "MediaItem's gif_favorite is not an Option<GifFavorite> with a u64::MAX niche".to_owned(),
      );
   }
   Ok(MediaLayout {
      url: url.offset,
      favorite: favorite.offset,
      kind: kind.offset,
      animation: animation.offset,
      width: width.offset,
      height: height.offset,
      image_kind: debug_layout::variant(ix, kind, b"Image")?,
      gif,
   })
}

fn serde_media_layout(ix: &Index<'_>) -> Found<MediaLayout> {
   let fields = serde_layout::serializer(ix, b"MediaItem", &[
      b"url",
      b"kind",
      b"playable",
      b"gif_favorite",
   ])?
   .steps();
   let field = |name: &[u8]| serde_layout::offset(ix, &fields, name);
   let favorite = field(b"gif_favorite")?;
   let names: [&[u8]; 5] = [b"url", b"src", b"width", b"height", b"video"];
   let gif_fields = serde_layout::serializer(ix, b"GifFavorite", &names)?.steps();
   let mut offsets = [0; 5];
   for (offset, name) in offsets.iter_mut().zip(names) {
      *offset = serde_layout::offset(ix, &gif_fields, name)?;
   }
   let [url, src, width, height, video] = offsets;
   let size = gif_size(&mut [(url, 24), (src, 24), (width, 4), (height, 4), (video, 1)])?;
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
   Ok(MediaLayout {
      url: field(b"url")?,
      favorite,
      kind: field(b"kind")?,
      animation: field(b"animation")?,
      width: field(b"width")?,
      height: field(b"height")?,
      image_kind: media_kind(ix, b"image")?,
      gif: GifLayout {
         url,
         src,
         gif_src: None,
         width,
         height,
         video,
         size,
      },
   })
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

pub fn favorite_media(ix: &Index<'_>) -> Found<FavoriteMedia> {
   let abi = Abi::of(ix.isa)?;
   let MediaLayout {
      url,
      favorite,
      kind,
      animation,
      width,
      height,
      image_kind,
      gif,
   } = media_layout(ix)?;

   let (build, attachment, animated_test) = media_builder(ix, &gif)?;
   let string_from_slice = string_constructor(ix, attachment)?;
   let (animated_call, embed_animated_call) = match animated_test {
      Ok(test) => (animated_check(build, test)?, embed_animated_check(ix, build, test)?),
      Err(()) => extension_checks(ix, abi, build)?,
   };
   let (accessory, gif_format, animated) = accessory_selector(ix, abi)?;
   let video = video_star(ix, abi, accessory, animated).ok();
   let render = attachment_renderer(ix, animation)?;
   let poster = video
      .as_ref()
      .and_then(|video| poster_star(ix, abi, render, video).ok());
   let (clickable, click_flag) = clickable_wrapper(ix, abi, render)?;
   let item_size = item_stride(ix, abi, build)?;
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
      animated_test: match animated_test {
         Ok(_) => AnimatedTest::Pick,
         Err(()) => AnimatedTest::Extension,
      },
      render,
      clickable,
      click_flag,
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
   /// The accessory context, whose `no_accessory` tag means Discord draws
   /// none. Component offsets: the optional `GifFavorite`, the media id, the
   /// source `String` and the `f32` width then height.
   pub context:      VideoContext,
   pub no_accessory: u32,
   pub favorite:     usize,
   pub id:           usize,
   pub src:          usize,
   pub size:         usize,
}

/// Where the video component keeps the star selector's context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum VideoContext {
   /// Inline at this component offset.
   Field(usize),
   /// At the start of the value of the `Rc<dyn _>` at this component offset,
   /// whose vtable method checks the tag and calls the selector (101321).
   Shared(usize),
}

/// The render's return slot and component, after the hidden return pointer.
const SRET: usize = 0;
const COMPONENT: usize = 1;

/// The other caller of the star selector besides the animated media render,
/// which passes it `(out, context, component.favorite, component.id, ...)`:
/// the render itself with `&component.context`, or a method of the
/// component's `Rc<dyn _>` that the render calls.
fn video_star(ix: &Index<'_>, abi: Abi, accessory: usize, animated: usize) -> Found<VideoStar> {
   let sites = ix
      .call_sites(accessory)
      .into_iter()
      .filter_map(|site| Some((ix.function(site)?.start, site)))
      .filter(|&(start, _)| start != animated)
      .collect();
   let (caller, select) = only(sites, "video accessory callers")?;
   if let Some(tag) = context_tag(ix, caller) {
      return shared_video_star(ix, abi, caller, tag);
   }
   let render = caller;
   let body = Body::at(ix, abi, render).ok_or("video render is unreadable")?;
   let flow = body.flow(ix);
   let call = flow
      .calls
      .iter()
      .find(|c| body.code[c.index].ip() == select as u64)
      .ok_or("video accessory call is not an instruction")?;
   let Some(Val::FieldAddr(COMPONENT, context)) = call.int(1) else {
      return Err("video accessory has no context".to_owned());
   };
   let no_accessory = flow
      .compares
      .iter()
      .find(|c| c.value == Some(Val::Field(COMPONENT, context)))
      .and_then(|c| u32::try_from(c.imm?).ok())
      .ok_or("video render does not test its context")?;
   video_parts(
      ix,
      render,
      (&body, &flow, call),
      VideoContext::Field(at_offset(context)?),
      no_accessory,
      None,
   )
}

/// The tag a small method compares its context, its second argument, with
/// before handing it to the selector.
fn context_tag(ix: &Index<'_>, method: usize) -> Option<u32> {
   let context = ix.isa.arg(1)?;
   let func = ix.function(method).filter(|func| func.size() <= 128)?;
   func.head(8).iter().find_map(|step| {
      match step.op {
         Op::CmpMem {
            base,
            offset: 0,
            size: 4,
            value,
         } if base == context => u32::try_from(value).ok(),
         _ => None,
      }
   })
}

/// The render that names its element `media-{}-{}-autoplay` and calls
/// `method` through the vtable of the component's `Rc<dyn _>`, the field
/// after its value pointer.
fn shared_video_star(ix: &Index<'_>, abi: Abi, method: usize, tag: u32) -> Found<VideoStar> {
   const TEMPLATE: &[u8] = b"\x06media-\xc0\x01-\xc0\t-autoplay";
   let template = crate::one("video element id template", &ix.text(TEMPLATE))?;
   let render = ix
      .loaders(template..template + 1)
      .one("video element id renders")?
      .start;
   let body = Body::at(ix, abi, render).ok_or("video render is unreadable")?;
   let flow = body.flow(ix);
   let slots = ix.image.pointers_to(method);
   let calls = flow
      .calls
      .iter()
      .enumerate()
      .filter_map(|(at, call)| {
         let Some(Val::Inner(COMPONENT, vtable, offset)) = call.via else {
            return None;
         };
         let offset = usize::try_from(offset).ok()?;
         slots
            .iter()
            .any(|&slot| slot.checked_sub(offset).is_some_and(|table| is_vtable(ix, table)))
            .then_some((at, vtable))
      })
      .collect();
   let (at, vtable) = only(calls, "video accessory method calls")?;
   let call = &flow.calls[at];
   let (src, size) = props_args(&flow)?;
   let shared = vtable
      .checked_sub(8)
      .ok_or("video accessory vtable is not a field")?;
   video_parts(
      ix,
      render,
      (&body, &flow, call),
      VideoContext::Shared(at_offset(shared)?),
      tag,
      Some((src, size)),
   )
}

/// The player props the render fills in its frame: the source as a `&str`
/// borrowing the component's `String`, then the `f32` width and height.
fn props_args(flow: &Flow) -> Found<(usize, usize)> {
   let field = |slot: i64, size: usize| {
      flow.fills.iter().find_map(|fill| {
         match fill.value {
            Val::Field(COMPONENT, at) if fill.slot == slot && fill.size == size => Some(at),
            _ => None,
         }
      })
   };
   let found = flow
      .fills
      .iter()
      .filter_map(|fill| {
         let Val::Field(COMPONENT, width) = fill.value else {
            return None;
         };
         if fill.size != 4 || field(fill.slot + 4, 4) != Some(width + 4) {
            return None;
         }
         let ptr = field(fill.slot - 16, 8)?;
         (field(fill.slot - 8, 8) == Some(ptr + 8)).then(|| (ptr.checked_sub(8), width))
      })
      .filter_map(|(src, width)| Some((src?, width)))
      .collect::<std::collections::BTreeSet<_>>()
      .into_iter()
      .collect();
   let (src, size) = only(found, "video props sizes")?;
   Ok((at_offset(src)?, at_offset(size)?))
}

/// A `dyn` vtable's header: a drop function or none, then the value's size
/// and its power-of-two alignment.
fn is_vtable(ix: &Index<'_>, table: usize) -> bool {
   let word = |at| ix.image.read_usize(table + at);
   matches!(
      (word(0), word(8), word(16)),
      (Some(drop), Some(1..=0x10000), Some(align))
         if (drop == 0 || ix.image.is_code(drop)) && align.is_power_of_two() && align <= 4096
   )
}

/// The parts both renders share, from their accessory `call`.
fn video_parts(
   ix: &Index<'_>,
   render: usize,
   (body, flow, call): (&Body, &Flow, &flow::Call),
   context: VideoContext,
   no_accessory: u32,
   props: Option<(usize, usize)>,
) -> Found<VideoStar> {
   let Some(Val::FieldAddr(COMPONENT, favorite)) = call.int(2) else {
      return Err("video accessory has no metadata".to_owned());
   };
   let Some(Val::Frame(out)) = call.int(0) else {
      return Err("video accessory has no slot".to_owned());
   };
   let Some(Val::Field(COMPONENT, id)) = call.int(3) else {
      return Err("video accessory id is not a field".to_owned());
   };
   let (finish, children) = player_finish(body, flow, out)?;
   let (src, size) = match props {
      Some(props) => props,
      None => media_args(flow, id)?,
   };
   Ok(VideoStar {
      render,
      finish,
      children,
      div_size: div_size(ix, children)?,
      context,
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
///
/// From build 101321 the renderer calls it through its item's trait object,
/// so where no callee has its shape, every small function with a byte compare
/// in its head is tried.
fn accessory_selector(ix: &Index<'_>, abi: Abi) -> Found<(usize, u8, usize)> {
   const HEAD: usize = 12;
   let render = ix.literal(b"media-anim-").one("animated media renderer")?;
   let shaped = |func: Func<'_>| Some((func.start, accessory_format(ix, abi, func)?));
   let mut selectors = render
      .calls()
      .into_iter()
      .filter_map(|target| shaped(ix.function(target)?))
      .collect::<Vec<_>>();
   if selectors.is_empty() {
      selectors = ix
         .heads(HEAD, |head| {
            head.iter().any(|step| {
               matches!(
                  step.op,
                  Op::Cmp {
                     value: 0..=0xFF,
                     ..
                  } | Op::CmpMem { size: 1, .. }
               )
            })
         })
         .iter()
         .filter(|func| func.size() <= 256)
         .filter_map(|&func| shaped(func))
         .collect();
   }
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
/// 101557 inlines the wrapper into the closure, which stores the inverted
/// byte and calls the wrapper's callee with a pointer to it first in the
/// captures it passes.
fn clickable_wrapper(ix: &Index<'_>, abi: Abi, render: usize) -> Found<(usize, ClickFlag)> {
   let flag = abi.reg(1);
   let writes = |insn: &Instruction, reg: Register| {
      insn.op0_kind() == OpKind::Register && insn.op0_register().full_register() == reg
   };
   let render = ix
      .function(render)
      .ok_or("attachment renderer is not a function")?;
   let mut callees = render.calls();
   callees.sort_unstable();
   callees.dedup();
   let found = callees
      .into_iter()
      .filter_map(|callee| {
         let code = ix
            .function(callee)
            .filter(|func| func.size() <= 1024)
            .and_then(|func| decode(ix, func))?;
         code.iter().enumerate().find_map(|(at, load)| {
            let reg = load.op0_register().full_register();
            let loads_byte = load.op0_kind() == OpKind::Register
               && load.op1_kind() == OpKind::Memory
               && load.memory_size().size() == 1
               && matches!(load.mnemonic(), Mnemonic::Mov | Mnemonic::Movzx);
            if !loads_byte {
               return None;
            }
            let rest = &code[at + 1..];
            let invert = rest.iter().position(|i| writes(i, reg) || flow::is_call(i))?;
            let inverts = rest[invert].mnemonic() == Mnemonic::Xor
               && writes(&rest[invert], reg)
               && rest[invert].try_immediate(1).is_ok_and(|imm| imm == 1);
            if !inverts {
               return None;
            }
            // The flag must still be in its register at the next call, or
            // stored as a byte before it.
            let stores = |i: &Instruction| {
               i.mnemonic() == Mnemonic::Mov
                  && i.op0_kind() == OpKind::Memory
                  && i.op1_kind() == OpKind::Register
                  && i.op1_register().full_register() == reg
                  && i.memory_size().size() == 1
            };
            let rest = &rest[invert + 1..];
            let next = rest
               .iter()
               .position(|i| writes(i, reg) || flow::is_call(i) || stores(i))?;
            if reg == flag && flow::is_call(&rest[next]) {
               return Some((flow::callee(ix, &rest[next])?, ClickFlag::Byte));
            }
            if !stores(&rest[next]) {
               return None;
            }
            let call = rest[next..].iter().position(flow::is_call)?;
            Some((flow::callee(ix, &rest[next + call])?, ClickFlag::Pointer))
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
/// builder calls both and names `.gif`. 101557 inlines the test into the
/// builder, which passes `gif` to an extension helper instead (`Err(())`).
fn media_builder<'a>(
   ix: &'a Index<'a>,
   gif: &GifLayout,
) -> Found<(Func<'a>, Func<'a>, Result<usize, ()>)> {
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
   let builders = || {
      attachment
         .callers()
         .filter(|func| loads_prefix(ix, func, b".gif"))
   };
   let Ok(build) = builders()
      .filter(|func| func.calls().iter().any(|c| tests.contains(c)))
      .one("media list builder")
   else {
      let abi = Abi::of(ix.isa)?;
      let build = builders()
         .filter(|func| !extension_calls(ix, abi, func.start).is_empty())
         .one("media list builder")?;
      return Ok((build, attachment, Err(())));
   };
   let calls = build.calls();
   let test = tests
      .into_iter()
      .filter(|test| calls.contains(test))
      .collect();
   Ok((build, attachment, Ok(only(test, "animated format check")?)))
}

/// The sites in `func` that call a helper with `("gif", 3)` as its third
/// and fourth arguments, the extension a URL is tested for.
fn extension_calls(ix: &Index<'_>, abi: Abi, func: usize) -> Vec<usize> {
   let Some(body) = Body::at(ix, abi, func) else {
      return Vec::new();
   };
   body
      .flow(ix)
      .calls
      .iter()
      .filter(|call| {
         let gif = match call.int(2) {
            Some(Val::Addr(at)) => usize::try_from(at)
               .ok()
               .and_then(|at| ix.image.read(at, 3))
               .is_some_and(|text| text == b"gif"),
            _ => false,
         };
         gif && call.int(3) == Some(Val::Imm(3))
      })
      .filter_map(|call| usize::try_from(body.code[call.index].ip()).ok())
      .collect()
}

/// The builder's one `gif` extension test for an attachment, and the one in
/// the embed media helper, which only the builder calls. The item push and
/// attachment favorite helpers test too and have other callers.
fn extension_checks(ix: &Index<'_>, abi: Abi, build: Func<'_>) -> Found<(usize, usize)> {
   let site = only(extension_calls(ix, abi, build.start), "builder gif extension tests")?;
   let mut callees = build.calls();
   callees.sort_unstable();
   callees.dedup();
   let embed = callees
      .into_iter()
      .filter(|&callee| {
         callee != build.start
            && ix
               .call_sites(callee)
               .into_iter()
               .all(|site| ix.function(site).is_some_and(|func| func.start == build.start))
      })
      .flat_map(|callee| extension_calls(ix, abi, callee))
      .collect();
   Ok((site, only(embed, "embed gif extension tests")?))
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
   pub cover:        usize,
   /// `() -> node`, a fresh node.
   pub node_new:     usize,
   pub component:    PosterComponent,
   /// `(node, &component) -> node`, moving the component into `node`.
   pub push:         usize,
   pub element_size: usize,
   pub context:      PosterContext,
}

/// How the runtime makes a keyed component around the closure in `rc`,
/// holding `node` as its fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PosterComponent {
   /// `(out, key, len, rc, vtable, node) -> out`.
   Str(usize),
   /// `key(&mut id, key, len)`, then `component(out, &id, rc, vtable, node)
   /// -> out`, which moves the id. 101557 inlines the `&str` constructor on
   /// Windows and macOS.
   Id {
      key:       usize,
      component: usize,
   },
   /// `(out, key, len, rc, vtable, &fallback) -> out`, the fallback an enum
   /// of up to `size` bytes whose variant `tag` holds the node boxed at +8
   /// (101557 on macOS).
   Fallback {
      component: usize,
      tag:       u64,
      size:      usize,
   },
}

/// How a poster's star keeps the accessory context the renderer was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PosterContext {
   /// The context itself, `size` bytes copied with `clone(out, &context)`
   /// and released with `drop(&mut context)`.
   Copied {
      clone: usize,
      drop:  usize,
      size:  usize,
   },
   /// A `&dyn _` at `data`, its vtable in the next word, whose method at
   /// `method` returns the accessory context as a new `Rc<dyn _>` that
   /// `drop(&mut rc)` releases (101321).
   Shared {
      data:   usize,
      method: usize,
      drop:   usize,
   },
}

/// [`FavoriteMedia::poster`] with why it is `None`, for `sigscan check`.
pub fn poster(ix: &Index<'_>, found: &FavoriteMedia) -> Found<PosterStar> {
   let video = video(ix, found)?;
   poster_star(ix, Abi::of(ix.isa)?, found.render, &video)
}

/// [`FavoriteMedia::video`] with why it is `None`, for `sigscan check`.
pub fn video(ix: &Index<'_>, found: &FavoriteMedia) -> Found<VideoStar> {
   let abi = Abi::of(ix.isa)?;
   let (_, _, animated) = accessory_selector(ix, abi)?;
   video_star(ix, abi, found.accessory, animated)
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
   let context = match video.context {
      VideoContext::Field(context) => {
         let (clone, size) =
            context_clone(&builder_flow).map_err(|err| format!("{err} ({builder_at:#x})"))?;
         if size > POSTER_CONTEXT_CAP {
            return Err(format!("accessory context is {size:#x} bytes"));
         }
         PosterContext::Copied {
            clone,
            drop: context_drop(ix, vtable, context)?,
            size,
         }
      },
      VideoContext::Shared(context) => {
         let (data, method) = context_method(&builder_flow)?;
         PosterContext::Shared {
            data,
            method,
            drop: context_drop(ix, vtable, context)?,
         }
      },
   };
   let shared = ix
      .function(keyed)
      .and_then(|f| f.calls().first().copied())
      .ok_or("keyed component constructor makes no calls")?;
   Ok(PosterStar {
      cover: play_cover(ix, abi, &body, &flow, shared)?,
      node_new: node_new(ix, render)?,
      component: node_component(ix, abi, keyed)?,
      push,
      element_size: element_size(ix, abi, push)?,
      context,
   })
}

/// The builder's one call through a vtable read from an argument, passing
/// the data pointer before that vtable: `context.provider.method(data)`,
/// which returns the accessory context as an `Rc<dyn _>`. Returns `(data,
/// method)` offsets.
fn context_method(flow: &Flow) -> Found<(usize, usize)> {
   let found = flow
      .calls
      .iter()
      .filter_map(|call| {
         let Some(Val::Inner(arg, vtable, method)) = call.via else {
            return None;
         };
         let data = vtable.checked_sub(8)?;
         if call.int(0) != Some(Val::Field(arg, data)) {
            return None;
         }
         Some((usize::try_from(data).ok()?, usize::try_from(method).ok()?))
      })
      .collect();
   only(found, "accessory context provider calls")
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
               && matches!(w[2].op0_kind(), OpKind::Register | OpKind::Memory));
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
   // 2.0.100825 looks the node up before making the id, and 101557 on macOS
   // makes one more call first, where the group's helpers make it first.
   let made = |calls: usize| {
      sites
         .iter()
         .filter(|&&(_, made)| made == calls)
         .map(|&(at, _)| at)
         .collect::<Vec<_>>()
   };
   only(made(0), "play cover ids").or_else(|err| {
      (1..=2)
         .find_map(|calls| only(made(calls), "play cover ids").ok())
         .ok_or(err)
   })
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
   // Pointer helpers share the shape but take their pointer first. A call or
   // jump between ends the setup.
   let sets_first = |at: usize| {
      steps[at.saturating_sub(3)..at]
         .iter()
         .rev()
         .take_while(|s| !matches!(s.op, Op::Call(_) | Op::Jump(_) | Op::Ret))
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
fn node_component(ix: &Index<'_>, abi: Abi, keyed: usize) -> Found<PosterComponent> {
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
   if let Some(start) = found.into_iter().min_by_key(|&start| start.abs_diff(keyed)) {
      return Ok(PosterComponent::Str(start));
   }
   id_component(ix, abi, keyed, element)
      .map(|component| PosterComponent::Id { key, component })
      .or_else(|err| fallback_component(ix, abi, (keyed, key, element)).map_err(|_| err))
}

/// The keyed constructor's sibling that makes the key from its second and
/// third arguments like it, copies its sixth, the fallback, whole, and calls
/// the same element helper.
fn fallback_component(
   ix: &Index<'_>,
   abi: Abi,
   (keyed, key, element): (usize, usize, usize),
) -> Found<PosterComponent> {
   const FALLBACK: usize = 5;
   let mut found = ix
      .call_sites(key)
      .into_iter()
      .filter_map(|site| ix.function(site))
      .map(|f| f.start)
      .filter(|&start| start != keyed)
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   let sized = found
      .into_iter()
      .filter_map(|start| {
         let flow = Body::at(ix, abi, start)?.flow(ix);
         let makes_key = flow.calls.first().is_some_and(|c| {
            c.target == Some(key)
               && c.int(1) == Some(Val::Arg(1))
               && c.int(2) == Some(Val::Arg(2))
         });
         let size = flow.calls.iter().find_map(|c| {
            match (c.int(1), c.int(2)) {
               (Some(Val::Arg(FALLBACK)), Some(Val::Imm(size))) => usize::try_from(size).ok(),
               _ => None,
            }
         })?;
         let builds = flow.calls.iter().any(|c| c.target == Some(element));
         (makes_key && builds && size <= POSTER_ELEMENT_CAP).then_some((start, size))
      })
      .collect();
   let (component, size) = only(sized, "fallback component constructors")?;
   Ok(PosterComponent::Fallback {
      component,
      tag: fallback_tag(ix, abi, component)?,
      size,
   })
}

/// The variant that boxes a node, as callers of `component`'s wrappers fill
/// it: the tag they write at the start of the fallback they pass.
fn fallback_tag(ix: &Index<'_>, abi: Abi, component: usize) -> Found<u64> {
   const FALLBACK: usize = 5;
   let starts = |callee: usize| {
      let mut starts = ix
         .call_sites(callee)
         .into_iter()
         .filter_map(|site| ix.function(site))
         .map(|f| f.start)
         .collect::<Vec<_>>();
      starts.sort_unstable();
      starts.dedup();
      starts
   };
   let mut tags = Vec::new();
   for wrapper in starts(component) {
      for caller in starts(wrapper) {
         let Some(body) = Body::at(ix, abi, caller) else {
            continue;
         };
         let flow = body.flow(ix);
         for call in flow.calls.iter().filter(|c| c.target == Some(wrapper)) {
            let Some(Val::Frame(slot)) = call.int(FALLBACK) else {
               continue;
            };
            tags.extend(flow.fills.iter().filter_map(|fill| {
               match fill.value {
                  Val::Imm(tag) if fill.slot == slot && fill.size == 8 => Some(tag),
                  _ => None,
               }
            }));
         }
      }
   }
   tags.sort_unstable();
   tags.dedup();
   only(tags, "boxed node fallback tags")
}

/// The sibling taking the key already made, `(out, &id, rc, vtable, node)`:
/// it hands its fifth argument, the node, straight to the element helper.
fn id_component(ix: &Index<'_>, abi: Abi, keyed: usize, element: usize) -> Found<usize> {
   const NODE: usize = 4;
   let mut found = ix
      .call_sites(element)
      .into_iter()
      .filter_map(|site| ix.function(site))
      .filter(|f| f.start != keyed)
      .map(|f| f.start)
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   found.retain(|&start| {
      Body::at(ix, abi, start).is_some_and(|body| {
         body
            .flow(ix)
            .calls
            .iter()
            .any(|c| c.target == Some(element) && c.int(1) == Some(Val::Arg(NODE)))
      })
   });
   only(found, "node component constructors")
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
/// first callee. 101557 on Windows copies it in the push itself with
/// `memcpy(slot, component, size)`.
fn element_size(ix: &Index<'_>, abi: Abi, push: usize) -> Found<usize> {
   let fits = |size: usize| (0x20..=POSTER_ELEMENT_CAP).contains(&size);
   let steps = ix
      .function(push)
      .and_then(|f| ix.function(*f.calls().first()?))
      .ok_or("component push makes no calls")?
      .steps();
   if let Some(size) = locate::copies(ix, &steps, &locate::regs_of(ix, &steps))
      .first()
      .map(|copy| copy.len)
      .filter(|&size| fits(size))
   {
      return Ok(size);
   }
   Body::at(ix, abi, push)
      .and_then(|body| {
         let call = body.flow(ix).calls.into_iter().next()?;
         let Some(Val::Imm(size)) = call.int(2) else {
            return None;
         };
         (call.int(1) == Some(Val::Arg(1))).then(|| usize::try_from(size).ok())?
      })
      .filter(|&size| fits(size))
      .ok_or_else(|| "component element size is unknown".to_owned())
}

/// The one callee of `attachment` called exactly twice by it and its callees,
/// making the favorite's two Strings: both from `attachment` up to build
/// 2383, the source through a media proxy helper that falls back to the
/// constructor on 2498. Linux and macOS builds put unwind cleanup after the
/// return, so only calls before it count. 101557 inlines the constructor, so
/// the two twice-called callees are its allocation and copy.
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
      .collect::<Vec<_>>();
   let abi = Abi::of(ix.isa)?;
   if let [constructor] = twice[..]
      && copies_slice(ix, abi, constructor)
   {
      return Ok(constructor);
   }
   twice
      .iter()
      .find_map(|&alloc| inlined_string_constructor(ix, abi, alloc))
      .ok_or_else(|| format!("twice-called String constructor matched {} times", twice.len()))
}

/// Whether `func`, taking `(out, ptr, len)`, copies `len` bytes from `ptr`.
fn copies_slice(ix: &Index<'_>, abi: Abi, func: usize) -> bool {
   Body::at(ix, abi, func).is_some_and(|body| {
      body.flow(ix).calls.iter().any(|call| {
         call.int(1) == Some(Val::Arg(1)) && call.int(2) == Some(Val::Arg(2))
      })
   })
}

/// The lowest of the small `(out, ptr, len) -> out` functions that allocate
/// `len` bytes with `alloc` and copy `ptr` into them, the constructor most
/// callers inline.
fn inlined_string_constructor(ix: &Index<'_>, abi: Abi, alloc: usize) -> Option<usize> {
   let mut found = ix
      .call_sites(alloc)
      .into_iter()
      .filter_map(|site| ix.function(site))
      .filter(|func| func.size() <= 256)
      .map(|func| func.start)
      .collect::<Vec<_>>();
   found.sort_unstable();
   found.dedup();
   found.into_iter().find(|&start| {
      copies_slice(ix, abi, start)
         && Body::at(ix, abi, start).is_some_and(|body| {
            body.flow(ix).calls.iter().any(|call| {
               call.target == Some(alloc) && call.int(1) == Some(Val::Arg(2))
            })
         })
   })
}

/// The media `Vec`'s stride: an `imul reg, reg, size` in a small callee of the
/// builder that also loads `size` as an argument. 101557 grows and frees the
/// `Vec` through generic helpers, so its small callees pass `size` beside the
/// alignment 8 to them instead.
fn item_stride(ix: &Index<'_>, abi: Abi, build: Func<'_>) -> Found<usize> {
   let args = abi
      .regs()
      .iter()
      .filter_map(|reg| u8::try_from(reg.number()).ok())
      .collect::<Vec<_>>();
   let mut callees = build.calls();
   callees.sort_unstable();
   callees.dedup();
   let small = callees
      .into_iter()
      .filter_map(|callee| ix.function(callee))
      .filter(|func| func.size() <= 160)
      .collect::<Vec<_>>();
   let passes = |steps: &[crate::index::Step], value: u64| {
      steps.iter().any(|s| {
         matches!(s.op, Op::Imm { reg, value: imm } if imm == value && args.contains(&reg))
      })
   };
   let mut sizes = Vec::new();
   for func in &small {
      let steps = func.steps();
      for insn in decode(ix, *func).into_iter().flatten() {
         if insn.mnemonic() != Mnemonic::Imul
            || !matches!(
               insn.op2_kind(),
               OpKind::Immediate32 | OpKind::Immediate32to64
            )
         {
            continue;
         }
         let size = insn.immediate32();
         if size > 128 && passes(&steps, u64::from(size)) {
            sizes.push(size as usize);
         }
      }
   }
   if sizes.is_empty() {
      for func in &small {
         let Some(body) = Body::at(ix, abi, func.start) else {
            continue;
         };
         for call in body.flow(ix).calls {
            let ints = (0..8).filter_map(|at| call.int(at)).collect::<Vec<_>>();
            if !ints.contains(&Val::Imm(8)) {
               continue;
            }
            sizes.extend(ints.iter().filter_map(|int| {
               match *int {
                  Val::Imm(size) if (129..=0xffff).contains(&size) => usize::try_from(size).ok(),
                  _ => None,
               }
            }));
         }
      }
      sizes.sort_unstable();
      sizes.dedup();
   }
   only(sizes, "media vector strides")
}

#[cfg(test)]
mod tests {
   use super::{
      gif_size,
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
      let fields = |src| [(0, 24), (src, 24), (48, 4), (52, 4), (56, 1)];
      assert_eq!(gif_size(&mut fields(24)).unwrap(), 64);
      assert!(gif_size(&mut fields(16)).is_err());
   }
}
