export const TTL = 6 * 60 * 60 * 1000;
export const RETRY_DELAY = 30 * 1000;
export const BADGE_ID_BASE = 910_000;
export const USER_BADGE_ID = BADGE_ID_BASE + 100;
export const INVITER_BADGE_ID = BADGE_ID_BASE + 200;
export const CUSTOM_ID_BASE = BADGE_ID_BASE + 1_000;
export const ICONS = "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/kittycord-badges";
export const RANK_ICONS = "https://kittycord-analytics.hell-bullet-hb.workers.dev/ranks";
export const EMOJI_ASSETS = "https://cdn.jsdelivr.net/gh/jdecked/twemoji@v16.0.1/assets/72x72/";
export const MAX_ICON_LEN = 512;
export const MAX_LABEL_LEN = 24;
export const MAX_LINK_LEN = 300;
export const MAX_BADGE_SLOTS = 5;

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

export const RANKS = ["bronze", "silver", "gold", "diamond"] as const;
export const RANK_STYLES = ["crystals", "flame", "bolt", "crown", "shield", "arrow"] as const;
export type Rank = (typeof RANKS)[number];
export type RankStyle = (typeof RANK_STYLES)[number];

export const RANK_NAMES: Record<Rank, string> = {
    bronze: "Bronze",
    silver: "Silver",
    gold: "Gold",
    diamond: "Diamond",
};

export const STYLE_NAMES: Record<RankStyle, string> = {
    crystals: "Crystals",
    flame: "Flame",
    bolt: "Bolt",
    crown: "Crown",
    shield: "Shield",
    arrow: "Arrow",
};

const INVITER_AT: Record<Rank, number> = {
    bronze: 1,
    silver: 5,
    gold: 10,
    diamond: 25,
};

export const SLOT_UNLOCK_AT = [0, 1, 3, 5, 10] as const;
const SLOT_STEP_SLOTS = [1, 2, 3, 4, 5] as const;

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
    source: string;
    link: string | null;
}

export interface LevelEntry {
    id: string;
    level: Rank;
    style: RankStyle;
    icon: string | null;
}

export interface BadgeLists {
    team: TeamMember[];
    users: string[];
    badges: CustomBadge[];
    levels: LevelEntry[];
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
    badgesKnown: boolean;
}

export type NameIconChoice = "off" | "level" | number;

export interface RewardsNext {
    at: number;
    left: number;
    slots: number;
    level: Rank | null;
}

export interface Rewards {
    counted: number;
    pending: number;
    slots: number;
    level: Rank | null;
    style: RankStyle;
    welcome: boolean;
    nameIcon: NameIconChoice;
    next: RewardsNext | null;
}

export interface SlotRow {
    slot: number;
    badge: CustomBadge | null;
    locked: boolean;
    unlockLine: string | null;
}

export interface BadgeDraft {
    emoji: string;
    label: string;
    link: string;
}

export type BadgeDraftResult =
    | { ok: true; emoji: string; label: string; link: string | null; }
    | { ok: false; error: string; };

export interface SlotEdit {
    emoji?: string;
    label?: string;
    link?: string;
}

export function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function snowflake(id: string): boolean {
    return /^\d{17,20}$/.test(id);
}

export function emptyLists(): BadgeLists {
    return { team: [], users: [], badges: [], levels: [] };
}

export function createCache(): BadgeCache {
    return { lists: emptyLists(), refreshAt: 0, loading: false, badgesKnown: false };
}

export function beginLoad(cache: BadgeCache, now: number): boolean {
    if (cache.loading || now < cache.refreshAt) return false;
    cache.loading = true;
    return true;
}

export function failLoad(cache: BadgeCache, now: number): void {
    cache.refreshAt = now + RETRY_DELAY;
    cache.loading = false;
}

export type PartialLists = {
    team: TeamMember[] | null;
    users: string[] | null;
    badges: CustomBadge[] | null;
    levels: LevelEntry[] | null;
};

