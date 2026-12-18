import { addProfileSection, updateProfileSection } from "@api/ProfileSections";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getLanguageColor } from "./colors";
import { fetchOrgRepos, fetchReposByUserId, fetchReposByUsername, fetchUserInfo, fetchUserOrgs } from "./githubApi";
import { GitHubConnection, GitHubRepo, RepoGroup, RepoSortMode } from "./types";
import { buildRepoGroups, PERSONAL_GROUP_KEY, sortGroups } from "./utils";

interface LoadedProfile {
    username: string;
    totalRepos: number;
    groups: RepoGroup[];
    fetchedAt: number;
}

const CACHE_TTL_MS = 5 * 60_000;
const profileCache = new Map<string, LoadedProfile>();

let active = false;
const cleanups: (() => void)[] = [];

function syncSectionMeta() {
    if (!active) return;
    updateProfileSection("github-repos", {
        showStars: settings.store.showStars,
        showLanguage: settings.store.showLanguage,
    });
}

const settings = definePluginSettings({
    showStars: {
        type: OptionType.BOOLEAN,
        description: "Show repository stars",
        default: true,
        onChange: syncSectionMeta,
    },
    showLanguage: {
        type: OptionType.BOOLEAN,
        description: "Show repository language",
        default: true,
        onChange: syncSectionMeta,
    },
});

function formatRepoLines(repos: GitHubRepo[], includeUrl = false): string[] {
    return repos.map(r => {
        const stars = settings.store.showStars ? ` ★${(r.stargazers_count ?? 0).toLocaleString()}` : "";
        const lang = settings.store.showLanguage && r.language ? ` [${r.language} ${getLanguageColor(r.language)}]` : "";
        const fork = r.fork ? " (fork)" : "";
        const desc = r.description ? ` — ${r.description}` : "";
        const url = includeUrl && r.html_url ? `\n  ${r.html_url}` : "";
        return `• ${r.name}${fork}${lang}${stars}${desc}${url}`;
    });
}

async function resolveGithubConnection(userId: string, guildId?: string): Promise<GitHubConnection | undefined> {
    if (!userId) return;
    const response = await RestAPI.get<{ connected_accounts?: { type: string; id?: string; name: string; }[]; }>({
        url: `/users/${userId}/profile`,
        query: guildId ? { guild_id: guildId } : undefined,
    });
    const acc = response.body?.connected_accounts?.find(account => account.type === "github");
    if (!acc?.name) return;
    return { id: acc.id, name: acc.name };
}

async function loadProfileRepos(conn: GitHubConnection): Promise<LoadedProfile> {
    const cacheKey = `${conn.id ?? ""}:${conn.name.toLowerCase()}`;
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
    profileCache.set(cacheKey, loaded);
    return loaded;
}

function formatProfileSummary(loaded: LoadedProfile, sortMode: RepoSortMode = "count"): string {
    const sorted = sortGroups(loaded.groups, sortMode);
    if (!sorted.length) return "No public repositories.";

    const sections: string[] = [];
    for (const group of sorted) {
        if (group.key === PERSONAL_GROUP_KEY) {
            sections.push(`${group.label} (${group.repos.length} shown):`, ...formatRepoLines(group.repos.slice(0, 10)));
        } else {
            sections.push(`\nOrg · ${group.label} (${group.repos.length} repos):`, ...formatRepoLines(group.repos.slice(0, 5)));
        }
    }
    return sections.join("\n");
}

async function openUserReposModal(userId: string, guildId?: string) {
    try {
        const conn = await resolveGithubConnection(userId, guildId);
        if (!active) return;
        if (!conn) {
            showToast?.("This profile has no public GitHub connection.", "info");
            return;
        }
        const loaded = await loadProfileRepos(conn);
        if (!active) return;
        syncSectionMeta();
        confirmAction({
            title: `${loaded.username}'s GitHub Repositories (${loaded.totalRepos})`,
            body: formatProfileSummary(loaded, "count"),
            confirmText: "View on GitHub",
            onConfirm() {
                openExternal?.(`https://github.com/${encodeURIComponent(loaded.username)}?tab=repositories`);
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

    start() {
        active = true;
        cleanups.push(
            addProfileSection("github-repos", {
                icon: "icons/AngleBrackets.svg",
                label: "GitHub Repositories",
                tooltip: "View public GitHub repositories",
                showStars: settings.store.showStars,
                showLanguage: settings.store.showLanguage,
                onClick(event) {
                    const userId = event.userId || UserStore.getCurrentUser()?.id || "";
                    void openUserReposModal(userId, event.guildId);
                },
            }),
        );
    },

    stop() {
        active = false;
        while (cleanups.length) cleanups.pop()?.();
        profileCache.clear();
    },
});
