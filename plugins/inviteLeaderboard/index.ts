import { RestAPI } from "@api/RestAPI";
import { getCloudAuth } from "@api/SettingsSync/cloudSetup";
import { UserStore } from "@api/Stores";
import { getCachedUser } from "@api/Users";
import { API_URL, SITE_URL } from "@utils/branding";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

import { CODE_RE, invitesLabel, isRecord, LIMIT, parseBoard, parseMyInvites, pendingLine, RANK_NAMES, rankColor, rankIcon, rankLabel, rankRows, REWARD_STEPS, rewardProgress, seasonLine, slotLabel, standing, stepReward, type Board, type MyInvites, type RankedRow, type RankStyle, type RewardStepView } from "./logic";

const AUTH_RE = /^[A-Za-z0-9+/=]{1,512}$/;
const MAX_NAME_LOOKUPS = 25;
const MAX_NAME_ATTEMPTS = 4;
const TAB_ID = "invite-leaderboard";
const TAB_LABEL = "Invites";
const TAB_ICON = "icons/Trophy.svg";

type Mode = "season" | "all";

let active = false;
let generation = 0;
let loadStarted = false;
let mode: Mode = "season";
let seasonSupported = false;
let seasonBoard: Board | null = null;
let allBoard: Board | null = null;
let seasonError = false;
let allError = false;
let mine: MyInvites | null = null;
let mineError = false;
let code = "";
let claimCode = "";
let saving = false;
let claiming = false;
let refreshing = false;
let names = new Map<string, string>();
let pendingNames = new Set<string>();

function refresh(): void {
    equicord.refreshSettingsTab?.();
}

function ensureLoaded(): void {
    if (loadStarted) return;
    loadStarted = true;
    void loadAll();
}

async function fetchBoard(season: boolean): Promise<Board | null> {
    try {
        const query = season ? "&season=current" : "";
        const response = await fetch(`${API_URL}/invites/leaderboard?limit=${LIMIT}${query}`, { method: "GET" });
        if (response.status !== 200) return null;
        return parseBoard(await response.json());
    } catch {
        return null;
    }
}

async function loadBoard(season: boolean): Promise<void> {
    const current = generation;
    const result = await fetchBoard(season);
    if (!active || current !== generation) return;
    if (season) {
        if (result) {
            seasonBoard = result;
            seasonError = false;
            seasonSupported = result.season !== null;
            if (!seasonSupported && mode === "season") mode = "all";
            void loadNames();
        } else {
            seasonError = true;
        }
    } else {
        if (result) {
            allBoard = result;
            allError = false;
            void loadNames();
        } else {
            allError = true;
        }
    }
    refresh();
}

async function loadAll(): Promise<void> {
    if (refreshing) return;
    refreshing = true;
    const current = generation;
    void loadMine();
    await Promise.all([loadBoard(true), loadBoard(false)]);
    if (current !== generation) return;
    refreshing = false;
    if (active) refresh();
}

async function loadMine(): Promise<void> {
    const current = generation;
    const me = UserStore.getCurrentUser();
    if (!me || typeof me.id !== "string") {
        mineError = true;
        refresh();
        return;
    }
    try {
        const response = await fetch(`${API_URL}/invites/me`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ id: me.id }),
        });
        if (!active || current !== generation) return;
        if (response.status !== 200) {
            mineError = true;
            refresh();
            return;
        }
        const parsed = parseMyInvites(await response.json());
        if (!active || current !== generation) return;
        if (!parsed) {
            mineError = true;
            refresh();
            return;
        }
        mine = parsed;
        mineError = false;
        if (mine.code && !code) code = mine.code;
        if (mine.season) seasonSupported = true;
        if (mine.invitedBy) void loadName(mine.invitedBy);
        refresh();
    } catch {
        if (!active || current !== generation) return;
        mineError = true;
        refresh();
    }
}

async function authHeader(): Promise<string | null> {
    try {
        const auth = await getCloudAuth();
        return typeof auth === "string" && AUTH_RE.test(auth) ? auth : null;
    } catch {
        return null;
    }
}

