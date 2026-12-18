export type Cell = null | number | string | { readonly base64: string; };

export type RowSet = {
    readonly rows: readonly (readonly Cell[])[];
};

export type CachedUser = {
    id: string;
    username?: string;
    global_name?: string;
    avatar?: string;
};

export type RelationshipEntry = {
    id: string;
    type: number;
    user: CachedUser | null;
};

export type MutualEntry = {
    id: string;
    count: number;
    user: CachedUser | null;
};

export const MEMBERS_SQL = `SELECT substr(k, 22) AS uid
FROM members
WHERE k >= ? AND k < ?`;

export const RELATIONSHIPS_SQL = `SELECT substr(m.k, 22) AS uid, r.type AS type, json_extract(CAST(u.v AS TEXT), '$.username') AS username, json_extract(CAST(u.v AS TEXT), '$.global_name') AS global_name, json_extract(CAST(u.v AS TEXT), '$.avatar') AS avatar
FROM members m
JOIN (
    SELECT DISTINCT substr('00000000000000000000' || CAST(COALESCE(NULLIF(json_extract(CAST(v AS TEXT), '$.user_id'), ''), NULLIF(json_extract(CAST(v AS TEXT), '$.id'), ''), k) AS TEXT), -20) AS uid, json_extract(CAST(v AS TEXT), '$.type') AS type
    FROM relationships
) r ON r.uid = substr(m.k, 22)
LEFT JOIN users u ON u.k = substr(m.k, 22)
WHERE m.k >= ? AND m.k < ? AND r.type IN (1, 2)`;

export const MUTUAL_SQL = `SELECT substr(m.k, 22) AS uid, count(*) AS c, json_extract(CAST(u.v AS TEXT), '$.username') AS username, json_extract(CAST(u.v AS TEXT), '$.global_name') AS global_name, json_extract(CAST(u.v AS TEXT), '$.avatar') AS avatar
FROM members m
LEFT JOIN users u ON u.k = substr(m.k, 22)
WHERE substr(m.k, 22) IN (SELECT substr(k, 22) FROM members WHERE k >= ? AND k < ?)
    AND substr(m.k, 22) <> ?
GROUP BY uid
HAVING c > 1
ORDER BY c DESC
LIMIT 200`;

export function padId(id: string): string {
    return id.padStart(20, "0");
}

export function guildArgs(guildId: string): [string, string] {
    const padded = padId(guildId);
    return [`${padded}:`, `${padded};`];
}

export function mutualArgs(guildId: string, meId: string): [string, string, string] {
    const [from, to] = guildArgs(guildId);
    return [from, to, meId ? padId(meId) : ""];
}

function cellText(value: Cell): string | null {
    return typeof value === "string" && value.length > 0 ? value : null;
}

function cellNumber(value: Cell): number | null {
    if (typeof value === "number" && Number.isFinite(value)) return Math.trunc(value);
    if (typeof value === "string" && /^\d+$/.test(value.trim())) return Number(value.trim());
    return null;
}

function normalizeId(value: Cell): string | null {
    const text = cellText(value);
    if (!text || !/^\d+$/.test(text)) return null;
    return text.replace(/^0+/, "") || "0";
}

function cachedUser(id: string, username: Cell, globalName: Cell, avatar: Cell): CachedUser | null {
    const name = cellText(username);
    const display = cellText(globalName);
    const picture = cellText(avatar);
    if (name === null && display === null && picture === null) return null;
    const user: CachedUser = { id };
    if (name !== null) user.username = name;
    if (display !== null) user.global_name = display;
    if (picture !== null) user.avatar = picture;
    return user;
}

export function parseMembers(rows: RowSet): string[] {
    const ids: string[] = [];
    for (const row of rows.rows) {
        const id = normalizeId(row[0]);
        if (id) ids.push(id);
    }
    return ids;
}

export function parseRelationships(rows: RowSet): RelationshipEntry[] {
    const entries: RelationshipEntry[] = [];
    for (const row of rows.rows) {
        const id = normalizeId(row[0]);
        const type = cellNumber(row[1]);
        if (!id || (type !== 1 && type !== 2)) continue;
        entries.push({ id, type, user: cachedUser(id, row[2], row[3], row[4]) });
    }
    return entries;
}

export function parseMutual(rows: RowSet): MutualEntry[] {
    const entries: MutualEntry[] = [];
    for (const row of rows.rows) {
        const id = normalizeId(row[0]);
        const count = cellNumber(row[1]);
        if (!id || count === null || count <= 1) continue;
        entries.push({ id, count, user: cachedUser(id, row[2], row[3], row[4]) });
    }
    return entries;
}
