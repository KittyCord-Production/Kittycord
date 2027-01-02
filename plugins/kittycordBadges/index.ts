import { BadgePosition } from "@api/Badges";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { refreshMessageDecorations } from "@api/MessageDecorations";
import { definePluginSettings } from "@api/Settings";
import { getCloudAuth } from "@api/SettingsSync/cloudSetup";
import { UserStore } from "@api/Stores";
import { API_URL } from "@utils/branding";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { setDmTeamTag, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

import {
    activeNameIcon,
    applyLoad,
    beginLoad,
    badgesFor,
    capacityLine,
    createCache,
    draftFromBadge,
    emojiUrl,
    inviterLabel,
    isRecord,
    mergeDraft,
    nameIconUrl,
    ownBadge,
    ownBadges,
    parseBadges,
    parseInviteMe,
    parseLevels,
    parseTeam,
    parseUsers,
    RANK_NAMES,
    RANKS,
    rankIcon,
    rankPosition,
    RETRY_DELAY,
    RANK_STYLES,
    slotRows,
    trustedIconHost,
    STYLE_NAMES,
    tagFor,
    validateDraft,
    type BadgeCache,
    type CustomBadge,
    type LevelEntry,
    type NameIconChoice,
    type PartialLists,
    type Rank,
    type RankStyle,
    type Rewards,
    type SlotEdit,
} from "./badges";

const TAG_COLOR = "#ff7eb6";
const AUTH_RE = /^[A-Za-z0-9+/=]{1,512}$/;
const DM_TEAM_ROLES = new Set(["kittycord-developer", "kittycord-staff", "kittycord-helper"]);

const settings = definePluginSettings({
    customBadges: {
        type: OptionType.BOOLEAN,
        description: "Show badges that users picked for themselves.",
        default: true,
    },
    memberTag: {
        type: OptionType.BOOLEAN,
        description: "Show the team tag in server member lists and at the top of direct messages.",
        default: true,
        onChange: () => {
            refreshMemberListDecorators();
            applyDmTeamTag();
        },
    },
    inviterBadges: {
        type: OptionType.BOOLEAN,
        description: "Show inviter badges.",
        default: true,
        onChange: () => refreshSurfaces(),
    },
    nameIcons: {
        type: OptionType.BOOLEAN,
        description: "Show icons next to the names of top inviters.",
        default: true,
        onChange: () => refreshSurfaces(),
    },
});

let active = false;
let generation = 0;
let cache: BadgeCache = createCache();
let nameIcons = new Map<string, { url: string; level: Rank; }>();
let refreshTimer: ReturnType<typeof setTimeout> | undefined;
let dmTagUnavailable = false;

let tabLoaded = false;
let rewardsRetryAt = 0;
let rewards: Rewards | null = null;
let rewardsError = false;
let rewardsDone = false;
let styleChoice: RankStyle | null = null;
let nameIconChoice: NameIconChoice | null = null;
let styleError: string | null = null;
let styleSaving = false;
let nameIconError: string | null = null;
let nameIconSaving = false;
let edits = new Map<number, SlotEdit>();
let slotStatus = new Map<number, { kind: "ok" | "error"; text: string; }>();
let busySlots = new Set<number>();
let openSlots = new Set<number>();

function refreshTab(): void {
    equicord.refreshSettingsTab?.();
}

function currentUserId(): string | null {
    const id = UserStore.getCurrentUser()?.id;
    return typeof id === "string" && id ? id : null;
}

async function getJson(path: string): Promise<unknown> {
    try {
        const response = await fetch(`${API_URL}${path}`, { method: "GET" });
        if (response.status !== 200) return null;
        return await response.json<unknown>();
    } catch {
        return null;
    }
}

async function getLevels(): Promise<LevelEntry[] | null> {
    try {
        const response = await fetch(`${API_URL}/invites/levels`, { method: "GET" });
        if (response.status === 404) return [];
        if (response.status !== 200) return null;
        return parseLevels(await response.json<unknown>());
    } catch {
        return null;
    }
}

async function download(): Promise<PartialLists> {
    const [teamBody, usersBody, badgesBody, levels] = await Promise.all([
        getJson("/team"),
        getJson("/kc/users"),
        getJson("/badges"),
        getLevels(),
    ]);
    return {
        team: parseTeam(teamBody),
        users: parseUsers(usersBody),
        badges: parseBadges(badgesBody),
        levels,
    };
}

function rebuildLevelMap(): void {
    nameIcons = new Map();
    for (const entry of cache.lists.levels) {
        const url = nameIconUrl(entry);
        if (url) nameIcons.set(entry.id, { url, level: entry.level });
    }
}

function applyDmTeamTag(): void {
    if (!setDmTeamTag) {
        if (!dmTagUnavailable) {
            dmTagUnavailable = true;
            log.warn("The team tag in direct messages is unavailable on this build.");
        }
        return;
    }
    if (!active || !settings.store.memberTag) {
        setDmTeamTag([]);
        return;
    }
    const tags: { id: string; label: string; }[] = [];
    for (const member of cache.lists.team) {
        if (!DM_TEAM_ROLES.has(member.role) || tags.some(tag => tag.id === member.id)) continue;
        const label = tagFor(member.id, cache.lists.team);
        if (label) tags.push({ id: member.id, label });
    }
    setDmTeamTag(tags);
}

function refreshSurfaces(): void {
    refreshMemberListDecorators();
    refreshMessageDecorations();
    applyDmTeamTag();
    clearRefreshTimer();
    refreshTimer = setTimeout(() => {
        refreshTimer = undefined;
        if (active) equicord.ui?.redraw?.();
    }, 1100);
}

function ensureFresh(): void {
    if (!beginLoad(cache, Date.now())) return;
    const current = generation;
    const target = cache;
    void download().then(lists => {
        if (!active || current !== generation) return;
        clearRefreshTimer();
        if (!applyLoad(target, lists, Date.now())) return;
        rebuildLevelMap();
        refreshSurfaces();
        refreshTab();
    });
}

function clearRefreshTimer(): void {
    if (refreshTimer === undefined) return;
    clearTimeout(refreshTimer);
    refreshTimer = undefined;
}

async function authHeader(): Promise<string | null> {
    try {
        const auth = await getCloudAuth();
        return typeof auth === "string" && AUTH_RE.test(auth) ? auth : null;
    } catch {
        return null;
    }
}

async function errorText(response: Equicord.FetchResponse, fallback: string): Promise<string> {
    try {
        const body: unknown = await response.json();
        if (isRecord(body) && typeof body.error === "string" && body.error) return body.error;
    } catch {
    }
    return fallback;
}

async function loadRewards(): Promise<void> {
    const me = currentUserId();
    const current = generation;
    const finish = (error: boolean): void => {
        if (!active || current !== generation) return;
        rewardsError = error;
        rewardsDone = true;
        tabLoaded = !error;
        rewardsRetryAt = Date.now() + RETRY_DELAY;
        refreshTab();
    };
    if (!me) {
        finish(true);
        return;
    }
    try {
        const response = await fetch(`${API_URL}/invites/me`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ id: me }),
        });
        if (!active || current !== generation) return;
        if (response.status !== 200) {
            finish(true);
            return;
        }
        const parsed = parseInviteMe(await response.json<unknown>());
        if (!active || current !== generation) return;
        rewards = parsed;
        if (rewards && styleChoice === null) styleChoice = rewards.style;
        if (rewards && nameIconChoice === null) nameIconChoice = rewards.nameIcon;
        finish(false);
    } catch {
        finish(true);
    }
}

