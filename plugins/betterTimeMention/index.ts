import { Devs } from "@utils/constants";
import { resolveTimeZone } from "@utils/native";
import definePlugin from "@utils/types";

const UNIT = String.raw`seconds?|secs?|s|minutes?|mins?|m|hours?|hrs?|h|days?|d|weeks?|wks?|w`;
const UNIT_SECONDS: Record<string, number> = { s: 1, m: 60, h: 3600, d: 86400, w: 604800 };
const DURATION_RE = new RegExp(String.raw`^([+-])?\s*((?:\d+(?:\.\d+)?\s*(?:${UNIT})\s*)+)$`, "i");
const PART_RE = new RegExp(String.raw`(\d+(?:\.\d+)?)\s*(${UNIT})`, "gi");

const TZ_OFFSETS: Record<string, number> = {
    UTC: 0, GMT: 0,
    EST: -300, EDT: -240, CST: -360, CDT: -300, MST: -420, MDT: -360, PST: -480, PDT: -420,
    CET: 60, CEST: 120, EET: 120, EEST: 180, BST: 60, IST: 330, JST: 540, KST: 540, AEST: 600, AEDT: 660,
};

const ZONE = String.raw`(?:(?<base>utc|gmt)\s*(?:(?<sign>[+-])(?<oh>1[0-4]|0?\d)(?::?(?<om>[0-5]\d))?(?!\d))?|(?<iana>[a-z_]+(?:\/[a-z0-9_+-]+)+)|(?<abbr>[a-z]{2,5}))`;
const TIME = String.raw`(?<hour>\d{1,2})(?::(?<minute>\d{2})|(?<compactMin>\d{2}))?\s*(?:(?<meridiem>am|pm)\b)?`;
const ZONED_RES = [
    new RegExp(`^${ZONE}\\s+${TIME}$`, "i"),
    new RegExp(`^${TIME}\\s+${ZONE}$`, "i"),
    new RegExp(`^${ZONE}\\s*${TIME}$`, "i"),
    new RegExp(`^${TIME}\\s*${ZONE}$`, "i"),
];

const DAY_MS = 86_400_000;
const MAX_MS = 8.64e15;

function offsetMinutes(zone: Record<string, string | undefined>, ms: number): number | null {
    if (zone.iana) {
        const resolveTz = resolveTimeZone;
        if (typeof resolveTz === "function") {
            const info = resolveTz(zone.iana, ms);
            if (info?.valid && typeof info.offsetSeconds === "number" && Number.isFinite(info.offsetSeconds)) {
                return info.offsetSeconds / 60;
            }
            if (info && info.valid === false) return null;
        }
        const parts = new Intl.DateTimeFormat("en-US", {
            timeZone: zone.iana,
            timeZoneName: "longOffset",
        }).formatToParts(ms);
        const name = parts.find(p => p.type === "timeZoneName")?.value ?? "";
        const match = /([+-])(\d{2}):(\d{2})/.exec(name);
        return match ? (match[1] === "-" ? -1 : 1) * (Number(match[2]) * 60 + Number(match[3])) : 0;
    }
    if (zone.abbr) {
        const abbrOffset = TZ_OFFSETS[zone.abbr.toUpperCase()];
        return abbrOffset === undefined ? null : abbrOffset;
    }
    if (zone.base) {
        return (zone.sign === "-" ? -1 : 1) * (Number(zone.oh ?? 0) * 60 + Number(zone.om ?? 0));
    }
    return null;
}

