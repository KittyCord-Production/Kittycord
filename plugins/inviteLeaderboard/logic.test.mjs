import assert from "node:assert/strict";
import test from "node:test";
import {
    DAY_MS,
    LIMIT,
    NEUTRAL_BAR,
    nextLine,
    ordinal,
    parseBoard,
    parseMyInvites,
    pendingLine,
    RANK_COLORS,
    RANK_ICON_BASE,
    rankColor,
    rankIcon,
    rankLabel,
    rankRows,
    rankStyle,
    rewardProgress,
    seasonLine,
    slotLabel,
    standing,
    stepReward,
    REWARD_STEPS,
} from "./logic.ts";

const USER_A = "100000000000000001";
const USER_B = "100000000000000002";
const USER_C = "100000000000000003";

function rewards(overrides = {}) {
    return {
        counted: 0,
        pending: 0,
        slots: 1,
        level: null,
        style: "crystals",
        welcome: false,
        nameIcon: "level",
        next: { at: 1, left: 1, slots: 2, level: "bronze" },
        ...overrides,
    };
}

test("parseBoard sorts, drops malformed entries and keeps the season", () => {
    const board = parseBoard({
        leaderboard: [
            { id: USER_B, n: 2 },
            { id: USER_A, n: "5" },
            { id: "short", n: 9 },
            { id: USER_C, n: "many" },
        ],
        season: { id: "2027-01", label: "January 2027", start: 0, end: DAY_MS * 3 },
    });
    assert.deepEqual(board, {
        entries: [
            { id: USER_A, n: 5 },
            { id: USER_B, n: 2 },
        ],
        season: { id: "2027-01", label: "January 2027", start: 0, end: DAY_MS * 3 },
    });
    assert.equal(parseBoard({ leaderboard: [] }).season, null);
    assert.equal(parseBoard({ nope: true }), null);
    assert.equal(parseBoard({ leaderboard: Array.from({ length: LIMIT + 3 }, () => ({ id: USER_A, n: 1 })) }).entries.length, LIMIT);
});

test("parseMyInvites reads both standings and falls back to zero", () => {
    const mine = parseMyInvites({
        code: "kitty",
        invites: "12",
        rank: 4,
        invitedBy: USER_B,
        seasonInvites: 3,
        seasonRank: 2,
        season: { id: "2027-01", label: "January 2027", start: 0, end: DAY_MS },
    });
    assert.deepEqual(mine, {
        code: "kitty",
        invites: 12,
        rank: 4,
        invitedBy: USER_B,
        seasonInvites: 3,
        seasonRank: 2,
        season: { id: "2027-01", label: "January 2027", start: 0, end: DAY_MS },
        rewards: null,
    });
    assert.deepEqual(parseMyInvites({}), {
        code: null,
        invites: 0,
        rank: null,
        invitedBy: null,
        seasonInvites: 0,
        seasonRank: null,
        season: null,
        rewards: null,
    });
    assert.equal(parseMyInvites("nope"), null);
});

test("parseMyInvites keeps rewards only when they are complete", () => {
    const mine = parseMyInvites({
        invites: 7,
        rewards: {
            counted: 5,
            pending: 2,
            slots: 4,
            level: "silver",
            style: "flame",
            welcome: true,
            nameIcon: 2,
            next: { at: 10, left: 5, slots: 5, level: "gold" },
        },
    });
    assert.deepEqual(mine.rewards, {
        counted: 5,
        pending: 2,
        slots: 4,
        level: "silver",
        style: "flame",
        welcome: true,
        nameIcon: 2,
        next: { at: 10, left: 5, slots: 5, level: "gold" },
    });
    assert.equal(parseMyInvites({ rewards: { counted: 5 } }).rewards, null);
    assert.equal(parseMyInvites({ rewards: "nope" }).rewards, null);
    assert.equal(parseMyInvites({ rewards: rewards({ level: "crown" }) }).rewards, null);
    assert.equal(parseMyInvites({ rewards: rewards({ slots: 6 }) }).rewards, null);
    assert.equal(parseMyInvites({ rewards: rewards({ next: { at: 1 } }) }).rewards, null);
});

test("parseMyInvites fills defaults for optional reward fields", () => {
    const mine = parseMyInvites({ rewards: { counted: 1, pending: 0, slots: 2, level: "bronze", next: null } });
    assert.deepEqual(mine.rewards, {
        counted: 1,
        pending: 0,
        slots: 2,
        level: "bronze",
        style: "crystals",
        welcome: false,
        nameIcon: "level",
        next: null,
    });
    assert.equal(parseMyInvites({ rewards: rewards({ style: "nope", nameIcon: "nope" }) }).rewards.style, "crystals");
    assert.equal(parseMyInvites({ rewards: rewards({ nameIcon: 9 }) }).rewards.nameIcon, "level");
    assert.equal(rankStyle("bolt"), "bolt");
    assert.equal(rankStyle(undefined), "crystals");
});