function ensureTabLoaded(): void {
    if (tabLoaded || Date.now() < rewardsRetryAt) return;
    tabLoaded = true;
    void loadRewards();
}

function chosenStyle(): RankStyle {
    return styleChoice ?? rewards?.style ?? "crystals";
}

function chosenNameIcon(): NameIconChoice {
    return nameIconChoice ?? rewards?.nameIcon ?? "level";
}

function ownList(): CustomBadge[] {
    return ownBadges(cache.lists.badges, currentUserId());
}

function applyOwnLevel(): void {
    const me = currentUserId();
    if (!active || !me || !rewards || rewards.counted < 1 || rewards.level === null) return;
    const counted = rewards.counted;
    let icon: string | null;
    if (counted < 5) {
        icon = null;
    } else {
        const choice = activeNameIcon(chosenNameIcon(), counted, ownList());
        if (choice === "off") icon = null;
        else if (choice === "level") icon = "level";
        else {
            const badge = ownBadge(cache.lists.badges, me, choice);
            icon = badge ? badge.source : "level";
        }
    }
    const entry: LevelEntry = { id: me, level: rewards.level, style: chosenStyle(), icon };
    cache.lists.levels = [...cache.lists.levels.filter(item => item.id !== me), entry];
    rebuildLevelMap();
}

