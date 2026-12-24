import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import { getDebugInfo, openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

let previewCompact = false;

interface TimeFormatMeta {
    key: keyof TimestampFormats;
    name: string;
    description: string;
    default: string;
    offset: number;
}

interface TimestampFormats {
    cozyFormat: string;
    compactFormat: string;
    tooltipFormat: string;
    ariaLabelFormat: string;
    sameDayFormat: string;
    lastDayFormat: string;
    lastWeekFormat: string;
    sameElseFormat: string;
}

const TIME_FORMATS: readonly TimeFormatMeta[] = [
    { key: "cozyFormat", name: "Cozy mode", description: "Time format to use in messages on cozy mode", default: "[calendar]", offset: 0 },
    { key: "compactFormat", name: "Compact mode", description: "Time format on compact mode and hovering messages", default: "LT", offset: 0 },
    { key: "tooltipFormat", name: "Tooltip", description: "Time format to use on tooltips", default: "LLLL • [relative]", offset: 0 },
    { key: "ariaLabelFormat", name: "Aria label", description: "Time format to use on aria labels", default: "[calendar]", offset: 0 },
    { key: "sameDayFormat", name: "Same day", description: "[calendar] format for today", default: "[Today at] HH:mm:ss", offset: 0 },
    { key: "lastDayFormat", name: "Last day", description: "[calendar] format for yesterday", default: "[Yesterday at] HH:mm:ss", offset: -86_400_000 },
    { key: "lastWeekFormat", name: "Last week", description: "[calendar] format for within the last week", default: "ddd DD.MM.YYYY HH:mm:ss", offset: -86_400_000 * 6 },
    { key: "sameElseFormat", name: "Older date", description: "[calendar] format for older dates", default: "ddd DD.MM.YYYY HH:mm:ss", offset: -86_400_000 * 31 },
];

const DEFAULT_FORMATS: TimestampFormats = {
    cozyFormat: "[calendar]",
    compactFormat: "LT",
    tooltipFormat: "LLLL • [relative]",
    ariaLabelFormat: "[calendar]",
    sameDayFormat: "[Today at] HH:mm:ss",
    lastDayFormat: "[Yesterday at] HH:mm:ss",
    lastWeekFormat: "ddd DD.MM.YYYY HH:mm:ss",
    sameElseFormat: "ddd DD.MM.YYYY HH:mm:ss",
};

const DAYS_FULL = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const DAYS_SHORT = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS_FULL = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_SHORT = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function getFormats(): TimestampFormats {
    const saved = settings.store.formats;
    const fmts = { ...DEFAULT_FORMATS };
    for (const key of Object.keys(fmts) as (keyof TimestampFormats)[]) {
        if (saved?.[key]) fmts[key] = saved[key]!;
    }
    return fmts;
}

function pad2(n: number): string {
    return String(n).padStart(2, "0");
}

function shouldFloorRelative(): boolean {
    try {
        return Boolean(getDebugInfo?.()?.enabledPlugins?.includes("DontRoundMyTimestamps"));
    } catch {
        return false;
    }
}

function formatRelative(date: Date, now = new Date()): string {
    const ms = now.getTime() - date.getTime();
    const future = ms < 0;
    const abs = Math.abs(ms);
    const round = shouldFloorRelative() ? Math.floor : Math.round;
    const seconds = round(abs / 1000);
    const minutes = round(abs / 60_000);
    const hours = round(abs / 3_600_000);
    const days = round(abs / 86_400_000);
    const months = round(abs / 86_400_000 * 4800 / 146097);
    const years = round(abs / 86_400_000 * 400 / 146097);
    const unit = seconds < 60 ? `${seconds} seconds`
        : minutes <= 1 ? "a minute"
            : minutes < 60 ? `${minutes} minutes`
                : hours <= 1 ? "an hour"
                    : hours < 22 ? `${hours} hours`
                        : days <= 1 ? "a day"
                            : days < 26 ? `${days} days`
                                : months <= 1 ? "a month"
                                    : months < 11 ? `${months} months`
                                        : years <= 1 ? "a year"
                                            : `${years} years`;
    return future ? `in ${unit}` : `${unit} ago`;
}

function ordinal(n: number): string {
    const mod100 = n % 100;
    if (mod100 >= 11 && mod100 <= 13) return `${n}th`;
    switch (n % 10) {
        case 1: return `${n}st`;
        case 2: return `${n}nd`;
        case 3: return `${n}rd`;
        default: return `${n}th`;
    }
}

function formatTzOffset(d: Date, colon: boolean): string {
    const offsetMin = -d.getTimezoneOffset();
    const sign = offsetMin >= 0 ? "+" : "-";
    const abs = Math.abs(offsetMin);
    const hh = pad2(Math.floor(abs / 60));
    const mm = pad2(abs % 60);
    return colon ? `${sign}${hh}:${mm}` : `${sign}${hh}${mm}`;
}

function formatMomentRaw(d: Date, pattern: string): string {
    const year = d.getFullYear();
    const month = d.getMonth();
    const day = d.getDate();
    const dow = d.getDay();
    const h24 = d.getHours();
    const h12 = h24 % 12 || 12;
    const min = d.getMinutes();
    const sec = d.getSeconds();
    const ms = d.getMilliseconds();
    const ampm = h24 < 12 ? "AM" : "PM";

    const tokenRe = /\[([^\]]*)\]|YYYY|YY|MMMM|MMM|MM|M|dddd|ddd|dd|Do|DD|D|HH|H|hh|h|kk|k|mm|m|ss|s|SSS|A|a|LLLL|LLL|LL|LTS|LT|L|llll|lll|ll|l|ZZ|Z|X|x/g;
    return pattern.replace(tokenRe, (tok, escaped: string | undefined) => {
        if (escaped !== undefined) return escaped;
        switch (tok) {
            case "YYYY": return String(year);
            case "YY": return String(year).slice(-2);
            case "MMMM": return MONTHS_FULL[month];
            case "MMM": return MONTHS_SHORT[month];
            case "MM": return pad2(month + 1);
            case "M": return String(month + 1);
            case "dddd": return DAYS_FULL[dow];
            case "ddd": return DAYS_SHORT[dow];
            case "dd": return DAYS_SHORT[dow].slice(0, 2);
            case "Do": return ordinal(day);
            case "DD": return pad2(day);
            case "D": return String(day);
            case "HH": return pad2(h24);
            case "H": return String(h24);
            case "hh": return pad2(h12);
            case "h": return String(h12);
            case "kk": return pad2(h24 === 0 ? 24 : h24);
            case "k": return String(h24 === 0 ? 24 : h24);
            case "mm": return pad2(min);
            case "m": return String(min);
            case "ss": return pad2(sec);
            case "s": return String(sec);
            case "SSS": return String(ms).padStart(3, "0");
            case "A": return ampm;
            case "a": return ampm.toLowerCase();
            case "LT": return `${h12}:${pad2(min)} ${ampm}`;
            case "LTS": return `${h12}:${pad2(min)}:${pad2(sec)} ${ampm}`;
            case "L": return `${pad2(month + 1)}/${pad2(day)}/${year}`;
            case "l": return `${month + 1}/${day}/${year}`;
            case "LL": return `${MONTHS_FULL[month]} ${day}, ${year}`;
            case "ll": return `${MONTHS_SHORT[month]} ${day}, ${year}`;
            case "LLL": return `${MONTHS_FULL[month]} ${day}, ${year} ${h12}:${pad2(min)} ${ampm}`;
            case "lll": return `${MONTHS_SHORT[month]} ${day}, ${year} ${h12}:${pad2(min)} ${ampm}`;
            case "LLLL": return `${DAYS_FULL[dow]}, ${MONTHS_FULL[month]} ${day}, ${year} ${h12}:${pad2(min)} ${ampm}`;
            case "llll": return `${DAYS_SHORT[dow]}, ${MONTHS_SHORT[month]} ${day}, ${year} ${h12}:${pad2(min)} ${ampm}`;
            case "Z": return formatTzOffset(d, true);
            case "ZZ": return formatTzOffset(d, false);
            case "X": return String(Math.floor(d.getTime() / 1000));
            case "x": return String(d.getTime());
            default: return tok;
        }
    });
}

