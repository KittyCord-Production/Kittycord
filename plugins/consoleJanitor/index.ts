import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const LEVELS_KEY = "allowLevel";

interface AllowLevels {
    error: boolean;
    warn: boolean;
    trace: boolean;
    log: boolean;
    info: boolean;
    debug: boolean;
}

const DEFAULT_LEVELS: AllowLevels = {
    error: true,
    warn: false,
    trace: false,
    log: false,
    info: false,
    debug: false,
};

const LEVEL_KEYS: readonly (keyof AllowLevels)[] = ["error", "warn", "trace", "log", "info", "debug"];
const logAllow = new Set<string>();

function loadAllowLevels(): AllowLevels {
    return { ...DEFAULT_LEVELS, ...Storage.get<Partial<AllowLevels>>(LEVELS_KEY, {}) };
}

function rebuildWhitelist(raw: string): void {
    logAllow.clear();
    for (const part of (raw || "").split(";")) {
        const trimmed = part.trim();
        if (trimmed) logAllow.add(trimmed);
    }
}

function shouldLog(loggerName: string, level: keyof AllowLevels): boolean {
    return logAllow.has(loggerName) || loadAllowLevels()[level] === true;
}

const NOISY_PATTERNS = [
    'react-spring: The "interpolate" function is deprecated in v10',
    "Window state not initialized",
    "is not a valid locale.",
    "AppCrashedFatalReport: getLastCrash not supported.",
    "Tried getting Dispatch instance before instantiated",
    "Unable to determine render window for element",
    "[analytics] failed to send analytics events query:",
    "Slow dispatch on",
];

type ConsoleMethod = keyof AllowLevels;
let origConsole: Partial<Record<ConsoleMethod, (...args: unknown[]) => void>> | null = null;

function formatArgsForFilter(args: unknown[]): string {
    return args
        .map(a => {
            if (typeof a === "string") return a;
            if (a instanceof Error) return a.message || String(a);
            if (a && typeof a === "object" && "message" in a && typeof (a as { message?: unknown; }).message === "string") {
                return (a as { message: string; }).message;
            }
            return "";
        })
        .filter(Boolean)
        .join(" ");
}

const settings = definePluginSettings({
    disableLoggers: {
        type: OptionType.BOOLEAN,
        description: "Disables Discords loggers",
        default: false,
        restartNeeded: true,
    },
    disableSpotifyLogger: {
        type: OptionType.BOOLEAN,
        description: "Disable the Spotify logger, which leaks account information and access token",
        default: true,
        restartNeeded: true,
    },
    whitelistedLoggers: {
        type: OptionType.STRING,
        description: "Semicolon (;) separated list of loggers to allow even if others are hidden",
        default: "GatewaySocket; Routing/Utils",
        onChange(newVal: string) {
            rebuildWhitelist(newVal);
        },
    },
    allowLevel: {
        type: OptionType.COMPONENT,
        description: "Always allow loggers of these types",
        render(): Equicord.UiNode {
            const levels = loadAllowLevels();
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Filter List", description: "Always allow loggers of these types" },
                    ...LEVEL_KEYS.map(lvl => ({
                        type: "switch" as const,
                        id: `cj-lvl-${lvl}`,
                        label: lvl[0].toUpperCase() + lvl.slice(1),
                        value: Boolean(levels[lvl]),
                        action: `toggle:${lvl}`,
                    })),
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action.startsWith("toggle:")) {
                const lvl = action.slice(7) as keyof AllowLevels;
                if (!LEVEL_KEYS.includes(lvl)) return;
                const levels = loadAllowLevels();
                levels[lvl] = value === "true" ? true : value === "false" ? false : !levels[lvl];
                Storage.set(LEVELS_KEY, levels as unknown as Equicord.Json);
            }
        },
    },
});

definePlugin({
    name: "ConsoleJanitor",
    description: "Disables annoying console messages/errors",
    tags: ["Developers", "Console", "Utility"],
    authors: [Devs.Nuckyz, Devs.sadan],
    isVencord: true,
    settings,

    start() {
        rebuildWhitelist(settings.store.whitelistedLoggers);
        try {
            const c = console as Record<string, unknown>;
            const methods: ConsoleMethod[] = ["log", "info", "warn", "error", "debug", "trace"];
            const saved: Partial<Record<ConsoleMethod, (...args: unknown[]) => void>> = {};
            for (const method of methods) {
                const fn = c[method];
                if (typeof fn !== "function") continue;
                saved[method] = fn as (...args: unknown[]) => void;
                c[method] = (...args: unknown[]) => {
                    const text = formatArgsForFilter(args);
                    if (NOISY_PATTERNS.some(pattern => text.includes(pattern))) return;
                    if (text.includes("EADDRINUSE") && text.includes("RPCServer:WSS")) return;
                    if (settings.store.disableSpotifyLogger && /\bSpotify\b/.test(text)) return;
                    if (settings.store.disableLoggers) {
                        const tagMatch = /^\[([^\]]+)\]/.exec(text.trim());
                        const loggerName = tagMatch?.[1] ?? "";
                        if (!shouldLog(loggerName, method)) return;
                    }
                    (fn as (...a: unknown[]) => void).apply(console, args);
                };
            }
            origConsole = saved;
        } catch {
            origConsole = null;
        }
    },

    stop() {
        if (origConsole) {
            try {
                const c = console as Record<string, unknown>;
                for (const [method, fn] of Object.entries(origConsole) as [ConsoleMethod, (...args: unknown[]) => void][]) {
                    if (fn) c[method] = fn;
                }
            } catch {
                // ignore read-only console
            }
            origConsole = null;
        }
        logAllow.clear();
    },
});