async function saveBadge(slot: number): Promise<void> {
    const me = currentUserId();
    if (!active || !me || busySlots.has(slot)) return;
    const badge = ownBadge(cache.lists.badges, me, slot);
    const draft = mergeDraft(draftFromBadge(badge), edits.get(slot));
    const checked = validateDraft(draft);
    if (!checked.ok) {
        slotStatus.set(slot, { kind: "error", text: checked.error });
        refreshTab();
        return;
    }
    const auth = await authHeader();
    if (!auth) {
        slotStatus.set(slot, { kind: "error", text: "Connect Kittycord Cloud in settings first." });
        refreshTab();
        return;
    }
    const current = generation;
    busySlots.add(slot);
    slotStatus.delete(slot);
    refreshTab();
    try {
        const response = await fetch(`${API_URL}/badges/set`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({
                id: me,
                slot,
                emoji: checked.emoji,
                label: checked.label,
                link: checked.link,
                client: "phoenix",
            }),
        });
        if (!active || current !== generation) return;
        if (response.ok) {
            const url = emojiUrl(checked.emoji);
            if (url) {
                cache.lists.badges = [
                    ...cache.lists.badges.filter(item => !(item.id === me && item.slot === slot)),
                    { id: me, slot, emoji: url, label: checked.label, source: checked.emoji, link: checked.link },
                ];
            }
            edits.delete(slot);
            openSlots.delete(slot);
            applyOwnLevel();
            refreshSurfaces();
            showToast?.("Badge saved.", "success");
        } else {
            const message = await errorText(response, "Could not save the badge. Try again later.");
            slotStatus.set(slot, { kind: "error", text: message });
        }
    } catch {
        if (active && current === generation) {
            slotStatus.set(slot, { kind: "error", text: "Could not reach the server. Try again later." });
        }
    } finally {
        busySlots.delete(slot);
        if (active && current === generation) refreshTab();
    }
}

async function removeBadge(slot: number): Promise<void> {
    const me = currentUserId();
    if (!active || !me || busySlots.has(slot)) return;
    const badge = ownBadge(cache.lists.badges, me, slot);
    if (!badge) return;
    const auth = await authHeader();
    if (!auth) {
        slotStatus.set(slot, { kind: "error", text: "Connect Kittycord Cloud in settings first." });
        refreshTab();
        return;
    }
    const current = generation;
    busySlots.add(slot);
    slotStatus.delete(slot);
    refreshTab();
    try {
        const response = await fetch(`${API_URL}/badges/clear`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({ id: me, slot }),
        });
        if (!active || current !== generation) return;
        if (response.ok) {
            cache.lists.badges = cache.lists.badges.filter(item => !(item.id === me && item.slot === slot));
            edits.delete(slot);
            openSlots.delete(slot);
            applyOwnLevel();
            refreshSurfaces();
            showToast?.("Badge removed.", "success");
        } else {
            const message = await errorText(response, "Could not remove the badge. Try again later.");
            slotStatus.set(slot, { kind: "error", text: message });
        }
    } catch {
        if (active && current === generation) {
            slotStatus.set(slot, { kind: "error", text: "Could not reach the server. Try again later." });
        }
    } finally {
        busySlots.delete(slot);
        if (active && current === generation) refreshTab();
    }
}

