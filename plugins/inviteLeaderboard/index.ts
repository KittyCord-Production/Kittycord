import { RestAPI } from "@api/RestAPI";
import { getCloudAuth } from "@api/SettingsSync/cloudSetup";
import { UserStore } from "@api/Stores";
import { redraw } from "@api/UI";
import { getCachedUser } from "@api/Users";
import { API_URL, SITE_URL } from "@utils/branding";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

import { CODE_RE, invitesLabel, isRecord, LIMIT, parseBoard, parseMyInvites, peopleLabel, rankRows, seasonLine, type Board, type Entry, type MyInvites } from "./logic";

const AUTH_RE = /^[A-Za-z0-9+/=]{1,512}$/;
const MAX_NAME_LOOKUPS = 25;
const TAB_ID = "invite-leaderboard";
const TAB_LABEL = "Invites";
const TAB_ICON = "icons/Trophy.svg";

type Mode = "season" | "all";

let active = false;
let generation = 0;
let loadStarted = false;
let loading = false;
let mode: Mode = "season";
let seasonSupported = false;
let seasonBoard: Board | null = null;
let allBoard: Board | null = null;
let seasonError = false;
let allError = false;
let mine: MyInvites | null = null;
let code = "";
let claimCode = "";
let saving = false;
let claiming = false;
let names = new Map<string, string>();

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

async function loadAll(): Promise<void> {
    const current = generation;
    loading = true;
    seasonBoard = null;
    allBoard = null;
    seasonError = false;
    allError = false;
    void loadMine();
    const [seasonResult, allResult] = await Promise.all([fetchBoard(true), fetchBoard(false)]);
    if (!active || current !== generation) return;
    loading = false;
    if (seasonResult) {
        seasonBoard = seasonResult;
        seasonSupported = seasonResult.season !== null;
        if (!seasonSupported && mode === "season") mode = "all";
    } else {
        seasonError = true;
        if (allResult && mode === "season") mode = "all";
    }
    if (allResult) {
        allBoard = allResult;
    } else {
        allError = true;
    }
    void loadNames();
    redraw();
}

async function loadMine(): Promise<void> {
    const me = UserStore.getCurrentUser();
    if (!me || typeof me.id !== "string") return;
    const current = generation;
    try {
        const response = await fetch(`${API_URL}/invites/me`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ id: me.id }),
        });
        if (!active || current !== generation || response.status !== 200) return;
        const parsed = parseMyInvites(await response.json());
        if (!parsed) return;
        mine = parsed;
        if (mine.code && !code) code = mine.code;
        if (mine.season) seasonSupported = true;
        if (mine.invitedBy) void loadName(mine.invitedBy);
        redraw();
    } catch {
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
    redraw();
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
        if (active && current === generation) redraw();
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
    redraw();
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
        if (active && current === generation) redraw();
    }
}

function copyInviteLink(): void {
    const saved = mine?.code ?? null;
    if (!saved) return;
    copyToClipboard?.(`${SITE_URL}/claim?code=${encodeURIComponent(saved)}`);
    showToast?.("Invite link copied.", "success");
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
    return id;
}

async function fetchName(id: string): Promise<string | null> {
    try {
        const { body } = await RestAPI.get<Record<string, unknown>>({ url: `/users/${id}` });
        const name = body?.global_name || body?.globalName || body?.username;
        return typeof name === "string" && name ? name : null;
    } catch {
        return null;
    }
}

async function loadName(id: string): Promise<void> {
    if (displayName(id) !== id) return;
    const current = generation;
    const name = await fetchName(id);
    if (!active || current !== generation || !name) return;
    names.set(id, name);
    redraw();
}

async function loadNames(): Promise<void> {
    const me = UserStore.getCurrentUser()?.id;
    const ids = new Set<string>();
    for (const entry of [...(seasonBoard?.entries ?? []), ...(allBoard?.entries ?? [])]) {
        if (ids.size >= MAX_NAME_LOOKUPS) break;
        if (entry.id !== me && displayName(entry.id) === entry.id) ids.add(entry.id);
    }
    if (!ids.size) return;
    const current = generation;
    let changed = false;
    await Promise.all([...ids].map(async id => {
        const name = await fetchName(id);
        if (!active || current !== generation || !name) return;
        names.set(id, name);
        changed = true;
    }));
    if (active && current === generation && changed) redraw();
}

function modeButton(id: Mode, label: string): Equicord.UiNode {
    const selected = mode === id;
    return {
        type: "row",
        padding: 6,
        paddingX: 12,
        radius: 6,
        background: selected ? "#ffffff1f" : undefined,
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
        padding: 2,
        radius: 8,
        border: true,
        borderColor: "#ffffff1f",
        children: [modeButton("season", "This season"), modeButton("all", "All time")],
    };
}

