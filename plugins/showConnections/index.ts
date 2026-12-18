import { addProfileSection, updateProfileSection } from "@api/ProfileSections";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const Spacing = {
    COMPACT: 0,
    COZY: 1,
    ROOMY: 2,
} as const;

let running = false;
let removeSection: (() => void) | null = null;
const githubOrgsCache = new Map<string, string[]>();

function getEffectiveIconSize(override?: number): number {
    return Math.max(1, Number(override ?? settings.store.iconSize) || 32);
}

function syncSection(override?: {
    iconSize?: number;
    iconSpacing?: number;
    showGithubOrgs?: boolean;
    showOnModal?: boolean;
}): void {
    if (!removeSection) return;
    updateProfileSection("show-connections", {
        iconSize: getEffectiveIconSize(override?.iconSize),
        iconSpacing: override?.iconSpacing ?? settings.store.iconSpacing,
        showGithubOrgs: override?.showGithubOrgs ?? settings.store.showGithubOrgs,
        showOnModal: override?.showOnModal ?? settings.store.showOnModal,
    });
}

function getPlatformUrl(account: Record<string, any>): string | null {
    const type = String(account?.type ?? "").toLowerCase();
    const id = encodeURIComponent(String(account?.id ?? ""));
    const name = encodeURIComponent(String(account?.name ?? ""));
    switch (type) {
        case "github": return name ? `https://github.com/${name}` : null;
        case "twitter":
        case "x": return name ? `https://x.com/${name}` : null;
        case "twitch": return name ? `https://www.twitch.tv/${name}` : null;
        case "youtube": return id ? `https://www.youtube.com/channel/${id}` : null;
        case "steam": return id ? `https://steamcommunity.com/profiles/${id}` : null;
        case "reddit": return name ? `https://www.reddit.com/u/${name}` : null;
        case "spotify": return id ? `https://open.spotify.com/user/${id}` : null;
        case "tiktok": return name ? `https://www.tiktok.com/@${name}` : null;
        case "bluesky": return name ? `https://bsky.app/profile/${name}` : null;
        case "instagram": return name ? `https://www.instagram.com/${name}` : null;
        case "facebook": return id ? `https://www.facebook.com/${id}` : null;
        case "ebay": return name ? `https://www.ebay.com/usr/${name}` : null;
        case "soundcloud": return name ? `https://soundcloud.com/${name}` : null;
        case "roblox": return id ? `https://www.roblox.com/users/${id}/profile` : null;
        case "xbox": return name ? `https://www.xbox.com/en-US/play/user/${name}` : null;
        case "domain": return account?.name ? `https://${String(account.name)}` : null;
        default: return null;
    }
}

async function fetchGithubOrgs(username: string): Promise<string[]> {
    const key = username.toLowerCase();
    const cached = githubOrgsCache.get(key);
    if (cached) return cached;
    try {
        const response = await fetch(`https://api.github.com/users/${encodeURIComponent(username)}/orgs`);
        if (!response.ok) return [];
        const orgs = await response.json<{ login?: string; }[]>();
        const list = Array.isArray(orgs) ? orgs.map(org => String(org?.login ?? "")).filter(Boolean) : [];
        githubOrgsCache.set(key, list);
        return list;
    } catch {
        return [];
    }
}

async function formatConnections(list: any[]): Promise<string[]> {
    const lines: string[] = [];
    for (const account of list) {
        const url = getPlatformUrl(account);
        const verified = account?.verified ? " ✓" : "";
        lines.push(`${account.type} · ${account.name}${verified}${url ? ` (${url})` : ""}`);
        if (settings.store.showGithubOrgs && account?.type === "github" && account?.name) {
            const orgs = await fetchGithubOrgs(String(account.name));
            if (orgs.length) {
                lines.push(`  GitHub orgs: ${orgs.join(", ")}`);
            }
        }
    }
    return lines;
}

const settings = definePluginSettings({
    iconSize: {
        type: OptionType.NUMBER,
        description: "Icon size (px)",
        default: 32,
        onChange(val: number) {
            syncSection({ iconSize: val });
        },
        min: 1,
    },
    iconSpacing: {
        type: OptionType.SELECT,
        description: "Icon margin",
        default: Spacing.COZY,
        onChange(val: number) {
            syncSection({ iconSpacing: val });
        },
        options: [
            { label: "Compact", value: Spacing.COMPACT },
            { label: "Cozy", value: Spacing.COZY, default: true },
            { label: "Roomy", value: Spacing.ROOMY },
        ],
    },
    showGithubOrgs: {
        type: OptionType.BOOLEAN,
        description: "Show GitHub organizations the user is a member of",
        default: true,
        onChange(val: boolean) {
            syncSection({ showGithubOrgs: val });
        },
    },
    showOnModal: {
        type: OptionType.BOOLEAN,
        description: "Show connected accounts in the full-size profile modal",
        default: true,
        onChange(val: boolean) {
            syncSection({ showOnModal: val });
        },
    },
});

definePlugin({
    name: "ShowConnections",
    description: "Show connected accounts in user popouts and the DM sidebar",
    tags: ["Friends", "Appearance"],
    authors: [Devs.TheKodeToad],
    isVencord: true,
    settings,

    start() {
        running = true;
        removeSection = addProfileSection("show-connections", {
            icon: "icons/Link.svg",
            label: "Connected Accounts",
            tooltip: "Show connected accounts",
            iconSize: getEffectiveIconSize(),
            iconSpacing: settings.store.iconSpacing,
            showGithubOrgs: settings.store.showGithubOrgs,
            showOnModal: settings.store.showOnModal,
            onClick(event) {
                const msg = event.channelId && event.messageId
                    ? MessageStore.getMessage(event.channelId, event.messageId)
                    : undefined;
                const userId = event.userId || msg?.author?.id || UserStore.getCurrentUser()?.id || "";
                if (!userId) {
                    showToast?.("ShowConnections: no user selected.", "warning");
                    return;
                }
                const user = UserStore.getUser(userId);
                const displayName = user?.global_name || user?.username || userId;
                void RestAPI.get<any>({
                    url: `/users/${userId}/profile`,
                    query: event.guildId ? { guild_id: event.guildId } : undefined,
                })
                    .then(async res => {
                        if (!running) return;
                        const list: any[] = Array.isArray(res.body?.connected_accounts) ? res.body.connected_accounts : [];
                        if (!list.length) {
                            showToast?.(`No public connections for ${displayName}.`, "info");
                            return;
                        }
                        const lines = await formatConnections(list);
                        if (!running) return;
                        confirmAction({
                            title: `Connected Accounts — ${displayName}`,
                            body: lines.join("\n"),
                            confirmText: "Copy List",
                            onConfirm() {
                                copyToClipboard?.(lines.join("\n"));
                                showToast?.(`Copied ${list.length} connection(s) for ${displayName}.`, "success");
                            },
                        });
                    })
                    .catch(() => {
                        if (!running) return;
                        showToast?.(`ShowConnections: could not fetch profile for ${displayName}.`, "danger");
                    });
            },
        });
    },

    stop() {
        running = false;
        removeSection?.();
        removeSection = null;
        githubOrgsCache.clear();
    },
});
