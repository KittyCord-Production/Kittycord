import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { addMessageDecoration } from "@api/MessageDecorations";
import { addProfileSection, updateProfileSection } from "@api/ProfileSections";
import { definePluginSettings } from "@api/Settings";
import { PresenceStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "platform-indicators";
const STYLE_CSS = `.vc-platform-indicator {
    display: inline-flex;
    justify-content: center;
    align-items: center;
    gap: 2px;
}
.vc-platform-indicator-profile {
    margin: 0 1px;
    padding: 0 1px;
}
.vc-platform-indicator-message {
    position: relative;
    vertical-align: top;
    top: -1px;
}`;

const PLATFORM_LABELS: Record<string, string> = {
    desktop: "Desktop",
    web: "Web",
    mobile: "Mobile",
    embedded: "Embedded (Console or Game)",
    vr: "VR",
};

const PLATFORM_ICONS: Record<string, string> = {
    desktop: "icons/Laptop.svg",
    web: "icons/GlobeEarth.svg",
    mobile: "icons/MobilePhone.svg",
    embedded: "icons/GameController.svg",
    vr: "icons/VrHeadset.svg",
};

const STATUS_PRIORITY: Record<string, number> = {
    online: 3,
    idle: 2,
    dnd: 1,
    invisible: 0,
    offline: 0,
};

const MAX_PROFILE_INDICATORS = 200;
const MAX_MESSAGE_DECOS = 200;

const profileIndicatorCleanups = new Map<string, () => void>();
const messageDecoCleanups = new Map<string, () => void>();
let removeStyle: (() => void) | undefined;
let running = false;

const platforms = new Map<string, Record<string, string>>(); // userId -> { desktop: "online", ... }

function statusColor(status: string | undefined): string {
    if (!settings.store.colorMobileIndicator) return "default";
    switch (status) {
        case "online": return "positive";
        case "dnd": return "danger";
        case "idle": return "#f0b232";
        default: return "default";
    }
}

function removeProfileIndicatorFor(userId: string): void {
    const remove = profileIndicatorCleanups.get(userId);
    if (remove) {
        remove();
        profileIndicatorCleanups.delete(userId);
    }
}

function clearProfileIndicators(): void {
    for (const remove of profileIndicatorCleanups.values()) remove();
    profileIndicatorCleanups.clear();
}

function removeMessageDecoFor(messageId: string): void {
    const remove = messageDecoCleanups.get(messageId);
    if (remove) {
        remove();
        messageDecoCleanups.delete(messageId);
    }
}

function clearMessageDecos(): void {
    for (const remove of messageDecoCleanups.values()) remove();
    messageDecoCleanups.clear();
}

function syncAuthorProfileIndicator(userId: string): void {
    if (!running || !settings.store.profiles) {
        removeProfileIndicatorFor(userId);
        return;
    }
    const user = UserStore.getUser(userId);
    if (!settings.store.showBots && user?.bot) {
        removeProfileIndicatorFor(userId);
        return;
    }
    const cs = platforms.get(userId);
    if (!cs) {
        removeProfileIndicatorFor(userId);
        return;
    }
    const keys = Object.keys(cs);
    if (keys.length === 0) {
        removeProfileIndicatorFor(userId);
        return;
    }
    const primary = keys[0];
    const displayName = String(user?.global_name || user?.username || userId);
    const id = `platform-indicators-profile-${userId}`;
    const iconMeta = {
        icon: PLATFORM_ICONS[primary] ?? "icons/UserPlatform.svg",
        label: formatPlatformTooltip(cs),
        tooltip: `${displayName}: ${formatPlatformTooltip(cs)}`,
        color: statusColor(cs[primary]),
        iconOnly: true,
        userId,
        authorId: userId,
        consoleIcon: settings.store.ConsoleIcon,
    };
    const existing = profileIndicatorCleanups.get(userId);
    if (existing) {
        updateProfileSection(id, iconMeta, userId);
        profileIndicatorCleanups.delete(userId);
        profileIndicatorCleanups.set(userId, existing);
        return;
    }
    if (profileIndicatorCleanups.size >= MAX_PROFILE_INDICATORS) {
        const oldest = profileIndicatorCleanups.keys().next().value;
        if (oldest !== undefined) removeProfileIndicatorFor(oldest);
    }
    const remove = addProfileSection(id, iconMeta, userId);
    profileIndicatorCleanups.set(userId, remove);
}

function registerMessageDecoration(
    messageId: string,
    authorId: string,
    displayName: string,
    cs: Record<string, string>,
): void {
    if (!running || !settings.store.messages) return;
    const keys = Object.keys(cs);
    if (keys.length === 0) return;
    removeMessageDecoFor(messageId);
    if (messageDecoCleanups.size >= MAX_MESSAGE_DECOS) {
        const oldest = messageDecoCleanups.keys().next().value;
        if (oldest !== undefined) removeMessageDecoFor(oldest);
    }
    const primary = keys[0];
    const id = `platform-indicators-msg-${messageId}`;
    const remove = addMessageDecoration(
        id,
        {
            icon: PLATFORM_ICONS[primary] ?? "icons/UserPlatform.svg",
            tooltip: `${displayName}: ${formatPlatformTooltip(cs)}`,
            color: statusColor(cs[primary]),
            iconOnly: true,
            messageId,
            authorId,
            consoleIcon: settings.store.ConsoleIcon,
        },
        messageId,
    );
    messageDecoCleanups.set(messageId, remove);
}

function syncSlots(): void {
    if (!running) return;

    if (settings.store.profiles) {
        for (const uid of [...profileIndicatorCleanups.keys()]) {
            if (!platforms.has(uid)) removeProfileIndicatorFor(uid);
        }
        let synced = 0;
        for (const uid of platforms.keys()) {
            if (synced >= MAX_PROFILE_INDICATORS) break;
            syncAuthorProfileIndicator(uid);
            if (profileIndicatorCleanups.has(uid)) synced++;
        }
    } else {
        clearProfileIndicators();
    }

    if (!settings.store.messages) {
        clearMessageDecos();
    }
}

const settings = definePluginSettings({
    list: {
        type: OptionType.BOOLEAN,
        description: "Show indicators in the member list",
        default: true,
        onChange: () => refreshMemberListDecorators(),
    },
    profiles: {
        type: OptionType.BOOLEAN,
        description: "Show indicators in user profiles",
        default: true,
        onChange: () => syncSlots(),
    },
    messages: {
        type: OptionType.BOOLEAN,
        description: "Show indicators inside messages",
        default: true,
        onChange: () => syncSlots(),
    },
    colorMobileIndicator: {
        type: OptionType.BOOLEAN,
        description: "Whether to make the mobile indicator match the color of the user status.",
        default: true,
        restartNeeded: true,
        onChange: () => syncSlots(),
    },
    showBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to show platform indicators on bots",
        default: false,
        restartNeeded: false,
        onChange() {
            syncSlots();
            refreshMemberListDecorators();
        },
    },
    ConsoleIcon: {
        type: OptionType.SELECT,
        description: "What console icon to use",
        restartNeeded: true,
        onChange: () => syncSlots(),
        options: [
            { label: "Kittycord", value: "equicord", default: true },
            { label: "Suncord", value: "suncord" },
        ],
    },
});

