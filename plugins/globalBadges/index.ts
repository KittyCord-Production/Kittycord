import { BadgePosition } from "@api/Badges";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { DISCORD_URL } from "@utils/branding";
import { Devs, EquicordDevs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const CACHE_KEY = "global-badges-cache";
const REFRESH_MS = 1000 * 60 * 30;
const BLOCKED_MODS = new Set(["vencord", "equicord"]);

const SERVICE_MAP: Record<string, string> = {
    badgevault: "BadgeVault",
    nekocord: "Nekocord",
    reviewdb: "ReviewDB",
    aero: "Aero",
    aliucord: "Aliucord",
    raincord: "Raincord",
    velocity: "Velocity",
    enmity: "Enmity",
    paicord: "Paicord",
    bunny: "Bunny",
    goosemod: "GooseMod",
    replugged: "Replugged",
    betterdiscord: "BetterDiscord",
    vendroidenhanced: "VendroidEnhanced",
    revenge: "Revenge",
    record: "ReCord",
};

const BADGE_OPTIONS = [
    { label: "BadgeVault", value: "showCustom", mod: "badgevault" },
    { label: "Nekocord", value: "showNekocord", mod: "nekocord" },
    { label: "ReviewDB", value: "showReviewDB", mod: "reviewdb" },
    { label: "Aero", value: "showAero", mod: "aero" },
    { label: "Aliucord", value: "showAliucord", mod: "aliucord" },
    { label: "Raincord", value: "showRaincord", mod: "raincord" },
    { label: "Velocity", value: "showVelocity", mod: "velocity" },
    { label: "Enmity", value: "showEnmity", mod: "enmity" },
    { label: "Paicord", value: "showPaicord", mod: "paicord" },
    { label: "Bunny", value: "showBunny", mod: "bunny" },
    { label: "GooseMod", value: "showGooseMod", mod: "goosemod" },
    { label: "Replugged", value: "showReplugged", mod: "replugged" },
    { label: "BetterDiscord", value: "showBetterDiscord", mod: "betterdiscord" },
    { label: "Vendroid Enhanced", value: "showVendroidEnhanced", mod: "vendroidenhanced" },
    { label: "Revenge", value: "showRevenge", mod: "revenge" },
    { label: "ReCord", value: "showReCord", mod: "record" },
] as const;

type ShowModKey = typeof BADGE_OPTIONS[number]["value"];

interface RemoteBadge {
    tooltip?: string;
    badge?: string;
    mod?: string;
    source?: string;
    rarity?: Equicord.ProfileBadge["rarity"];
}

const MOD_TO_SETTING: Record<string, ShowModKey> = Object.fromEntries(
    BADGE_OPTIONS.map(o => [o.mod, o.value]),
) as Record<string, ShowModKey>;

let active = false;
let loadedFromRemote = false;
let fetchGeneration = 0;
let intervalId: number | undefined;
const rawUsers = new Map<string, RemoteBadge[]>();
const badgeCache = new Map<string, RemoteBadge[]>();

function isModEnabled(mod: string | undefined, fromRemote: boolean): boolean {
    if (!mod) return !fromRemote;
    const normalized = mod.toLowerCase();
    if (fromRemote && BLOCKED_MODS.has(normalized)) return false;
    const settingKey = MOD_TO_SETTING[normalized];
    if (settingKey && !settings.store[settingKey]) return false;
    return true;
}

function rebuildRegisteredBadges(fromRemote: boolean) {
    badgeCache.clear();
    for (const [userId, entries] of rawUsers.entries()) {
        const filtered = entries
            .filter(b => b?.badge && isModEnabled(b.mod, fromRemote))
            .map(b => ({
                ...b,
                source: b.source ?? (b.mod ? SERVICE_MAP[b.mod.toLowerCase()] : undefined),
            }));
        if (filtered.length) badgeCache.set(userId, filtered);
    }
}

async function loadBadges(notify = false): Promise<boolean> {
    const rawUrl = settings.store.apiUrl.trim();
    if (!rawUrl) return false;
    if (!rawUrl.startsWith("https://") || !URL.canParse(rawUrl)) {
        if (notify && active) {
            showToast?.("GlobalBadges API URL must be a valid https:// URL.", "danger");
        }
        return false;
    }

    const generation = ++fetchGeneration;
    const url = rawUrl.endsWith("/") ? `${rawUrl}users` : `${rawUrl}/users`;
    try {
        const res = await fetch(url);
        if (!active || generation !== fetchGeneration || !res.ok) return false;
        const parsed = await res.json<{ users?: Record<string, RemoteBadge[]>; }>();
        if (!active || generation !== fetchGeneration || !parsed?.users || typeof parsed.users !== "object") return false;

        rawUsers.clear();
        for (const [uid, list] of Object.entries(parsed.users)) {
            if (Array.isArray(list) && list.length) {
                rawUsers.set(uid, list);
            }
        }
        loadedFromRemote = true;
        rebuildRegisteredBadges(true);
        await DataStore.set(CACHE_KEY, Object.fromEntries(badgeCache));
        if (notify && active && generation === fetchGeneration) {
            showToast?.("Successfully refetched global badges!", "success");
        }
        return true;
    } catch {
        if (notify && active && generation === fetchGeneration) {
            showToast?.("Failed to fetch global badges.", "danger");
        }
        return false;
    }
}

const settings = definePluginSettings({
    apiUrl: {
        type: OptionType.STRING,
        description: "API to use",
        default: "",
        restartNeeded: false,
        onChange() {
            if (active) void loadBadges();
        },
        isValid: value => !!value,
    },
    apiUrlPermission: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "join-global-badges-server",
                label: "Join GlobalBadges Server",
                variant: "secondary",
                action: "invite",
            };
        },
        onAction(action: string) {
            if (action === "invite") openExternal?.(DISCORD_URL);
        },
    },
    showClientMods: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Specific Client Mods" },
                    ...BADGE_OPTIONS.map(opt => ({
                        type: "switch" as const,
                        id: opt.value,
                        label: opt.label,
                        value: Boolean(settings.store[opt.value]),
                        action: opt.value,
                    })),
                ],
            };
        },
        onAction(action: string, value?: string) {
            const opt = BADGE_OPTIONS.find(o => o.value === action);
            if (!opt) return;
            settings.store[opt.value] = value === "true";
            if (active) {
                rebuildRegisteredBadges(loadedFromRemote);
                void loadBadges();
            }
        },
    },
    showCustom: { type: OptionType.BOOLEAN, description: "Show Custom Badges", default: true, restartNeeded: false, hidden: true },
    showNekocord: { type: OptionType.BOOLEAN, description: "Show Nekocord Badges", default: true, restartNeeded: false, hidden: true },
    showReviewDB: { type: OptionType.BOOLEAN, description: "Show ReviewDB Badges", default: true, restartNeeded: false, hidden: true },
    showAero: { type: OptionType.BOOLEAN, description: "Show Aero Badges", default: true, restartNeeded: false, hidden: true },
    showAliucord: { type: OptionType.BOOLEAN, description: "Show Aliucord Badges", default: true, restartNeeded: false, hidden: true },
    showRaincord: { type: OptionType.BOOLEAN, description: "Show Raincord Badges", default: true, restartNeeded: false, hidden: true },
    showVelocity: { type: OptionType.BOOLEAN, description: "Show Velocity Badges", default: true, restartNeeded: false, hidden: true },
    showEnmity: { type: OptionType.BOOLEAN, description: "Show Enmity Badges", default: true, restartNeeded: false, hidden: true },
    showPaicord: { type: OptionType.BOOLEAN, description: "Show Paicord Badges", default: true, restartNeeded: false, hidden: true },
    showBunny: { type: OptionType.BOOLEAN, description: "Show Bunny Badges", default: true, restartNeeded: false, hidden: true },
    showGooseMod: { type: OptionType.BOOLEAN, description: "Show GooseMod Badges", default: true, restartNeeded: false, hidden: true },
    showReplugged: { type: OptionType.BOOLEAN, description: "Show Replugged Badges", default: true, restartNeeded: false, hidden: true },
    showBetterDiscord: { type: OptionType.BOOLEAN, description: "Show BetterDiscord Badges", default: true, restartNeeded: false, hidden: true },
    showVendroidEnhanced: { type: OptionType.BOOLEAN, description: "Show Vendroid Enhanced Badges", default: true, restartNeeded: false, hidden: true },
    showRevenge: { type: OptionType.BOOLEAN, description: "Show Revenge Badges", default: true, restartNeeded: false, hidden: true },
    showReCord: { type: OptionType.BOOLEAN, description: "Show ReCord Badges", default: true, restartNeeded: false, hidden: true },
});

