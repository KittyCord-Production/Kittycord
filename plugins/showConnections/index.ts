import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const Spacing = {
    COMPACT: 0,
    COZY: 1,
    ROOMY: 2,
} as const;

const PlatformArt: Record<string, [dark: string, light?: string]> = {
    "amazon-music": ["amazon_music"],
    battlenet: ["account_sync_battlenet_light_and_dark"],
    bluesky: ["account_sync_bluesky_light_and_dark"],
    bungie: ["bungie_dark", "bungie_light"],
    crunchyroll: ["account_sync_crunchyroll_light_and_dark"],
    domain: ["domain_dark", "domain_light"],
    ebay: ["account_sync_ebay_light_and_dark"],
    epicgames: ["account_sync_epic_dark_and_white", "account_sync_epic_light"],
    facebook: ["account_sync_facebook_light_and_dark"],
    github: ["account_sync_github_white", "account_sync_github_light"],
    instagram: ["account_sync_instagram_light_and_dark"],
    leagueoflegends: ["account_sync_league_of_legends_light_and_dark"],
    letterboxd: ["account_sync_letterboxd_dark", "account_sync_letterboxd_light"],
    mastodon: ["account_sync_mastodon_light_and_dark"],
    meta_quest_or_horizon: ["meta_quest", "meta_quest_light"],
    paypal: ["account_sync_paypal_light_and_dark"],
    playstation: ["account_sync_playstation_white", "account_sync_playstation_light"],
    "playstation-stg": ["account_sync_playstation_white", "account_sync_playstation_light"],
    reddit: ["account_sync_reddit_light_and_dark"],
    riotgames: ["account_sync_riot_light_and_dark"],
    roblox: ["roblox_dark", "roblox_light"],
    samsung: ["account_sync_samsung_light_and_dark"],
    skype: ["account_sync_skype_light_and_dark"],
    spotify: ["account_sync_spotify_light_and_dark"],
    steam: ["account_sync_steam_white", "account_sync_steam_light"],
    tiktok: ["account_sync_tiktok_dark", "account_sync_tiktok_light"],
    twitch: ["account_sync_twitch_light_and_dark"],
    twitter: ["account_sync_x_dark", "account_sync_x_light"],
    xbox: ["account_sync_xbox_white", "account_sync_xbox_light"],
    youtube: ["account_sync_youtube_light_and_dark"],
};

const githubOrgsCache = new Map<string, string[]>();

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
        case "domain": return /^[\w.-]+$/.test(account.name) ? `https://${account.name}` : null;
        default: return null;
    }
}

function platformIcon(type: string, light?: boolean) {
    const art = PlatformArt[type]?.map(name => `platforms/img_${name}.svg`);
    const image = type === "soundcloud" ? "equicord/songlink/soundcloud.png" : light && art?.[1] || art?.[0];
    return { label: type, image, imageLight: light === undefined ? art?.[1] : undefined, imageSize: settings.store.iconSize };
}

async function fetchGithubOrgs(username: string): Promise<string[]> {
    const key = username.toLowerCase();
    const cached = githubOrgsCache.get(key);
    if (cached) return cached;
    githubOrgsCache.set(key, []);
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

const settings = definePluginSettings({
    iconSize: {
        type: OptionType.NUMBER,
        description: "Icon size (px)",
        default: 32,
        min: 1,
    },
    iconSpacing: {
        type: OptionType.SELECT,
        description: "Icon margin",
        default: Spacing.COZY,
        options: [
            { label: "Compact", value: Spacing.COMPACT },
            { label: "Cozy", value: Spacing.COZY },
            { label: "Roomy", value: Spacing.ROOMY },
        ],
    },
    showGithubOrgs: {
        type: OptionType.BOOLEAN,
        description: "Show GitHub organizations the user is a member of",
        default: true,
    },
    showOnModal: {
        type: OptionType.BOOLEAN,
        description: "Show connected accounts in the full-size profile modal",
        default: true,
    },
});

definePlugin({
    name: "ShowConnections",
    description: "Show connected accounts in user popouts and the DM sidebar",
    tags: ["Friends", "Appearance"],
    authors: [Devs.TheKodeToad],
    isVencord: true,
    settings,

    renderProfileSection: {
        async render({ userId }) {
            const profile = equicord.stores.profile(userId);
            const accounts = profile?.connected_accounts;
            if (!Array.isArray(accounts) || !accounts.length) return null;
            const primary = (profile?.guild_member_profile?.theme_colors ?? profile?.user_profile?.theme_colors)?.[0];
            const light = typeof primary === "number"
                ? 0.299 * (primary >> 16 & 255) + 0.587 * (primary >> 8 & 255) + 0.114 * (primary & 255) >= 127.5
                : undefined;
            const children: Equicord.UiNode[] = [];
            for (const account of accounts) {
                if (!account?.name || !account.type) continue;
                const url = getPlatformUrl(account);
                children.push({
                    type: "button", id: "connection-" + children.length,
                    ...platformIcon(account.type, light),
                    tooltip: account.name + (account.verified ? " ✓" : ""),
                    action: url ?? "copy:" + account.name,
                    variant: "secondary",
                });
                if (account.type === "github" && settings.store.showGithubOrgs) {
                    for (const org of await fetchGithubOrgs(account.name)) {
                        children.push({
                            type: "button", id: "connection-" + children.length,
                            ...platformIcon("github", light), tooltip: org,
                            action: "https://github.com/" + encodeURIComponent(org),
                        });
                    }
                }
            }
            if (!children.length) return null;
            return { type: "row", wrap: true, gap: 4 + settings.store.iconSpacing * 2, children };
        },
    },

    gateway: {
        "equicord:extension-click"({ slot, owner, action }: Equicord.UiClickEvent) {
            if (slot !== "profile_section" || owner !== "ShowConnections" || !action) return;
            if (action.startsWith("https://")) openExternal?.(action);
            else if (action.startsWith("copy:") && copyToClipboard) {
                copyToClipboard(action.slice(5));
                showToast?.("Copied to clipboard!", "success");
            }
        },
    },

    stop() {
        githubOrgsCache.clear();
    },
});