function formatCalendar(date: Date, fmts: TimestampFormats, now = new Date()): string {
    const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
    const startOfTarget = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
    const dayDiff = Math.round((startOfTarget - startOfToday) / 86_400_000);
    let template: string;
    if (dayDiff === 0) template = fmts.sameDayFormat || DEFAULT_FORMATS.sameDayFormat;
    else if (dayDiff === -1) template = fmts.lastDayFormat || DEFAULT_FORMATS.lastDayFormat;
    else if (dayDiff < -1 && dayDiff >= -6) template = fmts.lastWeekFormat || DEFAULT_FORMATS.lastWeekFormat;
    else template = fmts.sameElseFormat || DEFAULT_FORMATS.sameElseFormat;
    return formatMomentRaw(date, template);
}

function formatTimestamp(date: Date, formatTemplate: string, fmts = getFormats()): string {
    return formatMomentRaw(date, formatTemplate)
        .replace("calendar", () => formatCalendar(date, fmts))
        .replace("relative", () => formatRelative(date));
}

function renderTimestamp(date: Date, mode: "cozy" | "compact" | "tooltip" | "ariaLabel"): string {
    const fmts = getFormats();
    const template = mode === "cozy"
        ? fmts.cozyFormat
        : mode === "compact"
            ? fmts.compactFormat
            : mode === "tooltip"
                ? fmts.tooltipFormat
                : fmts.ariaLabelFormat;
    return formatTimestamp(date, template || DEFAULT_FORMATS[`${mode}Format`], fmts);
}

