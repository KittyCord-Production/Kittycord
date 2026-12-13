//! The channel sidebar's width, the channel header toolbar's member list
//! button and the channel list's rows, which `phoenix.ui.collapseChannels`,
//! `addHeaderButton` and `addChannelDecoration` patch.

use iced_x86::Mnemonic;

use crate::{
   Found,
   layout,
   index::{
      Func,
      Index,
      Isa,
      Native,
      Op,
      Reg,
      Step,
      Value,
      flow::{
         self,
         Val,
      },
   },
   locate::{
      CodePatch,
      Frame,
      clickable::moved_block,
      rows,
      selectable::holders,
   },
   one,
};

/// The type name `Entity::read` panics with for the sidebar's width state,
/// under `discord_desktop` or `discord_desktop_workspace`.
const SIDEBAR_RESIZE: &[u8] = b"sidebar_resize::SidebarResize";
/// The workspace's id for the channel sidebar's resize handle.
const SIDEBAR_HANDLE_ID: &[u8] = b"channel-sidebar-resize";
/// The channel header toolbar's member list button id.
const TOOLBAR_MEMBERS_ID: &[u8] = b"tb-members";
/// The most bytes the width getter and the two small functions calling it
/// take. The getter's third caller, which saves the width, takes 160 or more.
const SMALL: usize = 0x60;
/// How far past the call answering whether an overlay covers the workspace
/// `Workspace::render` loads the resize handle's id, or calls the helper that
/// does.
const HANDLE_REACH: usize = 0x400;

/// What collapses the channel sidebar.
///
/// The workspace sizes the sidebar from `SidebarResize`'s width, the server
/// rail plus 1 px plus the channel column (clamped to 264..432 px by the
/// handle): `column` returns `width - rail - 1`, and `publish` hands the whole
/// width to other views. The width getter's third caller saves the width to
/// settings, so the getter answers the rail only inside the other two.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ChannelSidebar {
   /// `f32 width(&RootModel, &App)`.
   pub width:        usize,
   /// `f32 column(&RootModel, &App)`.
   pub column:       usize,
   /// `call width` in `column`, for x86 builds whose `column` opens with a
   /// `call [rip + slot]` sunhook can't move.
   pub column_site:  usize,
   /// `publish(&RootModel, target, &App)`.
   pub publish:      usize,
   /// `call width` in `Workspace::render`, on builds that inline `publish`
   /// there (macOS x86-64 2.0.101557).
   pub publish_site: Option<usize>,
   /// `f32 rail()`, the server rail's width.
   pub rail:         usize,
   pub gate:         HandleGate,
}

/// What leaves out the resize handle in `Workspace::render` when true.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub enum HandleGate {
   /// `bool covered(&RootModel, ..)` and its call in the render. Build 2383
   /// also calls `covered` from a helper that leaves the sidebar out of a
   /// position it computes, so x86 hooks this one call to leave that helper
   /// alone.
   Call { covered: usize, site: usize },
   /// The flag byte the render reads at entry and tests after the publish,
   /// where builds inline `covered`: on arm64 its load becomes `mov wN, #1`,
   /// on x86 the test compares it with 2 so its branch takes the covered path.
   Field(CodePatch),
}