async function save(): Promise<void> {
    const me = UserStore.getCurrentUser();
    if (!me || typeof me.id !== "string" || saving) return;
    const normalized = code.trim().toLowerCase();
    if (!CODE_RE.test(normalized)) {
        showToast?.("Code must be 3 to 20 letters, numbers, hyphens or underscores.", "danger");
        return;
    }
    saving = true;
    refresh();
    const current = generation;
    try {
        const auth = await authHeader();
        if (!auth) {
            showToast?.("Connect Kittycord Cloud in settings first.", "danger");
            return;
        }
        const response = await fetch(`${API_URL}/invites/setcode`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({ id: me.id, code: normalized }),
        });
        if (!active || current !== generation) return;
        if (response.ok) {
            code = normalized;
            mine = mine ? { ...mine, code: normalized } : mine;
            showToast?.("Creator code saved.", "success");
        } else {
            let message = "Could not save the code.";
            try {
                const body: unknown = await response.json();
                if (isRecord(body) && typeof body.error === "string" && body.error) message = body.error;
            } catch {
            }
            showToast?.(message, "danger");
        }
    } catch {
        if (active && current === generation) showToast?.("Could not reach the server. Try again later.", "danger");
    } finally {
        saving = false;
        if (active && current === generation) refresh();
    }
}

async function claimInvite(): Promise<void> {
    const me = UserStore.getCurrentUser();
    if (!me || typeof me.id !== "string" || claiming) return;
    const normalized = claimCode.trim().toLowerCase();
    if (!CODE_RE.test(normalized)) {
        showToast?.("Enter a valid creator code.", "danger");
        return;
    }
    const auth = await authHeader();
    if (!auth) {
        showToast?.("Connect Kittycord Cloud in settings first.", "danger");
        return;
    }
    claiming = true;
    refresh();
    const current = generation;
    try {
        const response = await fetch(`${API_URL}/invites/claim`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({ inviteeId: me.id, code: normalized }),
        });
        if (!active || current !== generation) return;
        let status: "ok" | "rejected" | "error";
        if (response.ok) {
            let body: unknown = null;
            try {
                body = await response.json();
            } catch {
            }
            status = isRecord(body) && body.ok === true ? "ok" : "rejected";
        } else {
            status = response.status >= 500 || response.status === 429 ? "error" : "rejected";
        }
        if (status === "ok") {
            claimCode = "";
            showToast?.("Thanks, your inviter got the credit.", "success");
            void loadMine();
        } else if (status === "error") {
            showToast?.("Could not reach the server. Try again later.", "danger");
        } else {
            showToast?.("Could not count that code. It may be wrong, your own code, or already used.", "danger");
        }
    } catch {
        if (active && current === generation) showToast?.("Could not reach the server. Try again later.", "danger");
    } finally {
        claiming = false;
        if (active && current === generation) refresh();
    }
}

function copyInviteLink(): void {
    const saved = mine?.code ?? null;
    if (!saved) return;
    if (copyToClipboard?.(`${SITE_URL}/claim?code=${encodeURIComponent(saved)}`)) {
        showToast?.("Invite link copied.", "success");
    } else {
        showToast?.("Could not copy the invite link.", "danger");
    }
}

function displayName(id: string): string {
    const fetched = names.get(id);
    if (fetched) return fetched;
    const user = UserStore.getUser(id);
    const known = user?.global_name || user?.globalName || user?.username;
    if (typeof known === "string" && known) return known;
    const cached = getCachedUser(id);
    const native = cached?.globalName || cached?.username;
    if (typeof native === "string" && native) return native;
    return "";
}

function nameOrPlaceholder(id: string): string {
    return displayName(id) || (pendingNames.has(id) ? "Loading" : "Unknown user");
}

async function fetchName(id: string): Promise<string | null> {
    for (let attempt = 0; attempt < MAX_NAME_ATTEMPTS; attempt++) {
        try {
            const { body } = await RestAPI.get<{ user?: Record<string, unknown>; }>({ url: `/users/${id}/profile` });
            const name = body?.user?.global_name || body?.user?.username;
            return typeof name === "string" && name ? name : null;
        } catch (error: any) {
            if (error?.status !== 429) return null;
            const wait = Math.max(300, Math.round(Number(error.body?.retry_after ?? 1) * 1000));
            await new Promise<void>(resolve => setTimeout(() => resolve(), wait));
            if (!active) return null;
        }
    }
    return null;
}

async function loadName(id: string): Promise<void> {
    if (displayName(id) || pendingNames.has(id)) return;
    const current = generation;
    pendingNames.add(id);
    refresh();
    const name = await fetchName(id);
    pendingNames.delete(id);
    if (!active || current !== generation) return;
    if (name) names.set(id, name);
    refresh();
}

