#!/usr/bin/env python3
"""Name every slot of Phoenix mobile's semantic color tables.

Phoenix keeps one table of 16-byte RGBA f32 colors per base theme (dark, light,
midnight, darker) and names only a few dozen slots in the binary. This script
names the rest by aligning the sorted token names of desktop Phoenix, the web
client and React Native (nexpid/Themelings) to the slots, by value and order
between the slots the binary names, and writes:

  crates/themes/src/mobile/slots.in        name, confidence, tie names, stock
                                           colors and sourced raw refs per slot
  crates/themes/src/mobile/raw_aliases.in  the web's legacy to refresh raw remap

Run from the repository: python3 -I scripts/mobile-colors.py [--fetch] [--check FILE ...]

Every input is pinned by sha256 in SOURCES and cached in target/mobile-colors.
--fetch downloads missing ones. --check asks whether the written list fits more
mobile builds (APK splits with lib/arm64-v8a/libapp.so, or IPAs). `sigscan
<binary> colors` reads the tables and the names the binary gives slots, through
the locator the runtime uses, and judges the fit with the runtime's own
SlotMap::validate, rebuilt with the list just written. The desktop names are
the keys of the Mana theme JSON embedded in its binary.
Downloads are untrusted and only parsed as data (zip, tar, JSON, CSS text).
Needs brotli, curl and cargo on PATH.
"""
import argparse
import hashlib
import json
import re
import struct
import subprocess
import sys
import tarfile
import zipfile
from collections import Counter, defaultdict
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CACHE = REPO / "target" / "mobile-colors"
OUT_DIR = REPO / "crates" / "themes" / "src" / "mobile"

# Mobile base theme order, as Phoenix indexes its pointer table.
BASES = ["dark", "light", "midnight", "darker"]

SOURCES = {
   # Android alpha 359204; 359201 and iOS 358.0 have byte-identical tables.
   "android": {
      "file": "android-359204/config.arm64_v8a.apk",
      "url": "https://tracker.vendetta.rocks/tracker/download/359204/config.arm64_v8a",
      "sha256": "497b81b5cabbeb76aae9a17b63a4fcf19415045efded77c56171a0319e514334",
      "member": "lib/arm64-v8a/libapp.so",
   },
   # The web/discord.json pin for macos-aarch64 (2.0.100825).
   "desktop": {
      "file": "desktop-100825/pkg.distro",
      "url": "https://development.dl2.discordapp.net/distro/phoenix/development/osx/arm64/2.0.100825/full.distro",
      "sha256": "c162d1dbcb335e312137959e7adc26097743d1e3e0337803c893ee1bcd21a5ea",
      "member": "files/Discord Development.app/Contents/MacOS/Discord Development",
   },
   # nexpid/Themelings `data` branch at 335c886 (React Native alpha 341.1).
   "themelings": {
      "file": "themelings-semantic.json",
      "url": "https://raw.githubusercontent.com/nexpid/Themelings/335c886ba5e2ae626191ddbb29f6c5d2f985e1ea/semantic.json",
      "sha256": "14d07b73a989be150ee7144bbd17f76d806bbf8762c9c367a06accf33fd737ad",
   },
   # The discord.com stylesheet with the theme blocks (web build 692354, 2026-12-11).
   # Discord serves only current assets: once this 404s, take the stylesheet the
   # live client loads that defines `.theme-dark` blocks and update all three fields.
   "web": {
      "file": "web/952007.df6648b5564f03da.css",
      "url": "https://discord.com/assets/952007.df6648b5564f03da.css",
      "sha256": "88cc6876ced098af4d00c5440f28cc14e9db7988d14a9ee3a3ba4dae077d3e26",
   },
}


def ensure_sources(fetch):
   paths = {}
   for key, src in SOURCES.items():
      path = CACHE / src["file"]
      if not path.exists() and fetch:
         path.parent.mkdir(parents=True, exist_ok=True)
         subprocess.run(["curl", "-fsSL", "--proto", "=https", "--retry", "3", "-o", str(path), src["url"]],
                        check=True)
      if not path.exists():
         sys.exit(f"missing {key}: {path} (rerun with --fetch)")
      digest = sha256(path)
      if digest != src["sha256"]:
         sys.exit(f"{key}: sha256 {digest} is not the pin {src['sha256']}")
      paths[key] = path
   return paths


