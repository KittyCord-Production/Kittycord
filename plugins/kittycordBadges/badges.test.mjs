import assert from "node:assert/strict";
import test from "node:test";
import {
    applyLoad,
    badgesFor,
    beginLoad,
    capacityLine,
    createCache,
    customId,
    draftFromBadge,
    EMOJI_ASSETS,
    emojiUrl,
    ICONS,
    RANK_ICONS,
    trustedIconHost,
    inviterBadge,
    inviterLabel,
    levelsById,
    mergeDraft,
    nameIconChoices,
    nameIconUrl,
    parseBadges,
    parseLevels,
    parseRewards,
    parseTeam,
    parseUsers,
    rankIcon,
    rankStyle,
    RETRY_DELAY,
    slotRows,
    slotUnlockLine,
    TTL,
    validateDraft,
} from "./badges.ts";

const USER = "100000000000000001";
const OTHER = "100000000000000002";

test("emojiUrl keeps https images and turns plain emoji into twemoji asset URLs", () => {
    assert.equal(emojiUrl("https://cdn3.emoji.gg/emojis/7287-arch.png"), "https://cdn3.emoji.gg/emojis/7287-arch.png");
    assert.equal(emojiUrl("🍃"), `${EMOJI_ASSETS}1f343.png`);
    assert.equal(emojiUrl("🥷🏻​"), `${EMOJI_ASSETS}1f977-1f3fb.png`);
    assert.equal(emojiUrl("👨‍👩‍👧"), `${EMOJI_ASSETS}1f468-200d-1f469-200d-1f467.png`);
    assert.equal(emojiUrl("❤️"), `${EMOJI_ASSETS}2764.png`);
    assert.equal(emojiUrl("ab"), null);
    assert.equal(emojiUrl(""), null);
});

test("parseBadges keeps plain emoji and drops unreadable entries", () => {
    const badges = parseBadges({
        badges: [
            { id: USER, slot: 0, emoji: "🍃", label: "420" },
            { id: USER, slot: 1, emoji: "https://example.com/a.png", label: "Link", link: "https://example.com/" },
            { id: OTHER, slot: 0, emoji: "no", label: "Bad" },
            { id: OTHER, slot: 256, emoji: "🍃", label: "Slot" },
            { id: "short", slot: 0, emoji: "🍃", label: "Id" },
        ],
    });
    assert.deepEqual(badges, [
        { id: USER, slot: 0, emoji: `${EMOJI_ASSETS}1f343.png`, label: "420", source: "🍃", link: null },
        { id: USER, slot: 1, emoji: "https://example.com/a.png", label: "Link", source: "https://example.com/a.png", link: "https://example.com/" },
    ]);
    assert.equal(parseBadges({}), null);
});

test("applyLoad keeps the lists that failed from the previous load and retries sooner", () => {
    const cache = createCache();
    assert.equal(beginLoad(cache, 1_000), true);
    assert.equal(applyLoad(cache, { team: [{ id: USER, role: "kittycord-staff" }], users: null, badges: null, levels: null }, 1_000), true);
    assert.deepEqual(cache.lists.team, [{ id: USER, role: "kittycord-staff" }]);
    assert.equal(cache.lists.users.length, 0);
    assert.equal(cache.refreshAt, 1_000 + RETRY_DELAY);
    assert.equal(cache.loading, false);

    cache.refreshAt = 0;
    assert.equal(beginLoad(cache, 2_000), true);
    assert.equal(
        applyLoad(cache, { team: null, users: [OTHER], badges: [{ id: USER, slot: 0, emoji: "🍃", label: "Leaf", source: "🍃", link: null }], levels: null }, 2_000),
        true,
    );
    assert.deepEqual(cache.lists.team, [{ id: USER, role: "kittycord-staff" }]);
    assert.deepEqual(cache.lists.users, [OTHER]);
    assert.equal(cache.lists.badges.length, 1);
    assert.equal(cache.refreshAt, 2_000 + RETRY_DELAY);

    cache.refreshAt = 0;
    assert.equal(beginLoad(cache, 3_000), true);
    assert.equal(applyLoad(cache, { team: [], users: [], badges: [], levels: [] }, 3_000), true);
    assert.deepEqual(cache.lists, { team: [], users: [], badges: [], levels: [] });
    assert.equal(cache.refreshAt, 3_000 + TTL);
});