const settings = definePluginSettings({
    formats: {
        type: OptionType.COMPONENT,
        default: {} as Partial<TimestampFormats>,
        description: "Customize the timestamp formats",
        render(): Equicord.UiNode {
            const saved = settings.store.formats ?? {};
            const now = Date.now();
            const mode: "cozy" | "compact" = previewCompact ? "compact" : "cozy";
            const demo = [
                { offset: TIME_FORMATS[7].offset, text: `Click me to switch to ${previewCompact ? "cozy" : "compact"} mode` },
                { offset: TIME_FORMATS[6].offset, text: "This message was sent in the last week" },
                { offset: TIME_FORMATS[5].offset, text: "Hover over timestamps to see tooltip formats" },
                { offset: 0, text: "Edit the formats below to see them live update here" },
            ];
            const children: Equicord.UiNode[] = [
                {
                    type: "card",
                    gap: 4,
                    padding: 10,
                    bordered: true,
                    action: "toggle-mode",
                    children: demo.map(({ offset, text }) => ({
                        type: "row" as const,
                        gap: 8,
                        align: "center" as const,
                        children: [
                            { type: "text" as const, text: renderTimestamp(new Date(now + offset), mode), color: "muted" },
                            { type: "info_icon" as const, tooltip: renderTimestamp(new Date(now + offset), "tooltip") },
                            { type: "text" as const, text, color: "text" },
                        ],
                    })),
                },
            ];

            for (const meta of TIME_FORMATS) {
                if (meta.key === "sameDayFormat") {
                    children.push(
                        { type: "divider" },
                        { type: "heading", title: "Calendar formats", description: "How to format the [calendar] value if used in the above timestamps." },
                    );
                }
                children.push(
                    { type: "heading", title: meta.name, description: meta.description },
                    {
                        type: "input",
                        id: `ct-${meta.key}`,
                        value: saved[meta.key] || meta.default,
                        action: `set:${meta.key}`,
                    },
                );
            }

            return { type: "stack", gap: 6, children };
        },
        onAction(action: string, value?: string) {
            if (action === "toggle-mode") {
                previewCompact = !previewCompact;
                return;
            }
            if (!action.startsWith("set:") || typeof value !== "string") return;
            const key = action.slice(4) as keyof TimestampFormats;
            if (!(key in DEFAULT_FORMATS)) return;
            settings.store.formats = { ...settings.store.formats, [key]: value };
        },
    },
});

definePlugin({
    name: "CustomTimestamps",
    description: "Custom timestamps on messages and tooltips",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Rini, EquicordDevs.nvhhr, EquicordDevs.Suffocate, Devs.Obsidian],
    settings,
    settingsAboutComponent: () => ({
        type: "card",
        gap: 8,
        padding: 8,
        bordered: true,
        children: [
            { type: "heading", title: "How to use:" },
            { type: "row", children: [{ type: "button", id: "ct-moment-docs", label: "Moment.js formatting documentation", size: "small", action: "moment-docs" }] },
            { type: "text", text: "Additionally you can use these in your inputs:\n[calendar] enables dynamic date formatting such as \"Today\" or \"Yesterday\".\n[relative] gives you times such as \"4 hours ago\"." },
        ],
    }),
    onAboutAction(action: string) {
        if (action === "moment-docs") openExternal?.("https://momentjs.com/docs/#/displaying/format/");
    },

    stop() {
        previewCompact = false;
    },
});