def extract(path, member):
   """Unpacks `member` of an APK, IPA or brotli tar into the cache, once."""
   # Keyed by content: every Android build names its split config.arm64_v8a.apk.
   dest = CACHE / "bin" / sha256(path)[:16] / Path(member).name
   if dest.exists():
      return dest
   dest.parent.mkdir(parents=True, exist_ok=True)
   if path.suffix in (".apk", ".ipa") or zipfile.is_zipfile(path):
      with zipfile.ZipFile(path) as z, z.open(member) as src, open(dest, "wb") as out:
         while chunk := src.read(1 << 20):
            out.write(chunk)
      return dest
   brotli = subprocess.Popen(["brotli", "-dc", str(path)], stdout=subprocess.PIPE)
   with tarfile.open(fileobj=brotli.stdout, mode="r|") as tar:
      for info in tar:
         if info.name == member:
            with tar.extractfile(info) as src, open(dest, "wb") as out:
               while chunk := src.read(1 << 20):
                  out.write(chunk)
            break
   brotli.stdout.close()
   brotli.wait()
   if not dest.exists():
      sys.exit(f"{member} not in {path}")
   return dest


def colors(binary):
   return subprocess.run(["cargo", "run", "--release", "--quiet", "-p", "sigscan", "--", str(binary), "colors"],
                         cwd=REPO, stdout=subprocess.PIPE, text=True, check=True).stdout



# ---------------------------------------------------------------- inputs

def sha256(path):
   h = hashlib.sha256()
   with open(path, "rb") as f:
      for chunk in iter(lambda: f.read(1 << 20), b""):
         h.update(chunk)
   return h.hexdigest()


def q8(x):
   return max(0, min(255, round(x * 255)))


def rgba8(r, g, b, a):
   return (q8(r), q8(g), q8(b), q8(a))


def parse_hex(s):
   s = s.strip().lstrip("#")
   if len(s) in (3, 4):
      s = "".join(ch * 2 for ch in s)
   if len(s) == 6:
      s += "ff"
   return tuple(int(s[i:i + 2], 16) for i in range(0, 8, 2))


def same(a, b, tol=1):
   return a is not None and b is not None and all(abs(x - y) <= tol for x, y in zip(a, b))


def hsl_to_rgb(h, s, l):
   h = (h % 360) / 360
   if s == 0:
      return (l, l, l)

   def hue(p, q, t):
      t %= 1
      if t < 1 / 6:
         return p + (q - p) * 6 * t
      if t < 1 / 2:
         return q
      if t < 2 / 3:
         return p + (q - p) * (2 / 3 - t) * 6
      return p

   q = l * (1 + s) if l < 0.5 else l + s - l * s
   p = 2 * l - q
   return (hue(p, q, h + 1 / 3), hue(p, q, h), hue(p, q, h - 1 / 3))


def load_mobile(text):
   count = None
   fits = None
   slots = defaultdict(lambda: [None] * 4)
   anchors = {}
   for line in text.splitlines():
      p = line.split()
      if p[0] == "slots":
         count = int(p[1])
      elif p[0] == "name":
         anchors[p[1]] = int(p[2])
      elif p[0] == "slot":
         floats = [struct.unpack("<f", struct.pack("<I", int(x, 16)))[0] for x in p[3:]]
         slots[int(p[2])][int(p[1])] = rgba8(*floats)
      elif p[0] == "fits":
         fits = " ".join(p[1:])
   assert count, "no slot count"
   return {"count": count, "slots": [tuple(slots[i]) for i in range(count)], "anchors": anchors,
           "fits": fits}


def load_desktop(binary):
   # The generated Mana theme file (mana-gpui/tools/gen_tokens.py) is embedded as JSON.
   data = Path(binary).read_bytes()
   start = data.find(b'{\n  "name": "Mana"')
   assert start >= 0, "embedded Mana JSON not found"
   doc, _ = json.JSONDecoder().raw_decode(data[start:start + 8_000_000].decode("utf-8", "replace"))
   themes = {t["id"]: t["colors"] for t in doc["themes"]}
   assert set(themes) == set(BASES), themes.keys()
   names = [n.replace("-", "_") for n in sorted(themes["dark"])]
   values = {n.replace("-", "_"): tuple(parse_hex(themes[b][n]) for b in BASES) for n in themes["dark"]}
   return {"names": names, "values": values, "generated": doc.get("generated")}