async function saveStyle(style: RankStyle): Promise<void> {
    const me = currentUserId();
    if (!active || !me || styleSaving || !rewards || rewards.counted < 1) return;
    const previous = chosenStyle();
    if (previous === style) return;
    const auth = await authHeader();
    if (!auth) {
        styleError = "Connect Kittycord Cloud in settings first.";
        refreshTab();
        return;
    }
    const current = generation;
    styleChoice = style;
    styleError = null;
    styleSaving = true;
    refreshTab();
    try {
        const response = await fetch(`${API_URL}/invites/style`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({ id: me, style }),
        });
        if (!active || current !== generation) return;
        if (response.ok) {
            applyOwnLevel();
            refreshSurfaces();
        } else {
            styleChoice = previous;
            styleError = await errorText(response, "Could not save the rank style. Try again later.");
        }
    } catch {
        if (active && current === generation) {
            styleChoice = previous;
            styleError = "Could not reach the server. Try again later.";
        }
    } finally {
        styleSaving = false;
        if (active && current === generation) refreshTab();
    }
}

async function saveNameIcon(choice: NameIconChoice): Promise<void> {
    const me = currentUserId();
    if (!active || !me || nameIconSaving || !rewards || rewards.counted < 5) return;
    if (typeof choice === "number" && (rewards.counted < 10 || !ownBadge(cache.lists.badges, me, choice))) return;
    const previous = chosenNameIcon();
    if (previous === choice) return;
    const auth = await authHeader();
    if (!auth) {
        nameIconError = "Connect Kittycord Cloud in settings first.";
        refreshTab();
        return;
    }
    const current = generation;
    nameIconChoice = choice;
    nameIconError = null;
    nameIconSaving = true;
    refreshTab();
    try {
        const response = await fetch(`${API_URL}/invites/nameicon`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Authorization: auth },
            body: JSON.stringify({ id: me, choice }),
        });
        if (!active || current !== generation) return;
        if (response.ok) {
            applyOwnLevel();
            refreshSurfaces();
        } else {
            nameIconChoice = previous;
            nameIconError = await errorText(response, "Could not save the name icon. Try again later.");
        }
    } catch {
        if (active && current === generation) {
            nameIconChoice = previous;
            nameIconError = "Could not reach the server. Try again later.";
        }
    } finally {
        nameIconSaving = false;
        if (active && current === generation) refreshTab();
    }
}

function inlineWidth(children: Equicord.UiNode[], width: number, height: number): Equicord.UiNode {
    return { type: "row", width, height, children };
}

function previewNode(url: string | null, size: number): Equicord.UiNode {
    if (!url) return inlineWidth([], size, size);
    return { type: "image", src: url, size, radius: 0 };
}

function draftPreviewUrl(emoji: string): string | null {
    const text = emoji.trim();
    if (!text) return null;
    return emojiUrl(text);
}

function renderRewardSummary(): Equicord.UiNode | null {
    if (!rewards) return null;
    if (rewards.level === null) {
        return { type: "text", text: "Invite friends to unlock rewards.", size: 13, color: "muted" };
    }
    return {
        type: "row",
        gap: 10,
        align: "center",
        children: [
            { type: "image", src: rankIcon(chosenStyle(), rewards.level), size: 28, radius: 0 },
            {
                type: "stack",
                gap: 2,
                children: [
                    { type: "text", text: `${RANK_NAMES[rewards.level]} rank`, size: 14, weight: 600, color: "text" },
                    {
                        type: "text",
                        text: `${rewards.counted} counted invite${rewards.counted === 1 ? "" : "s"}, ${rewards.slots} badge slot${rewards.slots === 1 ? "" : "s"}`,
                        size: 12,
                        color: "muted",
                    },
                ],
            },
        ],
    };
}

function renderStyleSection(): Equicord.UiNode {
    const style = chosenStyle();
    const locked = !rewards || rewards.counted < 1 || rewards.level === null;
    const level: Rank = rewards?.level ?? "bronze";
    const tiles: Equicord.UiNode[] = RANK_STYLES.map(name => {
        const selected = style === name;
        return {
            type: "stack",
            gap: 4,
            align: "center",
            padding: 8,
            radius: 8,
            background: selected ? "#ffffff1a" : undefined,
            action: locked ? undefined : `style:${name}`,
            children: [
                { type: "image", src: rankIcon(name, level), size: 40, radius: 0 },
                {
                    type: "text",
                    text: STYLE_NAMES[name],
                    size: 12,
                    weight: selected ? 600 : 0,
                    color: selected ? "text" : "muted",
                },
            ],
        };
    });
    const currentPos = rankPosition(rewards?.level ?? null);
    const preview: Equicord.UiNode[] = RANKS.map(rank => ({
        type: "stack",
        gap: 2,
        align: "center",
        children: [
            { type: "image", src: rankIcon(style, rank), size: 22, radius: 0 },
            {
                type: "text",
                text: RANK_NAMES[rank],
                size: 11,
                color: rankPosition(rank) <= currentPos ? "text" : "muted",
            },
        ],
    }));
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Rank style", size: 13, weight: 600, color: "text" },
        {
            type: "text",
            text: locked ? "Unlocks with your first invite" : "Pick the style of your rank.",
            size: 13,
            color: "muted",
        },
        { type: "row", gap: 4, align: "center", children: tiles },
        { type: "row", gap: 12, align: "center", children: preview },
    ];
    if (styleError) children.push({ type: "text", text: styleError, size: 12, color: "danger" });
    return { type: "stack", gap: 8, children };
}

