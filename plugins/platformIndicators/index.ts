import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { refreshMessageDecorations } from "@api/MessageDecorations";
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
    desktop: "equicord/platform/desktop.svg",
    web: "equicord/platform/web.svg",
    mobile: "equicord/platform/mobile.svg",
    embedded: "equicord/user-area/game-controller.svg",
    vr: "equicord/platform/vr.svg",
    suncord: "equicord/platform/suncord.svg",
    vencord: "equicord/platform/vencord.svg",
};

const STATUS_PRIORITY: Record<string, number> = {
    online: 3,
    idle: 2,
    dnd: 1,
    invisible: 0,
    offline: 0,
};

let removeStyle: (() => void) | undefined;

const platforms = new Map<string, Record<string, string>>(); // userId -> { desktop: "online", ... }

function statusColor(status: string | undefined): string {
    switch (status) {
        case "online": return "positive";
        case "dnd": return "danger";
        case "idle": return "#f0b232";
        default: return "default";
    }
}

function platformIcon(platform: string, small: boolean) {
    const { ConsoleIcon } = settings.store;
    const name = platform === "embedded" && ConsoleIcon !== "equicord" ? ConsoleIcon : platform;
    const size = name === "mobile" ? 17 : name === "suncord" ? 24 : 20;
    return {
        icon: PLATFORM_ICONS[name] ?? PLATFORM_ICONS.desktop,
        tooltip: PLATFORM_LABELS[platform] ?? platform.charAt(0).toUpperCase() + platform.slice(1),
        size: size - (small ? 3 : 0),
    };
}

function platformIndicator(user: any, small: boolean): Equicord.UiNode | null {
    if (!user?.id || (user.bot && !settings.store.showBots)) return null;
    const children: Equicord.UiNode[] = Object.entries(getClientStatus(String(user.id)) ?? {}).map(([platform, status]) => ({
        type: "icon",
        ...platformIcon(platform, small),
        color: statusColor(status),
    }));
    return children.length ? { type: "row", gap: 2, align: "center", children } : null;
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
    },
    messages: {
        type: OptionType.BOOLEAN,
        description: "Show indicators inside messages",
        default: true,
        onChange: () => refreshMessageDecorations(),
    },
    colorMobileIndicator: {
        type: OptionType.BOOLEAN,
        description: "Whether to make the mobile indicator match the color of the user status.",
        default: true,
        restartNeeded: true,
    },
    showBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to show platform indicators on bots",
        default: false,
        restartNeeded: false,
        onChange: () => {
            refreshMemberListDecorators();
            refreshMessageDecorations();
        },
    },
    ConsoleIcon: {
        type: OptionType.SELECT,
        description: "What console icon to use",
        restartNeeded: true,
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
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = undefined;
        platforms.clear();
    },

    renderMemberListDecorator({ user }) {
        if (!settings.store.list || !user || (user.bot && !settings.store.showBots)) return null;
        return Object.entries(getClientStatus(user.id) ?? {}).map(([platform, status]) => ({
            ...platformIcon(platform, true),
            color: statusColor(status),
        }));
    },

    renderNicknameIcon({ userId }) {
        if (!settings.store.profiles) return null;
        return platformIndicator(UserStore.getUser(userId), true);
    },

    renderMessageDecoration({ message }) {
        if (!settings.store.messages) return null;
        return platformIndicator(message.author, false);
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
            refreshMessageDecorations();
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
            refreshMessageDecorations();
        },
        GUILD_CREATE(g: { presences?: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[] }) {
            if (!Array.isArray(g?.presences)) return;
            for (const p of g.presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
            refreshMessageDecorations();
        },
        GUILD_MEMBER_LIST_UPDATE(data: { ops?: { item?: any; items?: any[] }[] }) {
            for (const op of data?.ops ?? []) {
                for (const item of op.items ?? [op.item]) {
                    recordClientStatus(item?.member?.user?.id, item?.member?.presence?.client_status);
                }
            }
            refreshMessageDecorations();
        },
        PRESENCE_UPDATE(p: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }) {
            const uid = p?.user?.id ?? p?.user_id;
            recordClientStatus(uid, p?.client_status);
            if (typeof uid !== "string") return;
            refreshMemberListDecorators(uid);
            refreshMessageDecorations(uid);
        },
        PRESENCES_REPLACE(presences: { user?: { id?: string }; user_id?: string; client_status?: Record<string, unknown> }[]) {
            if (!Array.isArray(presences)) return;
            for (const p of presences) recordClientStatus(p?.user?.id ?? p?.user_id, p?.client_status);
            refreshMessageDecorations();
        },
        SESSIONS_REPLACE(sessions: unknown[]) {
            recordOwnSessions(sessions);
            refreshMessageDecorations();
        },
    },
});
