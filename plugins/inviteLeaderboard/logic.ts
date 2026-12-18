export const LIMIT = 25;
export const DAY_MS = 86_400_000;
export const SNOWFLAKE_RE = /^\d{17,20}$/;
export const CODE_RE = /^[a-z0-9_-]{3,20}$/;

export type Entry = {
    id: string;
    n: number;
};

export type Season = {
    id: string;
    label: string;
    start: number;
    end: number;
};

export type Board = {
    entries: Entry[];
    season: Season | null;
};

export type MyInvites = {
    code: string | null;
    invites: number;
    rank: number | null;
    invitedBy: string | null;
    seasonInvites: number;
    seasonRank: number | null;
    season: Season | null;
};

export type RankedRow = {
    rank: number;
    entry: Entry;
    you: boolean;
};

export function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function snowflake(id: string): boolean {
    return SNOWFLAKE_RE.test(id);
}

function numberField(value: unknown): number {
    if (typeof value === "number" && Number.isFinite(value)) return value;
    if (typeof value === "string" && /^\d+$/.test(value)) return Number(value);
    return 0;
}

function optionalNumber(value: unknown): number | null {
    return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function parseEntry(value: unknown): Entry | null {
    if (!isRecord(value) || typeof value.id !== "string") return null;
    const raw = value.n;
    const n = typeof raw === "number" ? raw : typeof raw === "string" && /^\d+$/.test(raw) ? Number(raw) : NaN;
    if (!Number.isFinite(n)) return null;
    return { id: value.id, n };
}

export function parseSeason(value: unknown): Season | null {
    if (!isRecord(value)) return null;
    if (
        typeof value.id !== "string"
        || typeof value.label !== "string"
        || typeof value.start !== "number"
        || typeof value.end !== "number"
    ) return null;
    if (!Number.isFinite(value.start) || !Number.isFinite(value.end)) return null;
    return { id: value.id, label: value.label, start: value.start, end: value.end };
}

export function parseBoard(value: unknown, limit = LIMIT): Board | null {
    if (!isRecord(value) || !Array.isArray(value.leaderboard)) return null;
    const entries: Entry[] = [];
    for (const raw of value.leaderboard) {
        const entry = parseEntry(raw);
        if (entry && snowflake(entry.id)) entries.push(entry);
    }
    entries.sort((a, b) => b.n - a.n);
    return { entries: entries.slice(0, limit), season: parseSeason(value.season) };
}

export function parseMyInvites(value: unknown): MyInvites | null {
    if (!isRecord(value)) return null;
    return {
        code: typeof value.code === "string" && value.code ? value.code : null,
        invites: numberField(value.invites),
        rank: optionalNumber(value.rank),
        invitedBy: typeof value.invitedBy === "string" && value.invitedBy ? value.invitedBy : null,
        seasonInvites: numberField(value.seasonInvites),
        seasonRank: optionalNumber(value.seasonRank),
        season: parseSeason(value.season),
    };
}

export function daysLeft(end: number, current: number): number {
    return Math.ceil(Math.max(0, end - current) / DAY_MS);
}

export function invitesLabel(count: number): string {
    return `${count} invite${count === 1 ? "" : "s"}`;
}

export function peopleLabel(count: number): string {
    return `${count} ${count === 1 ? "person" : "people"}`;
}

export function seasonLine(season: Season, current: number): string {
    const days = daysLeft(season.end, current);
    return `${season.label}, ${days <= 1 ? "less than a day" : `${days} days`} left`;
}

export function ownRow(entry: Entry, me: string | null): boolean {
    return me !== null && entry.id === me;
}

export function rankRows(entries: readonly Entry[], me: string | null): RankedRow[] {
    return [...entries]
        .sort((a, b) => b.n - a.n)
        .map((entry, index) => ({ rank: index + 1, entry, you: ownRow(entry, me) }));
}
