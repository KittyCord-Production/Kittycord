import { addProfileSection } from "@api/ProfileSections";
import { ChannelStore, MessageStore, RelationshipStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const cleanups: (() => void)[] = [];

function recipientIds(channel: Record<string, any>): string[] {
    if (Array.isArray(channel.recipient_ids)) return channel.recipient_ids.map(String);
    return Array.isArray(channel.recipients)
        ? channel.recipients
            .map(r => (typeof r === "string" ? r : r?.id))
            .filter(Boolean)
            .map(String)
        : [];
}

function snowflakeOrder(value: unknown): bigint {
    try {
        return BigInt(String(value ?? "0"));
    } catch {
        return 0n;
    }
}

function findMutualGroupDMs(userId: string): Record<string, any>[] {
    return ChannelStore.getChannels()
        .filter(channel => channel.type === 3 && recipientIds(channel).includes(userId))
        .sort((a, b) => {
            const bi = snowflakeOrder(b.last_message_id ?? b.id);
            const ai = snowflakeOrder(a.last_message_id ?? a.id);
            return bi > ai ? 1 : bi < ai ? -1 : 0;
        });
}

function formatGroupDMLines(gdms: Record<string, any>[]): string[] {
    const meId = UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()!.id) : "";
    return gdms.map(channel => {
        const ids = recipientIds(channel);
        const rawRecipients: Record<string, any>[] = Array.isArray(channel.recipients) ? channel.recipients : [];
        const names = ids
            .filter(id => id !== meId)
            .map(id => {
                const user = UserStore.getUser(id) ?? rawRecipients.find(r => typeof r === "object" && String(r?.id) === id);
                return RelationshipStore.getRelationship(id)?.nickname || user?.global_name || user?.globalName || user?.username || id;
            });
        const totalMembers = new Set([...ids, ...(meId ? [meId] : [])]).size;
        return `${channel.name || names.join(", ")} · ${totalMembers} Members`;
    });
}

function showMutualGroups(event: Equicord.UiClickEvent): void {
    const userId = event.userId
        || (event.channelId && event.messageId
            ? String(MessageStore.getMessage(event.channelId, event.messageId)?.author?.id ?? "")
            : "");
    if (!userId) {
        showToast?.("MutualGroupDMs: no user selected.", "warning");
        return;
    }
    const user = UserStore.getUser(userId);
    if (user?.bot || userId === String(UserStore.getCurrentUser()?.id ?? "")) {
        showToast?.("Mutual Group DMs are not available for bots or your own profile.", "info");
        return;
    }
    const label = String(user?.global_name || user?.globalName || user?.username || userId);
    const gdms = findMutualGroupDMs(userId);
    if (!gdms.length) {
        showToast?.(`You don't have any group chats in common with ${label}.`, "info");
        return;
    }
    const lines = formatGroupDMLines(gdms);
    confirmAction({
        title: `${gdms.length} Mutual Group${gdms.length !== 1 ? "s" : ""} with ${label}`,
        body: lines.join("\n"),
        confirmText: "Open Most Recent Group",
        onConfirm() {
            openExternal?.(`discord://-/channels/@me/${gdms[0].id}`);
        },
    });
}

definePlugin({
    name: "MutualGroupDMs",
    description: "Shows mutual group dms in profiles",
    tags: ["Friends", "Appearance"],
    authors: [Devs.amia],
    isVencord: true,

    start() {
        cleanups.push(
            addProfileSection("mutual-group-dms", {
                icon: "icons/Friends.svg",
                label: "Mutual Group DMs",
                tooltip: "View shared group conversations",
                color: "default",
                onClick: showMutualGroups,
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
