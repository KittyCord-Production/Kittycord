import * as DataStore from "@api/DataStore";
import { showNotification } from "@api/Notifications";
import { addProfileSection } from "@api/ProfileSections";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard, readClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORE_KEY = "timezones-local-map";
const UPSTREAM_STORE_KEY = "kittycord-timezones";
const DEFAULT_DB_URL = "https://timezone.creations.works";
const OAUTH_CLIENT_ID = "1377021506810417173";

let localZones: Record<string, string> = {};
let databaseZones: Record<string, { timezone?: string | null; }> = {};
let loadedDatabase = "";
let pendingDatabase: Promise<boolean> | undefined;
let customZoneInput = "";
let started = false;

let disposeProfileSection: (() => void) | null = null;

function getSystemTimezone(): string {
    try {
        return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
    } catch {
        return "UTC";
    }
}

function getTimezoneAbbreviation(tz: string, date: Date): string {
    try {
        const parts = new Intl.DateTimeFormat("en-US", {
            timeZone: tz,
            timeZoneName: "short",
        }).formatToParts(date);
        return parts.find(p => p.type === "timeZoneName")?.value || "";
    } catch {
        return "";
    }
}

function formatTimeForZone(tz: string, date = new Date()): string | null {
    try {
        const fmt = new Intl.DateTimeFormat("en-US", {
            timeZone: tz,
            hour: "numeric",
            minute: "2-digit",
            hour12: !settings.store.twentyFourHourFormat,
        });
        const formatted = fmt.format(date);
        if (!settings.store.showTimezoneInfo) return formatted;
        const isLocal = tz === getSystemTimezone() && !settings.store.showLocalTimezone;
        if (isLocal) return `${formatted} (local)`;
        const abbr = getTimezoneAbbreviation(tz, date);
        return abbr && abbr !== tz ? `${formatted} ${abbr} (${tz})` : `${formatted} (${tz})`;
    } catch {
        return null;
    }
}

function formatLongTimeForZone(tz: string, date = new Date()): string | null {
    try {
        return new Intl.DateTimeFormat("en-US", {
            timeZone: tz,
            weekday: "long",
            year: "numeric",
            month: "long",
            day: "numeric",
            hour: "numeric",
            minute: "numeric",
            hour12: !settings.store.twentyFourHourFormat,
        }).format(date);
    } catch {
        return null;
    }
}

function getDatabaseRoot(): string {
    return (settings.store.databaseUrl || DEFAULT_DB_URL).replace(/\/+$/, "");
}

function getDatabaseOAuthUrl(): string {
    const redirectUri = `${getDatabaseRoot()}/auth/discord/callback`;
    return `https://discord.com/oauth2/authorize?client_id=${OAUTH_CLIENT_ID}&response_type=code&redirect_uri=${encodeURIComponent(redirectUri)}&scope=identify`;
}

async function persistLocalZones(): Promise<void> {
    await DataStore.set(STORE_KEY, localZones);
    await DataStore.set(UPSTREAM_STORE_KEY, localZones);
}

async function syncDatabaseSet(tz: string): Promise<{ ok: boolean; status?: number; }> {
    if (!settings.store.useDatabase) return { ok: false };
    try {
        const body = new URLSearchParams();
        body.append("timezone", tz);
        const res = await fetch(`${getDatabaseRoot()}/set`, {
            method: "POST",
            headers: {
                "Content-Type": "application/x-www-form-urlencoded",
                Accept: "application/json",
            },
            body: body.toString(),
        });
        return { ok: res.ok, status: res.status };
    } catch {
        return { ok: false };
    }
}

async function syncDatabaseDelete(): Promise<{ ok: boolean; status?: number; }> {
    if (!settings.store.useDatabase) return { ok: false };
    try {
        const res = await fetch(`${getDatabaseRoot()}/delete`, {
            method: "DELETE",
            headers: { Accept: "application/json" },
        });
        return { ok: res.ok, status: res.status };
    } catch {
        return { ok: false };
    }
}

async function saveOwnTimezone(tz: string, preview?: string): Promise<void> {
    const meId = UserStore.getCurrentUser()?.id || "self";
    localZones[meId] = tz;
    await persistLocalZones();
    if (!settings.store.useDatabase) {
        showToast?.(`Timezones: saved ${tz}${preview ? ` (${preview})` : ""} locally.`, "success");
        return;
    }
    const synced = await syncDatabaseSet(tz);
    if (synced.ok) {
        databaseZones[meId] = { timezone: tz };
        showToast?.(`Timezones: set timezone to ${tz}${preview ? ` (${preview})` : ""}.`, "success");
    } else {
        const reason = synced.status ? `HTTP ${synced.status}` : "network error";
        showToast?.(
            `Timezones: saved ${tz} locally, but remote database sync failed (${reason}).`,
            "warning",
        );
    }
}

