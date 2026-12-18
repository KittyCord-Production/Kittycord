export interface GitHubRepo {
    id: number;
    name: string;
    html_url: string;
    description: string | null;
    stargazers_count: number;
    language: string | null;
    fork: boolean;
    owner?: {
        login: string;
        type: string;
    };
}

export interface GitHubOrg {
    login: string;
    avatar_url: string;
}

export interface RepoGroup {
    key: string;
    label: string;
    avatarUrl?: string;
    repos: GitHubRepo[];
}

export type RepoSortMode = "count" | "alpha";

export interface GitHubUserInfo {
    username: string;
    totalRepos: number;
    avatarUrl: string;
}

export interface GitHubConnection {
    id?: string;
    name: string;
}
