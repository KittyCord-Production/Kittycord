//! GPUI splits a rounded quad into an optional square fill and up to four edge
//! strips. Their masks fit the original radius. When the radius grows, the
//! pieces are split again for the new radius, so both fill and outline follow
//! the new curve. Merging them into one rounded piece and emptying the rest
//! instead left white boxes around controls on Windows.

pub(super) const QUAD_SIZE: usize = 160;
const MAX_RADIUS: f32 = 64.0;

#[derive(Clone, Copy)]
struct Rect {
   left:   f32,
   top:    f32,
   right:  f32,
   bottom: f32,
}

impl Rect {
   fn read(bytes: &[u8], at: usize) -> Option<Self> {
      let [x, y, w, h] = read4(bytes, at);
      let rect = Self::corners(x, y, x + w, y + h);
      (rect.xywh().into_iter().all(f32::is_finite) && !rect.is_empty()).then_some(rect)
   }

   const fn corners(left: f32, top: f32, right: f32, bottom: f32) -> Self {
      Self {
         left,
         top,
         right,
         bottom,
      }
   }

   fn xywh(self) -> [f32; 4] {
      [
         self.left,
         self.top,
         self.right - self.left,
         self.bottom - self.top,
      ]
   }

   fn is_empty(self) -> bool {
      self.right <= self.left || self.bottom <= self.top
   }

   const fn intersect(self, other: Self) -> Self {
      Self::corners(
         self.left.max(other.left),
         self.top.max(other.top),
         self.right.min(other.right),
         self.bottom.min(other.bottom),
      )
   }

   const fn join(self, other: Self) -> Self {
      Self::corners(
         self.left.min(other.left),
         self.top.min(other.top),
         self.right.max(other.right),
         self.bottom.max(other.bottom),
      )
   }

   fn matches(self, other: Self) -> bool {
      // Recovering far edges from stored extents can lose float precision.
      [
         self.left - other.left,
         self.top - other.top,
         self.right - other.right,
         self.bottom - other.bottom,
      ]
      .into_iter()
      .all(|distance| distance.abs() <= 0.001)
   }
}

struct Partition {
   count: usize,
   masks: [Rect; 5],
}

/// GPUI's `Window::largest_border_interior` includes one pixel for
/// antialiasing.
#[expect(
   clippy::imprecise_flops,
   clippy::suboptimal_flops,
   reason = "match GPUI's split-mask arithmetic"
)]
fn border_interior(bounds: Rect, radii: [f32; 4], widths: [f32; 4]) -> Rect {
   let [_, _, w, h] = bounds.xywh();
   let diagonal = (w * w + h * h).sqrt();
   let cos = h / diagonal;
   let sin = w / diagonal;
   let [top, right, bottom, left] = widths;
   let [tl, tr, br, bl] = radii;
   let inset = |r: f32, x: f32, y: f32| [x.max(r - (r - x) * cos), y.max(r - (r - y) * sin)];
   let tl = inset(tl, left, top);
   let tr = inset(tr, right, top);
   let br = inset(br, right, bottom);
   let bl = inset(bl, left, bottom);
   Rect::corners(
      bounds.left + tl[0].max(bl[0]) + 1.0,
      bounds.top + tl[1].max(tr[1]) + 1.0,
      bounds.right - tr[0].max(br[0]) - 1.0,
      bounds.bottom - bl[1].max(br[1]) - 1.0,
   )
}

fn has_background(quad: &[u8]) -> Option<bool> {
   let alpha = |at| read4(quad, at)[3] != 0.0;
   // A gradient can be visible at either stop. The other paints use one color.
   match u32::from_le_bytes(quad[40..44].try_into().ok()?) {
      0 | 2 | 3 => Some(alpha(48)),
      1 => Some(alpha(68) || alpha(88)),
      _ => None,
   }
}