test("applyLoad fails only when every request failed", () => {
    const cache = createCache();
    cache.lists.team = [{ id: USER, role: "kittycord-staff" }];
    beginLoad(cache, 1_000);
    assert.equal(applyLoad(cache, { team: null, users: null, badges: null, levels: null }, 1_000), false);
    assert.deepEqual(cache.lists.team, [{ id: USER, role: "kittycord-staff" }]);
    assert.equal(cache.refreshAt, 1_000 + RETRY_DELAY);
    assert.equal(cache.loading, false);
});

test("a failed custom badge request leaves staff badges and users intact", () => {
    const cache = createCache();
    beginLoad(cache, 1_000);
    applyLoad(
        cache,
        {
            team: [{ id: USER, role: "kittycord-staff" }],
            users: [USER],
            badges: null,
            levels: null,
        },
        1_000,
    );
    const shown = badgesFor(USER, cache.lists, true).map(badge => badge.description);
    assert.deepEqual(shown, ["Kittycord Staff", "Uses Kittycord"]);
});

test("a failed levels request leaves the other badges and their lists alone", () => {
    const cache = createCache();
    beginLoad(cache, 1_000);
    applyLoad(
        cache,
        {
            team: [],
            users: [USER],
            badges: [{ id: USER, slot: 0, emoji: "🍃", label: "Leaf", source: "🍃", link: null }],
            levels: null,
        },
        1_000,
    );
    assert.equal(cache.lists.levels.length, 0);
    assert.deepEqual(badgesFor(USER, cache.lists, true).map(badge => badge.description), ["Leaf", "Uses Kittycord"]);
    assert.equal(cache.refreshAt, 1_000 + RETRY_DELAY);
    cache.refreshAt = 0;
    beginLoad(cache, 2_000);
    applyLoad(
        cache,
        {
            team: [],
            users: [USER],
            badges: [{ id: USER, slot: 0, emoji: "🍃", label: "Leaf", source: "🍃", link: null }],
            levels: [{ id: USER, level: "bronze", style: "crystals", icon: "level" }],
        },
        2_000,
    );
    assert.equal(cache.refreshAt, 2_000 + TTL);
    assert.deepEqual(badgesFor(USER, cache.lists, true).map(badge => badge.description), ["Invited 1+ friends", "Leaf", "Uses Kittycord"]);
});

test("parseTeam and parseUsers ignore unknown roles and non-snowflakes", () => {
    assert.deepEqual(
        parseTeam({ members: [{ id: USER, role: "kittycord-staff" }, { id: USER, role: "unknown" }, { id: "1", role: "kittycord-staff" }] }),
        [{ id: USER, role: "kittycord-staff" }],
    );
    assert.deepEqual(parseUsers({ users: [USER, "nobody", OTHER] }), [USER, OTHER]);
    assert.equal(parseTeam(null), null);
    assert.equal(parseUsers(null), null);
});

test("custom badge ids stay stable per user and slot", () => {
    assert.equal(customId(USER, 0), customId(USER, 0));
    assert.notEqual(customId(USER, 0), customId(USER, 1));
    assert.notEqual(customId(USER, 0), customId(OTHER, 0));
});

test("parseLevels keeps valid entries, falls back on style and drops broken ones", () => {
    const levels = parseLevels({
        levels: [
            { id: USER, level: "silver", style: "flame", icon: "🍃" },
            { id: OTHER, level: "gold", style: "unknown", icon: "https://example.com/a.png" },
            { id: "short", level: "bronze", style: "bolt", icon: "level" },
            { id: USER, level: "crown", style: "bolt", icon: "level" },
            { id: USER, level: "bronze", style: "bolt", icon: 7 },
            { id: USER, level: "bronze", style: "bolt", icon: null },
        ],
    });
    assert.deepEqual(levels, [
        { id: USER, level: "silver", style: "flame", icon: "🍃" },
        { id: OTHER, level: "gold", style: "crystals", icon: "https://example.com/a.png" },
        { id: USER, level: "bronze", style: "bolt", icon: null },
    ]);
    assert.equal(parseLevels({}), null);
    assert.equal(parseLevels("nope"), null);
    assert.equal(rankStyle("arrow"), "arrow");
    assert.equal(rankStyle("cat"), "crystals");
});

