import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { RelationshipStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_CSS = `
[class*="usersList"] [class*="text"] {
    user-select: text !important;
}

.vc-bbu-search,
.vc-bbu-search * {
    border-radius: 0 !important;
}
`;

let query = "";
let page = 0;
const pageSize = 10;
let removeStyle: (() => void) | null = null;

function findBlocked(search: string) {
    const needle = search.trim().toLowerCase();
    return RelationshipStore.getBlocked().flatMap(rel => {
        const id = String(rel?.id ?? rel?.user_id ?? rel?.user?.id ?? "");
        if (!id) return [];
        const user = UserStore.getUser(id) ?? rel.user;
        const username = user?.username ?? "";
        const display = user?.global_name ?? user?.globalName ?? "";
        const matches = !needle
            || id.toLowerCase().includes(needle)
            || username.toLowerCase().includes(needle)
            || display.toLowerCase().includes(needle);
        return matches
            ? [{ id, name: display && username && display !== username ? `${display} (@${username})` : display || username || id }]
            : [];
    }).sort((a, b) => a.name.localeCompare(b.name));
}

const settings = definePluginSettings({
    blockedUsers: {
        type: OptionType.COMPONENT,
        description: "Search blocked accounts by display name, username, or ID.",
        render(): Equicord.UiNode {
            const all = findBlocked(query);
            page = Math.min(page, Math.max(0, Math.ceil(all.length / pageSize) - 1));
            const first = page * pageSize;
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "input", id: "blocked-users-search", value: query, placeholder: "Search users...", action: "search" },
                    ...all.slice(first, first + pageSize).map(({ id, name }): Equicord.UiNode => ({
                        type: "row",
                        gap: 6,
                        justify: "between",
                        children: [
                            { type: "text", text: name },
                            {
                                type: "row",
                                gap: 6,
                                children: [
                                    {
                                        type: "button",
                                        id: `profile-${id}`,
                                        label: "Show Profile",
                                        tooltip: `Show profile for ${name}`,
                                        icon: "icons/Eye.svg",
                                        variant: "secondary",
                                        size: "small",
                                        action: `profile:${id}`,
                                    },
                                    {
                                        type: "button",
                                        id: `copy-${id}`,
                                        label: "Copy ID",
                                        tooltip: `Copy ID (${id})`,
                                        icon: "icons/Copy.svg",
                                        variant: "secondary",
                                        size: "small",
                                        action: `copy:${id}`,
                                    },
                                    {
                                        type: "button",
                                        id: `unblock-${id}`,
                                        label: "Unblock",
                                        tooltip: `Unblock ${name}`,
                                        icon: "icons/UserMinus.svg",
                                        variant: "danger_secondary",
                                        color: "danger",
                                        size: "small",
                                        action: `unblock:${id}`,
                                    },
                                ],
                            },
                        ],
                    })),
                    {
                        type: "row",
                        justify: "between",
                        children: [
                            {
                                type: "button",
                                id: "blocked-prev",
                                label: "Previous",
                                tooltip: "Previous page",
                                icon: "icons/ChevronSmallLeft.svg",
                                variant: "secondary",
                                size: "small",
                                action: "prev",
                                disabled: page === 0,
                            },
                            {
                                type: "text",
                                text: all.length ? `${first + 1}–${Math.min(first + pageSize, all.length)} of ${all.length}` : "No matching blocked users",
                                color: "muted",
                            },
                            {
                                type: "button",
                                id: "blocked-next",
                                label: "Next",
                                tooltip: "Next page",
                                icon: "icons/ChevronSmallRight.svg",
                                variant: "secondary",
                                size: "small",
                                action: "next",
                                disabled: first + pageSize >= all.length,
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "search") {
                query = value ?? "";
                page = 0;
            } else if (action === "next") {
                if ((page + 1) * pageSize < findBlocked(query).length) page++;
            } else if (action === "prev") {
                page = Math.max(0, page - 1);
            } else if (action.startsWith("profile:")) {
                const id = action.slice(8);
                const match = findBlocked(query).find(user => user.id === id);
                if (!match) return;
                void RestAPI.get<Record<string, any>>({ url: `/users/${id}/profile` })
                    .then(res => {
                        const u = res.body?.user ?? UserStore.getUser(id);
                        const profile = res.body?.user_profile;
                        const lines = [
                            `User: ${match.name}`,
                            `ID: ${id}`,
                            u?.username ? `Username: @${u.username}` : null,
                            profile?.pronouns ? `Pronouns: ${profile.pronouns}` : null,
                            profile?.bio ? `Bio:\n${profile.bio}` : null,
                        ].filter(Boolean);
                        showAlert(`User Profile — ${match.name}`, lines.join("\n"));
                    })
                    .catch(() => {
                        const u = UserStore.getUser(id);
                        const lines = [
                            `User: ${match.name}`,
                            `ID: ${id}`,
                            u?.username ? `Username: @${u.username}` : null,
                        ].filter(Boolean);
                        showAlert(`User Profile — ${match.name}`, lines.join("\n"));
                    });
            } else if (action.startsWith("copy:")) {
                const id = action.slice(5);
                if (findBlocked(query).some(user => user.id === id)) {
                    copyToClipboard?.(id);
                    showToast?.(`Copied user ID ${id}`, "success");
                }
            } else if (action.startsWith("unblock:")) {
                const id = action.slice(8);
                const match = findBlocked(query).find(user => user.id === id);
                if (!match) return;
                confirmAction({
                    title: "Unblock User",
                    body: `Unblock ${match.name} (${id})?`,
                    confirmText: "Unblock",
                    onConfirm() {
                        void RestAPI.del({ url: `/users/@me/relationships/${id}` }).then(
                            () => showToast?.(`Unblocked ${match.name}`, "success"),
                            err => showToast?.(`Failed to unblock: ${err?.message ?? err}`, "danger"),
                        );
                    },
                });
            }
        },
    },
});

definePlugin({
    name: "BetterBlockedUsers",
    description: "Allows you to search in blocked users list, make names selectable in settings, skips blocked profile prompt, and groups blocked / ignored messages.",
    tags: ["Appearance", "Shortcuts"],
    authors: [EquicordDevs.TheArmagan],

    settings,

    start() {
        removeStyle = registerStyle("better-blocked-users", STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
        query = "";
        page = 0;
    },
});
