import { ChannelStore, RelationshipStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin from "@utils/types";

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

function getGroupDMName(channel: Record<string, any>): string {
    if (channel.name) return channel.name;
    const rawRecipients: Record<string, any>[] = Array.isArray(channel.recipients) ? channel.recipients : [];
    return recipientIds(channel)
        .map(id => {
            const user = UserStore.getUser(id) ?? rawRecipients.find(r => typeof r === "object" && String(r?.id) === id);
            return RelationshipStore.getRelationship(id)?.nickname || user?.global_name || user?.globalName || user?.username || id;
        })
        .join(", ");
}

definePlugin({
    name: "MutualGroupDMs",
    description: "Shows mutual group dms in profiles",
    tags: ["Friends", "Appearance"],
    authors: [Devs.amia],
    isVencord: true,

    renderProfileSection: {
        render({ userId }) {
            const user = UserStore.getUser(userId);
            if (user?.bot || userId === String(UserStore.getCurrentUser()?.id ?? "")) return null;
            const gdms = findMutualGroupDMs(userId);
            const count = gdms.length;
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "text", text: `${count === 0 ? "No" : count} Mutual Group${count !== 1 ? "s" : ""}`, size: 12, weight: 600 },
                    ...(count === 0
                        ? [{ type: "text", text: "You don't have any group chats in common", color: "muted" } as Equicord.UiNode]
                        : gdms.map(channel => ({
                            type: "row",
                            gap: 8,
                            align: "center",
                            children: [
                                { type: "button", id: `mutual-gdm-${channel.id}`, label: getGroupDMName(channel), size: "small", action: `open:${channel.id}` },
                                { type: "text", text: `${recipientIds(channel).length + 1} Members`, color: "muted" },
                            ],
                        } as Equicord.UiNode))),
                ],
            };
        },
    },

    gateway: {
        "equicord:extension-click"(payload: { slot?: string; owner?: string; action?: string; }) {
            if (payload?.slot !== "profile_section" || payload.owner !== "MutualGroupDMs" || !payload.action?.startsWith("open:")) return;
            openChannel?.(payload.action.slice(5));
        },
    },
});
