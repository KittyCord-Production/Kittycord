use iced_x86::{Decoder, DecoderOptions, Formatter, NasmFormatter, OpKind};
use object::{Object, ObjectSection};

pub struct Section {
    pub name: String,
    pub va: u64,
    pub raw: usize,
    pub rsize: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Ascii,
    Utf16,
}

pub struct StringHit {
    pub off: usize,
    pub va: Option<u64>,
    pub kind: Kind,
    pub text: String,
}

pub struct Image {
    pub path: String,
    pub data: Vec<u8>,
    pub image_base: u64,
    pub sections: Vec<Section>,
}

pub struct Signature {
    pub bytes: Vec<u8>,
    pub mask: Vec<bool>,
    pub matches: usize,
}

impl Image {
    pub fn load(path: &str) -> Result<Image, String> {
        let data = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
        let obj = object::File::parse(&*data).map_err(|e| format!("parse: {e}"))?;
        let image_base = obj.relative_address_base();
        let mut sections = Vec::new();
        for s in obj.sections() {
            let (raw, rsize) = s.file_range().unwrap_or((0, 0));
            sections.push(Section {
                name: s.name().unwrap_or("").to_string(),
                va: s.address(),
                raw: raw as usize,
                rsize: rsize as usize,
            });
        }
        Ok(Image {
            path: path.to_string(),
            data,
            image_base,
            sections,
        })
    }

    pub fn text(&self) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == ".text")
    }

    pub fn off_to_va(&self, off: usize) -> Option<u64> {
        let s = self.sections.iter().find(|s| off >= s.raw && off < s.raw + s.rsize)?;
        Some(s.va + (off - s.raw) as u64)
    }

    // Real string literals live in data sections; `data_only` skips the .text code
    // so function prologues and the like don't show up as printable runs.
    pub fn strings(&self, min_len: usize, utf16: bool, data_only: bool) -> Vec<StringHit> {
        let d = &self.data;
        let n = d.len();
        let code = self.text().filter(|_| data_only).map(|t| (t.raw, t.raw + t.rsize));
        let in_code = |off: usize| code.is_some_and(|(a, b)| off >= a && off < b);
        let mut out = Vec::new();
        let mut i = 0;
        while i < n {
            if d[i] >= 0x20 && d[i] < 0x7f {
                let start = i;
                while i < n && d[i] >= 0x20 && d[i] < 0x7f {
                    i += 1;
                }
                if i - start >= min_len && !in_code(start) {
                    out.push(StringHit {
                        off: start,
                        va: self.off_to_va(start),
                        kind: Kind::Ascii,
                        text: String::from_utf8_lossy(&d[start..i]).into_owned(),
                    });
                }
            } else {
                i += 1;
            }
        }
        if utf16 {
            let mut i = 0;
            while i + 1 < n {
                if d[i] >= 0x20 && d[i] < 0x7f && d[i + 1] == 0 {
                    let start = i;
                    let mut s = String::new();
                    while i + 1 < n && d[i] >= 0x20 && d[i] < 0x7f && d[i + 1] == 0 {
                        s.push(d[i] as char);
                        i += 2;
                    }
                    if s.len() >= min_len && !in_code(start) {
                        out.push(StringHit {
                            off: start,
                            va: self.off_to_va(start),
                            kind: Kind::Utf16,
                            text: s,
                        });
                    }
                } else {
                    i += 1;
                }
            }
        }
        out
    }

    // Scans .text for the pattern; a false in `mask` wildcards that byte. Returns VAs.
    pub fn find_masked(&self, pattern: &[u8], mask: &[bool]) -> Vec<u64> {
        let mut out = Vec::new();
        let Some(t) = self.text() else { return out };
        if pattern.is_empty() || pattern.len() != mask.len() {
            return out;
        }
        let h = &self.data[t.raw..t.raw + t.rsize];
        if pattern.len() > h.len() {
            return out;
        }
        'scan: for i in 0..=h.len() - pattern.len() {
            for (j, &b) in pattern.iter().enumerate() {
                if mask[j] && h[i + j] != b {
                    continue 'scan;
                }
            }
            out.push(t.va + i as u64);
        }
        out
    }

    // "48 8B ?? C3" or "488B??C3"; ?? and ? are wildcards.
    pub fn find_sig(&self, sig: &str) -> Result<Vec<u64>, String> {
        let (pattern, mask) = parse_sig(sig)?;
        Ok(self.find_masked(&pattern, &mask))
    }

    // Every rip-relative lea/mov (REX.W 8D/8B, modrm mod=00 rm=101) whose target is `va`.
    pub fn lea_refs(&self, va: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let Some(t) = self.text() else { return out };
        let h = &self.data[t.raw..t.raw + t.rsize];
        for i in 0..h.len().saturating_sub(7) {
            if (h[i] == 0x48 || h[i] == 0x4c) && (h[i + 1] == 0x8d || h[i + 1] == 0x8b) && h[i + 2] & 0xc7 == 0x05 {
                let rel = i32::from_le_bytes([h[i + 3], h[i + 4], h[i + 5], h[i + 6]]);
                if (t.va + i as u64).wrapping_add(7).wrapping_add(rel as u64) == va {
                    out.push(t.va + i as u64);
                }
            }
        }
        out
    }

    // Build a masked signature over `len` bytes from `va`, wildcarding rip-relative
    // displacements and relative branch targets so it survives a rebuild.
    pub fn make_sig(&self, va: u64, len: usize) -> Result<Signature, String> {
        let t = self.text().ok_or("no .text section")?;
        if va < t.va || va >= t.va + t.rsize as u64 {
            return Err("address is not in .text".into());
        }
        let tbytes = &self.data[t.raw..t.raw + t.rsize];
        let mut dec = Decoder::with_ip(64, tbytes, t.va, DecoderOptions::NONE);
        dec.set_position((va - t.va) as usize).map_err(|e| e.to_string())?;
        dec.set_ip(va);
        let mut bytes = Vec::new();
        let mut mask = Vec::new();
        while bytes.len() < len && dec.can_decode() {
            let instr = dec.decode();
            let ioff = (instr.ip() - t.va) as usize;
            let ib = &tbytes[ioff..ioff + instr.len()];
            let mut keep = vec![true; ib.len()];
            if instr.is_ip_rel_memory_operand() {
                let raw = instr.memory_displacement64().wrapping_sub(instr.next_ip()) as i32;
                wildcard(ib, &mut keep, &raw.to_le_bytes());
            }
            if instr.op0_kind() == OpKind::NearBranch64 {
                let raw = instr.near_branch_target().wrapping_sub(instr.next_ip()) as i64;
                if !wildcard(ib, &mut keep, &(raw as i32).to_le_bytes()) {
                    wildcard(ib, &mut keep, &[(raw as i8) as u8]);
                }
            }
            bytes.extend_from_slice(ib);
            mask.extend_from_slice(&keep);
        }
        bytes.truncate(len);
        mask.truncate(len);
        let matches = self.find_masked(&bytes, &mask).len();
        Ok(Signature { bytes, mask, matches })
    }

    pub fn disasm(&self, va: u64, count: usize) -> Result<String, String> {
        let t = self.text().ok_or("no .text section")?;
        if va < t.va || va >= t.va + t.rsize as u64 {
            return Err("address is not in .text".into());
        }
        let tbytes = &self.data[t.raw..t.raw + t.rsize];
        let mut dec = Decoder::with_ip(64, tbytes, t.va, DecoderOptions::NONE);
        dec.set_position((va - t.va) as usize).map_err(|e| e.to_string())?;
        dec.set_ip(va);
        let mut fmt = NasmFormatter::new();
        let mut out = String::new();
        let mut asm = String::new();
        for _ in 0..count {
            if !dec.can_decode() {
                break;
            }
            let instr = dec.decode();
            let ioff = (instr.ip() - t.va) as usize;
            let ib = &tbytes[ioff..ioff + instr.len()];
            let hex: String = ib.iter().map(|b| format!("{b:02x}")).collect();
            asm.clear();
            fmt.format(&instr, &mut asm);
            out.push_str(&format!("{:016x}  {:<24}  {}\n", instr.ip(), hex, asm));
        }
        Ok(out)
    }
}