function recordClientStatus(userId: unknown, cs: Record<string, unknown> | undefined): void {
    if (typeof userId !== "string" || !cs || typeof cs !== "object") return;
    const active: Record<string, string> = {};
    for (const [k, v] of Object.entries(cs)) {
        if (typeof v === "string" && v.length > 0 && v !== "offline") {
            active[k] = v;
        }
    }
    if (Object.keys(active).length > 0) platforms.set(userId, active);
    else platforms.delete(userId);
}

function recordOwnSessions(sessions: unknown, selfId?: string): void {
    const uid = selfId ?? UserStore.getCurrentUser()?.id;
    if (typeof uid !== "string" || !Array.isArray(sessions)) return;
    const sorted = [...sessions].sort((a: any, b: any) => {
        const pa = STATUS_PRIORITY[String(a?.status ?? "")] ?? 0;
        const pb = STATUS_PRIORITY[String(b?.status ?? "")] ?? 0;
        return pa - pb;
    });
    const ownStatus: Record<string, string> = {};
    for (const session of sorted) {
        const client = session?.client_info?.client;
        const status = session?.status;
        if (typeof client === "string" && client !== "unknown" && typeof status === "string" && status) {
            ownStatus[client] = status;
        }
    }
    recordClientStatus(uid, ownStatus);
}

function getClientStatus(userId: string): Record<string, string> | undefined {
    const cached = platforms.get(userId);
    if (cached && Object.keys(cached).length > 0) return cached;
    const storePresence = PresenceStore.getPresence(userId);
    if (storePresence?.client_status && typeof storePresence.client_status === "object") {
        recordClientStatus(userId, storePresence.client_status);
        return platforms.get(userId);
    }
    return undefined;
}