fn partition(quads: &[u8], scale: f32) -> Option<Partition> {
   let first = quads.get(..QUAD_SIZE)?;
   let center = first[128..160].iter().all(|byte| *byte == 0);
   let shape = quads.get(usize::from(center) * QUAD_SIZE..(usize::from(center) + 1) * QUAD_SIZE)?;
   if first[..24] != shape[..24] || first[40..128] != shape[40..128] {
      return None;
   }
   let bounds = Rect::read(shape, 8)?;
   let radii = read4(shape, 128);
   let widths = read4(shape, 144);
   if !radii
      .into_iter()
      .chain(widths)
      .all(|v| v.is_finite() && v >= 0.0)
      || !scaled_radii(read4(shape, 8), radii, scale)
         .into_iter()
         .zip(radii)
         .any(|(new, old)| new > old)
   {
      return None;
   }
   let inner = border_interior(bounds, radii, widths);
   if inner.is_empty() || !inner.xywh().into_iter().all(f32::is_finite) {
      return None;
   }
   let filled = has_background(shape)?;
   let scaled = border_interior(bounds, scaled_radii(read4(shape, 8), radii, scale), widths);
   if scaled.is_empty() || !scaled.xywh().into_iter().all(f32::is_finite) {
      return None;
   }
   let resplit = regions(bounds, scaled);
   let regions = regions(bounds, inner);
   let mut masks = [bounds; 5];
   let mut count = 0;
   for (i, quad) in quads.as_chunks::<QUAD_SIZE>().0.iter().take(5).enumerate() {
      if quad[..24] != shape[..24]
         || quad[40..128] != shape[40..128]
         || (i > 0 || !center) && quad[128..160] != shape[128..160]
      {
         break;
      }
      let Some(mask) = Rect::read(quad, 24) else {
         break;
      };
      if !mask.intersect(bounds).matches(mask) {
         break;
      }
      masks[i] = mask;
      count += 1;
   }
   // At most five pieces are considered. Never search past another paint or
   // merge same-bounds layers without proving the complete visible partition.
   for count in (2..=count).rev() {
      let clip = masks[1..count]
         .iter()
         .fold(masks[0], |clip, mask| clip.join(*mask));
      // Two outline strips could come from independent clips. Joining them
      // must not expose any of the interior omitted by both masks.
      if !filled && count == 2 && !clip.intersect(inner).is_empty() {
         continue;
      }
      let mut next = 0;
      let mut valid = true;
      let mut pieces = [0; 5];
      for (i, region) in regions.iter().enumerate().skip(usize::from(!filled)) {
         let visible = region.intersect(clip);
         if visible.is_empty() {
            continue;
         }
         if next == count || (i == 0) != (center && next == 0) || !visible.matches(masks[next]) {
            valid = false;
            break;
         }
         pieces[next] = i;
         next += 1;
      }
      if !valid || next != count {
         continue;
      }
      // Split the same visible area the way GPUI would for the scaled radii,
      // piece for piece. A clip that exposes a region no piece drew keeps the
      // original split.
      let mut split = [bounds; 5];
      let mut next = 0;
      for (i, region) in resplit.iter().enumerate().skip(usize::from(!filled)) {
         let visible = region.intersect(clip);
         if visible.is_empty() {
            continue;
         }
         if next == count || pieces[next] != i {
            return None;
         }
         split[next] = visible;
         next += 1;
      }
      return (next == count).then_some(Partition {
         count,
         masks: split,
      });
   }
   None
}

/// GPUI's pieces of a quad around `inner`: the square fill, then the top,
/// bottom, left and right strips.
const fn regions(bounds: Rect, inner: Rect) -> [Rect; 5] {
   [
      inner,
      Rect::corners(bounds.left, bounds.top, bounds.right, inner.top),
      Rect::corners(bounds.left, inner.bottom, bounds.right, bounds.bottom),
      Rect::corners(bounds.left, inner.top, inner.left, inner.bottom),
      Rect::corners(inner.right, inner.top, bounds.right, inner.bottom),
   ]
}

/// Splits each recognized partition again for its scaled radii.
pub(super) fn repair_quad_partitions(
   quads: &mut [u8],
   scale: f32,
   mut save: impl FnMut(usize, [f32; 4]),
) {
   let mut offset = 0;
   while offset + QUAD_SIZE <= quads.len() {
      let Some(group) = partition(&quads[offset..], scale) else {
         offset += QUAD_SIZE;
         continue;
      };
      for (i, mask) in group.masks[..group.count].iter().enumerate() {
         let at = offset + i * QUAD_SIZE + 24;
         save(at, read4(quads, at));
         write4(quads, at, mask.xywh());
      }
      offset += group.count * QUAD_SIZE;
   }
}

pub(super) fn scaled_radii(bounds: [f32; 4], radii: [f32; 4], scale: f32) -> [f32; 4] {
   let [_, _, w, h] = bounds;
   let half_min = if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
      (0.5 * w.min(h)).min(MAX_RADIUS)
   } else {
      MAX_RADIUS
   };
   radii.map(|r| {
      if r > 0.5 && r < 24.0 {
         (r * scale).clamp(0.0, half_min)
      } else {
         r
      }
   })
}

pub(super) fn read4(buf: &[u8], at: usize) -> [f32; 4] {
   std::array::from_fn(|i| {
      f32::from_le_bytes(
         buf[at + 4 * i..at + 4 * i + 4]
            .try_into()
            .unwrap_or_default(),
      )
   })
}

pub(super) fn write4(buf: &mut [u8], at: usize, value: [f32; 4]) {
   for (i, x) in value.iter().enumerate() {
      buf[at + 4 * i..at + 4 * i + 4].copy_from_slice(&x.to_le_bytes());
   }
}
