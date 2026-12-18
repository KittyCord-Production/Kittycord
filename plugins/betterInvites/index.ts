import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const INVITE_RE = /https?:\/\/(?:(?:www\.)?discord\.gg|(?:(?:www|ptb|canary)\.)?discord(?:app)?\.com\/invite)\/([a-zA-Z0-9-]{2,32})/gi;
const MAX_CACHE = 500;

const STYLE_CSS = `
.vc-bi-inviter-avatar {
    margin: 0;
    height: 18px;
    width: 18px;
    position: static;
    flex-shrink: 0;
}
.vc-bi-header-inner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    margin: 0 0 5px;
    font-size: 14px;
}
.vc-bi-tooltip-icon {
    color: var(--text-muted);
    width: 18px;
    height: 18px;
    margin-top: 1.5px;
}
`;

interface InviteInfo {
    code: string;
    guildId?: string;
    guildName: string;
    discoverable: boolean;
    inviterId?: string;
    inviterName?: string;
    expiresAt?: string;
    memberCount?: number;
    onlineCount?: number;
}

const inviteCache = new Map<string, InviteInfo>();
const inFlight = new Map<string, Promise<InviteInfo | null>>();
const pendingMessages = new Map<string, Array<{ channelId: string; messageId: string; }>>();
const cleanups: (() => void)[] = [];

function parseInviteBody(d: any): InviteInfo | null {
    if (!d || typeof d.code !== "string") return null;
    const features: string[] = Array.isArray(d.guild?.features) ? d.guild.features : [];
    return {
        code: d.code,
        guildId: typeof d.guild?.id === "string" ? d.guild.id : undefined,
        guildName: typeof d.guild?.name === "string" ? d.guild.name : "Unknown Server",
        discoverable: features.includes("DISCOVERABLE"),
        inviterId: typeof d.inviter?.id === "string" ? d.inviter.id : undefined,
        inviterName: d.inviter ? String(d.inviter.global_name || d.inviter.username || "") || undefined : undefined,
        expiresAt: typeof d.expires_at === "string" ? d.expires_at : undefined,
        memberCount: typeof d.approximate_member_count === "number" ? d.approximate_member_count : undefined,
        onlineCount: typeof d.approximate_presence_count === "number" ? d.approximate_presence_count : undefined,
    };
}

function buildInviteEmbed(info: InviteInfo): Record<string, any> {
    const meId = UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()?.id) : undefined;
    const details: string[] = [];
    if (info.inviterName) {
        if (meId && info.inviterId === meId) {
            details.push(`You sent an invite to join **${info.guildName}**`);
        } else {
            details.push(`**${info.inviterName}** invited you to **${info.guildName}**`);
        }
    }
    if (info.expiresAt) {
        const unix = Math.round(Date.parse(info.expiresAt) / 1000);
        if (Number.isFinite(unix)) details.push(`This invite will expire <t:${unix}:R>`);
    } else {
        details.push("This invite will not expire");
    }
    if (info.memberCount !== undefined) {
        details.push(`${info.onlineCount ?? 0} online · ${info.memberCount} members`);
    }
    if (info.discoverable) {
        details.push("Discoverable (previewable)");
    }

    return {
        type: "rich",
        title: `Invite: ${info.guildName}`,
        description: details.join(" · "),
        url: `https://discord.gg/${info.code}`,
        color: 0x5865f2,
        footer: { text: `BetterInvites · ${info.code}` },
    };
}

function hasInviteEmbed(embeds: any[], code: string): boolean {
    const marker = `BetterInvites · ${code}`;
    return embeds.some(e => e?.footer?.text === marker);
}

function fetchInvite(code: string): Promise<InviteInfo | null> {
    const cached = inviteCache.get(code);
    if (cached) return Promise.resolve(cached);

    const existing = inFlight.get(code);
    if (existing) return existing;

    const promise = RestAPI.get<any>({
        url: `/invites/${encodeURIComponent(code)}`,
        query: { with_counts: true, with_expiration: true },
    })
        .then(res => {
            const info = parseInviteBody(res.body);
            if (!info) return null;
            if (inviteCache.size >= MAX_CACHE) {
                const oldest = inviteCache.keys().next().value;
                if (oldest !== undefined) inviteCache.delete(oldest);
            }
            inviteCache.set(code, info);

            const waiters = pendingMessages.get(code);
            if (waiters) {
                pendingMessages.delete(code);
                for (const { channelId, messageId } of waiters) {
                    const cachedMsg = MessageStore.getMessage(channelId, messageId);
                    if (!cachedMsg) continue;
                    const embeds = Array.isArray(cachedMsg.embeds) ? [...cachedMsg.embeds] : [];
                    if (hasInviteEmbed(embeds, info.code)) continue;
                    embeds.push(buildInviteEmbed(info));
                    updateMessage(channelId, messageId, { embeds });
                }
            }
            return info;
        })
        .catch(() => {
            pendingMessages.delete(code);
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

function enrichInviteMessage(msg: Record<string, any>): Record<string, any> | undefined {
    if (typeof msg?.content !== "string") return;
    const codes = extractCodes(msg.content);
    if (!codes.length) return;

    let changed = false;
    const embeds = Array.isArray(msg.embeds) ? msg.embeds : [];

    for (const code of codes) {
        const info = inviteCache.get(code);
        if (!info) {
            if (typeof msg.channel_id === "string" && typeof msg.id === "string") {
                const list = pendingMessages.get(code) ?? [];
                list.push({ channelId: msg.channel_id, messageId: msg.id });
                pendingMessages.set(code, list);
            }
            void fetchInvite(code);
            continue;
        }
        if (hasInviteEmbed(embeds, info.code)) continue;
        embeds.push(buildInviteEmbed(info));
        changed = true;
    }

    if (changed) {
        msg.embeds = embeds;
        return msg;
    }
}

definePlugin({
    name: "BetterInvites",
    description: "See invites expiration date, view inviter profile and preview servers before joining by clicking the name",
    authors: [Devs.iamme, Devs.thororen],
    tags: ["Appearance", "Customisation", "Chat", "Servers"],

    start() {
        cleanups.push(
            registerStyle("better-invites", STYLE_CSS),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        inviteCache.clear();
        inFlight.clear();
        pendingMessages.clear();
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            return enrichInviteMessage(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            return enrichInviteMessage(msg);
        },
    },
});
