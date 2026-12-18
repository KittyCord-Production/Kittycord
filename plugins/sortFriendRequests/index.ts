import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STORE_KEY = "SortFriendRequests_receivedAt";
const SORT_FRIENDS_CSS = `
.vc-sortFriends-wrapper {
    display: flex;
    flex-direction: row;
    justify-content: space-between;
    align-items: center;
    width: 100%;
    margin-right: 0.5em;
}
.vc-sortFriends-tooltip {
    max-width: none;
    white-space: nowrap;
}
.vc-sortFriends-date {
    color: var(--text-muted);
    font-family: var(--font-code);
}
`;

let running = false;
let disposeStyle: (() => void) | null = null;
let receivedAt: Record<string, number> = {};

const settings = definePluginSettings({
    showDates: {
        type: OptionType.BOOLEAN,
        description: "Show dates on friend requests",
        default: false,
        restartNeeded: true,
    },
});

function parseSince(since: unknown): number | null {
    if (typeof since === "number" && Number.isFinite(since)) return since;
    if (typeof since === "string" && since) {
        const ms = Date.parse(since);
        if (Number.isFinite(ms)) return ms;
    }
    return null;
}

definePlugin({
    name: "SortFriends",
    description: "Sorts friend requests by date of receipt",
    tags: ["Friends", "Organisation"],
    authors: [Devs.Megu, EquicordDevs.CallMeGii],
    isVencord: true,
    isModified: true,
    settings,

    async start() {
        running = true;
        disposeStyle = registerStyle("sort-friend-requests", SORT_FRIENDS_CSS);
        const saved = await DataStore.get<Record<string, number>>(STORE_KEY);
        if (running && saved && typeof saved === "object") {
            receivedAt = { ...saved, ...receivedAt };
        }
    },

    stop() {
        running = false;
        disposeStyle?.();
        disposeStyle = null;
        receivedAt = {};
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.relationships) || data.relationships.length < 2) return;
            const pending: any[] = [];
            const others: any[] = [];
            for (const rel of data.relationships) {
                const t = Number(rel?.type);
                if (t === 3 || t === 4) pending.push(rel);
                else others.push(rel);
            }
            if (pending.length < 2) return;
            pending.sort((a, b) => {
                const ta = parseSince(a?.since) ?? receivedAt[String(a?.id ?? a?.user_id ?? "")] ?? 0;
                const tb = parseSince(b?.since) ?? receivedAt[String(b?.id ?? b?.user_id ?? "")] ?? 0;
                return tb - ta;
            });
            data.relationships = [...others, ...pending];
            return data;
        },
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.relationships)) return;
            let dirty = false;
            const activePending = new Set<string>();
            for (const rel of data.relationships) {
                const id = String(rel?.id ?? rel?.user_id ?? "");
                if (!id) continue;
                const type = Number(rel?.type);
                if (type === 3 || type === 4) {
                    activePending.add(id);
                    const since = parseSince(rel?.since);
                    if (since && receivedAt[id] !== since) {
                        receivedAt[id] = since;
                        dirty = true;
                    } else if (!receivedAt[id]) {
                        receivedAt[id] = Date.now();
                        dirty = true;
                    }
                } else if (receivedAt[id]) {
                    delete receivedAt[id];
                    dirty = true;
                }
            }
            for (const id of Object.keys(receivedAt)) {
                if (!activePending.has(id)) {
                    delete receivedAt[id];
                    dirty = true;
                }
            }
            if (dirty) void DataStore.set(STORE_KEY, receivedAt);
        },
        RELATIONSHIP_ADD(data: Record<string, any>) {
            const id = String(data?.id ?? data?.user_id ?? "");
            if (!id) return;
            const type = Number(data?.type);
            if (type === 3 || type === 4) {
                const since = parseSince(data?.since);
                if (since) {
                    receivedAt[id] = since;
                    void DataStore.set(STORE_KEY, receivedAt);
                } else if (!receivedAt[id]) {
                    receivedAt[id] = Date.now();
                    void DataStore.set(STORE_KEY, receivedAt);
                }
            } else {
                if (receivedAt[id]) {
                    delete receivedAt[id];
                    void DataStore.set(STORE_KEY, receivedAt);
                }
            }
        },
        RELATIONSHIP_REMOVE(data: Record<string, any>) {
            const id = String(data?.id ?? data?.user_id ?? "");
            if (!id) return;
            if (receivedAt[id]) {
                delete receivedAt[id];
                void DataStore.set(STORE_KEY, receivedAt);
            }
        },
    },
});
