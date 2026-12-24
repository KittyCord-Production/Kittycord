import { RestAPI } from "@api/RestAPI";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const INVITE_RE = /https?:\/\/(?:(?:www\.)?discord\.gg|(?:(?:www|ptb|canary)\.)?discord(?:app)?\.com\/invite)\/([a-zA-Z0-9-]{2,32})/gi;
const MAX_CACHE = 500;

interface InviteInfo {
    guildName: string;
    inviterId?: string;
    inviterName?: string;
    expiresAt?: string;
}

const inviteCache = new Map<string, InviteInfo | null>();
const inFlight = new Map<string, Promise<InviteInfo | null>>();

function parseInviteBody(d: any): InviteInfo | null {
    if (!d || typeof d.code !== "string") return null;
    return {
        guildName: typeof d.guild?.name === "string" ? d.guild.name : "Unknown Server",
        inviterId: typeof d.inviter?.id === "string" ? d.inviter.id : undefined,
        inviterName: d.inviter ? String(d.inviter.global_name || d.inviter.username || "") || undefined : undefined,
        expiresAt: typeof d.expires_at === "string" ? d.expires_at : undefined,
    };
}

function fetchInvite(code: string): Promise<InviteInfo | null> {
    const existing = inFlight.get(code);
    if (existing) return existing;

    const promise = RestAPI.get<any>({
        url: `/invites/${encodeURIComponent(code)}`,
        query: { with_counts: true, with_expiration: true },
    })
        .then(res => {
            const info = parseInviteBody(res.body);
            if (inviteCache.size >= MAX_CACHE) {
                const oldest = inviteCache.keys().next().value;
                if (oldest !== undefined) inviteCache.delete(oldest);
            }
            inviteCache.set(code, info);
            return info;
        })
        .catch(() => {
            inviteCache.set(code, null);
            return null;
        })
        .finally(() => {
            inFlight.delete(code);
        });

    inFlight.set(code, promise);
    return promise;
}

function extractCodes(content: string): string[] {
    if (!content.includes("discord.gg/") && !content.includes("/invite/")) return [];
    INVITE_RE.lastIndex = 0;
    const codes: string[] = [];
    const seen = new Set<string>();
    let m: RegExpExecArray | null;
    while ((m = INVITE_RE.exec(content)) !== null) {
        const code = m[1];
        if (!seen.has(code)) {
            seen.add(code);
            codes.push(code);
        }
    }
    return codes;
}

definePlugin({
    name: "BetterInvites",
    description: "See invites expiration date, view inviter profile and preview servers before joining by clicking the name",
    authors: [Devs.iamme, Devs.thororen],
    tags: ["Appearance", "Customisation", "Chat", "Servers"],

    async renderMessageAccessory({ message }) {
        const codes = extractCodes(String(message.content ?? ""));
        if (!codes.length) return null;
        const invites = await Promise.all(codes.map(code => inviteCache.has(code) ? inviteCache.get(code) : fetchInvite(code)));
        const nodes: Equicord.UiNode[] = [];
        for (const info of invites) {
            if (!info) continue;
            const children: Equicord.UiNode[] = [];
            if (info.inviterId) {
                const isSelf = UserStore.getCurrentUser()?.id === info.inviterId;
                children.push(
                    { type: "avatar", userId: info.inviterId, name: info.inviterName, size: 18 },
                    { type: "text", text: isSelf ? `You sent an invite to join ${info.guildName}` : `${info.inviterName} invited you to ${info.guildName}`, size: 14 },
                );
            }
            if (info.expiresAt) {
                children.push({ type: "markdown", text: `This invite will expire <t:${Math.round(new Date(info.expiresAt).getTime() / 1000)}:R>`, color: "muted" });
            }
            if (children.length) nodes.push({ type: "row", gap: 4, align: "center", wrap: true, children });
        }
        return nodes.length ? nodes : null;
    },

    stop() {
        inviteCache.clear();
        inFlight.clear();
    },
});