definePlugin({
    name: "GlobalBadges",
    description: "Adds global badges from other client mods",
    tags: ["Appearance"],
    authors: [Devs.HypedDomi, EquicordDevs.Wolfie, Devs.thororen, EquicordDevs.auggeeo],
    settings,

    userProfileBadges: [{
        id: "global_badges",
        position: BadgePosition.START,
        getBadges: ({ userId }) => (badgeCache.get(userId) ?? []).map((b, idx) => ({
            id: `global_badges_badge_${idx}`,
            iconSrc: b.badge,
            description: b.tooltip,
            style: "round" as const,
            contextMenu: "copy" as const,
            position: BadgePosition.START,
            infoLabel: b.source,
            rarity: b.rarity,
        })),
    }],

    toolboxActions: {
        "Refetch Global Badges"() {
            void loadBadges(true);
        },
    },

    async start() {
        active = true;
        loadedFromRemote = false;

        const saved = await DataStore.get<Record<string, RemoteBadge[]>>(CACHE_KEY);
        if (!active) return;
        if (saved && typeof saved === "object") {
            rawUsers.clear();
            for (const [uid, list] of Object.entries(saved)) {
                if (Array.isArray(list)) rawUsers.set(uid, list);
            }
            rebuildRegisteredBadges(false);
        }
        clearInterval(intervalId);
        intervalId = setInterval(() => {
            if (active) void loadBadges();
        }, REFRESH_MS);
        void loadBadges();
    },

    stop() {
        active = false;
        loadedFromRemote = false;
        fetchGeneration++;
        clearInterval(intervalId);
        intervalId = undefined;
        badgeCache.clear();
        rawUsers.clear();
    },
});
