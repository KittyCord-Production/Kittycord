export const LIMIT = 25;
export const DAY_MS = 86_400_000;
export const SNOWFLAKE_RE = /^\d{17,20}$/;
export const CODE_RE = /^[a-z0-9_-]{3,20}$/;

export const RANK_STYLES = ["crystals", "flame", "bolt", "crown", "shield", "arrow"] as const;
export const RANKS = ["bronze", "silver", "gold", "diamond"] as const;
export const RANK_ICON_BASE = "https://kittycord-analytics.hell-bullet-hb.workers.dev/ranks";

export type RankStyle = (typeof RANK_STYLES)[number];
export type Rank = (typeof RANKS)[number];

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

export type RewardStep = {
    at: number;
    slots: number;
    level: Rank | null;
};

export type RewardsNext = {
    at: number;
    left: number;
    slots: number;
    level: Rank | null;
};

export type NameIcon = "off" | "level" | number;

export type Rewards = {
    counted: number;
    pending: number;
    slots: number;
    level: Rank | null;
    style: RankStyle;
    welcome: boolean;
    nameIcon: NameIcon;
    next: RewardsNext | null;
};

export type MyInvites = {
    code: string | null;
    invites: number;
    rank: number | null;
    invitedBy: string | null;
    seasonInvites: number;
    seasonRank: number | null;
    season: Season | null;
    rewards: Rewards | null;
};

export type RankedRow = {
    rank: number;
    entry: Entry;
    you: boolean;
};

export type StepState = "reached" | "next" | "later";

export type RewardStepView = RewardStep & {
    state: StepState;
};

export type RewardProgress = {
    steps: RewardStepView[];
    ratio: number;
    line: string;
};

export const REWARD_STEPS: readonly RewardStep[] = [
    { at: 0, slots: 1, level: null },
    { at: 1, slots: 2, level: "bronze" },
    { at: 3, slots: 3, level: "bronze" },
    { at: 5, slots: 4, level: "silver" },
    { at: 10, slots: 5, level: "gold" },
    { at: 25, slots: 5, level: "diamond" },
];

export const RANK_COLORS: Record<Rank, string> = {
    bronze: "#c47a4c",
    silver: "#ccd4e4",
    gold: "#ffd05c",
    diamond: "#58b6ec",
};

export const NEUTRAL_BAR = "#d4d4d8";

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

function integerField(value: unknown): number | null {
    if (typeof value !== "number" || !Number.isInteger(value) || value < 0) return null;
    return value;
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

export function parseNameIcon(value: unknown): NameIcon {
    if (value === "off" || value === "level") return value;
    if (typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 4) return value;
    return "level";
}

export function parseNext(value: unknown): RewardsNext | null {
    if (!isRecord(value)) return null;
    const at = integerField(value.at);
    const left = integerField(value.left);
    const slots = integerField(value.slots);
    if (at === null || left === null || slots === null || slots > 5) return null;
    if (value.level !== null && !isRank(value.level)) return null;
    return { at, left, slots, level: value.level };
}

export function parseRewards(value: unknown): Rewards | null {
    if (!isRecord(value)) return null;
    const counted = integerField(value.counted);
    const pending = integerField(value.pending);
    const slots = integerField(value.slots);
    if (counted === null || pending === null || slots === null || slots < 1 || slots > 5) return null;
    if (value.level !== null && !isRank(value.level)) return null;
    const next = value.next === null ? null : parseNext(value.next);
    if (value.next !== null && next === null) return null;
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
        rewards: parseRewards(value.rewards),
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

export type Standing = {
    invites: number;
    rank: number | null;
};

export function standing(mine: MyInvites, mode: "season" | "all"): Standing {
    if (mode === "season") return { invites: mine.seasonInvites, rank: mine.seasonRank };
    return { invites: mine.invites, rank: mine.rank };
}

export function rankLabel(rank: number | null): string {
    return rank === null ? "Not ranked yet" : `Rank ${rank}`;
}

export function rankRows(entries: readonly Entry[], me: string | null): RankedRow[] {
    return [...entries]
        .sort((a, b) => b.n - a.n)
        .map((entry, index) => ({ rank: index + 1, entry, you: ownRow(entry, me) }));
}

export function ordinal(n: number): string {
    const rest = n % 100;
    if (rest >= 11 && rest <= 13) return `${n}th`;
    switch (n % 10) {
        case 1: return `${n}st`;
        case 2: return `${n}nd`;
        case 3: return `${n}rd`;
        default: return `${n}th`;
    }
}

export function stepsFor(rewards: Rewards): RewardStepView[] {
    const nextAt = REWARD_STEPS.find(step => step.at > rewards.counted)?.at ?? null;
    return REWARD_STEPS.map(step => ({
        ...step,
        state: rewards.counted >= step.at ? "reached" : step.at === nextAt ? "next" : "later",
    }));
}

export function rewardProgress(rewards: Rewards): RewardProgress {
    const steps = stepsFor(rewards);
    const reached = REWARD_STEPS.filter(step => step.at <= rewards.counted);
    const current = reached[reached.length - 1] ?? REWARD_STEPS[0];
    const next = REWARD_STEPS.find(step => step.at > rewards.counted) ?? null;
    const ratio = next === null ? 1 : Math.max(0, Math.min(1, (rewards.counted - current.at) / (next.at - current.at)));
    return { steps, ratio, line: nextLine(rewards) };
}

export function nextLine(rewards: Rewards): string {
    const next = rewards.next;
    if (next === null) return "You reached the top rank.";
    const left = `${next.left} more ${next.left === 1 ? "invite" : "invites"}`;
    const slotPart = next.slots > rewards.slots ? ` your ${ordinal(next.slots)} badge slot` : "";
    const rankPart = next.level && next.level !== rewards.level ? ` the ${RANK_NAMES[next.level]} rank` : "";
    if (slotPart && rankPart) return `${left} unlock${next.left === 1 ? "s" : ""}${slotPart} and${rankPart}`;
    if (slotPart) return `${left} unlock${next.left === 1 ? "s" : ""}${slotPart}`;
    if (rankPart) return `${left} to reach${rankPart}`;
    return `${left} to go`;
}

export function stepReward(step: RewardStep, previous: RewardStep | null): string {
    const parts: string[] = [];
    if (!previous || step.slots > previous.slots) {
        parts.push(step.slots === 1 ? "1 badge slot" : `${ordinal(step.slots)} badge slot`);
    }
    if (step.level && step.level !== (previous?.level ?? null)) {
        parts.push(`${RANK_NAMES[step.level]} rank`);
    }
    if (step.at >= 10 && (!previous || previous.at < 10)) {
        parts.push("own badge next to your name");
    } else if (step.at >= 5 && (!previous || previous.at < 5)) {
        parts.push("rank icon next to your name");
    }
    return parts.join(", ");
}

export function slotLabel(at: number): string {
    return at === 0 ? "Start" : invitesLabel(at);
}

export function pendingLine(pending: number): string | null {
    if (pending <= 0) return null;
    return `${invitesLabel(pending)} ${pending === 1 ? "is" : "are"} still waiting. Invites count after 3 days.`;
}

export function rankColor(level: Rank | null): string {
    return level ? RANK_COLORS[level] : NEUTRAL_BAR;
}

export function rankIcon(style: RankStyle, level: Rank): string {
    return `${RANK_ICON_BASE}/${style}-${level}.png`;
}
