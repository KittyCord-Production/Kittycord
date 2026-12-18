import { BadgePosition } from "@api/Badges";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { definePluginSettings } from "@api/Settings";
import { API_URL } from "@utils/branding";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

import { beginLoad, badgesFor, createCache, failLoad, finishLoad, parseBadges, parseTeam, parseUsers, tagFor, type BadgeLists } from "./badges";

const TAG_COLOR = "#ff7eb6";

const settings = definePluginSettings({
    customBadges: {
        type: OptionType.BOOLEAN,
        description: "Show badges that users picked for themselves.",
        default: true,
    },
    memberTag: {
        type: OptionType.BOOLEAN,
        description: "Show the team tag next to team members in member lists.",
        default: true,
        onChange: () => refreshMemberListDecorators(),
    },
});

let active = false;
let generation = 0;
let cache = createCache();

async function getJson(path: string): Promise<unknown> {
    try {
        const response = await fetch(`${API_URL}${path}`, { method: "GET" });
        if (response.status !== 200) return null;
        return await response.json<unknown>();
    } catch {
        return null;
    }
}

async function download(): Promise<BadgeLists | null> {
    const [teamBody, usersBody, badgesBody] = await Promise.all([
        getJson("/team"),
        getJson("/kc/users"),
        getJson("/badges"),
    ]);
    const team = parseTeam(teamBody);
    const users = parseUsers(usersBody);
    const badges = parseBadges(badgesBody);
    if (!team || !users || !badges) return null;
    return { team, users, badges };
}

function ensureFresh(): void {
    if (!beginLoad(cache, Date.now())) return;
    const current = generation;
    const target = cache;
    void download().then(lists => {
        if (!active || current !== generation) return;
        if (!lists) {
            failLoad(target, Date.now());
            return;
        }
        finishLoad(target, lists, Date.now());
        refreshMemberListDecorators();
    });
}

definePlugin({
    name: "KittycordBadges",
    description: "Shows Kittycord team, supporter and custom badges on profiles, and the team tag in DMs.",
    tags: ["Appearance"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    userProfileBadges: [{
        id: "kittycord_badges",
        position: BadgePosition.START,
        getBadges({ userId }) {
            ensureFresh();
            return badgesFor(userId, cache.lists, settings.store.customBadges);
        },
    }],

    renderMemberListDecorator({ user }) {
        if (!settings.store.memberTag) return null;
        ensureFresh();
        const userId = user?.id;
        if (typeof userId !== "string") return null;
        const tag = tagFor(userId, cache.lists.team);
        if (!tag) return null;
        return { text: tag, color: TAG_COLOR };
    },

    start() {
        active = true;
        generation++;
        cache = createCache();
        ensureFresh();
    },

    stop() {
        active = false;
        generation++;
        cache = createCache();
    },
});
