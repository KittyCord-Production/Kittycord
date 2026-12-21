import { addContextMenuItem } from "@api/ContextMenu";
import { addHeaderBarButton, updateHeaderBarButton } from "@api/HeaderBar";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, PermissionStore, RelationshipStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    persistSidebar: {
        type: OptionType.BOOLEAN,
        description: "Keep the sidebar chat open across Discord restarts",
        default: true,
        onChange(value: boolean) {
            if (!value) settings.store.sidebarChannelId = "";
            else if (activeChannelId) settings.store.sidebarChannelId = activeChannelId;
        },
    },
    persistPopoutWindows: {
        type: OptionType.BOOLEAN,
        description: "Restore open popout chats after Discord restarts.",
        default: true,
        onChange(value: boolean) {
            if (!value) {
                settings.store.persistedPopoutWindowIds = [];
                return;
            }
            syncPersistedPopoutWindows(true);
        },
    },
    persistedPopoutWindowIds: {
        type: OptionType.CUSTOM,
        description: "Persisted popout chat channel IDs.",
        default: [] as string[],
        hidden: true,
    },
    popoutAlwaysOnTop: {
        type: OptionType.BOOLEAN,
        description: "Keep popout chat windows above all others.",
        default: true,
    },
    sidebarChannelId: {
        type: OptionType.STRING,
        default: "",
        hidden: true,
    },
});

const BUTTON_ID = "sidebar-chat";
const cleanups: (() => void)[] = [];
const openPopoutChannelIds = new Set<string>();
let running = false;
let activeChannelId = "";
let previousChannelId = "";
let sidebarMessages: Record<string, any>[] = [];
let request = 0;

function canOpenChannel(channelId: string): boolean {
    const ch = ChannelStore.getChannel(channelId);
    if (!ch) return true;
    return ch.type !== 4 && ch.type !== 14;
}

function canViewChannel(channelId: string | undefined): boolean {
    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
    return Boolean(channel && channel.type !== 4 && (PermissionStore.can(PermissionsBits.VIEW_CHANNEL, channel) || channel.type === 3));
}

function syncPersistedPopoutWindows(persistOverride?: boolean): void {
    const persist = persistOverride ?? settings.store.persistPopoutWindows;
    settings.store.persistedPopoutWindowIds = persist ? [...openPopoutChannelIds] : [];
}

function togglePopoutChannel(channelId: string): void {
    if (!channelId || !canOpenChannel(channelId)) return;
    if (openPopoutChannelIds.has(channelId)) {
        openPopoutChannelIds.delete(channelId);
        syncPersistedPopoutWindows();
        showToast?.(`Closed popout chat for ${getChannelTitle(channelId)}.`, "info");
        renderPanel();
        return;
    }
    openPopoutChannelIds.add(channelId);
    syncPersistedPopoutWindows();
    const guild = ChannelStore.getChannel(channelId)?.guild_id ?? "@me";
    openExternal?.(`discord://-/channels/${guild}/${channelId}`);
    showToast?.(`Opened popout chat for ${getChannelTitle(channelId)}.`, "info");
    renderPanel();
}

function findDmChannelId(userId: string): string | undefined {
    const existing = ChannelStore.getChannels().find(ch => {
        if (ch?.type !== 1) return false;
        const recipients: any[] = Array.isArray(ch.recipients) ? ch.recipients : [];
        const recipientIds: string[] = Array.isArray(ch.recipient_ids) ? ch.recipient_ids.map(String) : [];
        return recipientIds.includes(userId) || recipients.some(r => String(r?.id) === userId);
    });
    return existing?.id ? String(existing.id) : undefined;
}

async function resolveDmChannelId(userId: string): Promise<string | null> {
    const existing = findDmChannelId(userId);
    if (existing) return existing;
    try {
        const res = await RestAPI.post<{ id?: string; }>({
            url: "/users/@me/channels",
            body: { recipient_id: userId },
        });
        return res.body?.id ? String(res.body.id) : null;
    } catch {
        return null;
    }
}

function getChannelTitle(channelId: string): string {
    const channel = ChannelStore.getChannel(channelId);
    if (!channel) return "Chat";
    if (channel.type === 1 || channel.type === 3) {
        if (channel.name) return String(channel.name);
        const recipients: any[] = Array.isArray(channel.recipients) ? channel.recipients : [];
        const firstId = String(recipients[0]?.id ?? channel.recipient_ids?.[0] ?? "");
        if (firstId) {
            const rel = RelationshipStore.getRelationship(firstId);
            const user = UserStore.getUser(firstId) ?? recipients[0];
            return rel?.nickname || user?.global_name || user?.username || "DM";
        }
        return "DM";
    }
    return String(channel.name || "Chat");
}