/// Finds [`ChannelSidebar`] from `SidebarResize`'s type name.
///
/// The width getter is the small function whose only call is that
/// `Entity::read`, and `publish` is the small caller handing a stack slot to
/// its other call.
pub fn channel_sidebar(ix: &Index<'_>) -> Found<ChannelSidebar> {
   let named = ix.literal(SIDEBAR_RESIZE);
   if named.is_empty() {
      return Err("SidebarResize is never named in code".to_owned());
   }
   // arm64 loads the type name in a three-instruction stub `Entity::read`
   // calls.
   let reads = named
      .iter()
      .filter(|func| func.size() <= SMALL / 4)
      .flat_map(Func::callers)
      .chain(named.iter().copied())
      .collect::<Vec<_>>();
   let target = [ix.isa.arg(2), ix.isa.arg(3)];
   // Builds that inline `Entity::read` into the getter load the type name in
   // the getter's own panic path, and its check branches.
   let inlined = named.iter().filter(|func| func.size() <= SMALL * 2).copied();
   let mut widths = reads
      .iter()
      .flat_map(Func::callers)
      .filter(|func| {
         func.size() <= SMALL
            && matches!(flat_calls(func)[..], [(_, read)] if reads.iter().any(|it| it.start == read))
            && straight(func)
      })
      .chain(inlined)
      .filter_map(|width| {
         let (publishes, columns) = width
            .callers()
            .filter(|func| func.size() <= SMALL)
            .into_iter()
            .partition::<Vec<_>, _>(|func| passes_stack(ix, func, width.start, target));
         match (&publishes[..], &columns[..]) {
            ([publish], [column]) => Some((width, *publish, *column)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   widths.sort_unstable_by_key(|(width, ..)| width.start);
   widths.dedup_by_key(|(width, ..)| width.start);
   let (width, publish, column) = one("sidebar width getter", &widths)?;
   let rail = flat_calls(&column)
      .into_iter()
      .map(|(_, callee)| callee)
      .skip_while(|&callee| callee != width.start)
      .nth(1)
      .ok_or_else(|| format!("sidebar column width {column:?} calls nothing after the width"))?;
   let column_site = column
      .steps()
      .iter()
      .find_map(|step| {
         match step.op {
            Op::Call(callee) if column.through_outlined(callee) == Some(width.start) => {
               Some(step.at)
            },
            _ => None,
         }
      })
      .ok_or_else(|| format!("sidebar column width {column:?} never calls the width"))?;
   if ix.func(rail)?.size() > SMALL {
      return Err(format!("sidebar rail width {rail:#x} is no small function"));
   }
   let (gate, publish_site) = covered(ix, &publish, width.start)?;
   Ok(ChannelSidebar {
      width: width.start,
      column: column.start,
      column_site,
      publish: publish.start,
      publish_site,
      rail,
      gate,
   })
}

/// Whether `func` runs to its one `ret` without branching, as the width
/// getter does. A sibling reading the same state branches on its variant.
fn straight(func: &Func<'_>) -> bool {
   let steps = func.flat_steps();
   steps.last().is_some_and(|step| step.op == Op::Ret)
      && !steps
         .iter()
         .any(|step| matches!(step.op, Op::Branch(_) | Op::Jump(_)))
}

/// Whether a call past `width` in `func` gets a stack slot in its third or
/// fourth argument.
fn passes_stack(ix: &Index<'_>, func: &Func<'_>, width: usize, args: [Option<Reg>; 2]) -> bool {
   let steps = func.flat_steps();
   let mut past_width = false;
   let mut passes = false;
   flow::walk(ix.isa, &steps, |_, step, regs| {
      let Op::Call(callee) = step.op else {
         return;
      };
      if callee == width {
         past_width = true;
      } else if past_width {
         passes |= args
            .into_iter()
            .flatten()
            .any(|reg| matches!(regs.get(usize::from(reg)), Some(Val::Stack(_))));
      }
   });
   passes
}

/// The call after `publish`'s in `Workspace::render`, the function loading the
/// resize handle's id soon after (build 2383 moved the load into a
/// `sidebar_resize` helper that `Workspace::render` alone calls there), and
/// its site. macOS x86-64 2.0.101557 inlines `publish` into the render, which
/// then calls the width and, a call or two later, `publish`'s last callee, so
/// that width call comes back too.
fn covered(
   ix: &Index<'_>,
   publish: &Func<'_>,
   width: usize,
) -> Found<(HandleGate, Option<usize>)> {
   const INLINED: usize = 3;
   let tail = flat_calls(publish).last().map(|&(_, callee)| callee);
   let publishes = |calls: &[(usize, usize)], at: usize| {
      calls[at].1 == publish.start
         || Some(calls[at].1) == tail
            && calls[at.saturating_sub(INLINED)..at].iter().any(|&(_, callee)| callee == width)
   };
   let (mut load, id) = exact_load(ix, SIDEBAR_HANDLE_ID)?;
   let mut render = ix
      .function(load)
      .ok_or_else(|| format!("the sidebar handle id load at {load:#x} is in no function"))?;
   let render_calls = |render: &Func<'_>| {
      render
         .steps()
         .iter()
         .filter_map(|step| {
            match step.op {
               Op::Call(callee) => Some((step.at, render.through_outlined(callee)?)),
               _ => None,
            }
         })
         .collect::<Vec<_>>()
   };
   let direct = render_calls(&render);
   if !(0..direct.len()).any(|at| publishes(&direct, at))
      && let [site] = ix.call_sites(render.start)[..]
   {
      load = site;
      render = ix
         .function(site)
         .ok_or_else(|| format!("the sidebar handle helper's call {site:#x} is in no function"))?;
   }
   let steps = render.steps();
   let calls = render_calls(&render);
   let after = (0..calls.len())
      .find(|&at| publishes(&calls, at))
      .ok_or_else(|| format!("{render:?} loads the sidebar handle id but never publishes"))?;
   let inlined = (calls[after].1 != publish.start)
      .then(|| {
         calls[after.saturating_sub(INLINED)..after]
            .iter()
            .rev()
            .find(|&&(_, callee)| callee == width)
            .map(|&(site, _)| site)
      })
      .flatten();
   if let Some(patch) = field_gate(ix, &steps, calls[after].0) {
      return patch.map(|patch| (HandleGate::Field(patch), inlined));
   }
   let &(site, covered) = calls
      .get(after + 1)
      .ok_or("nothing is called after the sidebar width publish")?;
   if !(site..site + HANDLE_REACH).contains(&load) {
      return Err(format!(
         "the sidebar handle id {id:#x} loads at {load:#x}, not just past {site:#x}"
      ));
   }
   // Only x86 hooks the call itself; elsewhere hooking `covered` must reach
   // nothing but the render, directly or through a helper (macOS) only it
   // calls.
   let callers = ix.func(covered)?.callers();
   let in_render = |caller: &Func<'_>| {
      let outer = caller.callers().one("").map(|outer| outer.start);
      caller.start == render.start || outer == Ok(render.start)
   };
   if !matches!(ix.isa, Isa::X86_64 { .. }) && !callers.iter().all(in_render) {
      return Err(format!(
         "the sidebar handle gate {covered:#x} has {} callers",
         callers.len()
      ));
   }
   Ok((HandleGate::Call { covered, site }, inlined))
}

/// The inlined gate: right after the publish at `publish_at` the render loads
/// a frame slot and branches on it, and that slot's one store keeps a byte the
/// render loaded from its state. `None` when the render tests no slot there.
///
/// Windows frames over a page address their slots through a register set once
/// to `sp` past `__chkstk` (`lea rbp, [rsp + n]` on x86), which only the
/// epilogue restores.
///
/// x86 builds from 2498 inline the gate too, and the call after the publish
/// builds the handle instead (2.0.100825 passes it the handle's slot), so a
/// hook there would skip filling that slot. x86 patches the test's
/// immediate, which leaves the render's other reads of the flag alone.
fn field_gate(ix: &Index<'_>, steps: &[Step], publish_at: usize) -> Option<Found<CodePatch>> {
   let sp = ix.isa.sp();
   let x86 = matches!(ix.isa, Isa::X86_64 { .. });
   let restores = |step: &Step| {
      matches!(step.op, Op::Load { base, .. } | Op::LoadPair { base, .. } if base == sp)
         || matches!(step.native, Native::X86(Mnemonic::Pop))
   };
   let frame = steps
      .iter()
      .find_map(|step| {
         match step.op {
            Op::Move { dst, src } if src == sp => Some(dst),
            Op::Offset { reg, base, .. } if x86 && base == sp => Some(reg),
            _ => None,
         }
      })
      .filter(|&reg| {
         steps
            .iter()
            .filter(|step| step.writes & 1 << reg != 0 && !restores(step))
            .count()
            == 1
      })
      .unwrap_or(sp);
   let in_frame = |base: Reg| base == sp || base == frame;
   let after = steps.iter().position(|step| step.at == publish_at)? + 1;
   // Builds with a `covered` call make it before any branch. macOS
   // 2.0.101056 spills three registers between the test's load and branch.
   let window = steps
      .get(after..after + 6)?
      .iter()
      .take_while(|step| !flow::calls(step))
      .collect::<Vec<_>>();
   let (at, offset) = window.iter().enumerate().find_map(|(at, step)| {
      match step.op {
         Op::Load { base, offset, .. } if !x86 && in_frame(base) => Some((at, offset)),
         Op::CmpMem {
            base,
            offset,
            size: 1,
            value: 0,
         } if x86 && in_frame(base) => Some((at, offset)),
         _ => None,
      }
   })?;
   let branch = if x86 {
      window
         .get(at + 1)
         .filter(|step| matches!(step.op, Op::Branch(_)))?
   } else {
      window[at + 1..]
         .iter()
         .find(|step| matches!(step.op, Op::Branch(_)))?
   };
   let mut stores = steps
      .iter()
      .enumerate()
      .filter(|(_, step)| {
         matches!(step.op, Op::Store { base, offset: stored, .. }
            if in_frame(base) && stored == offset)
      })
      .collect::<Vec<_>>();
   // macOS x86-64 2.0.101557 reuses the flag's slot for a pointer later.
   if stores.len() > 1 {
      stores.retain(|(_, step)| matches!(step.op, Op::Store { size: 1, .. }));
   }
   let [(store_at, store)] = stores[..] else {
      return Some(Err(format!(
         "the sidebar handle flag at sp+{offset:#x} has {} stores",
         stores.len()
      )));
   };
   let Op::Store {
      value: Value::Reg(held),
      ..
   } = store.op
   else {
      return Some(Err(format!(
         "the sidebar handle flag store {:#x} keeps no register",
         store.at
      )));
   };
   let load = steps[store_at.saturating_sub(3)..store_at]
      .iter()
      .rev()
      .find(|step| {
         matches!(step.op, Op::Load { reg, size: 1, base, .. } if reg == held && !in_frame(base))
      });
   let Some(load) = load else {
      return Some(Err(format!(
         "the sidebar handle flag store {:#x} keeps no byte the render loaded",
         store.at
      )));
   };
   if x86 {
      return Some(covered_compare(ix, window[at], branch));
   }
   // `mov wN, #1`.
   let set = 0x5280_0020 | u32::from(held);
   Some(CodePatch::at(ix, load.at, &set.to_le_bytes()))
}

/// Sends the x86 test `cmp byte [flag], 0` and its branch down the covered
/// path by comparing the flag with 2, which a bool never holds: ZF stays
/// clear, so a `je` (taken while the flag is clear) never jumps and a `jne`
/// always does. One byte is written whole wherever it sits, while 2498's
/// Windows `je` ends a word and so can't be rewritten at once.
fn covered_compare(ix: &Index<'_>, compare: &Step, branch: &Step) -> Found<CodePatch> {
   if !matches!(branch.native, Native::X86(Mnemonic::Je | Mnemonic::Jne)) {
      return Err(format!(
         "the sidebar handle flag's branch {:#x} is no je or jne",
         branch.at
      ));
   }
   let len = usize::from(compare.len);
   let bytes = ix
      .image
      .read(compare.at, len)
      .ok_or_else(|| format!("{:#x} is unmapped", compare.at))?;
   // `80 /7 ib` behind an optional REX, with the immediate last.
   let opcode = bytes.iter().find(|&&byte| byte & 0xF0 != 0x40);
   if opcode != Some(&0x80) || bytes.last() != Some(&0) {
      return Err(format!(
         "the sidebar handle flag's test {:#x} is no cmp byte with an immediate 0",
         compare.at
      ));
   }
   CodePatch::at(ix, compare.at + len - 1, &[2])
}

/// The channel header toolbar's member list button, which plugin header
/// buttons follow.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ChannelToolbar {
   /// `button(out, id, id_len, icon: u16, tooltip: &mut SharedString,
   /// selected, _, cx) -> out`, the toolbar icon button builder.
   pub button:       usize,
   /// `append(out, &mut toolbar, &mut button) -> out`, which pushes the button
   /// into the toolbar in place and then moves the toolbar to `out`.
   pub append:       usize,
   /// The member list button's id, the `id` the builder gets for it.
   pub members_id:   usize,
   /// The button's bytes.
   pub button_size:  usize,
   /// Bytes `append` moves from the toolbar to its return slot.
   pub toolbar_size: usize,
   /// The button's `Option<Rc<dyn Fn>>` click handler: data, then vtable.
   pub on_click:     usize,
}

/// Finds [`ChannelToolbar`] from the member list button's id.
///
/// The function loading the id builds the button with the first call that
/// takes the id, sets its click handler, and appends it to the toolbar it
/// returns with the last call before its first return past the build.
pub fn channel_toolbar(ix: &Index<'_>) -> Found<ChannelToolbar> {
   let (load, members_id) = exact_load(ix, TOOLBAR_MEMBERS_ID)?;
   let toolbar = ix
      .function(load)
      .ok_or_else(|| format!("the members button id load at {load:#x} is in no function"))?;
   let id_arg = ix.isa.slot_arg(0).ok_or("no id argument register")?;
   let steps = toolbar.flat_steps();

   let mut builds = Vec::new();
   let mut loaded = false;
   flow::walk(ix.isa, &steps, |index, step, regs| {
      loaded |= step.at == load;
      if let Op::Call(callee) = step.op
         && loaded
         && builds.is_empty()
         && regs[usize::from(id_arg)] == Val::Addr(members_id)
      {
         builds.push((index, callee));
      }
   });
   let (built, button) = one("members toolbar button builder", &builds)?;

   let returned = built
      + steps[built..]
         .iter()
         .position(|step| step.op == Op::Ret)
         .ok_or("the members toolbar never returns past its button")?;
   let (appended, append) = steps[..returned]
      .iter()
      .enumerate()
      .rev()
      .find_map(|(index, step)| {
         match step.op {
            Op::Call(callee) => Some((index, callee)),
            _ => None,
         }
      })
      .ok_or("the members toolbar calls nothing before it returns")?;
   if append == button || appended <= built {
      return Err(format!(
         "the members toolbar appends with {append:#x} before building with {button:#x}"
      ));
   }

   let between = steps[built + 1..appended]
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Call(callee) => Some(callee),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   // The runtime adds plugin buttons after the next `append` the member list
   // button's build reaches, which has to be the toolbar's.
   if between.iter().any(|&callee| {
      callee == append
         || ix
            .func(callee)
            .is_ok_and(|func| func.calls().contains(&append))
   }) {
      return Err(format!(
         "the members toolbar appends with {append:#x} before its last call"
      ));
   }
   let handlers = between
      .iter()
      .filter_map(|&callee| handler_store(ix, callee))
      .collect::<Vec<_>>();
   let (on_click, button_size) = one("members toolbar click handler", &handlers)?;
   let toolbar_arg = ix.isa.slot_arg(0).ok_or("no toolbar argument register")?;
   let append_steps = ix.func(append)?.flat_steps();
   let mut toolbar_copies = copies_from(ix, &append_steps, toolbar_arg);
   // 101557's arm64 `append` moves the toolbar with `ldp q` and `stp q`.
   if toolbar_copies.is_empty()
      && let Some((0, size)) = moved_block(ix.isa, &append_steps)
   {
      toolbar_copies.push(size);
   }
   let toolbar_size = one("members toolbar append copy", &toolbar_copies)?;
   if on_click + 16 > button_size {
      return Err(format!(
         "the toolbar button click handler +{on_click:#x} sits past its {button_size:#x} bytes"
      ));
   }
   if button_size.max(toolbar_size) > layout::SCRATCH_CAP {
      return Err(format!(
         "the toolbar ({toolbar_size:#x} bytes) or its button ({button_size:#x}) outgrows the \
          scratch buffers"
      ));
   }
   Ok(ChannelToolbar {
      button,
      append,
      members_id,
      button_size,
      toolbar_size,
      on_click,
   })
}

/// Where a click handler setter stores the handler in the button it takes,
/// and the button's bytes it then copies out: the `Rc` data word and the
/// vtable address after it, both stored off the button.
fn handler_store(ix: &Index<'_>, setter: usize) -> Option<(usize, usize)> {
   let button = ix.isa.slot_arg(0)?;
   let steps = ix.func(setter).ok()?.flat_steps();
   let held = holders(ix.isa, &steps, button);
   let mut words = Vec::new();
   let mut vtables = Vec::new();
   flow::walk(ix.isa, &steps, |index, step, regs| {
      let holds = |reg: Reg| held[index] & 1 << reg != 0;
      let vtable = |reg: Reg| matches!(regs[usize::from(reg)], Val::Addr(_));
      match step.op {
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } if holds(base) => {
            words.push(offset);
            if vtable(value) {
               vtables.push(offset - 8);
            }
         },
         Op::StorePair {
            values: [_, value],
            base,
            offset,
            size: 8,
         } if holds(base) && vtable(value) => {
            words.push(offset);
            vtables.push(offset);
         },
         _ => {},
      }
   });
   let mut on_clicks = vtables
      .into_iter()
      .filter(|offset| words.contains(offset))
      .filter_map(|offset| usize::try_from(offset).ok())
      .collect::<Vec<_>>();
   on_clicks.sort_unstable();
   on_clicks.dedup();
   let [on_click] = on_clicks[..] else {
      return None;
   };
   let [size] = copies_from(ix, &steps, button)[..] else {
      return None;
   };
   Some((on_click, size))
}