function nameIconOption(choice: NameIconChoice, label: string, preview: string | null, selected: boolean, disabled: boolean): Equicord.UiNode {
    const children: Equicord.UiNode[] = [];
    if (preview) children.push({ type: "image", src: preview, size: 18, radius: 0 });
    children.push({
        type: "text",
        text: label,
        size: 13,
        weight: selected ? 600 : 0,
        color: selected ? "text" : "muted",
    });
    return {
        type: "row",
        gap: 6,
        align: "center",
        paddingY: 6,
        paddingX: 10,
        radius: 6,
        background: selected ? "#ffffff1a" : undefined,
        action: disabled ? undefined : `nameicon:${choice}`,
        children,
    };
}

function renderNameIconSection(): Equicord.UiNode | null {
    if (!rewards || rewards.counted < 5 || rewards.level === null) return null;
    const badges = ownList();
    const chosen = activeNameIcon(chosenNameIcon(), rewards.counted, badges);
    const style = chosenStyle();
    const options: Equicord.UiNode[] = [
        nameIconOption("level", "Rank icon", rankIcon(style, rewards.level), chosen === "level", nameIconSaving),
        nameIconOption("off", "Off", null, chosen === "off", nameIconSaving),
    ];
    if (rewards.counted >= 10) {
        for (const badge of badges) {
            if (badge.source.startsWith("https://") && !trustedIconHost(badge.source)) continue;
            options.push(nameIconOption(badge.slot, badge.label, badge.emoji, chosen === badge.slot, nameIconSaving));
        }
    }
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Name icon", size: 13, weight: 600, color: "text" },
        { type: "text", text: "Shows next to your name in member lists and in chat.", size: 13, color: "muted" },
        { type: "row", gap: 6, align: "center", wrap: true, children: options },
    ];
    if (rewards.counted < 10) {
        children.push({ type: "text", text: "From 10 counted invites you can use one of your badges.", size: 12, color: "muted" });
    } else if (badges.some(badge => badge.source.startsWith("https://") && !trustedIconHost(badge.source))) {
        children.push({ type: "text", text: "Pictures work here from Discord, Tenor, Giphy, Imgur, ImgBB, Pinterest, Catbox and emoji.gg.", size: 12, color: "muted" });
    }
    if (nameIconError) children.push({ type: "text", text: nameIconError, size: 12, color: "danger" });
    return { type: "stack", gap: 8, children };
}

function slotLine(slot: number, preview: Equicord.UiNode, label: string, muted: boolean, button?: Equicord.UiNode): Equicord.UiNode {
    return {
        type: "row",
        gap: 12,
        align: "center",
        justify: "between",
        children: [
            {
                type: "row",
                gap: 12,
                align: "center",
                height: 40,
                children: [
                    inlineWidth([preview], 28, 28),
                    {
                        type: "stack",
                        gap: 0,
                        children: [
                            { type: "text", text: label, size: 14, weight: muted ? 0 : 600, color: muted ? "muted" : "text" },
                            { type: "text", text: `Slot ${slot + 1}`, size: 12, color: "muted" },
                        ],
                    },
                ],
            },
            ...(button ? [button] : []),
        ],
    };
}