async function resetOwnTimezone(): Promise<void> {
    const meId = UserStore.getCurrentUser()?.id || "self";
    delete localZones[meId];
    customZoneInput = "";
    await persistLocalZones();
    if (!settings.store.useDatabase) {
        showToast?.("Timezones: reset your local timezone.", "info");
        return;
    }
    const synced = await syncDatabaseDelete();
    if (synced.ok) {
        delete databaseZones[meId];
        showToast?.("Timezones: reset your stored timezone.", "info");
    } else {
        const reason = synced.status ? `HTTP ${synced.status}` : "network error";
        showToast?.(
            `Timezones: cleared local timezone, but remote database delete failed (${reason}).`,
            "warning",
        );
    }
}

async function loadDatabaseZones(force = false): Promise<boolean> {
    const root = getDatabaseRoot();
    if (!settings.store.useDatabase) return false;
    if (!force && loadedDatabase === root) return true;
    if (pendingDatabase) return pendingDatabase;
    pendingDatabase = (async () => {
        try {
            const response = await fetch(`${root}/list`, { headers: { Accept: "application/json" } });
            if (!response.ok) throw new Error(`Timezone database HTTP ${response.status}`);
            const data = await response.json<typeof databaseZones>();
            if (!started) return false;
            databaseZones = data && typeof data === "object" ? data : {};
            loadedDatabase = root;
            return true;
        } catch (error) {
            log.warn("Could not refresh timezone database", error);
            return false;
        } finally {
            pendingDatabase = undefined;
        }
    })();
    return pendingDatabase;
}

function effectiveZone(userId: string): string | null {
    const me = UserStore.getCurrentUser()?.id;
    if (userId === me && !settings.store.showOwnTimezone) return null;
    const local = localZones[userId];
    if (settings.store.useDatabase && (!local || settings.store.preferDatabaseOverLocal)) {
        const remote = loadedDatabase === getDatabaseRoot()
            ? databaseZones?.[userId]?.timezone
            : undefined;
        if (typeof remote === "string" && formatTimeForZone(remote)) return remote;
    }
    return local || (userId === me ? getSystemTimezone() : null);
}

async function resolveEffectiveZone(userId: string): Promise<string | null> {
    if (settings.store.useDatabase && (!localZones[userId] || settings.store.preferDatabaseOverLocal)) await loadDatabaseZones();
    return effectiveZone(userId);
}

function syncProfileSlot(): void {
    disposeProfileSection?.();
    disposeProfileSection = null;
    if (!started || !settings.store.showProfileTime) return;
    disposeProfileSection = addProfileSection("timezones-profile", {
        icon: "icons/Clock.svg",
        label: "Local Time",
        tooltip: "Show user's local time",
        async onClick(event) {
            const userId = event.userId;
            if (!userId) {
                showToast?.("Timezones: no user selected.", "warning");
                return;
            }
            const user = UserStore.getUser(userId);
            const displayName = user?.global_name || user?.username || userId;
            const zone = await resolveEffectiveZone(userId);
            if (!zone) {
                const sysTz = getSystemTimezone();
                confirmAction({
                    title: `Local Time - ${displayName}`,
                    body: `No timezone stored for ${displayName}.\nSet to ${sysTz}?`,
                    confirmText: `Set ${sysTz}`,
                    onConfirm() {
                        localZones[userId] = sysTz;
                        void persistLocalZones();
                        showToast?.(`Timezones: set ${displayName} to ${sysTz}.`, "success");
                    },
                });
                return;
            }
            const formatted = formatTimeForZone(zone) || zone;
            const longDate = formatLongTimeForZone(zone);
            const isLocal = zone === getSystemTimezone() && !settings.store.showLocalTimezone;
            const detailLine = longDate ? `\nFull date: ${longDate}${isLocal ? " (Your local timezone)" : ""}` : "";
            confirmAction({
                title: `Local Time - ${displayName}`,
                body: `Current time: ${formatted}${detailLine}\nTimezone: ${zone}\nFormat: ${settings.store.twentyFourHourFormat ? "24-hour" : "12-hour"}`,
                confirmText: "Copy Local Time",
                onConfirm() {
                    copyToClipboard?.(`${displayName}: ${formatted}`);
                    showToast?.(`Copied local time for ${displayName}.`, "success");
                },
            });
        },
    });
}

