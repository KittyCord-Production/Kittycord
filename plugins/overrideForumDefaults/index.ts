import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    defaultLayout: {
        type: OptionType.SELECT,
        options: [
            { label: "List", value: 1, default: true },
            { label: "Gallery", value: 2 },
        ],
        description: "Which layout to use as default",
    },
    defaultSortOrder: {
        type: OptionType.SELECT,
        options: [
            { label: "Recently Active", value: 0, default: true },
            { label: "Date Posted", value: 1 },
        ],
        description: "Which sort order to use as default",
    },
});

function patchForum(ch: Record<string, any>): boolean {
    if (!ch || (ch.type !== 15 && ch.type !== 16)) return false;
    const layout = Number(settings.store.defaultLayout) || 1;
    const sort = Number(settings.store.defaultSortOrder) || 0;
    let changed = false;
    if (ch.default_forum_layout !== layout) {
        ch.default_forum_layout = layout;
        changed = true;
    }
    if (ch.default_sort_order !== sort) {
        ch.default_sort_order = sort;
        changed = true;
    }
    return changed;
}

definePlugin({
    name: "OverrideForumDefaults",
    description: "Allows you to override default forum layout/sort order. you can still change it on a per-channel basis",
    authors: [Devs.Inbestigator],
    isVencord: true,
    tags: ["Servers", "Organisation", "Customisation"],
    settings,

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.guilds)) return;
            let changed = false;
            for (const g of data.guilds) {
                if (!Array.isArray(g?.channels)) continue;
                for (const ch of g.channels) {
                    if (patchForum(ch)) changed = true;
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (!Array.isArray(g?.channels)) return;
            let changed = false;
            for (const ch of g.channels) {
                if (patchForum(ch)) changed = true;
            }
            if (changed) return g;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (patchForum(ch)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (patchForum(ch)) return ch;
        },
    },
});