/// The sizes `steps` copy from what `src` held on entry, through a call taking
/// `(dst, src, len)` or x86's `rep movs`, each once.
fn copies_from(ix: &Index<'_>, steps: &[Step], src: Reg) -> Vec<usize> {
   let held = holders(ix.isa, steps, src);
   let (Some(from), Some(len)) = (ix.isa.arg(1), ix.isa.arg(2)) else {
      return Vec::new();
   };
   let mut sizes = Vec::new();
   flow::walk(ix.isa, steps, |index, step, regs| {
      let holds = |reg: Reg| held[index] & 1 << reg != 0;
      let imm = |reg: Reg| {
         match regs[usize::from(reg)] {
            Val::Imm(value) => usize::try_from(value).ok(),
            _ => None,
         }
      };
      let size = match (step.op, step.native) {
         _ if (flow::calls(step) || matches!(step.op, Op::Jump(_))) && holds(from) => imm(len),
         (_, Native::X86(Mnemonic::Movsb)) if holds(6) => imm(1),
         (_, Native::X86(Mnemonic::Movsq)) if holds(6) => imm(1).map(|words| words * 8),
         _ => None,
      };
      sizes.extend(size);
   });
   sizes.sort_unstable();
   sizes.dedup();
   sizes
}

/// The calls in `func`'s flattened steps, with their indices.
fn flat_calls(func: &Func<'_>) -> Vec<(usize, usize)> {
   func
      .flat_steps()
      .iter()
      .enumerate()
      .filter_map(|(index, step)| {
         match step.op {
            Op::Call(callee) => Some((index, callee)),
            _ => None,
         }
      })
      .collect()
}