function parseZonedTime(query: string, nowMs: number): { unix: number; style: string; } | null {
    let zone: Record<string, string | undefined> | undefined;
    for (const re of ZONED_RES) {
        const g = re.exec(query)?.groups;
        if (!g) continue;
        // Require either a colon, compact 4-digit time, meridiem, or explicit IANA/UTC/GMT zone to avoid false positives.
        if (g.abbr && TZ_OFFSETS[g.abbr.toUpperCase()] === undefined) continue;
        if (g.minute === undefined && g.compactMin === undefined && !g.meridiem && g.abbr) continue;
        zone = g;
        break;
    }
    if (!zone) return null;

    const meridiem = zone.meridiem?.toLowerCase();
    let hour = Number(zone.hour);
    const minute = Number(zone.minute ?? zone.compactMin ?? 0);
    if (minute > 59 || (meridiem ? hour < 1 || hour > 12 : hour > 23)) return null;
    if (meridiem) hour = (hour % 12) + (meridiem === "pm" ? 12 : 0);

    let offset: number | null;
    try {
        offset = offsetMinutes(zone, nowMs);
    } catch {
        return null;
    }
    if (offset === null) return null;

    const zoneNow = new Date(nowMs + offset * 60_000);
    const local = Date.UTC(zoneNow.getUTCFullYear(), zoneNow.getUTCMonth(), zoneNow.getUTCDate(), hour, minute);

    const at = (day: number): number => {
        const wall = local + day * DAY_MS;
        const before = offsetMinutes(zone!, wall - DAY_MS) ?? offset!;
        const after = offsetMinutes(zone!, wall + DAY_MS) ?? offset!;
        const valid = [before, after].sort((a, b) => b - a).find(o => offsetMinutes(zone!, wall - o * 60_000) === o);
        return wall - (valid ?? before) * 60_000;
    };

    const today = at(0);
    const next = today < nowMs ? at(1) : today;
    if (Math.abs(next) >= MAX_MS) return null;

    return { unix: Math.round(next / 1000), style: "t" };
}

function parseTimeExpr(expr: string, nowMs = Date.now()): { unix: number; style: string; } | null {
    const trimmed = expr.trim();
    if (!trimmed || trimmed.length > 64) return null;

    const match = DURATION_RE.exec(trimmed);
    if (match) {
        let seconds = 0;
        for (const [, amount, unit] of match[2].matchAll(PART_RE)) {
            const key = unit[0].toLowerCase();
            const mult = UNIT_SECONDS[key];
            const val = Number(amount);
            if (!Number.isFinite(val) || !mult) return null;
            seconds += val * mult;
        }
        const ms = nowMs + (match[1] === "-" ? -seconds : seconds) * 1000;
        if (Math.abs(ms) >= MAX_MS) return null;
        return { unix: Math.round(ms / 1000), style: "R" };
    }

    return parseZonedTime(trimmed, nowMs);
}

const EXPLICIT_ZONE_TOKEN = String.raw`(?:(?:utc|gmt)\s*(?:[+-](?:1[0-4]|0?\d)(?::?[0-5]\d)?(?!\d))?|[a-z_]+(?:\/[a-z0-9_+-]+)+)`;
const ABBR_ZONE_TOKEN = String.raw`[A-Z]{2,5}`;
const TIME_TOKEN = String.raw`\d{1,2}(?::\d{2}|\d{2})?(?:\s*(?:am|pm)\b)?`;
const DUR_PART = String.raw`\d+(?:\.\d+)?\s*(?:${UNIT})(?![a-z])`;
const MENTION_RE = new RegExp(
    String.raw`(?<![a-zA-Z0-9_])@time\s+((?:[+-]?\s*${DUR_PART}(?:\s*${DUR_PART})*)|(?:${EXPLICIT_ZONE_TOKEN}\s*${TIME_TOKEN})|(?:${TIME_TOKEN}\s*${EXPLICIT_ZONE_TOKEN})|(?:${ABBR_ZONE_TOKEN}\s+${TIME_TOKEN})|(?:${TIME_TOKEN}\s+${ABBR_ZONE_TOKEN}))`,
    "gi",
);

function replaceTimeMentions(content: string): string {
    return content.replace(MENTION_RE, (full, expr: string) => {
        const parsed = parseTimeExpr(expr);
        return parsed ? `<t:${parsed.unix}:${parsed.style}>` : full;
    });
}

definePlugin({
    name: "BetterTimeMention",
    description: "Lets @time take durations like 24m or 2 hours and zoned times like UTC 02:45, 0300 GMT+2 or Europe/Berlin 15:00.",
    authors: [Devs.creations],
    tags: ["Chat", "Utility"],

    onBeforeMessageSend(_channelId, message) {
        if (typeof message.content === "string" && message.content.toLowerCase().includes("@time")) {
            message.content = replaceTimeMentions(message.content);
        }
    },

    onBeforeMessageEdit(_channelId, _messageId, message) {
        if (typeof message.content === "string" && message.content.toLowerCase().includes("@time")) {
            message.content = replaceTimeMentions(message.content);
        }
    },
});
