import { addProfileSection } from "@api/ProfileSections";
import { RestAPI } from "@api/RestAPI";
import { RelationshipStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const OUTGOING_REQUEST = 4;
const outgoing = new Map<string, string>(); // userId -> username
const inFlight = new Set<string>();
const profileSectionCleanups = new Map<string, () => void>();
let running = false;

function syncProfileSections(): void {
    for (const [uid, dispose] of profileSectionCleanups) {
        if (!running || !outgoing.has(uid)) {
            dispose();
            profileSectionCleanups.delete(uid);
        }
    }
    if (!running) return;
    for (const uid of outgoing.keys()) {
        if (profileSectionCleanups.has(uid)) continue;
        const dispose = addProfileSection(
            `vc-cancel-outgoing-friend-request-${uid}`,
            {
                label: "Cancel Outgoing Friend Request",
                tooltip: "Cancel Outgoing Friend Request",
                icon: "icons/UserMinus.svg",
                color: "danger",
                userId: uid,
                onClick() {
                    cancelOutgoingFriendRequest(uid);
                },
            },
            uid,
        );
        profileSectionCleanups.set(uid, dispose);
    }
}

function isOutgoingFriendRequest(userId: string): boolean {
    return outgoing.has(userId) || RelationshipStore.getRelationship(userId)?.type === OUTGOING_REQUEST;
}

function cancelOutgoingFriendRequest(userId: string): void {
    if (!isOutgoingFriendRequest(userId) || inFlight.has(userId)) return;
    inFlight.add(userId);
    RestAPI.del({ url: `/users/@me/relationships/${userId}` })
        .then(() => {
            outgoing.delete(userId);
            syncProfileSections();
        })
        .catch(() => {})
        .finally(() => inFlight.delete(userId));
}

function updateRelationship(r: { id?: string; type?: number; user?: { username?: string } }): void {
    if (typeof r?.id !== "string") return;
    if (r.type === OUTGOING_REQUEST) {
        outgoing.set(r.id, r.user?.username ?? UserStore.getUser(r.id)?.username ?? r.id);
    } else {
        outgoing.delete(r.id);
    }
    syncProfileSections();
}

definePlugin({
    name: "CancelFriendRequest",
    description: "Adds a way to cancel outgoing friend requests from profiles.",
    authors: [EquicordDevs.omaw],
    tags: ["Utility"],

    contextMenus: {
        "user-profile-overflow-menu"(children, { userId }) {
            if (!userId || !isOutgoingFriendRequest(userId)) return;

            children.push({
                id: "vc-cancel-outgoing-friend-request",
                label: "Cancel Outgoing Friend Request",
                onClick: () => cancelOutgoingFriendRequest(userId),
            });
        },
    },

    start() {
        running = true;
        syncProfileSections();
    },

    stop() {
        running = false;
        syncProfileSections();
        outgoing.clear();
        inFlight.clear();
    },

    gateway: {
        READY(data: { relationships?: { id?: string; type?: number; user?: { username?: string } }[]; users?: { id?: string; username?: string }[] }) {
            outgoing.clear();
            const names = new Map<string, string>();
            if (Array.isArray(data?.users)) {
                for (const u of data.users) {
                    if (typeof u?.id === "string" && typeof u?.username === "string") names.set(u.id, u.username);
                }
            }
            if (Array.isArray(data?.relationships)) {
                for (const r of data.relationships) {
                    if (r?.type === OUTGOING_REQUEST && typeof r.id === "string") {
                        outgoing.set(r.id, r.user?.username ?? names.get(r.id) ?? UserStore.getUser(r.id)?.username ?? r.id);
                    }
                }
            }
            syncProfileSections();
        },
        RELATIONSHIP_ADD(r: { id?: string; type?: number; user?: { username?: string } }) {
            updateRelationship(r);
        },
        RELATIONSHIP_UPDATE(r: { id?: string; type?: number; user?: { username?: string } }) {
            updateRelationship(r);
        },
        RELATIONSHIP_REMOVE(r: { id?: string }) {
            if (typeof r?.id === "string") {
                outgoing.delete(r.id);
                syncProfileSections();
            }
        },
    },
});