/// The one load of `id`'s exact address, and that address. Ids are packed back
/// to back without a NUL, so a load of an earlier literal doesn't count.
fn exact_load(ix: &Index<'_>, id: &[u8]) -> Found<(usize, usize)> {
   let loads = ix
      .text(id)
      .into_iter()
      .flat_map(|at| ix.loads_of(at..at + 1))
      .collect::<Vec<_>>();
   one(&format!("{} load", String::from_utf8_lossy(id)), &loads)
}

/// The channel row's element id, keyed by its channel.
const CHANNEL_ROW_ID: &[u8] = b"sidebar-channel";
/// The id of the channel name's element in the row.
const CHANNEL_NAME_ID: &[u8] = b"ch-name";
/// mana-html's list item, whose label setter the row hands the name to.
const LIST_ITEM_SOURCE: &str = "list_item.rs";
/// Label setters are a few dozen instructions.
const MAX_LABEL_SETTER: usize = 0x100;
/// How far from the name id's load the row keys it by the channel.
const ID_WINDOW: usize = 8;
/// How far back a register is traced to the instruction setting it.
const TRACE: usize = 64;
/// Win64 frames address their slots from `rbp`.
const RBP: Reg = 5;
/// How many instructions into the row its prologue spills its arguments.
const PROLOGUE: usize = 32;