const settings = definePluginSettings({
    showOwnTimezone: {
        type: OptionType.BOOLEAN,
        description: "Show your own timezone in profiles and message headers",
        default: true,
    },
    twentyFourHourFormat: {
        displayName: "24h Time",
        type: OptionType.BOOLEAN,
        description: "Show time in 24h format",
        default: false,
    },
    showTimezoneInfo: {
        type: OptionType.BOOLEAN,
        description: "Show timezone info next to time",
        default: true,
    },
    showMessageHeaderTime: {
        type: OptionType.BOOLEAN,
        description: "Show time in message headers",
        default: true,
    },
    recipientTimezoneInDms: {
        type: OptionType.BOOLEAN,
        description: "In DMs, show the recipient's timezone on your messages",
        default: false,
    },
    showProfileTime: {
        type: OptionType.BOOLEAN,
        description: "Show time in profiles",
        default: true,
        onChange() {
            syncProfileSlot();
        },
    },
    useDatabase: {
        type: OptionType.BOOLEAN,
        description: "Enable database for getting user timezones",
        default: true,
        onChange(enabled) {
            if (enabled && started) void loadDatabaseZones();
        },
    },
    preferDatabaseOverLocal: {
        type: OptionType.BOOLEAN,
        description: "Prefer database over local storage for timezones",
        default: true,
    },
    showLocalTimezone: {
        type: OptionType.BOOLEAN,
        description: "Show Local Timezone instead of just local",
        default: false,
    },
    databaseUrl: {
        type: OptionType.STRING,
        description: "Database URL for timezone storage",
        default: DEFAULT_DB_URL,
        onChange() {
            loadedDatabase = "";
            databaseZones = {};
            if (started && settings.store.useDatabase) void loadDatabaseZones(true);
        },
    },
    databaseUrlPermission: {
        type: OptionType.COMPONENT,
        description: "Timezone database notice",
        render(): Equicord.UiNode {
            return {
                type: "notice",
                color: "info",
                text: `Timezone database URL: ${settings.store.databaseUrl || DEFAULT_DB_URL}`,
            };
        },
    },
    setDatabaseTimezone: {
        description: "Set your timezone on the database",
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            const meId = UserStore.getCurrentUser()?.id || "self";
            const current = localZones[meId] || databaseZones[meId]?.timezone || "not set";
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "text", text: `Current timezone: ${current}`, size: 12, color: "muted" },
                    {
                        type: "row",
                        gap: 8,
                        wrap: true,
                        children: [
                            {
                                type: "input",
                                id: "tz-input",
                                value: customZoneInput,
                                placeholder: `IANA timezone (e.g. ${getSystemTimezone()})`,
                                action: "tz-input",
                            },
                            { type: "button", id: "set-custom-tz", label: "Save Timezone", icon: "icons/Clock.svg", variant: "primary", size: "small", action: "set-custom" },
                            { type: "button", id: "set-system-tz", label: "Use System", variant: "secondary", size: "small", action: "set-system" },
                            { type: "button", id: "refresh-db", label: "Refresh Database", icon: "icons/Refresh.svg", variant: "secondary", size: "small", action: "refresh-db" },
                            { type: "button", id: "auth-db", label: "Authorize DB", icon: "icons/LinkExternalSmall.svg", variant: "secondary", size: "small", action: "auth-db" },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "tz-input") {
                customZoneInput = value ?? "";
            } else if (action === "set-custom") {
                const tz = customZoneInput.trim();
                const preview = tz ? formatTimeForZone(tz) : null;
                if (!preview) {
                    showToast?.(`Invalid IANA timezone "${tz}". Example: America/New_York`, "critical");
                    return;
                }
                void saveOwnTimezone(tz, preview);
            } else if (action === "set-system") {
                const sysTz = getSystemTimezone();
                customZoneInput = sysTz;
                void saveOwnTimezone(sysTz);
            } else if (action === "refresh-db") {
                void loadDatabaseZones(true).then(ok => {
                    showToast?.(
                        ok ? "Timezones refreshed successfully!" : "Timezones failed to refresh!",
                        ok ? "success" : "critical",
                    );
                });
            } else if (action === "auth-db") {
                openExternal?.(getDatabaseOAuthUrl());
            }
        },
    },
    resetDatabaseTimezone: {
        description: "Reset your timezone on the database",
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "reset-tz",
                label: "Reset Database Timezone",
                variant: "danger",
                action: "reset-tz",
            };
        },
        onAction(action: string) {
            if (action === "reset-tz") {
                void resetOwnTimezone();
            }
        },
    },
    askedTimezone: {
        type: OptionType.BOOLEAN,
        description: "Whether the user has been asked to set their timezone",
        hidden: true,
        default: false,
    },
});

