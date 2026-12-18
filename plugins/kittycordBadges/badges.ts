export const TTL = 6 * 60 * 60 * 1000;
export const RETRY_DELAY = 30 * 1000;
export const BADGE_ID_BASE = 910_000;
export const USER_BADGE_ID = BADGE_ID_BASE + 100;
export const CUSTOM_ID_BASE = BADGE_ID_BASE + 1_000;
export const ICONS = "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges";

export const ROLES = [
    ["kittycord-developer", "Kittycord Developer", "developer"],
    ["kittycord-staff", "Kittycord Staff", "staff"],
    ["kittycord-helper", "Kittycord Helper", "helper"],
    ["kittycord-donor", "Kittycord Donor", "donor"],
    ["kittycord-contributor", "Kittycord Contributor", "contributor"],
    ["kittycord-bughunter", "Kittycord Bug Hunter", "bughunter"],
] as const;

export const TAGS = [
    ["kittycord-developer", "Kittycord Dev"],
    ["kittycord-staff", "Kittycord Staff"],
    ["kittycord-helper", "Kittycord Helper"],
    ["kittycord-contributor", "Kittycord Contributor"],
    ["kittycord-bughunter", "Kittycord Bug Hunter"],
    ["kittycord-donor", "Kittycord Donor"],
] as const;

const ROLE_IDS = new Set<string>(ROLES.map(([role]) => role));

export interface TeamMember {
    id: string;
    role: string;
}

export interface CustomBadge {
    id: string;
    slot: number;
    emoji: string;
    label: string;
}

export interface BadgeLists {
    team: TeamMember[];
    users: string[];
    badges: CustomBadge[];
}

export interface Badge {
    id: string;
    description: string;
    iconSrc: string;
    position: 0;
    rarity: 5;
}

export interface BadgeCache {
    lists: BadgeLists;
    refreshAt: number;
    loading: boolean;
}

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function snowflake(id: string): boolean {
    return /^\d{17,20}$/.test(id);
}

export function emptyLists(): BadgeLists {
    return { team: [], users: [], badges: [] };
}

export function createCache(): BadgeCache {
    return { lists: emptyLists(), refreshAt: 0, loading: false };
}

export function beginLoad(cache: BadgeCache, now: number): boolean {
    if (cache.loading || now < cache.refreshAt) return false;
    cache.loading = true;
    return true;
}

export function finishLoad(cache: BadgeCache, lists: BadgeLists, now: number): void {
    cache.lists = lists;
    cache.refreshAt = now + TTL;
    cache.loading = false;
}

export function failLoad(cache: BadgeCache, now: number): void {
    cache.refreshAt = now + RETRY_DELAY;
    cache.loading = false;
}

export function parseTeam(body: unknown): TeamMember[] | null {
    if (!isRecord(body) || !Array.isArray(body.members)) return null;
    const team: TeamMember[] = [];
    for (const entry of body.members) {
        if (!isRecord(entry) || typeof entry.id !== "string" || !snowflake(entry.id)) continue;
        if (typeof entry.role !== "string" || !ROLE_IDS.has(entry.role)) continue;
        team.push({ id: entry.id, role: entry.role });
    }
    return team;
}

export function parseUsers(body: unknown): string[] | null {
    if (!isRecord(body) || !Array.isArray(body.users)) return null;
    return body.users.filter((id): id is string => typeof id === "string" && snowflake(id));
}

export function parseBadges(body: unknown): CustomBadge[] | null {
    if (!isRecord(body) || !Array.isArray(body.badges)) return null;
    const badges: CustomBadge[] = [];
    for (const entry of body.badges) {
        if (!isRecord(entry)) continue;
        const { id, slot, emoji, label } = entry;
        if (typeof id !== "string" || !snowflake(id)) continue;
        if (typeof slot !== "number" || !Number.isInteger(slot) || slot < 0 || slot > 255) continue;
        if (typeof emoji !== "string" || !emoji.startsWith("https://")) continue;
        if (typeof label !== "string") continue;
        badges.push({ id, slot, emoji, label });
    }
    return badges;
}

export function customId(userId: string, slot: number): number {
    let hash = 2166136261;
    const text = `${userId}:${slot}`;
    for (let i = 0; i < text.length; i++) {
        hash ^= text.charCodeAt(i);
        hash = Math.imul(hash, 16777619) >>> 0;
    }
    return CUSTOM_ID_BASE + (hash % 1_000_000_000);
}

export function tagFor(userId: string, team: TeamMember[]): string | undefined {
    for (const [role, label] of TAGS) {
        if (team.some(member => member.id === userId && member.role === role)) return label;
    }
    return undefined;
}

export function badgesFor(userId: string, lists: BadgeLists, custom: boolean): Badge[] {
    const badges: Badge[] = [];
    ROLES.forEach(([role, label, icon], index) => {
        if (!lists.team.some(member => member.id === userId && member.role === role)) return;
        badges.push({
            id: String(BADGE_ID_BASE + index),
            description: label,
            iconSrc: `${ICONS}/${icon}.png`,
            position: 0,
            rarity: 5,
        });
    });
    if (custom) {
        const own = lists.badges.filter(badge => badge.id === userId).sort((a, b) => a.slot - b.slot);
        for (const badge of own) {
            badges.push({
                id: String(customId(userId, badge.slot)),
                description: badge.label,
                iconSrc: badge.emoji,
                position: 0,
                rarity: 5,
            });
        }
    }
    if (lists.users.includes(userId)) {
        badges.push({
            id: String(USER_BADGE_ID),
            description: "Uses Kittycord",
            iconSrc: `${ICONS}/kittycord.png`,
            position: 0,
            rarity: 5,
        });
    }
    return badges;
}