function panel(): Equicord.UiNode | null {
    if (!activeChannelId) return null;
    const name = getChannelTitle(activeChannelId);
    const isPopout = openPopoutChannelIds.has(activeChannelId);
    const controls: Equicord.UiNode[] = [
        {
            type: "button",
            id: "open-sidebar-channel",
            label: isPopout ? "Close Popout" : "Popout Chat",
            icon: isPopout ? "icons/XSmall.svg" : "icons/WindowLaunch.svg",
            variant: "secondary",
            size: "small",
            action: "popout",
        },
    ];
    if (previousChannelId && previousChannelId !== activeChannelId) {
        controls.push({
            type: "button",
            id: "previous-sidebar-channel",
            label: "Switch Channels",
            icon: "icons/ArrowsLeftRight.svg",
            variant: "secondary",
            size: "small",
            action: "previous",
        });
    }
    controls.push({
        type: "button",
        id: "close-sidebar",
        label: "Close",
        icon: "icons/XSmall.svg",
        variant: "danger_secondary",
        size: "small",
        action: "close",
    });

    return {
        type: "stack",
        gap: 6,
        children: [
            { type: "heading", title: name },
            ...(sidebarMessages.length
                ? sidebarMessages.map(message => ({
                    type: "text" as const,
                    text: `${message.author?.global_name || message.author?.username || "Unknown"}: ${String(message.content || "[Attachment]").slice(0, 160)}`,
                }))
                : [{ type: "text" as const, text: "No recent messages.", color: "muted" as const }]),
            { type: "row", gap: 6, children: controls },
        ],
    };
}

function renderPanel() {
    const active = Boolean(activeChannelId);
    updateHeaderBarButton(BUTTON_ID, {
        icon: active ? "icons/PanelClosed.svg" : "icons/PanelOpen.svg",
        tooltip: active ? `Sidebar Chat: ${getChannelTitle(activeChannelId)}` : "Open Sidebar Chat",
        active,
        color: active ? "brand" : "default",
        popout: panel(),
    });
}

async function openSidebar(channelId: string) {
    if (!running || !canOpenChannel(channelId)) return;
    const id = ++request;
    if (activeChannelId && activeChannelId !== channelId) {
        previousChannelId = activeChannelId;
    }
    activeChannelId = channelId;
    if (settings.store.persistSidebar) settings.store.sidebarChannelId = channelId;
    sidebarMessages = MessageStore.getMessages(channelId, 8).slice().reverse();
    renderPanel();
    try {
        const response = await RestAPI.get<Record<string, any>[]>({ url: `/channels/${channelId}/messages`, query: { limit: 8 } });
        if (!running || id !== request) return;
        sidebarMessages = Array.isArray(response.body) ? response.body.slice().reverse() : [];
        renderPanel();
    } catch (error) {
        if (running && id === request && !sidebarMessages.length) showToast?.(`Could not load sidebar chat: ${String(error)}`, "warning");
    }
}

async function openSidebarForUser(userId: string) {
    const channelId = await resolveDmChannelId(userId);
    if (!running) return;
    if (channelId) {
        await openSidebar(channelId);
        return;
    }
    showToast?.("SidebarChat: could not open DM channel for user.", "warning");
}

async function togglePopoutForUser(userId: string) {
    const channelId = await resolveDmChannelId(userId);
    if (!running) return;
    if (channelId) {
        togglePopoutChannel(channelId);
        return;
    }
    showToast?.("SidebarChat: could not open DM channel for popout.", "warning");
}

function closeSidebar() {
    request++;
    if (activeChannelId) previousChannelId = activeChannelId;
    activeChannelId = "";
    settings.store.sidebarChannelId = "";
    sidebarMessages = [];
    renderPanel();
}