CSS_BLOCK = re.compile(r"([^{}]+)\{([^{}]*)\}")
CSS_DECL = re.compile(r"--([a-z0-9-]+):([^;]+)")
CSS_VAR = re.compile(r"var\(--([a-z0-9-]+)(?:,\s*([^()]*))?\)")


def load_web(path):
   text = Path(path).read_text()
   blocks = [(m.group(1).strip(), m.group(2)) for m in CSS_BLOCK.finditer(text)]
   root, refresh = {}, {}
   theme = {b: {} for b in BASES}
   for sel, body in blocks:
      decls = CSS_DECL.findall(body)
      if sel == ":root":
         root.update(decls)
      elif sel == ".visual-refresh":
         refresh.update(decls)
      else:
         m = re.fullmatch(r"\.theme-(dark|light|midnight|darker)", sel)
         if m:
            # The second block per theme mixes in the custom (Nitro) theme base color.
            theme[m.group(1)].update((k, v) for k, v in decls if "custom-theme" not in v)
   tokens = sorted(theme["dark"])

   def resolve(expr, env, depth=0):
      while depth < 40:
         m = CSS_VAR.search(expr)
         if not m:
            break
         name, fallback = m.group(1), m.group(2)
         value = env.get(name, fallback if fallback is not None else "")
         expr = expr[:m.start()] + value.strip() + expr[m.end():]
         depth += 1
      return expr

   def evaluate(expr):
      expr = re.sub(r"calc\(([\d.]+)\*([\d.]+)%\)", lambda m: f"{float(m.group(1)) * float(m.group(2))}%", expr)
      m = re.fullmatch(r"hsla?\(\s*([\d.]+)(?:deg)?[ ,]+([\d.]+)%[ ,]+([\d.]+)%\s*(?:[/,]\s*([\d.]+)(%?))?\s*\)", expr.strip())
      if m:
         r, g, b = hsl_to_rgb(float(m.group(1)), float(m.group(2)) / 100, float(m.group(3)) / 100)
         a = float(m.group(4)) / (100 if m.group(5) else 1) if m.group(4) else 1.0
         return rgba8(r, g, b, a)
      if expr.strip().startswith("#"):
         return parse_hex(expr)
      if expr.strip() == "transparent":
         return (0, 0, 0, 0)
      return None

   def raw_of(expr):
      m = CSS_VAR.search(expr)
      if not m:
         return None, None
      raw = re.sub(r"-hsl$", "", m.group(1))
      alpha = re.search(r"/\s*([\d.]+)\)\s*$", expr)
      return raw, float(alpha.group(1)) if alpha else 1.0

   # "plain" is the web cascade (:root, .visual-refresh, .theme-*); "legacy" leaves
   # out .visual-refresh, so legacy raw names keep their own :root values.
   out = {"plain": {}, "legacy": {}, "raw": {}}
   for variant, layers in (("plain", (root, refresh)), ("legacy", (root,))):
      for t in tokens:
         vals, raws = [], []
         for b in BASES:
            env = {}
            for layer in layers:
               env.update(layer)
            env.update(theme[b])
            expr = env.get(t)
            vals.append(evaluate(resolve(expr, env)) if expr else None)
            raws.append(raw_of(expr) if expr else (None, None))
         out[variant][t.replace("-", "_")] = tuple(vals)
         if variant == "plain":
            out["raw"][t.replace("-", "_")] = raws
   # Legacy raw names the visual refresh points at new raw colors (primary-600 -> neutral-69).
   alias = {}
   for k, v in refresh.items():
      m = re.fullmatch(r"var\(--([a-z0-9-]+)\)", v.strip())
      if m:
         alias[re.sub(r"-hsl$", "", k)] = re.sub(r"-hsl$", "", m.group(1))
   out["raw_alias"] = alias
   return out


