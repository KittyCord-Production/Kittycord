import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getLanguageColor } from "./colors";
import { fetchOrgRepos, fetchReposByUserId, fetchReposByUsername, fetchUserInfo, fetchUserOrgs } from "./githubApi";
import { GitHubConnection, RepoGroup, RepoSortMode } from "./types";
import { buildRepoGroups, getLanguageIconUrl, PERSONAL_GROUP_KEY, sortGroups } from "./utils";

interface LoadedProfile {
    username: string;
    totalRepos: number;
    groups: RepoGroup[];
    fetchedAt: number;
}

const CACHE_TTL_MS = 5 * 60_000;
const profileCache = new Map<string, LoadedProfile>();

let active = false;
const settings = definePluginSettings({
    showStars: {
        type: OptionType.BOOLEAN,
        description: "Show repository stars",
        default: true,
    },
    showLanguage: {
        type: OptionType.BOOLEAN,
        description: "Show repository language",
        default: true,
    },
});

async function loadProfileRepos(conn: GitHubConnection, cacheKey: string): Promise<LoadedProfile> {
    const cached = profileCache.get(cacheKey);
    if (cached && Date.now() - cached.fetchedAt < CACHE_TTL_MS) {
        return cached;
    }

    const userInfo = await fetchUserInfo(conn.name);
    const canonicalName = userInfo?.username || conn.name;
    // Match upstream: try numeric GitHub user ID first, then fall back to username
    let personalRepos = conn.id ? await fetchReposByUserId(conn.id, 30) : null;
    if (!personalRepos) personalRepos = await fetchReposByUsername(canonicalName, 30);

    const orgs = await fetchUserOrgs(canonicalName);
    const orgReposEntries = await Promise.all(
        orgs.map(async org => [org.login, await fetchOrgRepos(org.login, 30)] as const),
    );
    const orgRepos = Object.fromEntries(orgReposEntries);
    const groups = buildRepoGroups(canonicalName, personalRepos ?? [], orgs, orgRepos, userInfo?.avatarUrl);

    const loaded: LoadedProfile = {
        username: canonicalName,
        totalRepos: userInfo?.totalRepos ?? personalRepos.length,
        groups,
        fetchedAt: Date.now(),
    };
    if (active) profileCache.set(cacheKey, loaded);
    return loaded;
}