/// The channel list's row renderer, and where the channel's name joins it.
///
/// The row builds the name element with an id of its own (`ch-name`, keyed by
/// the channel id it reads from a frame slot) and hands it to mana-html's
/// `ListItem` label setter, `(sret, item, &name) -> ListItem`, which converts
/// it into the `AnyElement` kept in one of the item's slots.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ChannelRow {
   pub func:    usize,
   /// The one call setting a `ListItem` label in the row.
   pub site:    usize,
   pub setter:  usize,
   /// What the island hands the detour, which the slot is read from.
   pub frame:   Frame,
   /// `[frame+channel]` is the row's channel id.
   pub channel: usize,
   /// `frame+name` is the name the setter is handed, from which arm64's
   /// entry hook on the setter finds the frame.
   pub name:    usize,
   /// The label's `AnyElement` in the list item the setter returns.
   pub label:   usize,
   /// Where the row keeps its `window` and `cx`, when its prologue spills
   /// them as decoded.
   pub args:    Option<RenderArgs>,
   /// Where the row sets the item's start slot, which holds the channel's
   /// type icon, when found. Win64 only.
   pub start:   Option<StartSlot>,
}

/// The row's call to the `ListItem` setter that stores the start slot,
/// `(sret, item, &element) -> ListItem` like the label's, after the label.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct StartSlot {
   pub site: usize,
   /// The slot's `AnyElement` in the list item the setter returns.
   pub slot: usize,
}

/// Where the row's prologue spills `RenderOnce::render(self, window, cx)`'s
/// last two arguments.
///
/// `[frame+window]` is the `&mut Window` and `[frame+app]` the `&mut App`
/// rendering the channel list, unchanged up to the label call.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct RenderArgs {
   pub window: usize,
   pub app:    usize,
}

/// Finds [`ChannelRow`] from the row's `sidebar-channel` id.
///
/// ```text
/// mov rcx,[rbp+channel]
/// lea rdx,["ch-name"]
/// mov [rax+18h],rdx
/// mov [rax+8],rcx
/// ```
pub fn channel_row(ix: &Index<'_>) -> Found<ChannelRow> {
   // A second view keys its element by the same id but builds no name label.
   crate::locate::one_decoded("channel row", ix.literal(CHANNEL_ROW_ID), |func| {
      if ix.isa == (Isa::X86_64 { win64: true }) {
         frame_row(ix, func)
      } else {
         stack_row(ix, func)
      }
   })
}