export function applyLoad(cache: BadgeCache, fetched: PartialLists, now: number): boolean {
    const previous = cache.lists;
    const { team, users, badges, levels } = fetched;
    if (team === null && users === null && badges === null && levels === null) {
        failLoad(cache, now);
        return false;
    }
    const complete = team !== null && users !== null && badges !== null && levels !== null;
    cache.lists = {
        team: team ?? previous.team,
        users: users ?? previous.users,
        badges: badges ?? previous.badges,
        levels: levels ?? previous.levels,
    };
    if (badges !== null) cache.badgesKnown = true;
    cache.refreshAt = now + (complete ? TTL : RETRY_DELAY);
    cache.loading = false;
    return true;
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

export function emojiUrl(emoji: string): string | null {
    if (emoji.startsWith("https://")) return emoji;
    const joined = emoji.includes("‍");
    const points: string[] = [];
    for (const char of emoji) {
        const point = char.codePointAt(0)!;
        if (point === 0xfe0f && !joined) continue;
        if (point === 0x200b || point === 0x200c || point === 0x2060 || point === 0xfeff) continue;
        if (point < 0x80) return null;
        points.push(point.toString(16));
    }
    if (!points.length) return null;
    return `${EMOJI_ASSETS}${points.join("-")}.png`;
}

export function parseBadges(body: unknown): CustomBadge[] | null {
    if (!isRecord(body) || !Array.isArray(body.badges)) return null;
    const badges: CustomBadge[] = [];
    for (const entry of body.badges) {
        if (!isRecord(entry)) continue;
        const { id, slot, emoji, label, link } = entry;
        if (typeof id !== "string" || !snowflake(id)) continue;
        if (typeof slot !== "number" || !Number.isInteger(slot) || slot < 0 || slot > 255) continue;
        if (typeof emoji !== "string") continue;
        if (typeof label !== "string") continue;
        const url = emojiUrl(emoji);
        if (!url) continue;
        badges.push({
            id,
            slot,
            emoji: url,
            label,
            source: emoji,
            link: typeof link === "string" && link.trim() ? link.trim() : null,
        });
    }
    return badges;
}

export function isRank(value: unknown): value is Rank {
    return typeof value === "string" && (RANKS as readonly string[]).includes(value);
}

export function isRankStyle(value: unknown): value is RankStyle {
    return typeof value === "string" && (RANK_STYLES as readonly string[]).includes(value);
}

export function rankStyle(value: unknown): RankStyle {
    return isRankStyle(value) ? value : "crystals";
}

export function rankPosition(level: Rank | null): number {
    return level === null ? -1 : (RANKS as readonly string[]).indexOf(level);
}

export function rankIcon(style: RankStyle, level: Rank): string {
    return `${RANK_ICONS}/${style}-${level}.png`;
}

function levelIcon(value: unknown): { ok: boolean; value: string | null; } {
    if (value === null || value === undefined) return { ok: true, value: null };
    if (value === "level") return { ok: true, value: "level" };
    if (typeof value === "string" && emojiUrl(value)) return { ok: true, value };
    return { ok: false, value: null };
}

export function parseLevels(body: unknown): LevelEntry[] | null {
    if (!isRecord(body) || !Array.isArray(body.levels)) return null;
    const levels: LevelEntry[] = [];
    for (const entry of body.levels) {
        if (!isRecord(entry)) continue;
        const { id, level, style, icon } = entry;
        if (typeof id !== "string" || !snowflake(id)) continue;
        if (!isRank(level)) continue;
        const parsed = levelIcon(icon);
        if (!parsed.ok) continue;
        levels.push({ id, level, style: rankStyle(style), icon: parsed.value });
    }
    return levels;
}

export function levelsById(levels: readonly LevelEntry[]): Map<string, LevelEntry> {
    const map = new Map<string, LevelEntry>();
    for (const entry of levels) map.set(entry.id, entry);
    return map;
}

export function parseNameIcon(value: unknown): NameIconChoice {
    if (value === "off" || value === "level") return value;
    if (typeof value === "number" && Number.isInteger(value) && value >= 0 && value < MAX_BADGE_SLOTS) return value;
    return "level";
}

function nonNegativeInt(value: unknown): number | null {
    if (typeof value !== "number" || !Number.isInteger(value) || value < 0) return null;
    return value;
}

function parseNext(value: unknown): RewardsNext | null {
    if (!isRecord(value)) return null;
    const at = nonNegativeInt(value.at);
    const left = nonNegativeInt(value.left);
    const slots = nonNegativeInt(value.slots);
    if (at === null || left === null || slots === null || slots < 1 || slots > MAX_BADGE_SLOTS) return null;
    if (value.level !== null && !isRank(value.level)) return null;
    return { at, left, slots, level: value.level };
}

export function parseRewards(value: unknown): Rewards | null {
    if (!isRecord(value)) return null;
    const counted = nonNegativeInt(value.counted);
    const pending = nonNegativeInt(value.pending);
    const slots = nonNegativeInt(value.slots);
    if (counted === null || pending === null || slots === null || slots < 1 || slots > MAX_BADGE_SLOTS) return null;
    if (value.level !== null && !isRank(value.level)) return null;
    const next = value.next === null || value.next === undefined ? null : parseNext(value.next);
    if (value.next !== null && value.next !== undefined && next === null) return null;
    return {
        counted,
        pending,
        slots,
        level: value.level,
        style: rankStyle(value.style),
        welcome: value.welcome === true,
        nameIcon: parseNameIcon(value.nameIcon),
        next,
    };
}

export function inviterLabel(level: Rank): string {
    return `Invited ${INVITER_AT[level]}+ friends`;
}

export function activeNameIcon(choice: NameIconChoice, counted: number, badges: readonly CustomBadge[]): NameIconChoice {
    if (choice === "off") return "off";
    if (typeof choice === "number" && counted >= 10 && badges.some(badge => badge.slot === choice)) return choice;
    return "level";
}

export function parseInviteMe(body: unknown): Rewards | null {
    return isRecord(body) ? parseRewards(body.rewards) : null;
}

export function inviterBadge(entry: LevelEntry | undefined, enabled: boolean): Badge | null {
    if (!enabled || !entry) return null;
    return {
        id: String(INVITER_BADGE_ID),
        description: inviterLabel(entry.level),
        iconSrc: rankIcon(entry.style, entry.level),
        position: 0,
        rarity: 5,
    };
}

// Name icons load for everybody who sees the name, so a picture from somebody's own server would hand them every
// reader's address.
const NAME_ICON_HOSTS = [
    "cdn.discordapp.com", "media.discordapp.net", "cdn.emoji.gg", "cdn3.emoji.gg", "i.imgur.com", "i.ibb.co",
    "i.pinimg.com", "files.catbox.moe", "giphy.com", "tenor.com",
];

export function trustedIconHost(url: string): boolean {
    const host = /^https:\/\/([a-z0-9.-]+)(?:[/?#]|$)/i.exec(url)?.[1]?.toLowerCase();
    return host !== undefined && NAME_ICON_HOSTS.some(known => host === known || host.endsWith(`.${known}`));
}

export function nameIconUrl(entry: LevelEntry | undefined): string | null {
    if (!entry || entry.icon === null) return null;
    if (entry.icon === "level") return rankIcon(entry.style, entry.level);
    if (entry.icon.startsWith("https://") && !trustedIconHost(entry.icon)) return rankIcon(entry.style, entry.level);
    return emojiUrl(entry.icon);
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

export function badgesFor(userId: string, lists: BadgeLists, custom: boolean, inviter = true): Badge[] {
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
    const rank = inviterBadge(lists.levels.find(entry => entry.id === userId), inviter);
    if (rank) badges.push(rank);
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

export function ownBadges(badges: readonly CustomBadge[], userId: string | null): CustomBadge[] {
    if (!userId) return [];
    return badges.filter(badge => badge.id === userId).sort((a, b) => a.slot - b.slot);
}

export function ownBadge(badges: readonly CustomBadge[], userId: string | null, slot: number): CustomBadge | null {
    return ownBadges(badges, userId).find(badge => badge.slot === slot) ?? null;
}

export function slotRows(slots: number, badges: readonly CustomBadge[], welcome = false): SlotRow[] {
    const rows: SlotRow[] = [];
    for (let slot = 0; slot < MAX_BADGE_SLOTS; slot++) {
        const badge = badges.find(entry => entry.slot === slot) ?? null;
        const locked = slot >= slots && badge === null;
        rows.push({
            slot,
            badge,
            locked,
            unlockLine: locked ? slotUnlockLine(slot + 1, welcome) : null,
        });
    }
    return rows;
}

export function slotUnlockAt(slotNumber: number, welcome = false): number | null {
    if (slotNumber < 1 || slotNumber > MAX_BADGE_SLOTS) return null;
    for (let index = 0; index < SLOT_STEP_SLOTS.length; index++) {
        const slots = Math.min(MAX_BADGE_SLOTS, SLOT_STEP_SLOTS[index] + (welcome ? 1 : 0));
        if (slots >= slotNumber) return SLOT_UNLOCK_AT[index];
    }
    return null;
}

export function slotUnlockLine(slotNumber: number, welcome = false): string {
    const at = slotUnlockAt(slotNumber, welcome);
    if (at === null || at === 0) return "Unlocked";
    return `Unlocks at ${at} invite${at === 1 ? "" : "s"}`;
}

export function capacityLine(slots: number, badgeCount: number): string | null {
    if (badgeCount < slots) return null;
    if (badgeCount > slots) return "You have more badges than your badge slots. You can still edit or remove them.";
    return "All of your badge slots are in use. Remove one to add another.";
}

export function nameIconChoices(badges: readonly CustomBadge[]): NameIconChoice[] {
    const choices: NameIconChoice[] = ["level", "off"];
    for (const badge of badges) {
        if (badge.slot >= 0 && badge.slot < MAX_BADGE_SLOTS) choices.push(badge.slot);
    }
    return choices;
}

export function emptyDraft(): BadgeDraft {
    return { emoji: "", label: "", link: "" };
}

export function draftFromBadge(badge: CustomBadge | null | undefined): BadgeDraft {
    if (!badge) return emptyDraft();
    return { emoji: badge.source, label: badge.label, link: badge.link ?? "" };
}

export function mergeDraft(base: BadgeDraft, edit: SlotEdit | undefined): BadgeDraft {
    if (!edit) return base;
    return {
        emoji: edit.emoji ?? base.emoji,
        label: edit.label ?? base.label,
        link: edit.link ?? base.link,
    };
}

export function cleanLink(raw: string): string | null {
    const text = raw.trim();
    if (!text || text.length > MAX_LINK_LEN) return null;
    let url: URL;
    try {
        url = new URL(text);
    } catch {
        return null;
    }
    if (url.protocol !== "https:" || url.username || url.password) return null;
    if (url.href.length > MAX_LINK_LEN) return null;
    const host = url.hostname;
    if (!host.includes(".") || host.startsWith("[") || /^[\d.]+$/.test(host)) return null;
    return url.href;
}

export function validateDraft(draft: BadgeDraft): BadgeDraftResult {
    const emoji = draft.emoji.trim();
    const label = draft.label.trim();
    const link = draft.link.trim();
    if (!emoji) return { ok: false, error: "Enter an emoji or an https image link." };
    if (emoji.length > MAX_ICON_LEN) return { ok: false, error: "Invalid icon." };
    if (/^https?:\/\//i.test(emoji)) {
        if (!/^https:\/\//i.test(emoji)) return { ok: false, error: "Image links must use https." };
    } else if (!emojiUrl(emoji)) {
        return { ok: false, error: "Enter an emoji or an https image link." };
    }
    if (label.length === 0 || label.length > MAX_LABEL_LEN) {
        return { ok: false, error: `Label must be 1-${MAX_LABEL_LEN} characters.` };
    }
    let finalLink: string | null = null;
    if (link) {
        finalLink = cleanLink(link);
        if (!finalLink) return { ok: false, error: "Badge links must be a full https:// address (no IP addresses)." };
    }
    return { ok: true, emoji, label, link: finalLink };
}
