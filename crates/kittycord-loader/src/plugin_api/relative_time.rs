use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

use iced_x86::{Code, Decoder, DecoderOptions, OpKind};
use serde_json::Value;

use crate::plugins::natives;
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image, Survivors, choose};

static FLOOR: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Round {
    Function(usize),
    Slot(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Site {
    Call(usize),
    // A `mov reg, [rip + slot]` whose register is then called.
    Load(usize),
}

#[derive(Debug)]
struct Found {
    select: usize,
    round: Round,
    sites: Vec<Site>,
    step: Site,
}

fn round_uses(image: &Image, function: usize) -> Vec<(Round, Site)> {
    let Some((start, end)) = image.function_bounds(function) else {
        return Vec::new();
    };
    let Some(bytes) = image.read(start, end - start) else {
        return Vec::new();
    };
    let mut loaded = HashMap::new();
    let mut uses = Vec::new();
    for ins in Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE) {
        let site = ins.ip() as usize;
        match ins.code() {
            Code::Call_rel32_64 => uses.push((Round::Function(ins.near_branch_target() as usize), Site::Call(site))),
            Code::Call_rm64 if ins.is_ip_rel_memory_operand() => {
                uses.push((Round::Slot(ins.ip_rel_memory_address() as usize), Site::Call(site)));
            }
            Code::Call_rm64 if ins.op0_kind() == OpKind::Register => {
                if let Some(&(slot, load)) = loaded.get(&ins.op0_register()) {
                    uses.push((Round::Slot(slot), Site::Load(load)));
                }
            }
            Code::Mov_r64_rm64 if ins.is_ip_rel_memory_operand() => {
                loaded.insert(ins.op0_register(), (ins.ip_rel_memory_address() as usize, site));
            }
            _ => {}
        }
    }
    uses
}

fn locate(image: &Image) -> Result<Found, String> {
    if image.arm64 {
        return Err("arm64 is not supported yet".to_owned());
    }
    let functions: BTreeSet<usize> = image
        .functions_in_file(b"intl/src/relative.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let callees: BTreeSet<usize> = functions
        .iter()
        .flat_map(|&function| image.callees(function, Callees::CALLS))
        .collect();
    let (select, round, sites) = choose(callees, Survivors::One, |callee| {
        let uses = round_uses(image, callee);
        let repeated: BTreeSet<Round> = uses
            .iter()
            .map(|&(round, _)| round)
            .filter(|&round| uses.iter().filter(|&&(other, _)| other == round).count() >= 5)
            .collect();
        let [round] = repeated.into_iter().collect::<Vec<_>>()[..] else {
            return Err("does not repeat one call per unit".to_owned());
        };
        if let Round::Function(function) = round
            && !image.callees(function, Callees::CALLS).is_empty()
        {
            return Err("its repeated callee is not a leaf".to_owned());
        }
        let sites: BTreeSet<Site> = uses
            .into_iter()
            .filter(|&(other, _)| other == round)
            .map(|(_, site)| site)
            .collect();
        Ok((callee, round, sites.into_iter().collect::<Vec<_>>()))
    })
    .named("relative time unit picker")?;
    let step = choose(functions.iter().copied(), Survivors::One, |function| {
        if function == select || !image.callees(function, Callees::CALLS).contains(&select) {
            return Err("does not pick a unit".to_owned());
        }
        let [site] = round_uses(image, function)
            .into_iter()
            .filter(|&(other, _)| other == round)
            .map(|(_, site)| site)
            .collect::<Vec<_>>()[..]
        else {
            return Err("does not round once".to_owned());
        };
        Ok(site)
    })
    .named("relative time refresh step")?;
    Ok(Found {
        select,
        round,
        sites,
        step,
    })
}

extern "C" fn rounded(value: f64) -> f64 {
    if FLOOR.load(Ordering::Relaxed) {
        value.floor()
    } else {
        value.round()
    }
}

// Phoenix adds 0.5 to this to get the point where the shown count next changes.
extern "C" fn next_change(value: f64) -> f64 {
    if FLOOR.load(Ordering::Relaxed) {
        value.floor() + 0.5
    } else {
        value.round()
    }
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("relative time: {error}"),
    };
    let original = match found.round {
        Round::Function(function) => function,
        Round::Slot(slot) => image.read_uint(slot, 8).unwrap_or_default(),
    };
    let redirects = found
        .sites
        .iter()
        .map(|&site| (site, rounded as *const () as usize))
        .chain([(found.step, next_change as *const () as usize)]);
    for (site, detour) in redirects {
        let result = match site {
            Site::Call(at) => replace_direct_call(image, at, original, detour, || Ok(())),
            Site::Load(at) => {
                let cell = crate::utils::sys::alloc_data_near(at, 8);
                let bytes = image.read(at, 16).unwrap_or_default();
                let mut decoder = Decoder::with_ip(64, bytes, at as u64, DecoderOptions::NONE);
                let ins = decoder.decode();
                let offset = decoder.get_constant_offsets(&ins).displacement_offset();
                match i32::try_from(cell as i64 - (at + ins.len()) as i64) {
                    // SAFETY: the cell is a fresh 8 byte allocation, and the load's displacement then points at it.
                    Ok(disp) if cell != 0 => unsafe {
                        (cell as *mut usize).write(detour);
                        crate::utils::sys::write_code(at + offset, &disp.to_le_bytes())
                    }
                    .then_some(())
                    .ok_or_else(|| "could not write the load".to_owned()),
                    _ => Err("no memory near the load".to_owned()),
                }
            }
        };
        if let Err(error) = result {
            return format!("relative time: redirect failed: {error}");
        }
    }
    natives::register("setRelativeTimeFloor", |args| {
        let enabled = args[0].as_bool().ok_or("setRelativeTimeFloor expects a boolean")?;
        FLOOR.store(enabled, Ordering::Relaxed);
        Ok(Value::Bool(true))
    });
    format!("relative time: rounding redirected in {:#x}", found.select - image.base)
}

#[cfg(test)]
mod tests {
    use super::{Round, Site};

    #[test]
    fn locates_relative_time() {
        for variable in ["KITTYCORD_TEST_PE", "KITTYCORD_TEST_ELF"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let address = |site| match site {
                Site::Call(at) | Site::Load(at) => at,
            };
            let mut pins = crate::utils::pins::Pins::open(&image, "relative_time");
            pins.address("select", found.select);
            match found.round {
                Round::Function(function) => pins.address("round", function),
                Round::Slot(slot) => pins.address("round_slot", slot),
            }
            pins.addresses("sites", found.sites.iter().copied().map(address));
            pins.address("step", address(found.step));
        }
    }

    #[test]
    fn rounds_until_floored() {
        assert_eq!(super::rounded(7.6), 8.0);
        assert_eq!(super::next_change(3.7), 4.0);
        super::FLOOR.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(super::rounded(7.6), 7.0);
        assert_eq!(super::next_change(3.7) + 0.5, 4.0);
        super::FLOOR.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}