async function loadNames(): Promise<void> {
    const me = UserStore.getCurrentUser()?.id;
    const current = generation;
    const ids: string[] = [];
    for (const entry of [...(seasonBoard?.entries ?? []), ...(allBoard?.entries ?? [])]) {
        if (ids.length >= MAX_NAME_LOOKUPS) break;
        if (entry.id !== me && !displayName(entry.id) && !pendingNames.has(entry.id) && !ids.includes(entry.id)) ids.push(entry.id);
    }
    if (!ids.length) return;
    for (const id of ids) pendingNames.add(id);
    refresh();
    for (const id of ids) {
        const name = await fetchName(id);
        if (!active || current !== generation) return;
        pendingNames.delete(id);
        if (name) names.set(id, name);
        refresh();
    }
}

function modeButton(id: Mode, label: string): Equicord.UiNode {
    const selected = mode === id;
    return {
        type: "row",
        paddingY: 6,
        paddingX: 12,
        radius: 6,
        background: selected ? "#ffffff1a" : undefined,
        action: `mode:${id}`,
        children: [
            { type: "text", text: label, size: 13, weight: selected ? 600 : 0, color: selected ? "text" : "muted" },
        ],
    };
}

function renderModeSwitch(): Equicord.UiNode {
    return {
        type: "row",
        gap: 4,
        children: [modeButton("season", "This season"), modeButton("all", "All time")],
    };
}

function renderRows(rows: readonly RankedRow[]): Equicord.UiNode {
    return {
        type: "stack",
        gap: 2,
        children: rows.map(({ rank, entry, you }): Equicord.UiNode => {
            const name = nameOrPlaceholder(entry.id);
            const top = rank <= 3;
            return {
                type: "row",
                gap: 12,
                align: "center",
                paddingY: top ? 8 : 6,
                paddingX: 10,
                radius: 8,
                background: you ? "#ffffff12" : undefined,
                children: [
                    {
                        type: "text",
                        text: String(rank),
                        size: top ? 14 : 13,
                        weight: top ? 700 : 500,
                        color: top ? "text" : "muted",
                        width: 22,
                    },
                    { type: "avatar", userId: entry.id, name, size: 32 },
                    { type: "text", text: you ? `${name} (you)` : name, size: 14, weight: top || you ? 600 : 0, color: "text", flexGrow: 1 },
                    {
                        type: "text",
                        text: invitesLabel(entry.n),
                        size: top ? 14 : 13,
                        weight: top ? 600 : 0,
                        color: top ? "text" : "muted",
                    },
                ],
            };
        }),
    };
}

function renderStanding(): Equicord.UiNode {
    const seasonLabel = mine?.season?.label ?? seasonBoard?.season?.label ?? "This season";
    const season = mine ? standing(mine, "season") : null;
    const all = mine ? standing(mine, "all") : null;
    const stat = (label: string, value: { invites: number; rank: number | null; } | null): Equicord.UiNode => ({
        type: "stack",
        width: 120,
        gap: 2,
        children: [
            { type: "text", text: label, size: 12, color: "muted" },
            { type: "text", text: value ? invitesLabel(value.invites) : "…", size: 20, weight: 600, color: value ? "text" : "muted" },
            { type: "text", text: value ? rankLabel(value.rank) : mineError ? "Unavailable" : "Loading", size: 12, color: "muted" },
        ],
    });
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Your standing", size: 12, weight: 600, color: "muted" },
        {
            type: "row",
            gap: 16,
            children: [stat(seasonLabel, season), stat("All time", all)],
        },
    ];
    if (mineError && !mine) {
        children.push({ type: "notice", color: "danger", text: "Could not load your invites. Try again later." });
    }
    return { type: "stack", gap: 10, children };
}

function renderRewardSteps(style: RankStyle, steps: readonly RewardStepView[]): Equicord.UiNode {
    return {
        type: "stack",
        gap: 6,
        children: steps.map((step, index): Equicord.UiNode => {
            const reached = step.state === "reached";
            const previous = index > 0 ? REWARD_STEPS[index - 1] : null;
            const reward = stepReward(REWARD_STEPS[index], previous);
            const color = reached ? "text" : "muted";
            const leading: Equicord.UiNode = step.level
                ? { type: "image", src: rankIcon(style, step.level), size: 16, radius: 0 }
                : { type: "row", width: 16, height: 16, justify: "center", align: "center", children: [{ type: "dot", color: "#ffffff33", size: 6 }] };
            return {
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    leading,
                    { type: "text", text: slotLabel(step.at), size: 13, color, width: 74 },
                    { type: "text", text: reward, size: 13, color, flexGrow: 1 },
                ],
            };
        }),
    };
}

