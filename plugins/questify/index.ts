import { defaultAudioNames, playAudio } from "@api/AudioPlayer";
import { addContextMenuItem } from "@api/ContextMenu";
import { showNotification } from "@api/Notifications";
import { RestAPI } from "@api/RestAPI";
import { addServerListElement, openServerListElementMenu, updateServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { openModal, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_QUEST_TILE_UNCLAIMED_COLOR = 2842239;
const DEFAULT_QUEST_TILE_CLAIMED_COLOR = 6105983;
const DEFAULT_QUEST_TILE_IGNORED_COLOR = 8334124;
const DEFAULT_QUEST_TILE_EXPIRED_COLOR = 2368553;

const VIDEO_QUEST_LEEWAY = 24;
const VIDEO_TASKS = new Set(["WATCH_VIDEO", "WATCH_VIDEO_ON_MOBILE"]);
const PLAY_TASKS = new Set(["PLAY_ON_DESKTOP", "PLAY_ON_DESKTOP_V2", "PLAY_ON_XBOX", "PLAY_ON_PLAYSTATION", "PLAY_ACTIVITY"]);

type QuestStatusGroup = "UNCLAIMED" | "CLAIMED" | "IGNORED" | "EXPIRED";
type QuestTermField = "all" | "questName" | "gameTitle" | "gamePublisher";

interface ActiveAutoComplete {
    questId: string;
    questName: string;
    taskType: string;
    kind: "watch" | "play";
    applicationId?: string;
    target: number;
    progress: number;
    cancelled: boolean;
    timer: number | null;
}

const TERM_PREFIX_FIELDS: Record<string, Exclude<QuestTermField, "all">> = {
    name: "questName",
    quest: "questName",
    game: "gameTitle",
    title: "gameTitle",
    pub: "gamePublisher",
    publisher: "gamePublisher",
};

const VALID_REWARD_TYPES = new Set([1, 2, 3, 4, 5]);
const VALID_TASK_TYPES = new Set([
    "WATCH_VIDEO",
    "WATCH_VIDEO_ON_MOBILE",
    "ACHIEVEMENT_IN_ACTIVITY",
    "ACHIEVEMENT_IN_GAME",
    "PLAY_ACTIVITY",
    "PLAY_ON_DESKTOP",
    "PLAY_ON_DESKTOP_V2",
    "STREAM_ON_DESKTOP",
    "PLAY_ON_PLAYSTATION",
    "PLAY_ON_XBOX",
]);

let running = false;
let searchQuery = "";
let questList: Equicord.CustomModalHandle | undefined;
let removeBtn: (() => void) | null = null;
const cleanups: (() => void)[] = [];
let fetchTimer: number | null = null;
let sequentialTimer: number | null = null;
let alertPlayer: Equicord.AudioPlayer | null = null;
const knownQuestIds = new Set<string>();
const notifiedCompletedQuests = new Set<string>();
const questCache = new Map<string, any>();
const activeAutoCompletes = new Map<string, ActiveAutoComplete>();
const questQueue: string[] = [];
let initialFetchDone = false;

function getIgnoredSet(): Set<string> {
    const raw = settings.store.ignoredQuestIDs;
    if (Array.isArray(raw)) return new Set(raw.map(String));
    if (raw && typeof raw === "object" && Array.isArray((raw as any).questIDs)) {
        return new Set((raw as any).questIDs.map(String));
    }
    return new Set();
}

function addIgnoredId(questId: string): void {
    const set = getIgnoredSet();
    set.add(questId);
    settings.store.ignoredQuestIDs = { questIDs: Array.from(set) };
}

function normalizeQuestName(quest: any): string {
    const raw = String(quest?.config?.messages?.quest_name ?? quest?.config?.messages?.questName ?? quest?.id ?? "Unknown").trim();
    return raw.toUpperCase().endsWith("QUEST") ? raw.slice(0, -5).trim() : raw;
}

function parseTerms(raw: string): Array<{ field: QuestTermField; value: string }> {
    const parsed: Array<{ field: QuestTermField; value: string }> = [];
    for (const entry of String(raw || "").split(",")) {
        const trimmed = entry.trim().toLowerCase();
        if (!trimmed) continue;
        const colonIdx = trimmed.indexOf(":");
        if (colonIdx > 0) {
            const prefix = trimmed.slice(0, colonIdx);
            const field = Object.prototype.hasOwnProperty.call(TERM_PREFIX_FIELDS, prefix)
                ? TERM_PREFIX_FIELDS[prefix]
                : null;
            if (field) {
                const value = trimmed.slice(colonIdx + 1).trim();
                if (value) parsed.push({ field, value });
                continue;
            }
        }
        parsed.push({ field: "all", value: trimmed });
    }
    return parsed;
}

function matchesTerms(quest: any, rawTerms: string): boolean {
    const terms = parseTerms(rawTerms);
    if (!terms.length) return false;
    const msgs = quest?.config?.messages ?? {};
    const fields = {
        questName: String(msgs.quest_name ?? msgs.questName ?? "").toLowerCase(),
        gameTitle: String(msgs.game_title ?? msgs.gameTitle ?? quest?.config?.application?.name ?? "").toLowerCase(),
        gamePublisher: String(msgs.game_publisher ?? msgs.gamePublisher ?? "").toLowerCase(),
    };
    return terms.some(({ field, value }) =>
        field === "all"
            ? fields.questName.includes(value) || fields.gameTitle.includes(value) || fields.gamePublisher.includes(value)
            : fields[field].includes(value),
    );
}

function canonicalCombinationSet(combos: unknown): Set<string> {
    const out = new Set<string>();
    if (!Array.isArray(combos)) return out;
    for (const raw of combos) {
        if (typeof raw !== "string") continue;
        const idx = raw.indexOf(":");
        if (idx === -1) continue;
        const a = raw.slice(0, idx);
        const b = raw.slice(idx + 1);
        const aNum = Number(a);
        const bNum = Number(b);
        if (VALID_REWARD_TYPES.has(aNum) && VALID_TASK_TYPES.has(b)) {
            out.add(`${aNum}:${b}`);
        } else if (VALID_TASK_TYPES.has(a) && VALID_REWARD_TYPES.has(bNum)) {
            out.add(`${bNum}:${a}`);
        }
    }
    return out;
}

function getQuestTasks(quest: any): Array<{ type: string; target: number; applications?: Array<{ id?: string }> }> {
    const taskCfg = quest?.config?.task_config_v2 ?? quest?.config?.taskConfigV2 ?? quest?.config?.task_config;
    const tasksObj = taskCfg?.tasks;
    if (!tasksObj || typeof tasksObj !== "object") return [];
    return Object.entries(tasksObj).map(([k, v]: [string, any]) => ({
        type: String(v?.type ?? k),
        target: Number(v?.target ?? 0),
        applications: Array.isArray(v?.applications) ? v.applications : undefined,
    }));
}

function getQuestRewardTypes(quest: any): number[] {
    const rewards = quest?.config?.rewards_config?.rewards ?? quest?.config?.rewardsConfig?.rewards ?? [];
    if (!Array.isArray(rewards)) return [];
    return rewards.map((r: any) => Number(r?.type)).filter(n => Number.isFinite(n));
}

function matchesCombinations(quest: any, combos: unknown): boolean {
    const set = canonicalCombinationSet(combos);
    if (!set.size) return false;
    const rewards = getQuestRewardTypes(quest);
    const tasks = getQuestTasks(quest).map(t => t.type);
    if (!rewards.length || !tasks.length) return false;
    const joinOp = String(quest?.config?.task_config_v2?.join_operator ?? quest?.config?.taskConfigV2?.joinOperator ?? "or").toLowerCase();
    const requiresAll = joinOp === "and";
    return rewards.every(rt =>
        requiresAll
            ? tasks.some(tt => set.has(`${rt}:${tt}`))
            : tasks.every(tt => set.has(`${rt}:${tt}`)),
    );
}

function hasUserProgress(quest: any): boolean {
    const st = quest?.user_status ?? quest?.userStatus;
    if (!st) return false;
    if (st.completed_at || st.completedAt || st.claimed_at || st.claimedAt || Number(st.stream_progress_seconds ?? st.streamProgressSeconds ?? 0) > 0) {
        return true;
    }
    const prog = st.progress;
    if (prog && typeof prog === "object") {
        for (const v of Object.values(prog) as any[]) {
            if ((typeof v?.value === "number" && v.value > 0) || Boolean(v?.completed_at || v?.completedAt)) {
                return true;
            }
        }
    }
    return false;
}

function getQuestStatusGroup(quest: any, ignored: Set<string>): QuestStatusGroup {
    const st = quest?.user_status ?? quest?.userStatus;
    if (st?.claimed_at || st?.claimedAt) return "CLAIMED";
    const expiresAt = Date.parse(String(quest?.config?.expires_at ?? quest?.config?.expiresAt ?? ""));
    const expired = Number.isFinite(expiresAt) && expiresAt <= Date.now() && !(st?.completed_at || st?.completedAt);
    if (expired) return "EXPIRED";
    if (ignored.has(String(quest?.id ?? ""))) return "IGNORED";
    return "UNCLAIMED";
}

function canAutoComplete(quest: any, ignored: Set<string>): boolean {
    const id = String(quest?.id ?? "");
    if (!id || activeAutoCompletes.has(id)) return false;
    if (ignored.has(id) || isHiddenByRelevancy(quest)) return false;
    if (getQuestStatusGroup(quest, ignored) !== "UNCLAIMED") return false;
    const st = quest?.user_status ?? quest?.userStatus;
    if (st?.completed_at || st?.completedAt) return false;
    return getQuestTasks(quest).some(t => VIDEO_TASKS.has(t.type) || PLAY_TASKS.has(t.type));
}

function sortBySubsort(quests: any[], subsort: string): any[] {
    const copy = [...quests];
    const ts = (v: unknown) => {
        const n = Date.parse(String(v ?? ""));
        return Number.isFinite(n) ? n : 0;
    };
    copy.sort((a, b) => {
        switch (subsort) {
            case "Recent ASC":
                return ts(a?.config?.starts_at ?? a?.config?.startsAt) - ts(b?.config?.starts_at ?? b?.config?.startsAt);
            case "Recent DESC":
                return ts(b?.config?.starts_at ?? b?.config?.startsAt) - ts(a?.config?.starts_at ?? a?.config?.startsAt);
            case "Expiring DESC":
                return ts(b?.config?.expires_at ?? b?.config?.expiresAt) - ts(a?.config?.expires_at ?? a?.config?.expiresAt);
            case "Claimed ASC":
                return ts(a?.user_status?.claimed_at ?? a?.userStatus?.claimedAt) - ts(b?.user_status?.claimed_at ?? b?.userStatus?.claimedAt);
            case "Claimed DESC":
                return ts(b?.user_status?.claimed_at ?? b?.userStatus?.claimedAt) - ts(a?.user_status?.claimed_at ?? a?.userStatus?.claimedAt);
            case "Expiring ASC":
            default:
                return ts(a?.config?.expires_at ?? a?.config?.expiresAt) - ts(b?.config?.expires_at ?? b?.config?.expiresAt);
        }
    });
    return copy;
}

function sortAndGroupQuests(quests: any[], ignored: Set<string>): any[] {
    const hiddenStatuses = new Set<string>(Array.isArray(settings.store.hiddenQuestStatuses) ? settings.store.hiddenQuestStatuses : []);
    const groups: Record<QuestStatusGroup, any[]> = { UNCLAIMED: [], CLAIMED: [], IGNORED: [], EXPIRED: [] };
    for (const q of quests) {
        const st = getQuestStatusGroup(q, ignored);
        if (hiddenStatuses.has(st)) continue;
        groups[st].push(q);
    }
    const order: QuestStatusGroup[] = Array.isArray(settings.store.questOrder) && settings.store.questOrder.length
        ? (settings.store.questOrder as QuestStatusGroup[])
        : ["UNCLAIMED", "CLAIMED", "IGNORED", "EXPIRED"];
    const subsorts: Record<QuestStatusGroup, string> = {
        UNCLAIMED: settings.store.unclaimedSubsort || "Expiring ASC",
        CLAIMED: settings.store.claimedSubsort || "Claimed DESC",
        IGNORED: settings.store.ignoredSubsort || "Recent DESC",
        EXPIRED: settings.store.expiredSubsort || "Expiring DESC",
    };
    const out: any[] = [];
    for (const group of order) {
        if (groups[group]) out.push(...sortBySubsort(groups[group], subsorts[group]));
    }
    return out;
}

function stopAlertPlayer(): void {
    if (!alertPlayer) return;
    try { alertPlayer.stop(); } catch {}
    try { alertPlayer.delete(); } catch {}
    alertPlayer = null;
}

function isPlayableAudio(raw: string): boolean {
    if (defaultAudioNames().includes(raw)) return true;
    try {
        return new URL(raw).protocol === "https:";
    } catch {
        return false;
    }
}

function playAlertSound(soundName: unknown, volumeRaw: unknown): void {
    if (typeof soundName !== "string") return;
    const url = soundName.trim();
    if (!url || !isPlayableAudio(url)) return;
    stopAlertPlayer();
    alertPlayer = playAudio(url, { volume: Math.max(0, Math.min(100, Number(volumeRaw))) });
}

function syncQuestButton(unclaimedCount?: number): void {
    if (!running) return;
    const count = unclaimedCount ?? (Number(settings.store.questButtonBadgeCount) || 0);
    const display = String(settings.store.questButtonDisplay || "always");
    const shouldShow =
        !settings.store.disableQuestsEverything &&
        display !== "never" &&
        (display !== "unclaimed" || count > 0);

    if (!shouldShow) {
        removeBtn?.();
        removeBtn = null;
        return;
    }

    const indicator = String(settings.store.questButtonIndicator || "both");
    const badgeColor = Number(settings.store.questButtonBadgeColor);
    const meta = {
        icon: "icons/Quests.svg",
        iconSize: 26,
        label: "Quests",
        tooltip: "Quests",
        selected: !!questList,
        badge: indicator === "badge" || indicator === "both" ? count : 0,
        badgeColor: Number.isFinite(badgeColor) ? `#${badgeColor.toString(16).padStart(6, "0")}` : undefined,
        badgeTextColor: Number.isFinite(badgeColor)
            && (0.299 * (badgeColor >> 16 & 255) + 0.587 * (badgeColor >> 8 & 255) + 0.114 * (badgeColor & 255)) / 255 >= 0.5
            ? "#000000"
            : "#ffffff",
        unread: count > 0 && (indicator === "pill" || indicator === "both"),
    };

    if (!removeBtn) {
        removeBtn = addServerListElement("questify-button", {
            ...meta,
            onClick() {
                runQuestButtonAction(settings.store.questButtonLeftClickAction);
            },
            onAuxClick() {
                runQuestButtonAction(settings.store.questButtonMiddleClickAction);
            },
            onContextMenu() {
                runQuestButtonAction(settings.store.questButtonRightClickAction);
            },
        });
    } else {
        updateServerListElement("questify-button", meta);
    }
}

function runQuestButtonAction(action: unknown): void {
    if (action === "open-quests") void fetchQuestsAndRenderModal();
    else if (action === "plugin-settings") openModal({ title: "Questify", size: "lg", body: { type: "plugin_settings", name: "Questify" } });
    else if (action === "context-menu") openServerListElementMenu("questify-button", questButtonMenu);
}

function questButtonMenu(): Equicord.UiMenuItem[] {
    const ignored = getIgnoredSet();
    const ignorable = Array.from(questCache.values()).filter(quest =>
        !ignored.has(String(quest?.id ?? ""))
        && !isHiddenByRelevancy(quest)
        && getQuestStatusGroup(quest, ignored) === "UNCLAIMED",
    );
    const recount = () => {
        if (questCache.size) formatQuestsList(Array.from(questCache.values()));
    };
    const items: Equicord.UiMenuItem[] = [
        {
            id: "mark-all-ignored",
            label: "Mark All Ignored",
            disabled: !ignorable.length,
            action() {
                settings.store.ignoredQuestIDs = { questIDs: [...ignored, ...ignorable.map(quest => String(quest.id))] };
                recount();
            },
        },
        {
            id: "reset-ignored-list",
            label: "Reset Ignored List",
            disabled: !ignored.size,
            action() {
                settings.store.ignoredQuestIDs = { questIDs: [] };
                recount();
            },
        },
    ];
    const queueable = Array.from(questCache.values()).filter(quest =>
        !questQueue.includes(String(quest.id)) && canAutoComplete(quest, ignored),
    );
    if (!settings.store.autoCompleteQuestsSimultaneously && queueable.length) {
        items.push({
            id: "queue-all-quests",
            label: "Queue All Quests",
            action() {
                questQueue.push(...queueable.map(quest => String(quest.id)));
                if (!activeAutoCompletes.size && sequentialTimer === null) startNextQueuedQuest();
            },
        });
    }
    if (activeAutoCompletes.size || questQueue.length) {
        items.push({ id: "clear-queue", label: "Clear Quest Queue", action: () => stopAllAutoCompletes(true) });
    }
    items.push({ id: "fetch-quests", label: "Fetch Quests", action: () => void pollQuests() });
    return items;
}

function restartPollTimer(): void {
    if (fetchTimer !== null) {
        clearInterval(fetchTimer);
        fetchTimer = null;
    }
    if (!running || settings.store.disableQuestsEverything) return;
    const intervalSec = Math.max(60, Number(settings.store.questFetchInterval) || 2700);
    fetchTimer = setInterval(() => {
        void pollQuests();
    }, intervalSec * 1000);
}

async function enrollInQuest(questId: string): Promise<boolean> {
    try {
        await RestAPI.post({
            url: `/quests/${questId}/enroll`,
            body: { location: 11, is_targeted: false, metadata_raw: null },
        });
        return true;
    } catch {
        return false;
    }
}

function matchesSettingsSearch(...terms: string[]): boolean {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return true;
    return terms.some(t => t.toLowerCase().includes(q));
}

function stopAutoComplete(questId: string, sendTerminal = true): boolean {
    const entry = activeAutoCompletes.get(questId);
    if (!entry) return false;
    entry.cancelled = true;
    if (entry.timer !== null) {
        clearTimeout(entry.timer);
        entry.timer = null;
    }
    activeAutoCompletes.delete(questId);
    if (sendTerminal && entry.kind === "play") {
        const body: Record<string, any> = { stream_key: `call:0:1`, terminal: true };
        if (entry.applicationId) body.application_id = entry.applicationId;
        void RestAPI.post({
            url: `/quests/${questId}/heartbeat`,
            body,
        }).catch(() => {});
    }
    return true;
}

function stopAllAutoCompletes(sendTerminal = true): void {
    questQueue.length = 0;
    if (sequentialTimer !== null) {
        clearTimeout(sequentialTimer);
        sequentialTimer = null;
    }
    for (const id of Array.from(activeAutoCompletes.keys())) {
        stopAutoComplete(id, sendTerminal);
    }
}

function scheduleNextSequentialQuest(completedQuestId: string): void {
    const cached = questCache.get(completedQuestId);
    if (cached) {
        cached.user_status = {
            ...(cached.user_status ?? {}),
            completed_at: new Date().toISOString(),
        };
    }
    if (running && questQueue.length) {
        startNextQueuedQuest();
        return;
    }
    if (
        !running
        || settings.store.disableQuestsEverything
        || !settings.store.autoCompleteQuests
        || settings.store.autoCompleteQuestsSimultaneously
        || activeAutoCompletes.size > 0
    ) {
        return;
    }

    const ignored = getIgnoredSet();
    const nextQuest = Array.from(questCache.values()).find(q =>
        String(q?.id ?? "") !== completedQuestId && !isNotificationPrevented(q) && canAutoComplete(q, ignored),
    );
    if (!nextQuest) return;

    if (sequentialTimer !== null) {
        clearTimeout(sequentialTimer);
        sequentialTimer = null;
    }
    const delayMs = settings.store.staggerSequentialAutoCompletes
        ? 5000 + Math.floor(Math.random() * 10000)
        : 0;
    if (delayMs > 0) {
        sequentialTimer = setTimeout(() => {
            sequentialTimer = null;
            if (!running || settings.store.disableQuestsEverything || !settings.store.autoCompleteQuests) return;
            void startAutoComplete(nextQuest);
        }, delayMs);
    } else {
        void startAutoComplete(nextQuest);
    }
}

function startNextQueuedQuest(): void {
    const questId = questQueue.shift();
    if (questId === undefined) return;
    const quest = questCache.get(questId);
    if (!quest || !canAutoComplete(quest, getIgnoredSet())) {
        startNextQueuedQuest();
        return;
    }
    void startAutoComplete(quest).then(failure => {
        if (failure) startNextQueuedQuest();
    });
}

async function startAutoComplete(quest: any): Promise<string> {
    const questId = String(quest?.id ?? "");
    if (!questId) return "Invalid quest ID.";
    if (activeAutoCompletes.has(questId)) return `Already auto-completing ${normalizeQuestName(quest)}.`;

    const tasks = getQuestTasks(quest);
    const task = tasks.find(t => VIDEO_TASKS.has(t.type) || PLAY_TASKS.has(t.type));
    if (!task) return `Quest ${normalizeQuestName(quest)} has no supported auto-complete task.`;

    const enrolled = Boolean(quest?.user_status?.enrolled_at ?? quest?.userStatus?.enrolledAt);
    if (!enrolled) {
        const ok = await enrollInQuest(questId);
        if (!ok) return `Failed to enroll in ${normalizeQuestName(quest)}.`;
    }

    const kind: "watch" | "play" = VIDEO_TASKS.has(task.type) ? "watch" : "play";
    const appIdRaw = task.applications?.[0]?.id ?? quest?.config?.application?.id;
    const applicationId = typeof appIdRaw === "string" && appIdRaw ? appIdRaw : undefined;
    const rawTarget = Math.max(1, task.target || 60);
    const target = kind === "watch" && settings.store.completeVideoQuestsQuicker
        ? Math.max(1, rawTarget - VIDEO_QUEST_LEEWAY)
        : rawTarget;
    const storedProg = Number(quest?.user_status?.progress?.[task.type]?.value ?? 0);

    const entry: ActiveAutoComplete = {
        questId,
        questName: normalizeQuestName(quest),
        taskType: task.type,
        kind,
        applicationId,
        target,
        progress: storedProg,
        cancelled: false,
        timer: null,
    };
    activeAutoCompletes.set(questId, entry);

    const step = async () => {
        if (!running || entry.cancelled || activeAutoCompletes.get(questId) !== entry) return;
        try {
            if (entry.kind === "watch") {
                const nextTs = Math.min(rawTarget, entry.progress + 7);
                const reachedTarget = nextTs >= target;
                const postTs = reachedTarget ? rawTarget : nextTs;
                await RestAPI.post({
                    url: `/quests/${questId}/video-progress`,
                    body: { timestamp: postTs },
                });
                entry.progress = postTs;
                if (reachedTarget || entry.progress >= rawTarget) {
                    stopAutoComplete(questId, false);
                    showToast?.(`Questify: completed ${entry.questName}!`, "success");
                    scheduleNextSequentialQuest(questId);
                    return;
                }
                entry.timer = setTimeout(() => void step(), 7000);
            } else {
                const res = await RestAPI.post<any>({
                    url: `/quests/${questId}/heartbeat`,
                    body: {
                        ...(entry.applicationId ? { application_id: entry.applicationId } : {}),
                        terminal: false,
                    },
                });
                const updatedProg = Number(res.body?.progress?.[task.type]?.value ?? (entry.progress + 20));
                entry.progress = updatedProg;
                if (res.body?.completed_at || entry.progress >= target) {
                    stopAutoComplete(questId, true);
                    showToast?.(`Questify: completed ${entry.questName}!`, "success");
                    scheduleNextSequentialQuest(questId);
                    return;
                }
                entry.timer = setTimeout(() => void step(), 20000);
            }
        } catch {
            stopAutoComplete(questId, false);
            showToast?.(`Questify: auto-complete failed for ${entry.questName}.`, "danger");
            if (running) startNextQueuedQuest();
        }
    };

    void step();
    return `Started ${kind} auto-complete for ${entry.questName} (${Math.round(entry.progress)}/${target}s).`;
}

const settings = definePluginSettings({
    migrationVersion: { type: OptionType.NUMBER, description: "The current migration version of the settings.", default: 2, hidden: true },
    acknowledgedNotices: { type: OptionType.CUSTOM, description: "One-time notices that the user has acknowledged.", default: {}, hidden: true },
    settingsSearch: {
        type: OptionType.COMPONENT,
        description: "Search Questify settings.",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    {
                        type: "input",
                        id: "questify-search",
                        value: searchQuery,
                        placeholder: "Filter Questify settings...",
                        action: "search",
                    },
                    {
                        type: "text",
                        text: searchQuery
                            ? `Filtering sections matching "${searchQuery}".`
                            : `Questify manages Discord Quests visibility, notifications, sorting, and auto-completion (${activeAutoCompletes.size} active).`,
                        color: "muted",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "search") searchQuery = value ?? "";
        },
    },
    questFeatures: {
        type: OptionType.COMPONENT,
        description: "Select which Quest features to disable.",
        render(): Equicord.UiNode | null {
            const items: Array<{ keywords: string[]; node: Equicord.UiNode }> = [
                { keywords: ["disable all quest features", "everything"], node: { type: "switch", id: "q-all", label: "Disable all Quest features", value: Boolean(settings.store.disableQuestsEverything), action: "toggle-all" } },
                { keywords: ["sponsored banner", "quests page"], node: { type: "switch", id: "q-banner", label: "Disable sponsored banner on Quests page", value: Boolean(settings.store.disableSponsoredBanner), action: "toggle-banner" } },
                { keywords: ["account panel", "promo popup"], node: { type: "switch", id: "q-promo", label: "Disable account panel Quest promo popup", value: Boolean(settings.store.disableAccountPanelPromo), action: "toggle-promo" } },
                { keywords: ["account panel", "progress"], node: { type: "switch", id: "q-progress", label: "Disable account panel Quest progress", value: Boolean(settings.store.disableAccountPanelQuestProgress), action: "toggle-progress" } },
                { keywords: ["orbs", "profile badges"], node: { type: "switch", id: "q-badges", label: "Disable Quest & Orbs profile badges", value: Boolean(settings.store.disableOrbsAndQuestsBadges), action: "toggle-badges" } },
                { keywords: ["friends list", "promo"], node: { type: "switch", id: "q-friends", label: "Disable Friends List Quest promo", value: Boolean(settings.store.disableFriendsListPromo), action: "toggle-friends" } },
                { keywords: ["members list", "promo"], node: { type: "switch", id: "q-members", label: "Disable Members List Quest promo", value: Boolean(settings.store.disableMembersListPromo), action: "toggle-members" } },
                { keywords: ["auto-enroll", "auto enroll", "eligible"], node: { type: "switch", id: "q-auto-enroll", label: "Auto-enroll in eligible Quests", value: Boolean(settings.store.autoEnrollQuests), action: "toggle-auto-enroll" } },
                { keywords: ["auto-complete", "auto complete", "eligible"], node: { type: "switch", id: "q-auto-complete", label: "Auto-complete eligible Quests", value: Boolean(settings.store.autoCompleteQuests), action: "toggle-auto-complete" } },
            ];
            const visible = items.filter(item => matchesSettingsSearch("quest features", ...item.keywords)).map(item => item.node);
            if (!visible.length) return null;
            return {
                type: "stack",
                gap: 6,
                children: visible,
            };
        },
        onAction(action: string) {
            if (action === "toggle-all") {
                settings.store.disableQuestsEverything = !settings.store.disableQuestsEverything;
                if (settings.store.disableQuestsEverything) stopAllAutoCompletes(true);
                syncQuestButton();
                restartPollTimer();
            } else if (action === "toggle-banner") settings.store.disableSponsoredBanner = !settings.store.disableSponsoredBanner;
            else if (action === "toggle-promo") settings.store.disableAccountPanelPromo = !settings.store.disableAccountPanelPromo;
            else if (action === "toggle-progress") settings.store.disableAccountPanelQuestProgress = !settings.store.disableAccountPanelQuestProgress;
            else if (action === "toggle-badges") settings.store.disableOrbsAndQuestsBadges = !settings.store.disableOrbsAndQuestsBadges;
            else if (action === "toggle-friends") settings.store.disableFriendsListPromo = !settings.store.disableFriendsListPromo;
            else if (action === "toggle-members") settings.store.disableMembersListPromo = !settings.store.disableMembersListPromo;
            else if (action === "toggle-auto-enroll") settings.store.autoEnrollQuests = !settings.store.autoEnrollQuests;
            else if (action === "toggle-auto-complete") settings.store.autoCompleteQuests = !settings.store.autoCompleteQuests;
        },
    },
    disableQuestsEverything: { type: OptionType.BOOLEAN, description: "Disable all Quest features.", default: false, restartNeeded: true, hidden: true },
    disableSponsoredBanner: { type: OptionType.BOOLEAN, description: "Disable the sponsored banner on the Quest page.", default: false, hidden: true },
    disableAccountPanelPromo: { type: OptionType.BOOLEAN, description: "Disable the promoted Quest popup above your account panel.", default: true, hidden: true },
    disableAccountPanelQuestProgress: { type: OptionType.BOOLEAN, description: "Disable active and completed Quest progress above your account panel.", default: false, restartNeeded: true, hidden: true },
    disableOrbsAndQuestsBadges: { type: OptionType.BOOLEAN, description: "Disable the Quest badge on user profiles.", default: false, restartNeeded: true, hidden: true },
    disableFriendsListPromo: { type: OptionType.BOOLEAN, description: "Disable the promotion of Quests for games played by friends.", default: true, restartNeeded: true, hidden: true },
    disableMembersListPromo: { type: OptionType.BOOLEAN, description: "Disable the actively playing icon in members list items.", default: true, restartNeeded: true, hidden: true },
    allowChangingDangerousSettings: { type: OptionType.BOOLEAN, description: "Allow changing dangerous settings.", default: false, hidden: true },
    resumeInterruptedQuests: { type: OptionType.BOOLEAN, description: "Resume auto-completing Quests after a reload or restart.", default: false, restartNeeded: true, hidden: true },
    makeMobileVideoQuestsDesktopCompatible: { type: OptionType.BOOLEAN, description: "Make mobile-only Video Quests compatible with desktop.", default: false, restartNeeded: true, hidden: true },
    hideNonAutoCompletableQuests: { type: OptionType.BOOLEAN, description: "Hide incomplete Quests without a supported and enabled auto-complete task.", default: false, hidden: true },
    autoEnrollQuests: { type: OptionType.BOOLEAN, description: "Automatically enroll in eligible available Quests on successful fetches while Discord is running.", default: false, hidden: true },
    autoCompleteQuests: { type: OptionType.BOOLEAN, description: "Automatically enroll in and complete eligible available Quests with supported and enabled task types on successful fetches while Discord is running.", default: false, hidden: true },
    staggerSequentialAutoCompletes: { type: OptionType.BOOLEAN, description: "Stagger sequentially auto-completing Quests with 5s-3m delays.", default: true, hidden: true },
    autoCompleteQuestsSimultaneously: { type: OptionType.BOOLEAN, description: "Simultaneously auto-complete Quests rather than sequentially.", default: false, restartNeeded: true, hidden: true },
    completeVideoQuestsQuicker: { type: OptionType.BOOLEAN, description: "Use Discord's progress leeway and elapsed enrollment time for Video Quest auto-completion.", default: false, restartNeeded: true, hidden: true },
    preventVideoQuestsPausing: { type: OptionType.BOOLEAN, description: "Prevent pausing the video when the Quest modal loses focus.", default: false, restartNeeded: true, hidden: true },
    autoCompleteQuestCombinations: { type: OptionType.CUSTOM, description: "Which reward and task combinations to auto-complete.", default: [], restartNeeded: true, hidden: true },
    questRelevancy: {
        type: OptionType.COMPONENT,
        description: "Filter which Quests are eligible for various Questify settings.",
        render(): Equicord.UiNode | null {
            if (!matchesSettingsSearch("quest relevancy filters", "mute notification terms", "hidden quest terms", "filter", "relevancy")) {
                return null;
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Quest Relevancy Filters", description: "Comma-separated terms (optional prefixes: name:, game:, pub:) to mute or hide matching Quests." },
                    { type: "input", id: "q-mute-terms", value: settings.store.preventNotificationTerms || "", placeholder: "Mute notification terms (comma-separated)", action: "set-mute-terms" },
                    { type: "input", id: "q-hide-terms", value: settings.store.hiddenQuestTerms || "", placeholder: "Hidden quest terms (comma-separated)", action: "set-hide-terms" },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-mute-terms") settings.store.preventNotificationTerms = value ?? "";
            else if (action === "set-hide-terms") settings.store.hiddenQuestTerms = value ?? "";
        },
    },
    preventNotificationCombinations: { type: OptionType.CUSTOM, description: "Reward and task combinations ignored by Quest Button visibility, badge count, and new Quest alerts.", default: [], hidden: true },
    preventNotificationTerms: { type: OptionType.STRING, description: "Comma-separated terms ignored by Quest Button visibility, badge count, and new Quest alerts.", default: "", hidden: true },
    hiddenQuestCombinations: { type: OptionType.CUSTOM, description: "Reward and task combinations hidden from the Quests page and ignored by all Questify settings.", default: [], hidden: true },
    hiddenQuestTerms: { type: OptionType.STRING, description: "Comma-separated terms hidden from the Quests page and ignored by all Questify settings.", default: "", hidden: true },
    questButton: {
        type: OptionType.COMPONENT,
        description: "Customize the Quest button in the server list.",
        render(): Equicord.UiNode | null {
            if (!matchesSettingsSearch("quest button", "server list", "pill", "badge", "unclaimed", "indicator", "display")) {
                return null;
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Quest Button", description: "Configure the server list Quest button." },
                    {
                        type: "select",
                        id: "q-btn-display",
                        value: String(settings.store.questButtonDisplay || "always"),
                        options: [
                            { label: "Always show", value: "always" },
                            { label: "Only when unclaimed Quests exist", value: "unclaimed" },
                            { label: "Never show", value: "never" },
                        ],
                        action: "set-display",
                    },
                    {
                        type: "select",
                        id: "q-btn-indicator",
                        value: String(settings.store.questButtonIndicator || "both"),
                        options: [
                            { label: "Pill & Badge", value: "both" },
                            { label: "Badge only", value: "badge" },
                            { label: "Pill only", value: "pill" },
                            { label: "None", value: "none" },
                        ],
                        action: "set-indicator",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-display" && value) {
                settings.store.questButtonDisplay = value;
                syncQuestButton();
            } else if (action === "set-indicator" && value) {
                settings.store.questButtonIndicator = value;
                syncQuestButton();
            }
        },
    },
    questButtonDisplay: { type: OptionType.CUSTOM, description: "Which display type to use for the Quest button in the server list.", default: "always" as string, restartNeeded: true, hidden: true },
    questButtonIndicator: { type: OptionType.CUSTOM, description: "Which display type to use for the unclaimed indicator on the Quest button in the server list.", default: "both" as string, hidden: true },
    questButtonBadgeCount: { type: OptionType.NUMBER, description: "The current number of relevant unclaimed Quests.", default: 0, hidden: true },
    questButtonBadgeColor: { type: OptionType.NUMBER, description: "The color of the Quest button badge in the server list.", default: DEFAULT_QUEST_TILE_UNCLAIMED_COLOR, hidden: true },
    questButtonLeftClickAction: { type: OptionType.CUSTOM, description: "The action to perform when left-clicking the Quest button in the server list.", default: "open-quests", hidden: true },
    questButtonMiddleClickAction: { type: OptionType.CUSTOM, description: "The action to perform when middle-clicking the Quest button in the server list.", default: "plugin-settings", hidden: true },
    questButtonRightClickAction: { type: OptionType.CUSTOM, description: "The action to perform when right-clicking the Quest button in the server list.", default: "context-menu", hidden: true },
    questNotifications: {
        type: OptionType.COMPONENT,
        description: "Configure Quest completed and new Quest detected notifications.",
        render(): Equicord.UiNode | null {
            if (!matchesSettingsSearch("quest notifications", "notify", "complete", "new quests", "excluded")) {
                return null;
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Quest Notifications" },
                    { type: "switch", id: "q-notif-complete", label: "Notify when a Quest completes", value: Boolean(settings.store.notifyOnQuestComplete), action: "toggle-complete" },
                    { type: "switch", id: "q-notif-new", label: "Notify when new Quests are detected", value: Boolean(settings.store.notifyOnNewQuests), action: "toggle-new" },
                    { type: "switch", id: "q-notif-excl", label: "Notify on new excluded Quests", value: Boolean(settings.store.notifyOnNewExcludedQuests), action: "toggle-excl" },
                ],
            };
        },
        onAction(action: string) {
            if (action === "toggle-complete") settings.store.notifyOnQuestComplete = !settings.store.notifyOnQuestComplete;
            else if (action === "toggle-new") settings.store.notifyOnNewQuests = !settings.store.notifyOnNewQuests;
            else if (action === "toggle-excl") settings.store.notifyOnNewExcludedQuests = !settings.store.notifyOnNewExcludedQuests;
        },
    },
    notifyOnQuestComplete: { type: OptionType.BOOLEAN, description: "Show a notification when a Quest is completed.", default: true, hidden: true },
    notifyOnNewQuests: { type: OptionType.BOOLEAN, description: "Show a notification when new Quests are detected.", default: true, hidden: true },
    notifyOnNewExcludedQuests: { type: OptionType.BOOLEAN, description: "Show a notification when new excluded Quests are detected.", default: false, hidden: true },
    questCompletedAlertSound: { type: OptionType.CUSTOM, description: "Optional https:// audio URL to play when a Quest is completed.", default: "", hidden: true },
    questCompletedAlertVolume: { type: OptionType.NUMBER, description: "The volume for the Quest completed alert sound.", default: 100, hidden: true },
    questFetchInterval: { type: OptionType.NUMBER, description: "The interval in seconds to fetch Quests from Discord.", default: 2700, hidden: true },
    newQuestAlertSound: { type: OptionType.CUSTOM, description: "Optional https:// audio URL to play when new Quests are detected.", default: "", hidden: true },
    newQuestAlertVolume: { type: OptionType.NUMBER, description: "The volume for the new Quest alert sound.", default: 100, hidden: true },
    newExcludedQuestAlertSound: { type: OptionType.CUSTOM, description: "The sound to play when new excluded Quests are detected.", default: null, hidden: true },
    newExcludedQuestAlertVolume: { type: OptionType.NUMBER, description: "The volume for the new excluded Quest alert sound.", default: 100, hidden: true },
    questTiles: {
        type: OptionType.COMPONENT,
        description: "Customize the appearance of Quest tiles in the Quests page.",
        render(): Equicord.UiNode | null {
            if (!matchesSettingsSearch("quest tiles", "gradient", "preload", "assets", "appearance")) {
                return null;
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Quest Tiles" },
                    {
                        type: "select",
                        id: "q-tile-gradient",
                        value: settings.store.questTileGradient || "intense",
                        options: [
                            { label: "Intense", value: "intense" },
                            { label: "Default", value: "default" },
                            { label: "Black", value: "black" },
                            { label: "Hide", value: "hide" },
                        ],
                        action: "set-gradient",
                    },
                    { type: "switch", id: "q-tile-preload", label: "Preload Quest tile assets", value: Boolean(settings.store.questTilePreload), action: "toggle-preload" },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-gradient" && value) settings.store.questTileGradient = value;
            else if (action === "toggle-preload") settings.store.questTilePreload = !settings.store.questTilePreload;
        },
    },
    questTileUnclaimedColor: { type: OptionType.CUSTOM, description: "The color of unclaimed Quest tiles in the Quests page.", default: { enabled: true, color: DEFAULT_QUEST_TILE_UNCLAIMED_COLOR }, hidden: true },
    questTileClaimedColor: { type: OptionType.CUSTOM, description: "The color of claimed Quest tiles in the Quests page.", default: { enabled: true, color: DEFAULT_QUEST_TILE_CLAIMED_COLOR }, hidden: true },
    questTileIgnoredColor: { type: OptionType.CUSTOM, description: "The color of ignored Quest tiles in the Quests page.", default: { enabled: true, color: DEFAULT_QUEST_TILE_IGNORED_COLOR }, hidden: true },
    questTileExpiredColor: { type: OptionType.CUSTOM, description: "The color of expired Quest tiles in the Quests page.", default: { enabled: true, color: DEFAULT_QUEST_TILE_EXPIRED_COLOR }, hidden: true },
    questTileGradient: { type: OptionType.STRING, description: "Style of the gradient used in the Quest tiles.", default: "intense", hidden: true },
    questTilePreload: { type: OptionType.BOOLEAN, description: "Attempt to preload the assets for the Quest tiles.", default: true, hidden: true },
    reorderQuests: {
        type: OptionType.COMPONENT,
        description: "Sort Quests by their status.",
        render(): Equicord.UiNode | null {
            if (!matchesSettingsSearch("quest ordering", "reorder", "sort", "expiring", "recent", "filters")) {
                return null;
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Quest Ordering" },
                    {
                        type: "select",
                        id: "q-unclaimed-sort",
                        value: settings.store.unclaimedSubsort || "Expiring ASC",
                        options: [
                            { label: "Expiring Soonest", value: "Expiring ASC" },
                            { label: "Expiring Latest", value: "Expiring DESC" },
                            { label: "Most Recent", value: "Recent DESC" },
                            { label: "Oldest First", value: "Recent ASC" },
                        ],
                        action: "set-unclaimed-sort",
                    },
                    { type: "switch", id: "q-rem-sort", label: "Remember last Quests page sort", value: Boolean(settings.store.rememberQuestPageSort), action: "toggle-rem-sort" },
                    { type: "switch", id: "q-rem-filter", label: "Remember last Quests page filters", value: Boolean(settings.store.rememberQuestPageFilters), action: "toggle-rem-filter" },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-unclaimed-sort" && value) settings.store.unclaimedSubsort = value;
            else if (action === "toggle-rem-sort") settings.store.rememberQuestPageSort = !settings.store.rememberQuestPageSort;
            else if (action === "toggle-rem-filter") settings.store.rememberQuestPageFilters = !settings.store.rememberQuestPageFilters;
        },
    },
    questOrder: { type: OptionType.CUSTOM, description: "Sort order for Quest status groups.", default: ["UNCLAIMED", "CLAIMED", "IGNORED", "EXPIRED"], hidden: true },
    hiddenQuestStatuses: { type: OptionType.CUSTOM, description: "Quest status groups to hide.", default: [], hidden: true },
    unclaimedSubsort: { type: OptionType.STRING, description: "Subsort method for unclaimed Quests.", default: "Expiring ASC", hidden: true },
    claimedSubsort: { type: OptionType.STRING, description: "Subsort method for claimed Quests.", default: "Claimed DESC", hidden: true },
    ignoredSubsort: { type: OptionType.STRING, description: "Subsort method for ignored Quests.", default: "Recent DESC", hidden: true },
    expiredSubsort: { type: OptionType.STRING, description: "Subsort method for expired Quests.", default: "Expiring DESC", hidden: true },
    isOnQuestsPage: { type: OptionType.BOOLEAN, description: "Whether the user is currently on the Quests page.", default: false, hidden: true },
    rememberQuestPageSort: { type: OptionType.BOOLEAN, description: "Remember the last used sort on the Quests page.", default: true, hidden: true },
    rememberQuestPageFilters: { type: OptionType.BOOLEAN, description: "Remember the last used filters on the Quests page.", default: true, hidden: true },
    lastQuestPageSort: { type: OptionType.STRING, description: "Remember the last used sort on the Quests page.", default: "questify", hidden: true },
    lastQuestPageFilters: { type: OptionType.CUSTOM, description: "Remember the last used filters on the Quests page.", default: {}, hidden: true },
    ignoredQuestIDs: { type: OptionType.CUSTOM, description: "An array of Quest IDs that are ignored.", default: { questIDs: [] as string[] }, hidden: true },
    resumeQuestIDs: { type: OptionType.CUSTOM, description: "An array of Quest IDs that are being or are queued to be auto-completed in the background.", default: {}, hidden: true },
});

function isHiddenByRelevancy(quest: any): boolean {
    if (hasUserProgress(quest) || activeAutoCompletes.has(String(quest?.id ?? ""))) return false;
    return matchesCombinations(quest, settings.store.hiddenQuestCombinations) || matchesTerms(quest, settings.store.hiddenQuestTerms);
}

function isNotificationPrevented(quest: any): boolean {
    if (hasUserProgress(quest) || activeAutoCompletes.has(String(quest?.id ?? ""))) return false;
    return matchesCombinations(quest, settings.store.preventNotificationCombinations) || matchesTerms(quest, settings.store.preventNotificationTerms);
}

function formatQuestsList(rawQuests: any[], checkNew: boolean = false): { count: number; lines: string[]; } {
    const ignored = getIgnoredSet();
    for (const q of rawQuests) {
        if (q?.id) questCache.set(String(q.id), q);
    }

    const visible = rawQuests.filter(q => !ignored.has(String(q?.id ?? "")) && !isHiddenByRelevancy(q));
    const newlyDetected: any[] = [];
    for (const q of visible) {
        const id = String(q?.id ?? "");
        if (!id) continue;
        if (checkNew && initialFetchDone && !knownQuestIds.has(id) && !isNotificationPrevented(q)) {
            newlyDetected.push(q);
        }
        knownQuestIds.add(id);
    }
    initialFetchDone = true;

    if (newlyDetected.length > 0) {
        if (settings.store.notifyOnNewQuests) {
            const firstName = normalizeQuestName(newlyDetected[0]);
            showNotification({
                title: newlyDetected.length === 1 ? "New Quest Detected!" : "New Quests Detected!",
                body: newlyDetected.length === 1
                    ? `The ${firstName} Quest is now available.`
                    : `${newlyDetected.length} new Quests are now available.`,
            });
        }
        playAlertSound(settings.store.newQuestAlertSound, settings.store.newQuestAlertVolume);
    }

    const unclaimedQuests = visible.filter(quest => {
        if (isNotificationPrevented(quest)) return false;
        return getQuestStatusGroup(quest, ignored) === "UNCLAIMED";
    });
    settings.store.questButtonBadgeCount = unclaimedQuests.length;
    syncQuestButton(unclaimedQuests.length);

    if (checkNew && (settings.store.autoEnrollQuests || settings.store.autoCompleteQuests)) {
        for (const q of unclaimedQuests) {
            const id = String(q?.id ?? "");
            const enrolled = Boolean(q?.user_status?.enrolled_at ?? q?.userStatus?.enrolledAt);
            const completed = Boolean(q?.user_status?.completed_at ?? q?.userStatus?.completedAt);
            if (!id || completed) continue;
            if (settings.store.autoCompleteQuests && !activeAutoCompletes.has(id)) {
                void startAutoComplete(q);
                if (!settings.store.autoCompleteQuestsSimultaneously) break;
            } else if (settings.store.autoEnrollQuests && !enrolled) {
                void enrollInQuest(id);
            }
        }
    }

    const sorted = sortAndGroupQuests(visible, ignored);
    const lines = sorted.slice(0, 15).map(q => {
        const id = String(q?.id ?? "");
        const name = normalizeQuestName(q);
        const st = q?.user_status ?? q?.userStatus;
        const auto = activeAutoCompletes.get(id);
        let status = st?.claimed_at
            ? "Claimed"
            : st?.completed_at
                ? "Completed"
                : auto
                    ? `Auto-Completing (${Math.round(auto.progress)}/${auto.target}s)`
                    : st?.enrolled_at
                        ? "Enrolled"
                        : "Available";
        const claimBy = st?.completed_at && !st?.claimed_at
            ? (q?.config?.rewards_config?.rewards_expire_at ?? q?.config?.rewardsConfig?.rewardsExpireAt)
            : null;
        if (claimBy) {
            status += ` · claim by ${String(claimBy).slice(0, 10)}`;
        }
        return `• ${name} (${id}) [${status}]`;
    });
    return { count: sorted.length, lines };
}

async function pollQuests(): Promise<void> {
    if (!running || settings.store.disableQuestsEverything) return;
    try {
        const res = await RestAPI.get<{ quests?: any[] }>("/quests/@me");
        if (!running) return;
        if (Array.isArray(res.body?.quests)) {
            formatQuestsList(res.body.quests, true);
        }
    } catch {
        // Ignore background poll failure
    }
}

async function fetchQuestsAndRenderModal(): Promise<void> {
    try {
        const res = await RestAPI.get<any>("/quests/@me");
        const raw: any[] = Array.isArray(res.body?.quests) ? res.body.quests : [];
        const { count, lines } = formatQuestsList(raw, false);
        if (!lines.length) {
            showToast?.("Questify: no active Quests available.", "info");
            return;
        }
        if (!running || questList) return;
        const title = `Active Discord Quests (${count})`;
        const modal = openModal({
            title,
            size: "md",
            body: { type: "scroll", id: "questify-active", height: 320, children: lines.map(text => ({ type: "text", text })) },
            footer: [{ id: "close", label: "Close", action: "__eq_close__" }],
            onClose() {
                questList = undefined;
                syncQuestButton();
            },
        });
        if (!modal.native) return void showAlert(title, lines.join("\n"));
        questList = modal;
        syncQuestButton();
    } catch {
        showToast?.("Questify: failed to fetch quests.", "danger");
    }
}

const QUEST_SNOWFLAKE_RE = /^\d{17,20}$/;

function extractQuestId(event: Equicord.UiClickEvent): string | null {
    for (const candidate of [event.value, event.target]) {
        if (typeof candidate === "string" && QUEST_SNOWFLAKE_RE.test(candidate.trim())) {
            return candidate.trim();
        }
    }
    return null;
}

async function runQuestContextAction(action: "enroll" | "ignore" | "copy", qid: string): Promise<void> {
    if (action === "enroll") {
        const ok = await enrollInQuest(qid);
        showToast?.(ok ? `Enrolled in Quest ${qid}.` : `Failed to enroll in Quest ${qid}.`, ok ? "success" : "danger");
    } else if (action === "ignore") {
        addIgnoredId(qid);
        showToast?.(`Ignored Quest ${qid}.`, "info");
    } else if (copyToClipboard?.(qid)) {
        showToast?.(`Copied Quest ID ${qid}`, "success");
    }
}

async function openQuestPickerModal(action: "enroll" | "ignore" | "copy"): Promise<void> {
    if (questCache.size === 0) {
        try {
            const res = await RestAPI.get<any>("/quests/@me");
            if (!running) return;
            const raw: any[] = Array.isArray(res.body?.quests) ? res.body.quests : [];
            formatQuestsList(raw, false);
        } catch {
            // Fall through to empty-cache guidance
        }
    }
    if (!running) return;

    const quests = Array.from(questCache.values());
    if (!quests.length) {
        showToast?.("Questify: no active quests loaded.", "info");
        return;
    }

    const actionLabels = {
        enroll: { title: "Enroll in Quest", btn: "Enroll", variant: "primary" as const },
        ignore: { title: "Mark Quest as Ignored", btn: "Ignore", variant: "danger_secondary" as const },
        copy: { title: "Copy Quest ID", btn: "Copy ID", variant: "secondary" as const },
    }[action];

    const rows: Equicord.UiNode[] = quests.slice(0, 30).map((q: any) => {
        const qid = String(q?.id ?? "");
        const name = normalizeQuestName(q);
        return {
            type: "row",
            gap: 8,
            align: "center",
            justify: "between",
            paddingX: 8,
            paddingY: 6,
            radius: 6,
            hover: true,
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [
                        { type: "text", text: name, size: 13, weight: 600, color: "text" },
                        { type: "text", text: qid, size: 11, color: "muted" },
                    ],
                },
                {
                    type: "button",
                    id: `quest-pick-${action}-${qid}`,
                    label: actionLabels.btn,
                    variant: actionLabels.variant,
                    size: "small",
                    action: `pick:${qid}`,
                },
            ],
        };
    });

    const modal = openModal({
        title: actionLabels.title,
        size: "md",
        body: {
            type: "scroll",
            id: "questify-picker-scroll",
            height: 320,
            gap: 4,
            paddingY: 4,
            children: rows,
        },
        footer: [
            {
                id: "questify-picker-close",
                label: "Close",
                variant: "secondary",
                action: "__eq_close__",
            },
        ],
        onAction(act) {
            if (!act.startsWith("pick:")) return;
            const pickedId = act.slice("pick:".length);
            if (!QUEST_SNOWFLAKE_RE.test(pickedId)) return;
            modal.close();
            void runQuestContextAction(action, pickedId);
        },
    });
}

definePlugin({
    name: "Questify",
    description: "Enhance specific Quest features, disable annoyances, or completely remove Quests.",
    tags: ["Appearance", "Customisation", "Privacy", "Utility"],
    authors: [EquicordDevs.Etorix],
    settings,

    start() {
        running = true;
        syncQuestButton();
        restartPollTimer();
        cleanups.push(
            addContextMenuItem("quests-entry", {
                id: "questify-enroll-in-quest",
                label: "Enroll in Quest",
                icon: "icons/Quests.svg",
                async onClick(event) {
                    const qid = extractQuestId(event);
                    if (!qid) {
                        await openQuestPickerModal("enroll");
                        return;
                    }
                    await runQuestContextAction("enroll", qid);
                },
            }),
            addContextMenuItem("quests-entry", {
                id: "questify-ignore-quest",
                label: "Mark as Ignored",
                icon: "icons/EyeSlash.svg",
                onClick(event) {
                    const qid = extractQuestId(event);
                    if (!qid) {
                        void openQuestPickerModal("ignore");
                        return;
                    }
                    void runQuestContextAction("ignore", qid);
                },
            }),
            addContextMenuItem("quests-entry", {
                id: "questify-copy-quest-id",
                label: "Copy Quest ID",
                icon: "icons/Copy.svg",
                onClick(event) {
                    const qid = extractQuestId(event);
                    if (!qid) {
                        void openQuestPickerModal("copy");
                        return;
                    }
                    void runQuestContextAction("copy", qid);
                },
            }),
        );
    },

    onBeforeRestRequest(request) {
        if (settings.store.disableQuestsEverything && /\/quests(?:\/|$)/.test(request.url)) {
            return { cancel: true };
        }
    },

    gateway: {
        QUESTS_USER_STATUS_UPDATE(data: any) {
            if (!running || settings.store.disableQuestsEverything) return;
            const userStatus = data?.user_status ?? data?.userStatus;
            const questId = String(userStatus?.quest_id ?? userStatus?.questId ?? "");
            const claimedAt = Boolean(userStatus?.claimed_at ?? userStatus?.claimedAt);
            const completedAtStr = userStatus?.completed_at ?? userStatus?.completedAt;
            const completedRecently = completedAtStr
                ? Date.now() - Date.parse(completedAtStr) <= 5000
                : false;

            if (questId && completedRecently && !claimedAt && !notifiedCompletedQuests.has(questId)) {
                notifiedCompletedQuests.add(questId);
                const cached = questCache.get(questId);
                const label = cached ? normalizeQuestName(cached) : questId;
                if (settings.store.notifyOnQuestComplete) {
                    showNotification({
                        title: "Quest Completed!",
                        body: `Quest ${label} has been completed and is ready to claim.`,
                    });
                }
                playAlertSound(settings.store.questCompletedAlertSound, settings.store.questCompletedAlertVolume);
            }

            void pollQuests();
        },
    },

    stop() {
        running = false;
        questList?.close();
        questList = undefined;
        stopAlertPlayer();
        stopAllAutoCompletes(true);
        while (cleanups.length) cleanups.pop()?.();
        removeBtn?.();
        removeBtn = null;
        if (fetchTimer !== null) {
            clearInterval(fetchTimer);
            fetchTimer = null;
        }
        knownQuestIds.clear();
        notifiedCompletedQuests.clear();
        questCache.clear();
        initialFetchDone = false;
    },
});