function openUserReposModal(loaded: LoadedProfile) {
    try {
        let activeKey = PERSONAL_GROUP_KEY;
        let sortMode: RepoSortMode = "count";
        const buildBody = (): Equicord.UiNode => {
            const sorted = sortGroups(loaded.groups, sortMode);
            const activeGroup = sorted.find(g => g.key === activeKey) ?? sorted[0];
            const canSort = sorted.length > 2;
            if (!activeGroup) return { type: "text", text: "No public repositories.", color: "muted" };
            const children: Equicord.UiNode[] = [];
            if (sorted.length > 1 || canSort) {
                children.push({
                    type: "row",
                    gap: 8,
                    align: "center",
                    justify: "between",
                    children: [
                        {
                            type: "row",
                            gap: 4,
                            wrap: true,
                            flexGrow: 1,
                            children: sorted.map((group): Equicord.UiNode => ({
                                type: "row",
                                gap: 4,
                                align: "center",
                                paddingX: 8,
                                paddingY: 4,
                                radius: 6,
                                active: group.key === activeGroup.key,
                                action: `group:${group.key}`,
                                children: [
                                    ...(group.avatarUrl ? [{ type: "image", src: group.avatarUrl, size: 16, radius: 8 } as Equicord.UiNode] : []),
                                    { type: "text", text: group.label, size: 13, weight: 500 },
                                    { type: "text", text: String(group.repos.length), size: 12, color: "muted" },
                                ],
                            })),
                        },
                        ...(canSort ? [{
                            type: "button",
                            id: "sort",
                            label: sortMode === "count" ? "Most repos" : "A-Z",
                            tooltip: sortMode === "count" ? "Sorted by repo count. Click to sort A-Z" : "Sorted A-Z. Click to sort by repo count",
                            icon: "icons/ArrowsUpDown.svg",
                            size: "small",
                            action: "sort",
                        } as Equicord.UiNode] : []),
                    ],
                });
            }
            children.push({
                type: "scroll",
                id: "github-repos-list",
                height: 420,
                gap: 8,
                children: activeGroup.repos.map((repo): Equicord.UiNode => {
                    const langColor = getLanguageColor(repo.language);
                    const meta: Equicord.UiNode[] = [];
                    if (settings.store.showLanguage && repo.language) {
                        meta.push({ type: "dot", color: langColor, size: 8 }, { type: "text", text: repo.language, size: 12, color: "muted" });
                    }
                    if (settings.store.showStars) {
                        meta.push({ type: "icon", icon: "icons/Star.svg", size: 12, color: "muted" }, { type: "text", text: (repo.stargazers_count ?? 0).toLocaleString(), size: 12, color: "muted" });
                    }
                    return {
                        type: "row",
                        gap: 12,
                        align: "center",
                        padding: 10,
                        radius: 8,
                        background: "surface",
                        border: true,
                        action: `open:${repo.html_url}`,
                        children: [
                            {
                                type: "row",
                                width: 48,
                                height: 48,
                                radius: 8,
                                background: `${langColor}2b`,
                                align: "center",
                                justify: "center",
                                children: [{ type: "image", src: getLanguageIconUrl(repo.language), size: 28, radius: 0 }],
                            },
                            {
                                type: "stack",
                                gap: 4,
                                flexGrow: 1,
                                children: [
                                    { type: "text", text: repo.name, size: 14, weight: 600 },
                                    ...(repo.description ? [{ type: "text", text: repo.description, size: 13, color: "muted" } as Equicord.UiNode] : []),
                                    ...(meta.length ? [{ type: "row", gap: 4, align: "center", children: meta } as Equicord.UiNode] : []),
                                ],
                            },
                            { type: "icon", icon: "icons/LinkExternalSmall.svg", size: 16, color: "muted" },
                        ],
                    };
                }),
            });
            return { type: "stack", gap: 12, children };
        };
        const modal = openModal({
            title: `${loaded.username}'s GitHub Repositories`,
            size: "lg",
            body: buildBody(),
            footer: [
                { label: "View on GitHub", variant: "secondary", action: "github" },
                { label: "Close", variant: "secondary", action: "close" },
            ],
            onAction(action) {
                if (action === "github") {
                    openExternal?.(`https://github.com/${encodeURIComponent(loaded.username)}?tab=repositories`);
                } else if (action === "close") {
                    modal.close();
                } else if (action === "sort") {
                    sortMode = sortMode === "count" ? "alpha" : "count";
                    modal.update({ body: buildBody() });
                } else if (action.startsWith("group:")) {
                    activeKey = action.slice(6);
                    modal.update({ body: buildBody() });
                } else if (action.startsWith("open:")) {
                    openExternal?.(action.slice(5));
                }
            },
        });
    } catch {
        if (active) showToast?.("Could not load the public GitHub repositories.", "danger");
    }
}

definePlugin({
    name: "GitHubRepos",
    description: "Displays a user's public GitHub repositories in their profile",
    tags: ["Appearance"],
    authors: [EquicordDevs.talhakf, EquicordDevs.Panniku, EquicordDevs.benjii],
    settings,

    renderProfileCollection: {
        priority: 1,
        async render({ user }) {
            const profile = equicord.stores.profile(user.id);
            const connection = profile?.connected_accounts?.find((account: GitHubConnection & { type: string }) => account.type === "github");
            if (!connection?.name) return null;
            const key = `${connection.id ?? ""}:${connection.name.toLowerCase()}`;
            const loaded = await loadProfileRepos(connection, key);
            const personal = loaded.groups.find(group => group.key === PERSONAL_GROUP_KEY);
            if (!active || !personal) return null;
            return {
                type: "profile_collection",
                label: "GitHub Repositories",
                action: key,
                count: Math.max(loaded.totalRepos, personal.repos.length),
                previews: personal.repos.slice(0, 3).map(({ language }) => ({
                    text: language === "Markdown" ? "M↓" : language?.match(/[A-Z]/g)?.join("").slice(0, 2) || language?.slice(0, 2) || "<>",
                    background: getLanguageColor(language),
                })),
            };
        },
    },

    gateway: {
        "equicord:extension-click"({ slot, owner, action }: Equicord.UiClickEvent) {
            if (slot !== "profile_collection" || owner !== "GitHubRepos" || !action) return;
            const loaded = profileCache.get(action);
            if (loaded) openUserReposModal(loaded);
        },
    },

    start() {
        active = true;
    },

    stop() {
        active = false;
        profileCache.clear();
    },
});