function renderRewardHeader(icon: string | null, title: string, titleMuted: boolean, slots: number, dotColor: string, slotsText: string): Equicord.UiNode {
    const dots = Array.from({ length: 5 }, (_, index): Equicord.UiNode => ({
        type: "dot",
        size: 6,
        color: index < slots ? dotColor : "#ffffff2e",
    }));
    return {
        type: "row",
        gap: 12,
        align: "center",
        children: [
            icon
                ? { type: "image", src: icon, size: 44, radius: 0 }
                : { type: "row", width: 44, height: 44, children: [] },
            {
                type: "stack",
                gap: 4,
                children: [
                    { type: "text", text: title, size: 15, weight: 600, color: titleMuted ? "muted" : "text" },
                    {
                        type: "row",
                        gap: 10,
                        align: "center",
                        children: [
                            { type: "row", gap: 3, align: "center", children: dots },
                            { type: "text", text: slotsText, size: 12, color: "muted" },
                        ],
                    },
                ],
            },
        ],
    };
}

function renderProgressBar(ratio: number, color: string): Equicord.UiNode {
    const grow = Math.max(0, Math.min(1, ratio));
    return {
        type: "row",
        gap: 0,
        height: 4,
        radius: 2,
        background: "#ffffff14",
        children: [
            { type: "row", gap: 0, height: 4, radius: 2, background: color, flexGrow: grow, children: [] },
            { type: "row", gap: 0, height: 4, flexGrow: 1 - grow, children: [] },
        ],
    };
}

function renderRewards(): Equicord.UiNode | null {
    if (mineError && !mine) return null;
    const rewards = mine?.rewards ?? null;
    if (mine && !rewards) return null;
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Rewards", size: 12, weight: 600, color: "muted" },
    ];
    if (!rewards) {
        children.push(
            renderRewardHeader(null, "…", true, 0, rankColor(null), "Loading"),
            renderProgressBar(0, rankColor(null)),
            { type: "text", text: "Loading", size: 13, color: "muted" },
            renderRewardSteps("crystals", rewardProgress({
                counted: 0,
                pending: 0,
                slots: 1,
                level: null,
                style: "crystals",
                welcome: false,
                nameIcon: "level",
                next: null,
            }).steps),
        );
        return { type: "stack", gap: 10, children };
    }
    const progress = rewardProgress(rewards);
    const icon = rewards.level ? rankIcon(rewards.style, rewards.level) : null;
    const title = rewards.level ? `${RANK_NAMES[rewards.level]} rank` : "No rank yet";
    children.push(
        renderRewardHeader(icon, title, rewards.level === null, rewards.slots, rankColor(rewards.level), `${rewards.slots} of 5 badge slots`),
        renderProgressBar(progress.ratio, rankColor(rewards.level)),
        { type: "text", text: progress.line, size: 13, color: "text" },
    );
    const pending = pendingLine(rewards.pending);
    if (pending) children.push({ type: "text", text: pending, size: 12, color: "muted" });
    children.push(renderRewardSteps(rewards.style, progress.steps));
    return { type: "stack", gap: 10, children };
}

function renderCreatorCode(): Equicord.UiNode {
    const savedCode = mine?.code ?? null;
    const unchanged = !savedCode || savedCode !== code.trim().toLowerCase();
    const row: Equicord.UiNode[] = [
        { type: "input", id: "il-code", value: code, placeholder: "e.g. yourname", action: "code" },
        {
            type: "button",
            id: "il-save",
            label: unchanged ? "Save" : "Saved",
            variant: "secondary",
            action: "save",
            disabled: saving || !code.trim() || !unchanged,
        },
    ];
    if (savedCode) {
        row.push({
            type: "button",
            id: "il-copy-link",
            label: "Copy invite link",
            icon: "icons/Link.svg",
            variant: "secondary",
            action: "copy-link",
        });
    }
    return {
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: "Your creator code", size: 13, weight: 600, color: "text" },
            { type: "text", text: "Share it with friends. When they install Kittycord and type your code, it counts for you.", size: 13, color: "muted" },
            { type: "row", gap: 8, align: "center", children: row },
        ],
    };
}

