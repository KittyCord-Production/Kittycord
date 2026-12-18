export type Trigger =
    | { kind: "time"; start: string; end: string; }
    | { kind: "guild"; guilds: string[]; }
    | { kind: "game"; games: string[]; };

export interface Mode {
    id: string;
    name: string;
    css: string | null;
    themeFile: string | null;
    trigger: Trigger | null;
    isDefault: boolean;
}

export interface Stored {
    modes: Mode[];
    activeId: string | null;
}

export interface ParsedMode {
    name: string;
    css: string | null;
    themeFile: string | null;
    trigger: Trigger | null;
}

export type ParseResult =
    | { ok: true; mode: ParsedMode; }
    | { ok: false; error: string; };

export interface SwitchDecision {
    lastBest: string | null;
    target: Mode | null;
}

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function validTime(text: string): boolean {
    const match = /^(\d{2}):(\d{2})$/.exec(text);
    if (!match) return false;
    const hour = Number(match[1]);
    const minute = Number(match[2]);
    return hour <= 23 && minute <= 59;
}

export function inWindow(now: string, start: string, end: string): boolean {
    if (start === end || !validTime(now) || !validTime(start) || !validTime(end)) return false;
    if (start < end) return now >= start && now < end;
    return now >= start || now < end;
}

export function matches(trigger: Trigger, now: string, guild: string | null, games: readonly string[]): boolean {
    if (trigger.kind === "time") return inWindow(now, trigger.start, trigger.end);
    if (trigger.kind === "guild") return guild !== null && trigger.guilds.includes(guild);
    const running = games.map(game => game.toLowerCase());
    return trigger.games.some(game => running.includes(game.trim().toLowerCase()));
}

export function triggerPriority(trigger: Trigger): number {
    if (trigger.kind === "game") return 0;
    if (trigger.kind === "guild") return 1;
    return 2;
}

export function bestMatch(
    modes: readonly Mode[],
    now: string,
    guild: string | null,
    games: readonly string[],
): Mode | null {
    let best: Mode | null = null;
    let bestPriority = Number.POSITIVE_INFINITY;
    for (const mode of modes) {
        if (!mode.trigger || !matches(mode.trigger, now, guild, games)) continue;
        const priority = triggerPriority(mode.trigger);
        if (priority < bestPriority) {
            best = mode;
            bestPriority = priority;
        }
    }
    return best;
}

export function defaultMode(modes: readonly Mode[]): Mode | null {
    return modes.find(mode => mode.isDefault) ?? null;
}

export function evaluateSchedule(
    modes: readonly Mode[],
    now: string,
    guild: string | null,
    games: readonly string[],
    activeId: string | null,
    lastBest: string | null,
): SwitchDecision | null {
    const best = bestMatch(modes, now, guild, games);
    const bestId = best ? best.id : null;
    if (lastBest === bestId && bestId !== null) return null;
    if (best) {
        return { lastBest: bestId, target: activeId === best.id ? null : best };
    }
    const fallback = defaultMode(modes);
    return {
        lastBest: bestId,
        target: fallback && activeId !== fallback.id ? fallback : null,
    };
}

export function snowflake(text: string): boolean {
    return text.length >= 17 && text.length <= 20 && /^\d+$/.test(text);
}

export function cleanGuilds(guilds: readonly string[]): string[] {
    const out: string[] = [];
    for (const raw of guilds) {
        const guild = raw.trim();
        if (snowflake(guild) && !out.includes(guild)) out.push(guild);
    }
    return out;
}

export function cleanGames(games: readonly string[]): string[] {
    const out: string[] = [];
    const seen: string[] = [];
    for (const raw of games) {
        const game = raw.trim();
        const folded = game.toLowerCase();
        if (game && !seen.includes(folded)) {
            out.push(game);
            seen.push(folded);
        }
    }
    return out;
}

export function triggerLabel(mode: Mode): string {
    const trigger = mode.trigger;
    if (!trigger) return "";
    if (trigger.kind === "time") return `${trigger.start} to ${trigger.end}`;
    if (trigger.kind === "guild") return `${trigger.guilds.length} server(s)`;
    return trigger.games.join(", ");
}

export function looksLikeCss(text: string): boolean {
    const trimmed = text.trim();
    return (trimmed.startsWith(":") || trimmed.startsWith("/*") || trimmed.includes("{"))
        && trimmed.length <= 200_000
        && !trimmed.includes("\0");
}

