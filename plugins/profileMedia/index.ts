import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const CDN = "https://cdn.discordapp.com";
const VIEW_AVATAR_ID = "profile-media-view-avatar";
const COPY_AVATAR_ID = "profile-media-copy-avatar";
const VIEW_BANNER_ID = "profile-media-view-banner";
const COPY_BANNER_ID = "profile-media-copy-banner";

type Profile = {
    avatar: string | null;
    banner: string | null;
    loaded: boolean;
};

let profiles = new Map<string, Profile>();
let removers: (() => void)[] = [];

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function findString(value: unknown, key: string): string | undefined {
    if (Array.isArray(value)) {
        for (const item of value) {
            const found = findString(item, key);
            if (found !== undefined) return found;
        }
        return undefined;
    }
    if (!isRecord(value)) return undefined;
    const field = value[key];
    if (typeof field === "string") return field;
    for (const item of Object.values(value)) {
        const found = findString(item, key);
        if (found !== undefined) return found;
    }
    return undefined;
}

function extension(hash: string): string {
    return hash.startsWith("a_") ? "gif" : "png";
}

function avatarUrl(user: string, hash: string | null): string {
    if (hash !== null) return `${CDN}/avatars/${user}/${hash}.${extension(hash)}?size=4096`;
    const index = (BigInt(user) >> 22n) % 6n;
    return `${CDN}/embed/avatars/${index}.png`;
}

function bannerUrl(user: string, hash: string): string {
    return `${CDN}/banners/${user}/${hash}.${extension(hash)}?size=4096`;
}

function cached(user: string): Profile {
    return profiles.get(user) ?? { avatar: null, banner: null, loaded: false };
}

function remember(user: string, profile: Profile): void {
    const entry = profiles.get(user) ?? { avatar: null, banner: null, loaded: false };
    if (profile.avatar !== null) entry.avatar = profile.avatar;
    if (profile.banner !== null) entry.banner = profile.banner;
    entry.loaded = true;
    profiles.set(user, entry);
}

function fromStore(user: string): boolean {
    const known = UserStore.getUser(user);
    if (!known) return false;
    const hasBanner = known.banner !== undefined;
    remember(user, {
        avatar: typeof known.avatar === "string" && known.avatar ? known.avatar : null,
        banner: typeof known.banner === "string" && known.banner ? known.banner : null,
        loaded: hasBanner,
    });
    return hasBanner;
}

async function fetchJson(path: string): Promise<unknown> {
    try {
        const { body } = await RestAPI.get({ url: path });
        return body;
    } catch {
        return undefined;
    }
}

async function loadProfile(user: string): Promise<void> {
    if (fromStore(user)) return;
    const profile = await fetchJson(`/users/${user}/profile`);
    if (profile !== undefined) {
        remember(user, {
            avatar: findString(profile, "avatar") ?? null,
            banner: findString(profile, "banner") ?? null,
            loaded: true,
        });
        return;
    }
    const plain = await fetchJson(`/users/${user}`);
    if (plain !== undefined) {
        remember(user, {
            avatar: findString(plain, "avatar") ?? null,
            banner: null,
            loaded: true,
        });
    }
}

async function ensure(user: string): Promise<void> {
    if (!cached(user).loaded) await loadProfile(user);
}

async function avatarFor(user: string): Promise<string> {
    await ensure(user);
    return avatarUrl(user, cached(user).avatar);
}

async function bannerFor(user: string): Promise<string | undefined> {
    await ensure(user);
    const hash = cached(user).banner;
    return hash ? bannerUrl(user, hash) : undefined;
}

function hasBanner(user: string): boolean {
    return cached(user).banner !== null;
}

function openImage(url: string): void {
    if (openExternal) {
        openExternal(url);
        return;
    }
    copyToClipboard?.(url);
    showToast?.("Copied.");
}

async function viewAvatar(user: string): Promise<void> {
    openImage(await avatarFor(user));
}

async function copyAvatar(user: string): Promise<void> {
    copyToClipboard?.(await avatarFor(user));
    showToast?.("Copied.");
}

async function viewBanner(user: string): Promise<void> {
    const url = await bannerFor(user);
    if (url) openImage(url);
    else showToast?.("No banner.");
}

async function copyBanner(user: string): Promise<void> {
    const url = await bannerFor(user);
    if (url) {
        copyToClipboard?.(url);
        showToast?.("Copied.");
    } else {
        showToast?.("No banner.");
    }
}

definePlugin({
    name: "ProfileMedia",
    description: "View and copy full resolution avatars and banners from the user right-click menu.",
    tags: ["Media", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,

    start() {
        profiles = new Map();
        removers = [
            addContextMenuItem("user-context", {
                id: VIEW_AVATAR_ID,
                label: "View Avatar",
                requires: "user",
                onClick(event) {
                    if (event.userId) void viewAvatar(event.userId);
                },
            }),
            addContextMenuItem("user-context", {
                id: COPY_AVATAR_ID,
                label: "Copy Avatar Link",
                requires: "user",
                onClick(event) {
                    if (event.userId) void copyAvatar(event.userId);
                },
            }),
            addContextMenuItem("user-context", {
                id: VIEW_BANNER_ID,
                label: "View Banner",
                requires: "user",
                render: ({ userId }) => userId && hasBanner(userId) ? {} : null,
                onClick(event) {
                    if (event.userId) void viewBanner(event.userId);
                },
            }),
            addContextMenuItem("user-context", {
                id: COPY_BANNER_ID,
                label: "Copy Banner Link",
                requires: "user",
                render: ({ userId }) => userId && hasBanner(userId) ? {} : null,
                onClick(event) {
                    if (event.userId) void copyBanner(event.userId);
                },
            }),
        ];
    },

    stop() {
        for (const remove of removers) remove();
        removers = [];
        profiles = new Map();
    },
});