function renderSlotRow(slot: number, badge: CustomBadge | null, canAdd: boolean): Equicord.UiNode {
    if (!openSlots.has(slot)) {
        return slotLine(slot, previewNode(badge ? badge.emoji : null, 28), badge ? badge.label : "Empty", !badge, {
            type: "button",
            id: `badge-${slot}-open`,
            label: badge ? "Edit" : "Add badge",
            variant: "secondary",
            size: "small",
            action: `badge-open:${slot}`,
            disabled: !badge && !canAdd,
        });
    }
    const draft = mergeDraft(draftFromBadge(badge), edits.get(slot));
    const busy = busySlots.has(slot);
    const status = slotStatus.get(slot);
    const preview = previewNode(draftPreviewUrl(draft.emoji), 28);
    const children: Equicord.UiNode[] = [
        slotLine(slot, preview, badge ? badge.label : "New badge", false, {
            type: "button",
            id: `badge-${slot}-close`,
            label: "Cancel",
            variant: "secondary",
            size: "small",
            action: `badge-close:${slot}`,
            disabled: busy,
        }),
        {
            type: "row",
            gap: 8,
            align: "center",
            children: [
                { type: "input", id: `badge-${slot}-emoji`, value: draft.emoji, placeholder: "Emoji or https image link", action: `badge-emoji:${slot}` },
                { type: "input", id: `badge-${slot}-label`, value: draft.label, placeholder: "Label", action: `badge-label:${slot}` },
            ],
        },
        {
            type: "row",
            gap: 8,
            align: "center",
            children: [
                { type: "input", id: `badge-${slot}-link`, value: draft.link, placeholder: "Link (optional)", action: `badge-link:${slot}` },
                {
                    type: "button",
                    id: `badge-${slot}-save`,
                    label: "Save",
                    variant: "secondary",
                    action: `badge-save:${slot}`,
                    disabled: busy || !draft.emoji.trim() || !draft.label.trim(),
                },
                {
                    type: "button",
                    id: `badge-${slot}-remove`,
                    label: "Remove",
                    variant: "danger_secondary",
                    action: `badge-remove:${slot}`,
                    disabled: busy || !badge,
                },
            ].slice(0, badge ? 3 : 2) as Equicord.UiNode[],
        },
    ];
    if (status) {
        children.push({ type: "text", text: status.text, size: 12, color: status.kind === "error" ? "danger" : "positive" });
    }
    return { type: "stack", gap: 6, children };
}

function renderLockedSlot(slot: number, unlockLine: string): Equicord.UiNode {
    return slotLine(slot, previewNode(null, 28), unlockLine, true);
}

function renderSlotsSection(): Equicord.UiNode {
    const badges = ownList();
    const slots = rewards ? rewards.slots : 5;
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Badge slots", size: 13, weight: 600, color: "text" },
    ];
    const capacity = rewards ? capacityLine(rewards.slots, badges.length) : null;
    if (capacity) children.push({ type: "text", text: capacity, size: 13, color: "muted" });
    if (rewardsError && !rewards) {
        children.push({ type: "notice", color: "danger", text: "Could not load your rewards. Try again later." });
    }
    if (!cache.badgesKnown) {
        children.push(cache.loading
            ? { type: "text", text: "Loading", size: 13, color: "muted" }
            : { type: "notice", color: "danger", text: "Could not load your badges. Try again later." });
        return { type: "stack", gap: 12, children };
    }
    const rows = slotRows(slots, badges, rewards?.welcome ?? false);
    for (const row of rows) {
        if (row.locked) {
            children.push(renderLockedSlot(row.slot, row.unlockLine ?? ""));
        } else {
            children.push(renderSlotRow(row.slot, row.badge, !rewards || badges.length < rewards.slots));
        }
    }
    return { type: "stack", gap: 12, children };
}

function render(): Equicord.UiNode {
    ensureTabLoaded();
    ensureFresh();
    const children: Equicord.UiNode[] = [
        { type: "heading", title: "Badges", description: "Everyone who uses Kittycord sees them on your profile." },
    ];
    if (!rewardsDone) {
        children.push({ type: "text", text: "Loading", size: 13, color: "muted" });
        return { type: "stack", gap: 14, children };
    }
    const summary = renderRewardSummary();
    if (summary) children.push(summary);
    if (rewards) children.push({ type: "divider" }, renderStyleSection());
    const nameIcon = renderNameIconSection();
    if (nameIcon) children.push(nameIcon);
    children.push({ type: "divider" }, renderSlotsSection());
    return { type: "stack", gap: 14, children };
}

