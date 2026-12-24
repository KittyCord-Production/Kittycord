import { sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

interface FriendInvite {
    code: string;
    expires_at?: string;
    uses: number;
    max_uses: number;
}

function formatExpiry(expiresAt?: string): string {
    const ms = expiresAt ? Date.parse(expiresAt) : NaN;
    return Number.isFinite(ms) ? `<t:${Math.round(ms / 1000)}:R>` : "unknown";
}

definePlugin({
    name: "FriendInvites",
    description: "Create and manage friend invite links via slash commands (/create friend invite, /view friend invites, /revoke friend invites).",
    authors: [Devs.afn, Devs.Dziurwa],
    isVencord: true,
    tags: ["Friends", "Commands"],

    onBeforeMessageSend(channelId, message) {
        const raw = typeof message.content === "string" ? message.content.trim().toLowerCase() : "";
        if (raw === "/create friend invite") {
            void RestAPI.post<FriendInvite>({ url: "/users/@me/invites", body: {} })
                .then(res => {
                    const inv = res.body;
                    sendBotMessage(channelId, {
                        content: `discord.gg/${inv?.code} · Expires: ${formatExpiry(inv?.expires_at)} · Max uses: \`${inv?.max_uses ?? "?"}\``,
                    });
                })
                .catch(err => sendBotMessage(channelId, { content: `Failed to create friend invite: ${err?.message ?? err}` }));
            return { cancel: true };
        }
        if (raw === "/view friend invites") {
            void RestAPI.get<FriendInvite[]>({ url: "/users/@me/invites" })
                .then(res => {
                    const list = Array.isArray(res.body) ? res.body : [];
                    const lines = list.map(i =>
                        `_discord.gg/${i.code}_ · Expires: ${formatExpiry(i.expires_at)} · Times used: \`${i.uses}/${i.max_uses}\``,
                    );
                    sendBotMessage(channelId, {
                        content: lines.join("\n") || "You have no active friend invites!",
                    });
                })
                .catch(err => sendBotMessage(channelId, { content: `Failed to load friend invites: ${err?.message ?? err}` }));
            return { cancel: true };
        }
        if (raw === "/revoke friend invites") {
            void RestAPI.del({ url: "/users/@me/invites" })
                .then(() => sendBotMessage(channelId, { content: "All friend invites have been revoked." }))
                .catch(err => sendBotMessage(channelId, { content: `Failed to revoke friend invites: ${err?.message ?? err}` }));
            return { cancel: true };
        }
    },
});