function parseTrigger(raw: unknown): Trigger | null {
    if (!isRecord(raw) || typeof raw.kind !== "string") return null;
    if (raw.kind === "time") {
        return {
            kind: "time",
            start: typeof raw.start === "string" ? raw.start : "",
            end: typeof raw.end === "string" ? raw.end : "",
        };
    }
    if (raw.kind === "guild") {
        const guilds = Array.isArray(raw.guilds)
            ? cleanGuilds(raw.guilds.filter((item): item is string => typeof item === "string"))
            : [];
        return { kind: "guild", guilds };
    }
    if (raw.kind === "game") {
        const games = Array.isArray(raw.games)
            ? cleanGames(raw.games.filter((item): item is string => typeof item === "string"))
            : [];
        return { kind: "game", games };
    }
    return null;
}

export function parseStored(raw: unknown): Stored | null {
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
    if (value.modes !== undefined && !Array.isArray(value.modes)) return null;
    const modes: Mode[] = [];
    for (const item of Array.isArray(value.modes) ? value.modes : []) {
        if (!isRecord(item)) continue;
        const id = typeof item.id === "string" ? item.id : "";
        if (!id.trim()) continue;
        modes.push({
            id,
            name: typeof item.name === "string" ? item.name.trim() : "",
            css: typeof item.css === "string" ? item.css : null,
            themeFile: typeof item.themeFile === "string" ? item.themeFile : null,
            trigger: parseTrigger(item.trigger),
            isDefault: item.isDefault === true,
        });
    }
    const rawActive = typeof value.activeId === "string" ? value.activeId : null;
    const activeId = rawActive !== null && modes.some(mode => mode.id === rawActive) ? rawActive : null;
    return { modes, activeId };
}

export function serializeStored(stored: Stored): string {
    return JSON.stringify({ modes: stored.modes, activeId: stored.activeId });
}

export function parseModeSpec(spec: string): ParseResult {
    const trimmed = spec.trim();
    if (!trimmed) {
        return { ok: false, error: "Add a mode with a name, a theme file or theme CSS, and a trigger." };
    }
    const first = trimmed.indexOf("|");
    if (first === -1) {
        return {
            ok: false,
            error: "Format: Name | file:theme.css | time 23:00 07:00. Use css: followed by theme CSS, or guild: followed by server IDs.",
        };
    }
    const name = trimmed.slice(0, first).trim();
    if (name.length === 0 || name.length > 60) {
        return { ok: false, error: "Give the mode a name (up to 60 characters)." };
    }
    const rest = trimmed.slice(first + 1).trim();
    const last = rest.lastIndexOf("|");
    const themePart = (last === -1 ? rest : rest.slice(0, last)).trim();
    const tail = (last === -1 ? "" : rest.slice(last + 1)).trim();
    let css: string | null = null;
    let themeFile: string | null = null;
    if (themePart.startsWith("file:")) {
        themeFile = themePart.slice(5).trim();
    } else if (themePart.startsWith("css:")) {
        css = themePart.slice(4).trim();
    } else {
        return { ok: false, error: "Use file: or css: for the theme." };
    }
    if (themeFile !== null && (themeFile.length === 0 || themeFile.length > 200)) {
        return { ok: false, error: "Give a theme file name." };
    }
    if (css !== null && !looksLikeCss(css)) {
        return { ok: false, error: "That does not look like theme CSS." };
    }
    let trigger: Trigger | null = null;
    if (tail) {
        if (tail.startsWith("time ")) {
            const parts = tail.slice(5).trim().split(/\s+/).filter(Boolean);
            if (parts.length !== 2 || !validTime(parts[0]) || !validTime(parts[1])) {
                return { ok: false, error: "Time trigger looks like: time 23:00 07:00." };
            }
            trigger = { kind: "time", start: parts[0], end: parts[1] };
        } else if (tail.startsWith("guild ") || tail.startsWith("guild:")) {
            const guilds = cleanGuilds(tail.slice(6).split(/\s+/).filter(Boolean));
            if (guilds.length === 0) {
                return { ok: false, error: "Guild trigger needs at least one server ID." };
            }
            trigger = { kind: "guild", guilds };
        } else if (tail.startsWith("game ") || tail.startsWith("game:")) {
            const games = cleanGames([tail.slice(5).trim()]);
            if (games.length === 0) {
                return { ok: false, error: "Game trigger needs a game name." };
            }
            trigger = { kind: "game", games };
        } else {
            return { ok: false, error: "Trigger options: time 23:00 07:00, guild ID, or game Name." };
        }
    }
    return { ok: true, mode: { name, css, themeFile, trigger } };
}
