import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const FORUM_TYPES = new Set([15, 16]);
const INTERVAL = 1_000;
const FALLBACK_RETRY = 60_000;
const MAX_RETRIES = 2;
const MAX_NAMES = 10;

type Thread = ReturnType<typeof ChannelStore.getJoinedThreads>[number];

const sleep = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));
const posts = (count: number) => count === 1 ? "1 post" : `${count} posts`;

function listNames(threads: Thread[]): string {
    const names = threads.slice(0, MAX_NAMES).map(thread => thread.name).join(", ");
    return threads.length > MAX_NAMES ? `${names} and ${threads.length - MAX_NAMES} more` : names;
}

let activeRun: symbol | undefined;

const settings = definePluginSettings({
    confirm: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Ask before unfollowing",
    },
});

async function unfollowAll(threads: Thread[]): Promise<void> {
    if (activeRun) {
        showToast?.("Still unfollowing posts. Try again when that is done.");
        return;
    }
    const run = activeRun = Symbol();
    const userId = UserStore.getCurrentUser()?.id;
    let failed = 0;
    showToast?.(`Unfollowing ${posts(threads.length)}.`);
    try {
        for (const [index, { id }] of threads.entries()) {
            if (index) await sleep(INTERVAL);
            for (let attempt = 0; ; attempt++) {
                if (activeRun !== run || UserStore.getCurrentUser()?.id !== userId) return;
                try {
                    await RestAPI.del({ url: `/channels/${id}/thread-members/@me` });
                    break;
                } catch (error) {
                    const { status, body } = error as { status?: number; body?: { retry_after?: number; }; };
                    if (status !== 429) {
                        log.warn(`UnfollowForumPosts: a post could not be unfollowed (${status ?? "request error"}).`);
                        failed++;
                        break;
                    }
                    if (attempt >= MAX_RETRIES) {
                        showToast?.(`Discord is rate limiting you. ${posts(threads.length - index)} left to unfollow, try again later.`, "warning");
                        return;
                    }
                    const seconds = Number(body?.retry_after);
                    await sleep(seconds > 0 ? Math.ceil(seconds * 1000) : FALLBACK_RETRY);
                }
            }
        }
        if (failed) showToast?.(`Unfollowed ${posts(threads.length - failed)}, ${failed} failed.`, "warning");
        else showToast?.(`Unfollowed ${posts(threads.length)}.`, "success");
    } finally {
        if (activeRun === run) activeRun = undefined;
    }
}

const patchChannelContextMenu: NavContextMenuPatchCallback = (children, { channelId }) => {
    if (!channelId || !FORUM_TYPES.has(ChannelStore.getChannel(channelId)?.type)) return;
    if (!ChannelStore.getJoinedThreads(channelId).length) return;
    const group = findGroupChildrenByChildId("mark-channel-read", children) ?? children;
    group.push({
        id: "vc-unfollow-forum-posts",
        label: "Unfollow All Posts",
        onClick: () => {
            const threads = ChannelStore.getJoinedThreads(channelId);
            if (!settings.store.confirm) return unfollowAll(threads);
            const { native } = confirmAction({
                title: `Unfollow ${posts(threads.length)}?`,
                body: listNames(threads),
                confirmText: "Unfollow",
                onConfirm: () => unfollowAll(threads),
            });
            if (!native) showToast?.("Could not open the confirmation. You can turn it off in the plugin settings.", "warning");
        },
    });
};

definePlugin({
    name: "UnfollowForumPosts",
    description: "Unfollow all posts you follow in a forum at once from its right click menu.",
    authors: [Devs.Kittycord],
    tags: ["Servers", "Shortcuts", "Utility"],
    settings,

    contextMenus: {
        "channel-context": patchChannelContextMenu,
    },

    stop() {
        activeRun = undefined;
    },
});
