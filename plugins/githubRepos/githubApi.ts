import { GitHubOrg, GitHubRepo, GitHubUserInfo } from "./types";

function sortReposByStars(repos: GitHubRepo[]): GitHubRepo[] {
    return [...repos].sort((a, b) => (b.stargazers_count ?? 0) - (a.stargazers_count ?? 0));
}

export async function fetchUserInfo(username: string): Promise<GitHubUserInfo | null> {
    try {
        const res = await fetch(`https://api.github.com/users/${encodeURIComponent(username)}`);
        if (!res.ok) return null;
        const userData = await res.json<{ login?: string; public_repos?: number; avatar_url?: string; }>();
        if (!userData?.login) return null;
        return {
            username: userData.login,
            totalRepos: userData.public_repos ?? 0,
            avatarUrl: userData.avatar_url ?? "",
        };
    } catch {
        return null;
    }
}

export async function fetchReposByUserId(githubId: string, perPage = 30): Promise<GitHubRepo[] | null> {
    if (!githubId) return null;
    try {
        const res = await fetch(`https://api.github.com/user/${encodeURIComponent(githubId)}/repos?sort=stars&direction=desc&per_page=${perPage}`);
        if (!res.ok) return null;
        const data = await res.json<GitHubRepo[]>();
        return Array.isArray(data) ? sortReposByStars(data) : null;
    } catch {
        return null;
    }
}

export async function fetchReposByUsername(username: string, perPage = 30): Promise<GitHubRepo[]> {
    const res = await fetch(`https://api.github.com/users/${encodeURIComponent(username)}/repos?sort=stars&direction=desc&per_page=${perPage}`);
    if (!res.ok) throw new Error(`Error fetching repos by username: ${res.status}`);
    const data = await res.json<GitHubRepo[]>();
    return Array.isArray(data) ? sortReposByStars(data) : [];
}

export async function fetchUserOrgs(username: string): Promise<GitHubOrg[]> {
    try {
        const res = await fetch(`https://api.github.com/users/${encodeURIComponent(username)}/orgs`);
        if (!res.ok) return [];
        const data = await res.json<GitHubOrg[]>();
        return Array.isArray(data) ? data : [];
    } catch {
        return [];
    }
}

export async function fetchOrgRepos(org: string, perPage = 30): Promise<GitHubRepo[]> {
    try {
        const res = await fetch(`https://api.github.com/orgs/${encodeURIComponent(org)}/repos?sort=stars&direction=desc&per_page=${perPage}`);
        if (!res.ok) return [];
        const data = await res.json<GitHubRepo[]>();
        return Array.isArray(data) ? sortReposByStars(data) : [];
    } catch {
        return [];
    }
}