definePlugin({
    name: "SidebarChat",
    description: "Open a channel or DM as a sidebar or a popout.",
    tags: ["Appearance", "Chat", "Servers"],
    authors: [Devs.Joona, EquicordDevs.justjxke],
    settings,

    start() {
        running = true;
        if (settings.store.persistPopoutWindows && Array.isArray(settings.store.persistedPopoutWindowIds)) {
            for (const id of settings.store.persistedPopoutWindowIds) {
                if (typeof id === "string" && id) openPopoutChannelIds.add(id);
            }
        }
        cleanups.push(
            addHeaderBarButton(BUTTON_ID, {
                icon: "icons/PanelOpen.svg",
                tooltip: "Open Sidebar Chat",
                active: false,
                color: "default",
                onClick({ action, channelId }) {
                    if (action === "close") closeSidebar();
                    else if (action === "previous" && previousChannelId) {
                        void openSidebar(previousChannelId);
                    } else if ((action === "popout" || action === "open") && activeChannelId) {
                        togglePopoutChannel(activeChannelId);
                    } else if (activeChannelId && (!channelId || activeChannelId === channelId)) {
                        closeSidebar();
                    } else if (channelId) {
                        void openSidebar(channelId);
                    } else if (previousChannelId) {
                        void openSidebar(previousChannelId);
                    }
                },
            }),
            addContextMenuItem("user-context", {
                id: `${BUTTON_ID}-user`,
                icon: "icons/PanelOpen.svg",
                label: "Open Sidebar Chat",
                render: ({ userId }) => userId && userId !== UserStore.getCurrentUser()?.id ? {} : null,
                onClick({ userId }) {
                    const meId = UserStore.getCurrentUser()?.id;
                    if (userId && userId !== meId) void openSidebarForUser(userId);
                },
            }),
            addContextMenuItem("user-context", {
                id: `${BUTTON_ID}-popout-user`,
                icon: "icons/WindowLaunch.svg",
                label: "Popout chat",
                render({ userId }) {
                    if (!userId || userId === UserStore.getCurrentUser()?.id) return null;
                    const channelId = findDmChannelId(userId);
                    return { label: channelId && openPopoutChannelIds.has(channelId) ? "Close popout chat" : "Popout chat" };
                },
                onClick({ userId }) {
                    const meId = UserStore.getCurrentUser()?.id;
                    if (userId && userId !== meId) void togglePopoutForUser(userId);
                },
            }),
            ...(["channel-context", "thread-context", "gdm-context"] as const).flatMap(navId => [
                addContextMenuItem(navId, {
                    id: `${BUTTON_ID}-${navId}`,
                    icon: "icons/PanelOpen.svg",
                    label: "Open Sidebar Chat",
                    render: ({ channelId }) => canViewChannel(channelId) ? {} : null,
                    onClick({ channelId }) {
                        const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
                        if (channelId && (PermissionStore.can(PermissionsBits.VIEW_CHANNEL, channel) || channel?.type === 3)) void openSidebar(channelId);
                    },
                }),
                addContextMenuItem(navId, {
                    id: `${BUTTON_ID}-popout-${navId}`,
                    icon: "icons/WindowLaunch.svg",
                    label: "Popout chat",
                    render: ({ channelId }) => canViewChannel(channelId)
                        ? { label: openPopoutChannelIds.has(channelId!) ? "Close popout chat" : "Popout chat" }
                        : null,
                    onClick({ channelId }) {
                        const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
                        if (channelId && (PermissionStore.can(PermissionsBits.VIEW_CHANNEL, channel) || channel?.type === 3)) togglePopoutChannel(channelId);
                    },
                }),
            ]),
        );
        if (settings.store.persistSidebar && settings.store.sidebarChannelId) void openSidebar(settings.store.sidebarChannelId);
    },

    stop() {
        running = false;
        request++;
        syncPersistedPopoutWindows();
        openPopoutChannelIds.clear();
        activeChannelId = "";
        previousChannelId = "";
        sidebarMessages = [];
        cleanups.splice(0).forEach(remove => remove());
    },

    gateway: {
        CHANNEL_DELETE(channel) {
            const id = String(channel?.id ?? "");
            if (!id) return;
            if (openPopoutChannelIds.delete(id)) syncPersistedPopoutWindows();
            if (id === activeChannelId) closeSidebar();
            if (id === previousChannelId) previousChannelId = "";
        },
        MESSAGE_CREATE(message) {
            if (message.channel_id !== activeChannelId) return;
            sidebarMessages = [...sidebarMessages, message].slice(-8);
            renderPanel();
        },
        MESSAGE_UPDATE(message) {
            if (message.channel_id !== activeChannelId) return;
            sidebarMessages = sidebarMessages.map(entry => entry.id === message.id ? { ...entry, ...message } : entry);
            renderPanel();
        },
        MESSAGE_DELETE(message) {
            if (message.channel_id !== activeChannelId) return;
            sidebarMessages = sidebarMessages.filter(entry => entry.id !== message.id);
            renderPanel();
        },
        MESSAGE_DELETE_BULK(data) {
            if (data.channel_id !== activeChannelId || !Array.isArray(data.ids)) return;
            const removed = new Set(data.ids.map(String));
            sidebarMessages = sidebarMessages.filter(entry => !removed.has(String(entry.id)));
            renderPanel();
        },
    },
});