definePlugin({
    name: "Timezones",
    description: "Shows the local time of users in profiles and message headers",
    tags: ["Appearance", "Chat", "Utility"],
    authors: [Devs.Aria, Devs.creations],
    settings,

    async start() {
        started = true;
        let saved = await DataStore.get<Record<string, string>>(STORE_KEY);
        if (!started) return;
        if (!saved) {
            saved = await DataStore.get<Record<string, string>>(UPSTREAM_STORE_KEY);
            if (!started) return;
        }
        if (saved && typeof saved === "object") localZones = { ...saved };

        if (settings.store.useDatabase) {
            void loadDatabaseZones();
            if (!settings.store.askedTimezone) {
                showNotification({
                    title: "Timezones",
                    body: "Want to save your timezone to the database? Configure it in Timezones settings.",
                    noPersist: true,
                });
                settings.store.askedTimezone = true;
            }
        }

        syncProfileSlot();
    },

    stop() {
        started = false;
        disposeProfileSection?.();
        disposeProfileSection = null;
        databaseZones = {};
        loadedDatabase = "";
        pendingDatabase = undefined;
        customZoneInput = "";
    },

    renderMessageDecoration({ message, channel }) {
        if (!started || !settings.store.showMessageHeaderTime) return null;
        let targetUserId = typeof message.author?.id === "string" ? message.author.id : "";
        if (!targetUserId) return null;
        const meId = UserStore.getCurrentUser()?.id;
        if (settings.store.recipientTimezoneInDms && meId && targetUserId === meId && channel?.type === 1 && Array.isArray(channel.recipients) && channel.recipients.length > 0) {
            const recip = channel.recipients[0];
            const recipId = typeof recip === "string" ? recip : (recip?.id ? String(recip.id) : "");
            if (recipId) targetUserId = recipId;
        }
        const zone = effectiveZone(targetUserId);
        const parsedDate = typeof message.timestamp === "string" ? new Date(message.timestamp) : new Date();
        const formatted = zone && formatTimeForZone(zone, Number.isNaN(parsedDate.getTime()) ? new Date() : parsedDate);
        return formatted ? { type: "text", text: formatted, size: 12, color: "muted" } : null;
    },

    contextMenus: {
        "user-context"(children, { userId }) {
            if (!userId) return;
            children.push([{
                id: "set-timezone",
                label: "Set Local Timezone",
                onClick() {
                    const user = UserStore.getUser(userId);
                    const displayName = user?.global_name || user?.username || userId;
                    const clip = (readClipboard?.() || "").trim();
                    const clipPreview = clip && !clip.includes(" ") ? formatTimeForZone(clip) : null;
                    if (clipPreview) {
                        confirmAction({
                            title: `Set Timezone - ${displayName}`,
                            body: `Assign clipboard timezone "${clip}"?\nCurrent local time: ${clipPreview}`,
                            confirmText: `Set to ${clip}`,
                            onConfirm() {
                                localZones[userId] = clip;
                                void persistLocalZones();
                                showToast?.(`Timezones: set ${displayName} to ${clip} (${clipPreview}).`, "success");
                            },
                        });
                        return;
                    }
                    const existing = localZones[userId];
                    if (existing) {
                        const formatted = formatTimeForZone(existing) || existing;
                        confirmAction({
                            title: `Timezone - ${displayName}`,
                            body: `Stored timezone: ${existing}\nLocal time: ${formatted}\n\nTip: copy an IANA timezone (e.g. America/New_York) to change it.`,
                            confirmText: "Clear Timezone",
                            onConfirm() {
                                delete localZones[userId];
                                void persistLocalZones();
                                showToast?.(`Timezones: cleared timezone for ${displayName}.`, "info");
                            },
                        });
                        return;
                    }
                    const sysTz = getSystemTimezone();
                    const sysPreview = formatTimeForZone(sysTz) || sysTz;
                    confirmAction({
                        title: `Set Timezone - ${displayName}`,
                        body: `No timezone saved for ${displayName}.\nSet to your system timezone (${sysTz} - ${sysPreview})?`,
                        confirmText: `Set ${sysTz}`,
                        onConfirm() {
                            localZones[userId] = sysTz;
                            void persistLocalZones();
                            showToast?.(`Timezones: set ${displayName} to ${sysTz}.`, "success");
                        },
                    });
                },
            }]);
        },
    },
});