def load_themelings(sem_path):
   sem = json.loads(Path(sem_path).read_text())
   values, raws = {}, {}
   for name, per in sem.items():
      vals, rr = [], []
      for b in BASES:
         hx, info = per[b]
         c = parse_hex(hx)
         op = info.get("opacity", 1)
         c = c[:3] + (q8(op) if len(hx.lstrip("#")) == 6 or op != 1 else c[3],)
         vals.append(c)
         rr.append((info.get("raw"), op))
      values[name.lower()] = tuple(vals)
      raws[name.lower()] = rr
   return {"values": values, "raws": raws}


def candidates(desk, web, rn, anchors):
   """name -> {"in": set of sources, "pred": {source: 4-tuple}}"""
   cand = defaultdict(lambda: {"in": set(), "pred": {}})
   for n in desk["names"]:
      cand[n]["in"].add("desktop")
      cand[n]["pred"]["desktop"] = desk["values"][n]
   for n, v in web["legacy"].items():
      if None in v:
         continue  # shadows and other non-color custom properties
      cand[n]["in"].add("web")
      cand[n]["pred"]["web-legacy-raw"] = v
      cand[n]["pred"]["web"] = web["plain"][n]
   for n, v in rn["values"].items():
      cand[n]["in"].add("rn")
      cand[n]["pred"]["rn"] = v
   for n in anchors:
      cand[n]["in"].add("binary")
   return cand


STRONG, WEAK = 2, 1  # value evidence from desktop JSON or web CSS, or from Themelings only


def evidence(slot, c):
   hits = [s for s, v in c["pred"].items() if all(same(a, b) for a, b in zip(slot, v))]
   strong = [s for s in hits if s in ("desktop", "web-legacy-raw", "web")]
   return (STRONG if strong else WEAK if hits else 0), hits


def optimal_sets(slots, cands, weight):
   """Monotone partial matching of slots to cands maximizing total weight, where
   weight(i, j) > 0 allows a match. Returns (best, per-slot set of j over every
   optimal matching, with None meaning left unmatched)."""
   k, m = len(slots), len(cands)
   w = [[weight(i, j) for j in range(m)] for i in range(k)]
   F = [[0] * (m + 1) for _ in range(k + 1)]
   for i in range(1, k + 1):
      for j in range(1, m + 1):
         best = max(F[i - 1][j], F[i][j - 1])
         if w[i - 1][j - 1] > 0:
            best = max(best, F[i - 1][j - 1] + w[i - 1][j - 1])
         F[i][j] = best
   G = [[0] * (m + 2) for _ in range(k + 2)]
   for i in range(k, 0, -1):
      for j in range(m, 0, -1):
         best = max(G[i + 1][j], G[i][j + 1])
         if w[i - 1][j - 1] > 0:
            best = max(best, G[i + 1][j + 1] + w[i - 1][j - 1])
         G[i][j] = best
   opt = F[k][m]
   sets = []
   for i in range(1, k + 1):
      s = set()
      for j in range(1, m + 1):
         if w[i - 1][j - 1] > 0 and F[i - 1][j - 1] + w[i - 1][j - 1] + G[i + 1][j + 1] == opt:
            s.add(j - 1)
      # Slot i unmatched: slots < i use cands <= j, slots > i use cands > j.
      if any(F[i - 1][j] + G[i + 1][j + 1] == opt for j in range(0, m + 1)):
         s.add(None)
      sets.append(s)
   return opt, sets