function formatPlatformTooltip(cs: Record<string, string>): string {
    return Object.entries(cs)
        .map(([platform, status]) => {
            const label = PLATFORM_LABELS[platform] ?? (platform.charAt(0).toUpperCase() + platform.slice(1));
            return `${label} (${status})`;
        })
        .join(", ");
}

function recordMergedPresences(merged?: { friends?: any[]; guilds?: any[][] }): void {
    if (!merged || typeof merged !== "object") return;
    if (Array.isArray(merged.friends)) {
        for (const p of merged.friends) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
    }
    if (Array.isArray(merged.guilds)) {
        for (const gp of merged.guilds) {
            if (!Array.isArray(gp)) continue;
            for (const p of gp) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
        }
    }
}

definePlugin({
    name: "PlatformIndicators",
    description: "Adds platform indicators (Desktop, Mobile, Web...) to users",
    authors: [Devs.kemo, Devs.TheSun, Devs.Nuckyz, Devs.Ven, EquicordDevs.neoarz],
    isVencord: true,
    isModified: true,
    tags: ["Appearance"],
    settings,

    start() {
        running = true;
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
        syncSlots();
    },

    stop() {
        running = false;
        removeStyle?.();
        removeStyle = undefined;
        clearProfileIndicators();
        clearMessageDecos();
        platforms.clear();
    },

    renderMemberListDecorator({ user }) {
        if (!settings.store.list || !user || (user.bot && !settings.store.showBots)) return null;
        return Object.entries(getClientStatus(user.id) ?? {}).map(([platform, status]) => ({
            icon: PLATFORM_ICONS[platform] ?? PLATFORM_ICONS.desktop,
            tooltip: PLATFORM_LABELS[platform] ?? platform.charAt(0).toUpperCase() + platform.slice(1),
            color: statusColor(status),
            size: 14,
        }));
    },

    gateway: {
        READY(data: {
            user?: { id?: string };
            sessions?: unknown[];
            presences?: any[];
            merged_presences?: { friends?: any[]; guilds?: any[][] };
            guilds?: { presences?: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[] }[];
        }) {
            if (Array.isArray(data?.sessions)) {
                recordOwnSessions(data.sessions, data.user?.id);
            }
            if (Array.isArray(data?.presences)) {
                for (const p of data.presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
            }
            recordMergedPresences(data?.merged_presences);
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (!Array.isArray(g?.presences)) continue;
                    for (const p of g.presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
                }
            }
            syncSlots();
        },
        READY_SUPPLEMENTAL(data: {
            merged_presences?: { friends?: any[]; guilds?: any[][] };
            guilds?: { presences?: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[] }[];
        }) {
            recordMergedPresences(data?.merged_presences);
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (!Array.isArray(g?.presences)) continue;
                    for (const p of g.presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
                }
            }
            syncSlots();
        },
        GUILD_CREATE(g: { presences?: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[] }) {
            if (!Array.isArray(g?.presences)) return;
            for (const p of g.presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
            syncSlots();
        },
        PRESENCE_UPDATE(p: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }) {
            const uid = p?.user?.id ?? p?.user_id;
            recordClientStatus(uid, p?.client_status);
            if (typeof uid === "string") syncAuthorProfileIndicator(uid);
        },
        PRESENCES_REPLACE(presences: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[]) {
            if (!Array.isArray(presences)) return;
            for (const p of presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
            syncSlots();
        },
        SESSIONS_REPLACE(sessions: unknown[]) {
            recordOwnSessions(sessions);
            syncSlots();
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (!msg?.author?.id) return;
            if (!settings.store.showBots && msg.author.bot) return;
            const authorId = String(msg.author.id);
            const cs = getClientStatus(authorId);
            if (!cs) return;
            if (Object.keys(cs).length === 0) return;
            if (settings.store.profiles) {
                syncAuthorProfileIndicator(authorId);
            }
            if (!settings.store.messages) return;
            if (typeof msg.id === "string" && msg.id) {
                const displayName = String(msg.author.global_name || msg.author.username || authorId);
                registerMessageDecoration(msg.id, authorId, displayName, cs);
            }
        },
        MESSAGE_DELETE(data: { id?: string }) {
            if (typeof data?.id === "string") removeMessageDecoFor(data.id);
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[] }) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                if (typeof id === "string") removeMessageDecoFor(id);
            }
        },
    },
});