function renderClaimArea(): Equicord.UiNode | null {
    if (!mine && !mineError) return null;
    if (mine?.invitedBy) {
        return { type: "text", text: `You were invited by ${nameOrPlaceholder(mine.invitedBy)}.`, size: 13, color: "muted" };
    }
    const children: Equicord.UiNode[] = [];
    if (mine?.rewards && !mine.rewards.welcome) {
        children.push({ type: "text", text: "You get an extra badge slot when you enter a code.", size: 13, color: "muted" });
    }
    children.push({ type: "text", text: "Were you invited by someone? Enter their creator code to give them credit.", size: 13, color: "muted" });
    children.push({
        type: "row",
        gap: 8,
        align: "center",
        children: [
            { type: "input", id: "il-claim-code", value: claimCode, placeholder: "Their creator code", action: "claim-code" },
            {
                type: "button",
                id: "il-claim",
                label: "Claim",
                variant: "secondary",
                action: "claim",
                disabled: claiming || !claimCode.trim(),
            },
        ],
    });
    return { type: "stack", gap: 8, children };
}

function renderBoard(me: string | null): Equicord.UiNode[] {
    const board = mode === "season" ? seasonBoard : allBoard;
    const failed = mode === "season" ? seasonError : allError;
    const out: Equicord.UiNode[] = [];
    if (board) {
        if (mode === "season" && board.season) {
            out.push({ type: "text", text: seasonLine(board.season, Date.now()), size: 12, color: "muted" });
        }
        out.push(
            board.entries.length === 0
                ? { type: "text", text: "No invites counted yet.", size: 13, color: "muted" }
                : renderRows(rankRows(board.entries, me)),
        );
        return out;
    }
    if (failed) {
        out.push({ type: "notice", color: "danger", text: "Could not load the leaderboard. Try again later." });
        return out;
    }
    out.push({ type: "text", text: "Loading leaderboard", size: 13, color: "muted" });
    return out;
}

function render(): Equicord.UiNode {
    ensureLoaded();
    const me = UserStore.getCurrentUser()?.id ?? null;
    const children: Equicord.UiNode[] = [
        { type: "heading", title: "Invite Leaderboard", description: "See who invited the most people to Kittycord." },
        renderStanding(),
    ];
    const rewards = renderRewards();
    if (rewards) children.push(rewards);
    children.push(renderCreatorCode());
    const controls: Equicord.UiNode[] = [];
    if (seasonSupported) controls.push(renderModeSwitch());
    controls.push({
        type: "button",
        id: "il-refresh",
        label: "Refresh",
        icon: "icons/Refresh.svg",
        variant: "secondary",
        size: "small",
        action: "refresh",
        disabled: refreshing,
    });
    children.push({ type: "row", gap: 12, justify: "between", align: "center", children: controls });
    children.push(...renderBoard(me));
    const claim = renderClaimArea();
    if (claim) {
        children.push({ type: "divider" });
        children.push(claim);
    }
    return { type: "stack", gap: 18, children };
}

function onAction(action: string, value?: string): void {
    if (action === "refresh") {
        void loadAll();
    } else if (action.startsWith("mode:")) {
        const next = action.slice(5);
        if (next === "season" || next === "all") {
            mode = next;
            refresh();
        }
    } else if (action === "code" && typeof value === "string") {
        code = value;
    } else if (action === "claim-code" && typeof value === "string") {
        claimCode = value;
    } else if (action === "save") {
        void save();
    } else if (action === "claim") {
        void claimInvite();
    } else if (action === "copy-link") {
        copyInviteLink();
    }
}

definePlugin({
    name: "InviteLeaderboard",
    description: "Shows who invited the most people to Kittycord.",
    tags: ["Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settingsTab: {
        id: TAB_ID,
        label: TAB_LABEL,
        icon: TAB_ICON,
        render,
        onAction,
    },

    start() {
        active = true;
        generation++;
        loadStarted = false;
        mode = "season";
        seasonSupported = false;
        seasonBoard = null;
        allBoard = null;
        seasonError = false;
        allError = false;
        mine = null;
        mineError = false;
        code = "";
        claimCode = "";
        saving = false;
        claiming = false;
        refreshing = false;
        names = new Map();
        pendingNames = new Set();
    },

    stop() {
        active = false;
        generation++;
        loadStarted = false;
        seasonBoard = null;
        allBoard = null;
        mine = null;
        names = new Map();
        pendingNames = new Set();
    },
});