/// [`channel_row`] for Win64 frames addressed from `rbp`.
fn frame_row(ix: &Index<'_>, func: Func<'_>) -> Found<ChannelRow> {
   let steps = func.steps();
   let names = ix.text(CHANNEL_NAME_ID);
   let loads = steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         match step.op {
            Op::Addr { reg, target } if names.contains(&target) => Some((at, reg)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (name_at, name) = one("channel name id load", &loads)?;
   let keyed = name_at + 1..steps.len().min(name_at + 1 + ID_WINDOW);
   let ids = keyed
      .clone()
      .filter_map(|at| {
         match steps[at].op {
            Op::Store {
               value: Value::Reg(reg),
               base,
               size: 8,
               ..
            } if reg == name && setter_of(ix, &steps, at, reg) == Some(name_at) => Some(base),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let id = one("channel name id store", &ids)?;
   let channels = keyed
      .filter_map(|at| {
         match steps[at].op {
            Op::Store {
               value: Value::Reg(reg),
               base,
               offset: 8,
               size: 8,
            } if base == id => Some((at, reg)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (stored_at, channel) = one("channel id store", &channels)?;
   let (loaded_at, channel) = setter_of(ix, &steps, stored_at, channel)
      .and_then(|at| {
         match steps[at].op {
            Op::Load {
               base: RBP,
               offset,
               size: 8,
               ..
            } => Some((at, usize::try_from(offset).ok()?)),
            _ => None,
         }
      })
      .ok_or("the channel id is not loaded from the frame")?;
   let (call_at, label, name) = label_call(ix, &steps, stored_at, (loaded_at, channel))?;
   let call = steps[call_at];
   let Op::Call(setter) = call.op else {
      return Err(format!("the label call at {:#x} is no direct call", call.at));
   };
   if !rows::hookable(ix, &call) {
      return Err(format!("the label call at {:#x} cannot be hooked", call.at));
   }
   Ok(ChannelRow {
      func: func.start,
      site: call.at,
      setter,
      frame: Frame::Reg(iced_x86::Register::RBP),
      channel,
      name: usize::try_from(name).map_err(|_| "the name sits below the frame")?,
      label,
      args: render_args(ix, &steps, call_at),
      start: start_slot_call(ix, &steps, call_at, setter, label).ok(),
   })
}

/// The channel id's offset in its `ElementId` below the name's pointer.
const CHANNEL_BELOW_NAME: isize = 0x10;

/// [`channel_row`] for frames addressed from the stack pointer, System V's
/// and arm64's, whose outlined stubs store the id's fields straight to `sp`.
///
/// The row stores the `ch-name` literal into the name's id and the channel id
/// it loaded from a stack slot 16 bytes below it, then hands the label setter
/// three stack slots, the name last. Slots are relative to the stack pointer
/// at that call.
fn stack_row(ix: &Index<'_>, func: Func<'_>) -> Found<ChannelRow> {
   let steps = func.flat_steps();
   let names = ix.text(CHANNEL_NAME_ID);
   let window = ix.isa.slot_arg(1).ok_or("no window argument register")?;
   let app = ix.isa.slot_arg(2).ok_or("no app argument register")?;
   let FrameAccesses {
      stores,
      writes,
      spills,
      calls,
   } = frame_accesses(ix, &steps, [window, app]);

   let literal_stores = stores
      .iter()
      .filter(|(_, _, val)| matches!(val, Val::Addr(target) if names.contains(target)))
      .map(|&(index, slot, _)| (index, slot))
      .collect::<Vec<_>>();
   let (name_at, name_field) = one("channel name id store", &literal_stores)?;
   let channels = stores
      .iter()
      .filter(|&&(index, slot, _)| {
         index.abs_diff(name_at) <= ID_WINDOW && slot == name_field - CHANNEL_BELOW_NAME
      })
      .filter_map(|&(index, _, val)| {
         match val {
            Val::Spilled { slot, bias: 0 } => Some((index, slot)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (stored_at, channel) = one("channel id store", &channels)?;

   let setters = calls
      .iter()
      .filter_map(|&(index, callee, sp, passed)| {
         Some((index, callee, sp, passed, label_slot(ix, callee)?))
      })
      .collect::<Vec<_>>();
   let (call_at, setter, sp_at, passed, label) = one("channel row label setter call", &setters)?;
   let call = steps[call_at];
   if call_at < stored_at || ix.function(call.at).map(|it| it.start) != Some(func.start) {
      return Err(format!(
         "the label call at {:#x} is not the row's own after the name",
         call.at
      ));
   }
   let Val::Stack(sp_at) = sp_at else {
      return Err(format!("the stack pointer is lost at the label call {:#x}", call.at));
   };
   let Some(Val::Stack(name)) = passed[2] else {
      return Err(format!("the label call at {:#x} passes no name slot", call.at));
   };
   if !passed.iter().all(|arg| matches!(arg, Some(Val::Stack(_)))) {
      return Err(format!("the label call at {:#x} passes no stack slots", call.at));
   }
   if matches!(ix.isa, Isa::X86_64 { .. }) && !rows::hookable(ix, &call) {
      return Err(format!("the label call at {:#x} cannot be hooked", call.at));
   }
   let overlaps = |slot: isize, from: usize| {
      writes.iter().any(|&(index, at, size)| {
         (from..call_at).contains(&index)
            && if size == 0 { at == slot } else { at < slot + 8 && slot < at + size }
      })
   };
   if overlaps(channel, stored_at) {
      return Err("the channel id slot changes before the label call".to_owned());
   }
   let from_sp = |slot: isize| usize::try_from(slot - sp_at).ok();
   let spill = |reg: Reg| {
      let (index, _, slot) = spills.iter().find(|&&(index, of, _)| of == reg && index < call_at)?;
      (!overlaps(*slot, index + 1)).then_some(())?;
      from_sp(*slot)
   };
   let args = spill(window).zip(spill(app)).map(|(window, app)| RenderArgs { window, app });
   Ok(ChannelRow {
      func: func.start,
      site: call.at,
      setter,
      frame: Frame::Stack,
      channel: from_sp(channel).ok_or("the channel id sits below the stack pointer")?,
      name: from_sp(name).ok_or("the name sits below the stack pointer")?,
      label,
      args,
      start: None,
   })
}

/// What one walk over a row addressing its frame from the stack pointer finds,
/// each with its step's index and slots relative to the stack pointer on
/// entry.
struct FrameAccesses {
   /// 8-byte register stores, with the value stored.
   stores: Vec<(usize, isize, Val)>,
   /// Every write and its bytes, 0 for taking a slot's address.
   writes: Vec<(usize, isize, isize)>,
   /// Stores of what an argument register held on entry, with the register.
   spills: Vec<(usize, Reg, isize)>,
   /// Direct calls with the stack pointer and the return slot, first and
   /// second slot arguments.
   calls:  Vec<(usize, usize, Val, [Option<Val>; 3])>,
}

fn frame_accesses(ix: &Index<'_>, steps: &[Step], args: [Reg; 2]) -> FrameAccesses {
   let held = args.map(|reg| holders(ix.isa, steps, reg));
   let sp = usize::from(ix.isa.sp());
   let mut found = FrameAccesses {
      stores: Vec::new(),
      writes: Vec::new(),
      spills: Vec::new(),
      calls:  Vec::new(),
   };
   flow::walk(ix.isa, steps, |index, step, regs| {
      let at = |base: Reg, offset: isize| {
         match regs[usize::from(base)] {
            Val::Stack(slot) => Some(slot + offset),
            _ => None,
         }
      };
      match step.op {
         Op::Store {
            value,
            base,
            offset,
            size,
         } => {
            let Some(slot) = at(base, offset) else {
               return;
            };
            found.writes.push((index, slot, isize::from(size)));
            if let (Value::Reg(reg), 8) = (value, size) {
               found.stores.push((index, slot, regs[usize::from(reg)]));
               let spilled = args
                  .iter()
                  .zip(&held)
                  .find(|(_, mask)| mask[index] & 1 << reg != 0);
               found
                  .spills
                  .extend(spilled.map(|(&arg, _)| (index, arg, slot)));
            }
         },
         Op::StorePair {
            base, offset, size, ..
         } => {
            let write = at(base, offset).map(|slot| (index, slot, 2 * isize::from(size)));
            found.writes.extend(write);
         },
         Op::Offset { base, offset, .. } => {
            found.writes.extend(at(base, offset).map(|slot| (index, slot, 0)));
         },
         Op::Call(callee) => {
            let arg = |reg: Option<Reg>| reg.map(|reg| regs[usize::from(reg)]);
            let passed = [
               Some(regs[usize::from(ix.isa.sret())]),
               arg(ix.isa.slot_arg(0)),
               arg(ix.isa.slot_arg(1)),
            ];
            found.calls.push((index, callee, regs[sp], passed));
         },
         _ => {},
      }
   });
   found
}

/// Where the row's prologue spills its third and fourth arguments, both left
/// alone up to the label call at `call_at`.
fn render_args(ix: &Index<'_>, steps: &[Step], call_at: usize) -> Option<RenderArgs> {
   let spill = |arg| {
      let reg = ix.isa.arg(arg)?;
      let at = steps.iter().take(PROLOGUE).position(|step| {
         matches!(step.op, Op::Store { value: Value::Reg(r), base: RBP, size: 8, .. } if r == reg)
      })?;
      if steps[..at].iter().any(|step| step.writes & 1 << reg != 0) {
         return None;
      }
      let Op::Store { offset, .. } = steps[at].op else {
         return None;
      };
      let slot = usize::try_from(offset).ok()?;
      steps
         .get(at + 1..call_at)?
         .iter()
         .all(|step| !touches_slot(step, slot))
         .then_some(slot)
   };
   Some(RenderArgs {
      window: spill(2)?,
      app:    spill(3)?,
   })
}

/// The one `ListItem` label setter call in the row, after the channel id's
/// store at `stored_at`, with the label's field. The call must pass three
/// frame slots, the third the name built after its id, and nothing from the
/// channel id's load at `loaded_at` to the call may change its `slot`.
fn label_call(
   ix: &Index<'_>,
   steps: &[Step],
   stored_at: usize,
   (loaded_at, slot): (usize, usize),
) -> Found<(usize, usize, isize)> {
   let setters = steps
      .iter()
      .enumerate()
      .filter_map(|(at, step)| {
         match step.op {
            Op::Call(callee) => Some((at, label_slot(ix, callee)?)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (call_at, label) = one("channel row label setter call", &setters)?;
   if call_at < stored_at {
      return Err(format!(
         "the label is set at {:#x}, before the name",
         steps[call_at].at
      ));
   }
   let call = steps[call_at];
   let args = (0..3)
      .map(|arg| {
         ix.isa
            .arg(arg)
            .and_then(|reg| frame_arg(ix, steps, call_at, reg))
      })
      .collect::<Option<Vec<_>>>()
      .ok_or_else(|| format!("the label call at {:#x} passes no frame slots", call.at))?;
   // The name element is built by a call after its id, into the slot the
   // setter is handed. Before 2.0.3 it is the first call after the id; 2.0.3
   // builds it elsewhere first and may wrap it into that slot.
   let first = ix.isa.arg(0).ok_or("no first argument register")?;
   let built = (stored_at + 1..call_at)
      .any(|at| flow::calls(&steps[at]) && frame_arg(ix, steps, at, first) == Some(args[2]));
   if !built {
      return Err(format!(
         "the label call at {:#x} is not handed the name",
         call.at
      ));
   }
   if let Some(step) = steps[loaded_at + 1..call_at]
      .iter()
      .find(|step| touches_slot(step, slot))
   {
      return Err(format!("the channel id slot changes at {:#x}", step.at));
   }
   Ok((call_at, label, args[2]))
}

/// The index of the instruction that last set `reg` before `at`, or `None`
/// when a call clobbering it comes first or nothing does within [`TRACE`].
fn setter_of(ix: &Index<'_>, steps: &[Step], at: usize, reg: Reg) -> Option<usize> {
   let bit = 1 << reg;
   let clobbered = ix.isa.caller_saved() & bit != 0;
   (at.saturating_sub(TRACE)..at).rev().find_map(|before| {
      let step = &steps[before];
      if flow::calls(step) && clobbered {
         return Some(None);
      }
      (step.writes & bit != 0).then_some(Some(before))
   })?
}

/// The frame slot whose address `reg` holds at `at`: `lea reg,[rbp+slot]`,
/// directly or through one `mov`.
fn frame_arg(ix: &Index<'_>, steps: &[Step], at: usize, reg: Reg) -> Option<isize> {
   let set = setter_of(ix, steps, at, reg)?;
   match steps[set].op {
      Op::Offset {
         base: RBP, offset, ..
      } => Some(offset),
      Op::Move { src, .. } => {
         match steps[setter_of(ix, steps, set, src)?].op {
            Op::Offset {
               base: RBP, offset, ..
            } => Some(offset),
            _ => None,
         }
      },
      _ => None,
   }
}

/// Whether `step` writes the 8-byte frame slot at `slot` or takes its
/// address.
fn touches_slot(step: &Step, slot: usize) -> bool {
   let Ok(slot) = isize::try_from(slot) else {
      return true;
   };
   match step.op {
      Op::Store {
         base: RBP,
         offset,
         size,
         ..
      } => offset < slot + 8 && slot < offset + isize::from(size),
      Op::StorePair {
         base: RBP,
         offset,
         size,
         ..
      } => offset < slot + 8 && slot < offset + 2 * isize::from(size),
      Op::Offset {
         base: RBP, offset, ..
      } => offset == slot,
      _ => false,
   }
}

/// The item slot `setter` stores the label in, when it is a `ListItem` label
/// setter: a short function naming `list_item.rs` in a panic location that
/// saves the item it gets, takes the address of one field of it, and returns
/// the `sret` it was handed.
fn label_slot(ix: &Index<'_>, setter: usize) -> Option<usize> {
   let func = ix.func(setter).ok()?;
   if func.size() > MAX_LABEL_SETTER {
      return None;
   }
   // macOS builds can load the location in an outlined stub.
   let named = func.flat_steps().iter().any(|step| {
      let (Op::Addr { target, .. } | Op::Global { target, .. }) = step.op else {
         return false;
      };
      ix.location_at(target)
         .is_some_and(|location| ix.str_of(location.file).ends_with(LIST_ITEM_SOURCE))
   });
   if !named {
      return None;
   }
   if ix.isa != (Isa::X86_64 { win64: true }) {
      return item_field(ix, &func);
   }
   win64_field(ix, &func).map(|setter| setter.field)
}

/// The field a Win64 `ListItem` setter stores in, and the function it drops
/// the field's old value with where it calls one.
struct SetterField {
   field: usize,
   drop:  Option<usize>,
}

/// A Win64 `ListItem` setter's field: a function that saves the item it
/// gets, takes the address of one field of it, drops what the field held,
/// and returns the `sret` it was handed.
fn win64_field(ix: &Index<'_>, func: &Func<'_>) -> Option<SetterField> {
   let steps = func.steps();
   if !returns_sret(ix, &steps) {
      return None;
   }
   let item = ix.isa.arg(1)?;
   let saves = steps
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Store {
               value: Value::Reg(reg),
               base,
               offset,
               size: 8,
            } if reg == item => Some((base, offset)),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   let (base, offset) = one("saved list item", &saves).ok()?;
   let mut fields = steps
      .windows(2)
      .enumerate()
      .filter_map(|(at, pair)| {
         match (pair[0].op, pair[1].op) {
            (
               Op::Load {
                  reg,
                  base: from,
                  offset: slot,
                  size: 8,
               },
               Op::Offset {
                  base: field_of,
                  offset: field,
                  ..
               },
            ) if from == base && slot == offset && field_of == reg => {
               Some((at + 1, usize::try_from(field).ok()?))
            },
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   fields.dedup_by_key(|&mut (_, field)| field);
   let (at, field) = one("list item field", &fields).ok()?;
   let drop = steps[at + 1..].iter().find_map(|step| {
      match step.op {
         Op::Call(callee) => Some(callee),
         _ => None,
      }
   });
   Some(SetterField { field, drop })
}

/// The Win64 channel row's start slot, or why it is not found, which
/// [`channel_row`] leaves out of its result: the row works without it.
pub fn channel_row_start(ix: &Index<'_>) -> Found<StartSlot> {
   let row = channel_row(ix)?;
   let steps = ix.func(row.func)?.steps();
   let label_at = steps
      .iter()
      .position(|step| step.at == row.site)
      .ok_or("the label call is not in the row")?;
   start_slot_call(ix, &steps, label_at, row.setter, row.label)
}

/// The row's one call after the label's at `label_at` to a `ListItem` setter
/// that stores an element like the label's, by dropping its field's old value
/// with the function the label setter uses, into another field: the start
/// slot holding the channel's type icon. Its site and the field.
fn start_slot_call(
   ix: &Index<'_>,
   steps: &[Step],
   label_at: usize,
   label_setter: usize,
   label: usize,
) -> Found<StartSlot> {
   let func = ix.func(label_setter)?;
   let element_drop = win64_field(ix, &func)
      .and_then(|setter| setter.drop)
      .ok_or("the label setter's drop is not found")?;
   let calls = steps[label_at + 1..]
      .iter()
      .filter_map(|step| {
         let Op::Call(callee) = step.op else {
            return None;
         };
         let func = ix.func(callee).ok()?;
         if func.size() > MAX_LABEL_SETTER {
            return None;
         }
         let setter = win64_field(ix, &func)?;
         (setter.drop == Some(element_drop) && setter.field != label)
            .then_some((*step, setter.field))
      })
      .collect::<Vec<_>>();
   let (call, slot) = one("channel row start slot setter call", &calls)?;
   if !rows::hookable(ix, &call) {
      return Err(format!("the start slot call at {:#x} cannot be hooked", call.at));
   }
   Ok(StartSlot {
      site: call.at,
      slot,
   })
}

/// Whether the one `ret` in `steps` returns the `sret` the function got,
/// kept in a callee-saved register across its calls.
fn returns_sret(ix: &Index<'_>, steps: &[Step]) -> bool {
   let rets = steps
      .iter()
      .enumerate()
      .filter(|(_, step)| step.op == Op::Ret)
      .map(|(at, _)| at)
      .collect::<Vec<_>>();
   let Ok(ret) = one("label setter ret", &rets) else {
      return false;
   };
   let sret = ix.isa.sret();
   let Some(returned) = setter_of(ix, steps, ret, ix.isa.ret()) else {
      return false;
   };
   let Op::Move { src: kept, .. } = steps[returned].op else {
      return false;
   };
   setter_of(ix, steps, returned, kept).is_some_and(
      |saved| matches!(steps[saved].op, Op::Move { dst, src } if dst == kept && src == sret),
   )
}

/// The one field of the item a System V or arm64 label setter takes the
/// address of, to drop the old label in place. The item stays in a
/// callee-saved register, where Win64 spills it.
fn item_field(ix: &Index<'_>, func: &Func<'_>) -> Option<usize> {
   let steps = func.flat_steps();
   let held = holders(ix.isa, &steps, ix.isa.slot_arg(0)?);
   let mut fields = steps
      .iter()
      .zip(&held)
      .filter_map(|(step, mask)| {
         match step.op {
            Op::Offset { base, offset, .. } if mask & 1 << base != 0 && offset > 0 => {
               usize::try_from(offset).ok()
            },
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   fields.sort_unstable();
   fields.dedup();
   one("list item label field", &fields).ok()
}