function renderRows(entries: readonly Entry[], me: string | null): Equicord.UiNode {
    const rows = rankRows(entries, me);
    return {
        type: "stack",
        gap: 6,
        children: rows.map(({ rank, entry, you }): Equicord.UiNode => {
            const name = displayName(entry.id);
            return {
                type: "row",
                gap: 12,
                align: "center",
                padding: 8,
                paddingX: 12,
                radius: 8,
                border: you,
                borderColor: you ? "#ffffff33" : undefined,
                background: you ? "#ffffff0d" : undefined,
                children: [
                    { type: "text", text: String(rank), size: 13, weight: 600, color: "muted", width: 24 },
                    { type: "avatar", userId: entry.id, name, size: 36 },
                    { type: "text", text: name, size: 14, weight: 600, color: "text", flexGrow: 1 },
                    { type: "text", text: invitesLabel(entry.n), size: 13, weight: 600, color: "muted" },
                ],
            };
        }),
    };
}

function renderCreatorCard(): Equicord.UiNode | null {
    if (!mine) return null;
    const savedCode = mine.code;
    const season = mine.season ?? seasonBoard?.season ?? null;
    const stats = mode === "season" && season
        ? (mine.seasonInvites > 0
            ? `This season you have invited ${peopleLabel(mine.seasonInvites)}.${mine.seasonRank !== null ? ` Rank #${mine.seasonRank}.` : ""}`
            : "No invites this season yet.")
        : (mine.invites > 0
            ? `You have invited ${peopleLabel(mine.invites)} all time.${mine.rank !== null ? ` Rank #${mine.rank}.` : ""}`
            : "No invites yet.");
    const children: Equicord.UiNode[] = [
        {
            type: "heading",
            title: "Your creator code",
            description: "Share it with friends. When they install Kittycord and type your code, it counts for you.",
        },
        {
            type: "row",
            gap: 8,
            align: "center",
            children: [
                { type: "input", id: "il-code", value: code, placeholder: "e.g. yourname", action: "code" },
                {
                    type: "button",
                    id: "il-save",
                    label: savedCode && savedCode === code.trim().toLowerCase() ? "Saved" : "Save",
                    variant: "secondary",
                    action: "save",
                    disabled: saving || !code.trim(),
                },
            ],
        },
    ];
    if (savedCode) {
        children.push({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "button",
                    id: "il-copy-link",
                    label: "Copy invite link",
                    icon: "icons/Link.svg",
                    variant: "secondary",
                    action: "copy-link",
                },
                {
                    type: "text",
                    text: `${SITE_URL}/claim?code=${encodeURIComponent(savedCode)}`,
                    size: 12,
                    color: "muted",
                    flexGrow: 1,
                },
            ],
        });
    }
    children.push({ type: "text", text: stats, size: 13, color: "muted" });
    if (mine.invitedBy) {
        children.push({
            type: "text",
            text: `You were invited by ${displayName(mine.invitedBy)}.`,
            size: 13,
            color: "muted",
        });
    } else {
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
    }
    return { type: "card", gap: 10, padding: 14, bordered: true, children };
}

function render(): Equicord.UiNode {
    ensureLoaded();
    const me = UserStore.getCurrentUser()?.id ?? null;
    const refresh: Equicord.UiNode = {
        type: "button",
        id: "il-refresh",
        label: "Refresh",
        icon: "icons/Refresh.svg",
        variant: "secondary",
        action: "refresh",
        disabled: loading,
    };
    const controls: Equicord.UiNode[] = [];
    if (seasonSupported) controls.push(renderModeSwitch());
    controls.push(refresh);
    const children: Equicord.UiNode[] = [
        { type: "heading", title: "Invite Leaderboard", description: "See who invited the most people to Kittycord." },
        {
            type: "row",
            gap: 12,
            justify: seasonSupported ? "between" : "end",
            align: "center",
            children: controls,
        },
        { type: "divider" },
    ];
    const board = mode === "season" ? seasonBoard : allBoard;
    const failed = mode === "season" ? seasonError : allError;
    if (loading) {
        children.push({ type: "text", text: "Loading", color: "muted" });
    } else if (failed) {
        children.push({ type: "text", text: "Could not load the leaderboard. Try again later.", color: "muted" });
    } else if (!board || board.entries.length === 0) {
        children.push({ type: "text", text: "No invites counted yet.", color: "muted" });
    } else {
        if (mode === "season" && board.season) {
            children.push({ type: "text", text: seasonLine(board.season, Date.now()), color: "muted" });
        }
        children.push(renderRows(board.entries, me));
    }
    const card = renderCreatorCard();
    if (card) children.push(card);
    return { type: "stack", gap: 16, children };
}

function onAction(action: string, value?: string): void {
    if (action === "refresh") {
        void loadAll();
    } else if (action.startsWith("mode:")) {
        const next = action.slice(5);
        if (next === "season" || next === "all") {
            mode = next;
            redraw();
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
        loading = false;
        mode = "season";
        seasonSupported = false;
        seasonBoard = null;
        allBoard = null;
        seasonError = false;
        allError = false;
        mine = null;
        code = "";
        claimCode = "";
        saving = false;
        claiming = false;
        names = new Map();
    },

    stop() {
        active = false;
        generation++;
        loadStarted = false;
        loading = false;
        seasonBoard = null;
        allBoard = null;
        mine = null;
        names = new Map();
    },
});