test("standing picks the board's own counts and rank", () => {
    const mine = parseMyInvites({ invites: 12, rank: 4, seasonInvites: 3, seasonRank: 2 });
    assert.deepEqual(standing(mine, "season"), { invites: 3, rank: 2 });
    assert.deepEqual(standing(mine, "all"), { invites: 12, rank: 4 });
    assert.equal(rankLabel(2), "Rank 2");
    assert.equal(rankLabel(null), "Not ranked yet");
});

test("rankRows marks the current user and orders by invites", () => {
    const rows = rankRows(
        [
            { id: USER_B, n: 2 },
            { id: USER_A, n: 5 },
            { id: USER_C, n: 5 },
        ],
        USER_A,
    );
    assert.deepEqual(
        rows.map(({ rank, entry, you }) => [rank, entry.id, entry.n, you]),
        [
            [1, USER_A, 5, true],
            [2, USER_C, 5, false],
            [3, USER_B, 2, false],
        ],
    );
    assert.equal(rankRows([{ id: USER_A, n: 5 }], null)[0].you, false);
});

test("seasonLine says how long the season runs and handles its last day", () => {
    const season = { id: "2027-01", label: "January 2027", start: 0, end: DAY_MS * 5 };
    assert.equal(seasonLine(season, DAY_MS), "January 2027, 4 days left");
    assert.equal(seasonLine(season, DAY_MS * 4), "January 2027, less than a day left");
    assert.equal(seasonLine(season, DAY_MS * 9), "January 2027, less than a day left");
});

test("ordinal numbers stay right at the teens", () => {
    assert.deepEqual([1, 2, 3, 4, 5, 10, 11, 12, 13, 21, 22, 23].map(ordinal), [
        "1st", "2nd", "3rd", "4th", "5th", "10th", "11th", "12th", "13th", "21st", "22nd", "23rd",
    ]);
});

test("nextLine names what the next step unlocks", () => {
    assert.equal(
        nextLine(rewards({ counted: 3, slots: 3, level: "bronze", next: { at: 5, left: 2, slots: 4, level: "silver" } })),
        "2 more invites unlock your 4th badge slot and the Silver rank",
    );
    assert.equal(
        nextLine(rewards({ pending: 1, next: { at: 1, left: 1, slots: 2, level: "bronze" } })),
        "1 more invite unlocks your 2nd badge slot and the Bronze rank",
    );
    assert.equal(
        nextLine(rewards({ counted: 10, slots: 5, level: "gold", next: { at: 25, left: 15, slots: 5, level: "diamond" } })),
        "15 more invites to reach the Diamond rank",
    );
    assert.equal(nextLine(rewards({ counted: 25, slots: 5, level: "diamond", next: null })), "You reached the top rank.");
    assert.equal(
        nextLine(rewards({ counted: 5, slots: 4, level: "gold", next: { at: 10, left: 5, slots: 5, level: "gold" } })),
        "5 more invites unlock your 5th badge slot",
    );
});

test("pendingLine only speaks when invites wait", () => {
    assert.equal(pendingLine(0), null);
    assert.equal(pendingLine(1), "1 invite is still waiting. Invites count after 3 days.");
    assert.equal(pendingLine(3), "3 invites are still waiting. Invites count after 3 days.");
});

test("rewardProgress marks reached and later steps and fills the bar", () => {
    const progress = rewardProgress(rewards({ counted: 2, pending: 1, slots: 2, level: "bronze", next: { at: 3, left: 1, slots: 3, level: "bronze" } }));
    assert.deepEqual(progress.steps.map(step => [step.at, step.state]), [
        [0, "reached"],
        [1, "reached"],
        [3, "next"],
        [5, "later"],
        [10, "later"],
        [25, "later"],
    ]);
    assert.equal(progress.ratio, 0.5);
    assert.equal(progress.line, "1 more invite unlocks your 3rd badge slot");
    const done = rewardProgress(rewards({ counted: 25, slots: 5, level: "diamond", next: null }));
    assert.equal(done.ratio, 1);
    assert.ok(done.steps.every(step => step.state === "reached"));
});

test("rank colors and icons follow the chosen style", () => {
    assert.equal(rankColor("silver"), RANK_COLORS.silver);
    assert.equal(rankColor(null), NEUTRAL_BAR);
    assert.equal(rankIcon("bolt", "gold"), `${RANK_ICON_BASE}/bolt-gold.png`);
});

test("stepReward names what changes at each step", () => {
    const lines = REWARD_STEPS.map((step, index) => stepReward(step, index ? REWARD_STEPS[index - 1] : null));
    assert.deepEqual(lines, [
        "1 badge slot",
        "2nd badge slot, Bronze rank",
        "3rd badge slot",
        "4th badge slot, Silver rank, rank icon next to your name",
        "5th badge slot, Gold rank, own badge next to your name",
        "Diamond rank",
    ]);
    assert.equal(slotLabel(0), "Start");
    assert.equal(slotLabel(3), "3 invites");
});