function parseSlot(raw: string): number | null {
    if (!/^[0-4]$/.test(raw)) return null;
    return Number(raw);
}

function onAction(action: string, value?: string): void {
    if (action.startsWith("badge-")) {
        const [verb, payload = ""] = action.split(":");
        const slot = parseSlot(payload);
        if (slot === null) return;
        if (verb === "badge-emoji" || verb === "badge-label" || verb === "badge-link") {
            if (typeof value !== "string") return;
            const edit = edits.get(slot) ?? {};
            if (verb === "badge-emoji") edit.emoji = value;
            else if (verb === "badge-label") edit.label = value;
            else edit.link = value;
            edits.set(slot, edit);
            if (slotStatus.delete(slot)) refreshTab();
            return;
        }
        if (verb === "badge-open" || verb === "badge-close") {
            if (verb === "badge-open") openSlots.add(slot);
            else openSlots.delete(slot);
            edits.delete(slot);
            slotStatus.delete(slot);
            refreshTab();
            return;
        }
        if (verb === "badge-save") {
            void saveBadge(slot);
            return;
        }
        if (verb === "badge-remove") {
            void removeBadge(slot);
            return;
        }
        return;
    }
    if (action.startsWith("style:")) {
        const style = action.slice(6);
        if ((RANK_STYLES as readonly string[]).includes(style)) void saveStyle(style as RankStyle);
        return;
    }
    if (action.startsWith("nameicon:")) {
        const raw = action.slice(9);
        if (raw === "off" || raw === "level") {
            void saveNameIcon(raw);
        } else {
            const slot = parseSlot(raw);
            if (slot !== null) void saveNameIcon(slot);
        }
    }
}

definePlugin({
    name: "KittycordBadges",
    description: "Shows Kittycord team, supporter and custom badges on profiles, and the team tag.",
    tags: ["Appearance"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    userProfileBadges: [{
        id: "kittycord_badges",
        position: BadgePosition.START,
        getBadges({ userId }) {
            ensureFresh();
            return badgesFor(userId, cache.lists, settings.store.customBadges, settings.store.inviterBadges);
        },
    }],

    renderMemberListDecorator({ user, type }) {
        const items: Equicord.MemberListDecoration[] = [];
        const userId = typeof user?.id === "string" ? user.id : null;
        if (settings.store.memberTag && userId && type !== "dm") {
            ensureFresh();
            const tag = tagFor(userId, cache.lists.team);
            if (tag) items.push({ text: tag, color: TAG_COLOR });
        }
        if (settings.store.nameIcons && userId) {
            const icon = nameIcons.get(userId);
            if (icon) items.push({ icon: icon.url, size: 16, tooltip: inviterLabel(icon.level) });
            else ensureFresh();
        }
        return items.length ? items : null;
    },

    renderMessageDecoration({ message }) {
        if (!settings.store.nameIcons) return null;
        const userId = message?.author?.id;
        if (typeof userId !== "string") return null;
        const icon = nameIcons.get(userId);
        if (!icon) return null;
        return { type: "image", src: icon.url, size: 16, radius: 0 };
    },

    settingsTab: {
        id: "kittycord-badges",
        label: "Badges",
        icon: "icons/Star.svg",
        render,
        onAction,
    },

    start() {
        active = true;
        generation++;
        cache = createCache();
        nameIcons = new Map();
        tabLoaded = false;
        rewardsRetryAt = 0;
        rewards = null;
        rewardsError = false;
        rewardsDone = false;
        styleChoice = null;
        nameIconChoice = null;
        styleError = null;
        styleSaving = false;
        nameIconError = null;
        nameIconSaving = false;
        edits = new Map();
        slotStatus = new Map();
        busySlots = new Set();
        openSlots = new Set();
        applyDmTeamTag();
        ensureFresh();
    },

    stop() {
        active = false;
        generation++;
        cache = createCache();
        nameIcons = new Map();
        tabLoaded = false;
        rewards = null;
        rewardsDone = false;
        edits = new Map();
        slotStatus = new Map();
        busySlots = new Set();
        clearRefreshTimer();
        applyDmTeamTag();
    },
});
