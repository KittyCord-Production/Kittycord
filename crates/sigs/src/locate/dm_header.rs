use crate::{
   Found,
   index::{
      Index,
      Op,
      Step,
   },
   locate::{
      header,
      rows,
   },
   one,
};

const TAG_ID: &[u8] = b"dm-header-staff-tag";
const STAFF_KEY: &[u8] = b"STAFF_BADGE_TOOLTIP";
const WARNING_KEY: &[u8] = b"NOT_STAFF_WARNING";
const CALL_REACH: usize = 8;
const STATUS_REACH: usize = 64;
const HIDDEN: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DmStaffTag {
   pub builder:      usize,
   pub status_site:  usize,
   pub status:       usize,
   pub tag_site:     usize,
   pub tag:          usize,
   pub staff_text:   usize,
   pub warning_text: usize,
   pub translate:    usize,
}

pub fn dm_staff_tag(ix: &Index<'_>) -> Found<DmStaffTag> {
   let id = one("dm-header-staff-tag", &ix.text(TAG_ID))?;
   let (load, _) = one("dm-header-staff-tag load", &ix.loads_of(id..id + 1))?;
   let builder = ix
      .function(load)
      .ok_or("the staff tag id is loaded outside any function")?;
   let steps = builder.steps();
   let at = steps
      .iter()
      .position(|step| step.at == load)
      .ok_or("the staff tag id load was not decoded")?;
   let (tag_site, tag) = call_after(ix, &steps, at, "tag builder")?;
   let call = steps
      .iter()
      .position(|step| step.at == tag_site)
      .ok_or("the tag builder call was not decoded")?;
   let (status_site, status) = status(ix, &steps, call)?;
   let (staff_text, translate) = translation(ix, tag, STAFF_KEY)?;
   let (warning_text, other) = translation(ix, tag, WARNING_KEY)?;
   if translate != other {
      return Err(format!(
         "the tag translates through {translate:#x} and {other:#x}"
      ));
   }
   Ok(DmStaffTag {
      builder: builder.start,
      status_site,
      status,
      tag_site,
      tag,
      staff_text,
      warning_text,
      translate,
   })
}

fn call_after(ix: &Index<'_>, steps: &[Step], at: usize, what: &str) -> Found<(usize, usize)> {
   let step = steps[at + 1..steps.len().min(at + CALL_REACH)]
      .iter()
      .find(|step| matches!(step.op, Op::Call(_)))
      .ok_or_else(|| format!("no {what} call follows its load"))?;
   let Op::Call(callee) = step.op else {
      return Err(format!("no {what} call follows its load"));
   };
   if !rows::hookable(ix, step) {
      return Err(format!(
         "the {what} call at {:#x} cannot be hooked",
         step.at
      ));
   }
   Ok((step.at, callee))
}

fn status(ix: &Index<'_>, steps: &[Step], call: usize) -> Found<(usize, usize)> {
   let mut tests = (call.saturating_sub(STATUS_REACH)..call)
      .filter_map(|at| {
         match steps[at].op {
            Op::Cmp { reg, value: HIDDEN } => header::feeder(ix.isa, steps, at, reg),
            _ => None,
         }
      })
      .map(|(site, callee)| (steps[site], callee))
      .collect::<Vec<_>>();
   tests.dedup_by_key(|(step, _)| step.at);
   let (step, status) = one("staff tag status", &tests)?;
   if !rows::hookable(ix, &step) {
      return Err(format!(
         "the status call at {:#x} cannot be hooked",
         step.at
      ));
   }
   Ok((step.at, status))
}

fn translation(ix: &Index<'_>, tag: usize, key: &[u8]) -> Found<(usize, usize)> {
   let steps = ix.func(tag)?.steps();
   let loads = steps
      .iter()
      .enumerate()
      .filter(|(_, step)| {
         matches!(step.op, Op::Addr { target, .. } if ix.image.read(target, key.len()) == Some(key))
      })
      .map(|(at, _)| at)
      .collect::<Vec<_>>();
   let at = one("staff tag translation key load", &loads)?;
   call_after(ix, &steps, at, "translate")
}