def align(mob, cand, anchors):
   """Per-slot dicts: name, confidence, candidates (tie names), reason, hits."""
   count = mob["count"]
   names = sorted(cand)
   result = [None] * count
   fixed = {}  # slot -> name
   for n, i in anchors.items():
      fixed[i] = n
      result[i] = {"name": n, "confidence": "anchor", "hits": evidence(mob["slots"][i], cand[n])[1], "candidates": [], "reason": ""}

   def gaps(fixed_slots):
      """(slot range, candidate names) between consecutive fixed slots."""
      order = sorted(fixed_slots.items())
      bounds = [(-1, "")] + order + [(count, "\x7f")]
      used = set(fixed_slots.values())
      for (s0, n0), (s1, n1) in zip(bounds, bounds[1:]):
         if s1 - s0 <= 1:
            continue
         yield list(range(s0 + 1, s1)), [n for n in names if n0 < n < n1 and n not in used]

   # Phase 1: value and order.
   ambiguous = {}
   for slot_ids, cnames in gaps(dict(fixed)):
      def weight(i, j):
         return evidence(mob["slots"][slot_ids[i]], cand[cnames[j]])[0]
      _, sets = optimal_sets(slot_ids, cnames, weight)
      # Same matching with names in RN 341.1 (a mobile client's token list) worth a
      # little more, so it only decides between alignments with equal value scores.
      def weight_rn(i, j):
         w = weight(i, j)
         return w * 1000 + ("rn" in cand[cnames[j]]["in"]) if w else 0
      _, sets_rn = optimal_sets(slot_ids, cnames, weight_rn)
      for i, s in enumerate(sets):
         sid = slot_ids[i]
         if len(s) > 1 and len(sets_rn[i]) == 1 and None not in sets_rn[i]:
            n = cnames[next(iter(sets_rn[i]))]
            tied = sorted(cnames[j] for j in s - {None})
            fixed[sid] = n
            result[sid] = {"name": n, "confidence": "aligned-by-value-and-order",
                           "hits": evidence(mob["slots"][sid], cand[n])[1], "candidates": tied,
                           "reason": "value tie broken by RN 341.1 membership", "rn_tiebreak": True}
         elif len(s) == 1 and None not in s:
            n = cnames[next(iter(s))]
            fixed[sid] = n
            result[sid] = {"name": n, "confidence": "aligned-by-value-and-order",
                           "hits": evidence(mob["slots"][sid], cand[n])[1], "candidates": [], "reason": ""}
         elif len(s - {None}) > 1:
            ambiguous[sid] = sorted(cnames[j] for j in s - {None})

   # Phase 2: order only, inside each remaining gap. A candidate stays in the pool
   # unless every source that predicts its value agrees with every slot of the gap
   # on at most one base (desktop-only tokens). Desktop JSON alone cannot exclude a
   # token: it applies the visual-refresh raw remap that mobile does not.
   def agreement(n, slot_ids):
      preds = cand[n]["pred"].values()
      if not preds:
         return 4
      return max(sum(same(a, b) for a, b in zip(mob["slots"][s], v)) for s in slot_ids for v in preds)

   for slot_ids, cnames in gaps(dict(fixed)):
      pool = [n for n in cnames if agreement(n, slot_ids) >= 2]
      if not ambiguous.keys() & set(slot_ids) and len(cnames) == len(slot_ids):
         pool = cnames  # every name the sources have here is needed, whatever its values
      if not ambiguous.keys() & set(slot_ids) and len(pool) == len(slot_ids):
         for sid, n in zip(slot_ids, pool):
            agree = sum(same(a, b) for a, b in zip(mob["slots"][sid], cand[n]["pred"].get("rn", (None,) * 4)))
            result[sid] = {"name": n, "confidence": "aligned-by-order-only",
                           "hits": evidence(mob["slots"][sid], cand[n])[1], "candidates": [],
                           "reason": f"gap has as many candidate names as slots (best source agrees on {agreement(n, [sid])}/4 bases, rn on {agree}/4)"}
         continue
      # A hint, not a label: what the value pass gives once *_hover names are
      # dropped (the anchored control_secondary_* group keeps active and default only).
      nohover = [n for n in cnames if not n.endswith("_hover")]
      _, hsets = optimal_sets(slot_ids, nohover, lambda i, j: evidence(mob["slots"][slot_ids[i]], cand[nohover[j]])[0])
      for k, sid in enumerate(slot_ids):
         if sid in ambiguous:
            reason, options = "several value-equal names fit in order", ambiguous[sid]
         elif not pool:
            reason, options = "no current source has a name that fits here", []
         else:
            reason, options = f"{len(slot_ids)} slots, {len(pool)} candidate names", pool
         hs = hsets[k]
         if len(hs) == 1 and None not in hs:
            reason += f"; likely {nohover[next(iter(hs))]} if mobile drops *_hover here"
         result[sid] = {"name": "", "confidence": "unknown", "hits": [], "candidates": options, "reason": reason}
   return result



