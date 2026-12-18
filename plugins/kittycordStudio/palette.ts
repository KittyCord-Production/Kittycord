export interface Base {
    bg: string;
    accent: string;
    text: string;
    muted: string;
    light: boolean;
}

export interface GalleryEntry {
    name: string;
    author: string;
    base: Base;
}

const SURFACES = [0, 3, 5, 8] as const;
const DARK_LINE = 14;
const LIGHT_LINE = -7;

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function defaultFor(light: boolean): Base {
    const [bg, accent, text, muted] = light
        ? ["#e9e5ec", "#f06ba8", "#1c1820", "#6b6374"]
        : ["#110a0e", "#ff5fa6", "#f3e6ee", "#9a7389"];
    return { bg, accent, text, muted, light };
}

export function isDefaultColors(base: Base): boolean {
    const fallback = defaultFor(base.light);
    return base.bg === fallback.bg
        && base.accent === fallback.accent
        && base.text === fallback.text
        && base.muted === fallback.muted;
}

export function hex(text: string): string | null {
    const lower = text.trim().toLowerCase();
    if (!lower.startsWith("#")) return null;
    const digits = lower.slice(1);
    return /^[0-9a-f]{6}$/.test(digits) ? lower : null;
}

function validBase(base: Base): boolean {
    return [base.bg, base.accent, base.text, base.muted].every(color => hex(color) === color);
}

function channels(color: string): [number, number, number] {
    const read = (at: number) => parseInt(color.slice(at, at + 2), 16) / 255;
    return [read(1), read(3), read(5)];
}

export function toHsl(value: string): [number, number, number] {
    const [r, g, b] = channels(value);
    const max = Math.max(r, g, b);
    const min = Math.min(r, g, b);
    const l = (max + min) / 2;
    if (max === min) return [0, 0, l * 100];
    const d = max - min;
    const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
    let h: number;
    if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
    else if (max === g) h = (b - r) / d + 2;
    else h = (r - g) / d + 4;
    return [h * 60, s * 100, l * 100];
}

export function fromHsl(h: number, s: number, l: number): string {
    const saturation = Math.min(100, Math.max(0, s)) / 100;
    const lightness = Math.min(98, Math.max(0, l)) / 100;
    const a = saturation * Math.min(lightness, 1 - lightness);
    const f = (n: number) => {
        const k = (n + h / 30) % 12;
        const clamp = Math.min(1, Math.max(-1, Math.min(k - 3, 9 - k)));
        return lightness - a * clamp;
    };
    const byte = (x: number) => Math.round(x * 255).toString(16).padStart(2, "0");
    return `#${byte(f(0))}${byte(f(8))}${byte(f(4))}`;
}

export function shift(value: string, delta: number): string {
    const [h, s, l] = toHsl(value);
    return fromHsl(h, s, l + delta);
}

export function variables(base: Base): [string, string][] {
    const line = base.light ? LIGHT_LINE : DARK_LINE;
    const surface = (at: number) => shift(base.bg, SURFACES[at]);
    return [
        ["background-tertiary", surface(0)],
        ["background-secondary", surface(1)],
        ["background-primary", surface(2)],
        ["background-floating", surface(3)],
        ["brand-500", base.accent],
        ["text-normal", base.text],
        ["text-muted", base.muted],
        ["border-subtle", shift(base.bg, line)],
    ];
}

export function css(base: Base): string {
    let output = ":root {\n";
    for (const [name, value] of variables(base)) {
        output += `   --${name}: ${value};\n`;
    }
    return `${output}}`;
}

export function parseStoredTheme(raw: unknown): Base | null {
    if (raw === null || raw === undefined) return null;
    let value: unknown = raw;
    if (typeof value === "string") {
        try {
            value = JSON.parse(value);
        } catch {
            return null;
        }
    }
    if (!isRecord(value)) return null;
    if (
        typeof value.bg !== "string"
        || typeof value.accent !== "string"
        || typeof value.text !== "string"
        || typeof value.muted !== "string"
        || typeof value.light !== "boolean"
    ) {
        return null;
    }
    const base: Base = {
        bg: value.bg,
        accent: value.accent,
        text: value.text,
        muted: value.muted,
        light: value.light,
    };
    return validBase(base) ? base : null;
}

export function parseGalleryList(raw: unknown): GalleryEntry[] | null {
    if (!isRecord(raw)) return null;
    if (raw.themes === undefined) return [];
    if (!Array.isArray(raw.themes)) return null;
    const entries: GalleryEntry[] = [];
    for (const item of raw.themes) {
        if (!isRecord(item)) continue;
        const params = item.params;
        if (!isRecord(params) || !isRecord(params.colors)) continue;
        const colors = params.colors;
        if (
            typeof colors.bg !== "string"
            || typeof colors.accent !== "string"
            || typeof colors.text !== "string"
            || typeof colors.muted !== "string"
        ) {
            continue;
        }
        const bg = hex(colors.bg);
        const accent = hex(colors.accent);
        const text = hex(colors.text);
        const muted = hex(colors.muted);
        if (bg === null || accent === null || text === null || muted === null) continue;
        entries.push({
            name: typeof item.name === "string" ? item.name.trim() : "",
            author: typeof item.authorName === "string" ? item.authorName.trim() : "",
            base: { bg, accent, text, muted, light: false },
        });
    }
    return entries;
}