impl Signature {
    pub fn ida(&self) -> String {
        self.bytes
            .iter()
            .zip(&self.mask)
            .map(|(b, &k)| if k { format!("{b:02X}") } else { "??".into() })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn rust(&self) -> String {
        let pat: Vec<String> = self
            .bytes
            .iter()
            .zip(&self.mask)
            .map(|(b, &k)| format!("0x{:02X}", if k { *b } else { 0 }))
            .collect();
        let msk: Vec<&str> = self.mask.iter().map(|&k| if k { "true" } else { "false" }).collect();
        format!(
            "const SIG: &[u8] = &[{}];\nconst MASK: &[bool] = &[{}];",
            pat.join(", "),
            msk.join(", ")
        )
    }
}

fn wildcard(bytes: &[u8], keep: &mut [bool], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    let mut at = None;
    for i in 0..=bytes.len() - needle.len() {
        if &bytes[i..i + needle.len()] == needle {
            if at.is_some() {
                return false;
            }
            at = Some(i);
        }
    }
    if let Some(i) = at {
        for j in 0..needle.len() {
            keep[i + j] = false;
        }
        true
    } else {
        false
    }
}

fn parse_sig(sig: &str) -> Result<(Vec<u8>, Vec<bool>), String> {
    let mut pattern = Vec::new();
    let mut mask = Vec::new();
    let compact = !sig.contains(' ');
    if compact {
        let chars: Vec<char> = sig.chars().filter(|c| !c.is_whitespace()).collect();
        if chars.len() % 2 != 0 {
            return Err("odd number of hex nibbles".into());
        }
        for pair in chars.chunks(2) {
            if pair[0] == '?' || pair[1] == '?' {
                pattern.push(0);
                mask.push(false);
            } else {
                let s: String = pair.iter().collect();
                pattern.push(u8::from_str_radix(&s, 16).map_err(|_| format!("bad byte {s}"))?);
                mask.push(true);
            }
        }
    } else {
        for tok in sig.split_whitespace() {
            if tok == "?" || tok == "??" {
                pattern.push(0);
                mask.push(false);
            } else {
                pattern.push(u8::from_str_radix(tok, 16).map_err(|_| format!("bad byte {tok}"))?);
                mask.push(true);
            }
        }
    }
    if pattern.is_empty() {
        return Err("empty signature".into());
    }
    Ok((pattern, mask))
}