test("rank icon and inviter badge follow the level and style", () => {
    assert.equal(rankIcon("shield", "gold"), `${RANK_ICONS}/shield-gold.png`);
    assert.equal(inviterLabel("bronze"), "Invited 1+ friends");
    assert.equal(inviterLabel("silver"), "Invited 5+ friends");
    assert.equal(inviterLabel("gold"), "Invited 10+ friends");
    assert.equal(inviterLabel("diamond"), "Invited 25+ friends");
    const entry = { id: USER, level: "silver", style: "bolt", icon: "level" };
    assert.deepEqual(inviterBadge(entry, true), {
        id: "910200",
        description: "Invited 5+ friends",
        iconSrc: `${RANK_ICONS}/bolt-silver.png`,
        position: 0,
        rarity: 5,
    });
    assert.equal(inviterBadge(entry, false), null);
    assert.equal(inviterBadge(undefined, true), null);
});

test("nameIconUrl turns the chosen icon into an https image", () => {
    assert.equal(nameIconUrl(undefined), null);
    assert.equal(nameIconUrl({ id: USER, level: "gold", style: "arrow", icon: null }), null);
    assert.equal(nameIconUrl({ id: USER, level: "gold", style: "arrow", icon: "level" }), `${RANK_ICONS}/arrow-gold.png`);
    assert.equal(nameIconUrl({ id: USER, level: "gold", style: "arrow", icon: "🍃" }), `${EMOJI_ASSETS}1f343.png`);
    assert.equal(nameIconUrl({ id: USER, level: "gold", style: "arrow", icon: "https://i.imgur.com/a.png" }), "https://i.imgur.com/a.png");
    const map = levelsById([{ id: USER, level: "bronze", style: "crystals", icon: "level" }]);
    assert.equal(map.get(USER).level, "bronze");
    assert.equal(map.get(OTHER), undefined);
});

test("slotRows shows locked slots with the invites that unlock them and keeps extra badges editable", () => {
    const rows = slotRows(2, []);
    assert.deepEqual(rows.map(row => [row.slot, row.locked, row.unlockLine]), [
        [0, false, null],
        [1, false, null],
        [2, true, "Unlocks at 3 invites"],
        [3, true, "Unlocks at 5 invites"],
        [4, true, "Unlocks at 10 invites"],
    ]);
    const extra = [
        { id: USER, slot: 0, emoji: "a", label: "A", source: "🍃", link: null },
        { id: USER, slot: 3, emoji: "b", label: "B", source: "🍃", link: null },
    ];
    const withExtra = slotRows(1, extra);
    assert.equal(withExtra[3].locked, false);
    assert.equal(withExtra[3].badge.label, "B");
    assert.equal(withExtra[1].locked, true);
    assert.equal(slotUnlockLine(1), "Unlocked");
    assert.equal(slotUnlockLine(2), "Unlocks at 1 invite");
    assert.equal(slotUnlockLine(3, true), "Unlocks at 1 invite");
    assert.equal(slotUnlockLine(4, true), "Unlocks at 3 invites");
    assert.equal(slotUnlockLine(5, true), "Unlocks at 5 invites");
    const bonus = slotRows(2, [], true);
    assert.equal(bonus[2].unlockLine, "Unlocks at 1 invite");
});

test("capacityLine explains when no new badge can be added", () => {
    assert.equal(capacityLine(3, 2), null);
    assert.equal(capacityLine(3, 3), "All of your badge slots are in use. Remove one to add another.");
    assert.equal(capacityLine(1, 5), "You have more badges than your badge slots. You can still edit or remove them.");
});

test("nameIconChoices lists the rank icon, off and every existing badge slot", () => {
    const badges = [
        { id: USER, slot: 0, emoji: "a", label: "A", source: "🍃", link: null },
        { id: USER, slot: 2, emoji: "b", label: "B", source: "🍃", link: null },
    ];
    assert.deepEqual(nameIconChoices([]), ["level", "off"]);
    assert.deepEqual(nameIconChoices(badges), ["level", "off", 0, 2]);
});

test("drafts keep user edits over the loaded badge fields", () => {
    const badge = { id: USER, slot: 0, emoji: "url", label: "Leaf", source: "🍃", link: "https://example.com/" };
    assert.deepEqual(draftFromBadge(badge), { emoji: "🍃", label: "Leaf", link: "https://example.com/" });
    assert.deepEqual(draftFromBadge(null), { emoji: "", label: "", link: "" });
    assert.deepEqual(mergeDraft(draftFromBadge(badge), { label: "Typed" }), { emoji: "🍃", label: "Typed", link: "https://example.com/" });
    assert.deepEqual(mergeDraft(draftFromBadge(null), { emoji: "🍃" }), { emoji: "🍃", label: "", link: "" });
});

