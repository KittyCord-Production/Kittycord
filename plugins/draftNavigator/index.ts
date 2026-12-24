import { addChatBarButton } from "@api/ChatButtons";
import { ChannelStore, DraftStore, GuildStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openChannel } from "@utils/native";
import definePlugin from "@utils/types";

interface DraftEntry {
    channelId: string;
    guildId?: string;
    name: string;
    location: string;
    content: string;
    timestamp: number;
    available: boolean;
}

let removeBtn: (() => void) | undefined;
let modal: Equicord.CustomModalHandle | undefined;
let search = "";

function getChannelDetails(channel: any, channelId: string) {
    if (!channel) {
        return { name: `Unknown channel (${channelId})`, location: "Channel unavailable" };
    }

    if (channel.type === 1 || channel.type === 3) {
        const recipients = (Array.isArray(channel.recipients) ? channel.recipients : []).map((recipient: any) => {
            const user = typeof recipient === "string" ? UserStore.getUser(recipient) : recipient;
            return user?.global_name || user?.username || String(recipient?.id ?? recipient);
        }).join(", ");
        return {
            name: channel.name || recipients || "Direct message",
            location: channel.type === 3 ? "Group message" : "Direct message",
        };
    }

    const guild = GuildStore.getGuild(channel.guild_id);
    const parent = channel.parent_id ? ChannelStore.getChannel(channel.parent_id) : undefined;
    const location = [guild?.name || "Server", parent?.name].filter(Boolean).join(" / ");
    return { name: `#${channel.name}`, location };
}

function getDrafts(): DraftEntry[] {
    const drafts: DraftEntry[] = [];
    for (const { channelId, draft, timestamp } of DraftStore.getDrafts()) {
        if (!draft.trim()) continue;
        const channel = ChannelStore.getChannel(channelId);
        const { name, location } = getChannelDetails(channel, channelId);
        drafts.push({ channelId, guildId: channel?.guild_id, name, location, content: draft, timestamp, available: !!channel });
    }

    return drafts.sort((a, b) => b.timestamp - a.timestamp || a.channelId.localeCompare(b.channelId));
}

function buildBody(): Equicord.UiNode {
    const drafts = getDrafts();
    const query = search.trim().toLocaleLowerCase();
    const results = query ? drafts.filter(draft =>
        [draft.name, draft.location, draft.content, draft.channelId].some(value => value.toLocaleLowerCase().includes(query))
    ) : drafts;
    const count = query ? `${results.length} of ${drafts.length}` : drafts.length;
    const emptyMessage = drafts.length ? "No matching drafts." : "No unsent drafts.";

    return {
        type: "stack",
        gap: 12,
        children: [
            { type: "input", id: "draft-search", value: search, placeholder: "Search channels, servers, or draft text", action: "search" },
            { type: "text", text: `${count} ${drafts.length === 1 ? "draft" : "drafts"}`, size: 12, color: "muted" },
            results.length
                ? {
                    type: "scroll",
                    maxHeight: 420,
                    gap: 8,
                    children: results.map(draft => ({
                        type: "card",
                        bordered: true,
                        padding: 14,
                        children: [{
                            type: "row",
                            gap: 16,
                            align: "center",
                            justify: "between",
                            children: [
                                {
                                    type: "stack",
                                    gap: 4,
                                    flexGrow: 1,
                                    children: [
                                        { type: "text", text: draft.name, weight: 600 },
                                        { type: "text", text: draft.location, size: 12, color: "muted" },
                                        { type: "text", text: draft.content.length > 500 ? draft.content.slice(0, 500) + "…" : draft.content },
                                    ],
                                },
                                { type: "button", id: `draft-jump-${draft.channelId}`, label: "Jump", size: "small", disabled: !draft.available, action: `jump:${draft.channelId}:${draft.guildId ?? ""}` },
                            ],
                        }],
                    })),
                }
                : { type: "text", text: emptyMessage, color: "muted" },
        ],
    };
}

function openDraftNavigator() {
    modal?.close();
    search = "";
    modal = openModal({
        title: "Draft Navigator",
        size: "md",
        body: buildBody(),
        footer: [{ id: "draft-close", label: "Close", variant: "secondary", action: "close" }],
        onAction(action, value) {
            if (action === "close") {
                modal?.close();
                return;
            }
            if (action.startsWith("jump:")) {
                const [, channelId, guildId] = action.split(":");
                openChannel?.(channelId, guildId || null);
                modal?.close();
                return;
            }
            if (action === "search") search = value ?? "";
            modal?.update({ body: buildBody() });
        },
        onClose() {
            modal = undefined;
        },
    });
}

definePlugin({
    name: "DraftNavigator",
    description: "Search unsent drafts, preview their text, and jump to the channel.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.rot],

    toolboxActions: {
        "Open Draft Navigator": openDraftNavigator,
    },

    settingsAboutComponent: () => ({
        type: "button", id: "open-draft-navigator", label: "Open Draft Navigator", action: "open",
    }),
    onAboutAction(action) {
        if (action === "open") openDraftNavigator();
    },

    start() {
        removeBtn = addChatBarButton("draft-navigator", {
            chat: "any",
            icon: "icons/Paper.svg",
            tooltip: "Draft Navigator",
            onClick: openDraftNavigator,
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = undefined;
        modal?.close();
    },

    gateway: {
        "equicord:draft-change"() {
            modal?.update({ body: buildBody() });
        },
    },
});