# ---------------------------------------------------------------- output

def raw_refs(name, web, rn, slot):
   """Per base, the raw color the slot is defined with and its opacity, or None.
   A source's ref counts only where that source's value equals the slot on that
   base: RN 341.1 predates the visual refresh, so its refs are often stale."""
   out = []
   for b in range(4):
      if name in web["raw"] and web["raw"][name][b][0] and same(web["legacy"][name][b], slot[b]):
         raw, op = web["raw"][name][b]
         out.append((raw.upper().replace("-", "_"), op))
      elif name in rn["raws"] and rn["raws"][name][b][0] and same(rn["values"][name][b], slot[b]):
         out.append(rn["raws"][name][b])
      else:
         out.append(None)
   return out


CONFIDENCE = {"anchor": "Anchor", "aligned-by-value-and-order": "ValueAndOrder",
              "aligned-by-order-only": "OrderOnly", "unknown": "Unknown"}


def rust_u32(c):
   h = "%02X%02X%02X%02X" % c
   return f"0x{h[:4]}_{h[4:]}"


def rust_f32(x):
   s = f"{x:.3f}".rstrip("0")
   return s + "0" if s.endswith(".") else s


def write_slots(result, mob, web, rn, header):
   lines = [header, "["]
   for i, r in enumerate(result):
      ties = ", ".join(f'"{n}"' for n in r["candidates"] if n != r["name"])
      stock = ", ".join(rust_u32(c) for c in mob["slots"][i])
      raws = ", ".join(f'Some(raw("{ref[0]}", {rust_f32(ref[1])}))' if ref else "None"
                       for ref in raw_refs(r["name"], web, rn, mob["slots"][i]))
      lines.append(f'   Slot {{ name: "{r["name"]}", confidence: Confidence::{CONFIDENCE[r["confidence"]]}, '
                   f'ties: &[{ties}], stock: [{stock}], raw: [{raws}] }},')
   lines.append("]")
   (OUT_DIR / "slots.in").write_text("\n".join(lines) + "\n")


def write_raw_aliases(web, header):
   def up(n):
      return n.upper().replace("-", "_")
   pairs = sorted((up(k), up(v)) for k, v in web["raw_alias"].items())
   lines = [header, "["] + [f'   ("{k}", "{v}"),' for k, v in pairs] + ["]"]
   (OUT_DIR / "raw_aliases.in").write_text("\n".join(lines) + "\n")


def main():
   parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
   parser.add_argument("--fetch", action="store_true", help="download missing inputs")
   parser.add_argument("--check", nargs="*", default=[], metavar="FILE",
                       help="more mobile builds (APK split or IPA) to validate the list against")
   args = parser.parse_args()
   src = ensure_sources(args.fetch)

   mob = load_mobile(colors(extract(src["android"], SOURCES["android"]["member"])))
   desk = load_desktop(extract(src["desktop"], SOURCES["desktop"]["member"]))
   web = load_web(src["web"])
   rn = load_themelings(src["themelings"])
   cand = candidates(desk, web, rn, mob["anchors"])
   result = align(mob, cand, mob["anchors"])

   header = ("// @generated by scripts/mobile-colors.py from Android 359204, desktop 2.0.100825,\n"
             "// web build 692354 and Themelings 335c886. Rerun it instead of editing.")
   write_slots(result, mob, web, rn, header)
   write_raw_aliases(web, header)

   counts = Counter(r["confidence"] for r in result)
   print(f"{mob['count']} slots, {len(mob['anchors'])} anchors: {dict(counts)}")
   unfit = 0
   for path in args.check:
      path = Path(path)
      member = ("Payload/Discord.app/Frameworks/PhoenixFatClient.framework/PhoenixFatClient"
                if path.suffix == ".ipa" else "lib/arm64-v8a/libapp.so")
      fits = load_mobile(colors(extract(path, member)))["fits"]
      print(f"check {path.name}: fits {fits}")
      unfit += not (fits or "").startswith("yes")
   sys.exit(1 if unfit else 0)


if __name__ == "__main__":
   main()