test("validateDraft accepts a plain emoji or an https link and rejects bad input", () => {
    assert.deepEqual(validateDraft({ emoji: "🍃", label: " Leaf ", link: "" }), { ok: true, emoji: "🍃", label: "Leaf", link: null });
    assert.deepEqual(
        validateDraft({ emoji: " https://example.com/a.png ", label: "Link", link: "https://example.com/page" }),
        { ok: true, emoji: "https://example.com/a.png", label: "Link", link: "https://example.com/page" },
    );
    assert.equal(validateDraft({ emoji: "", label: "Leaf", link: "" }).error, "Enter an emoji or an https image link.");
    assert.equal(validateDraft({ emoji: "hello", label: "Leaf", link: "" }).error, "Enter an emoji or an https image link.");
    assert.equal(validateDraft({ emoji: "http://example.com/a.png", label: "Leaf", link: "" }).error, "Image links must use https.");
    assert.equal(validateDraft({ emoji: "🍃", label: "", link: "" }).error, "Label must be 1-24 characters.");
    assert.equal(validateDraft({ emoji: "🍃", label: "x".repeat(25), link: "" }).error, "Label must be 1-24 characters.");
    assert.equal(validateDraft({ emoji: "🍃", label: "Leaf", link: "http://example.com" }).error, "Badge links must be a full https:// address (no IP addresses).");
    assert.equal(validateDraft({ emoji: "🍃", label: "Leaf", link: "https://127.0.0.1/x" }).error, "Badge links must be a full https:// address (no IP addresses).");
    assert.equal(validateDraft({ emoji: "🍃", label: "Leaf", link: "https://example.com/a" }).link, "https://example.com/a");
});

test("parseRewards reads the rewards block and rejects broken shapes", () => {
    assert.deepEqual(
        parseRewards({
            counted: 5,
            pending: 2,
            slots: 4,
            level: "silver",
            style: "flame",
            welcome: true,
            nameIcon: 3,
            next: { at: 10, left: 5, slots: 5, level: "gold" },
        }),
        {
            counted: 5,
            pending: 2,
            slots: 4,
            level: "silver",
            style: "flame",
            welcome: true,
            nameIcon: 3,
            next: { at: 10, left: 5, slots: 5, level: "gold" },
        },
    );
    assert.equal(parseRewards({ counted: 5 }), null);
    assert.equal(parseRewards({ counted: 0, pending: 0, slots: 6, level: null, next: null }), null);
    assert.equal(parseRewards({ counted: 0, pending: 0, slots: 1, level: "crown", next: null }), null);
    assert.equal(parseRewards({ counted: 0, pending: 0, slots: 1, level: null, nameIcon: 9, next: null }).nameIcon, "level");
    assert.equal(parseRewards({ counted: 0, pending: 0, slots: 1, level: null, next: { at: 1 } }), null);
});

test("name icons only load pictures from known hosts", () => {
    const at = icon => nameIconUrl({ id: USER, level: "gold", style: "flame", icon });
    assert.equal(at("https://cdn.discordapp.com/emojis/1.png"), "https://cdn.discordapp.com/emojis/1.png");
    assert.equal(at("https://media1.tenor.com/a.gif"), "https://media1.tenor.com/a.gif");
    for (const url of ["https://kuro.example/a.png", "https://cdn.discordapp.com.evil.example/a.png", "https://evil.example/cdn.discordapp.com", "https://user@evil.example/a.png", "https://faketenor.com/a.gif", "https://cdn.discordapp.com@evil.example/a.png"]) {
        assert.equal(trustedIconHost(url), false, url);
        assert.equal(at(url), `${RANK_ICONS}/flame-gold.png`, url);
    }
});

test("the editor knows whether the badge list ever arrived", () => {
    const cache = createCache();
    beginLoad(cache, 1_000);
    applyLoad(cache, { team: [], users: [], badges: null, levels: [] }, 1_000);
    assert.equal(cache.badgesKnown, false);
    cache.refreshAt = 0;
    beginLoad(cache, 2_000);
    applyLoad(cache, { team: null, users: null, badges: [], levels: null }, 2_000);
    assert.equal(cache.badgesKnown, true);
});
