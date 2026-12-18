import { addContextMenuItem } from "@api/ContextMenu";
import { addProfileSection } from "@api/ProfileSections";
import { RestAPI } from "@api/RestAPI";
import { RelationshipStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const OUTGOING_REQUEST = 4;
const outgoing = new Map<string, string>(); // userId -> username
const inFlight = new Set<string>();
const cleanups: (() => void)[] = [];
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
    if (!isOutgoingFriendRequest(userId)) {
        showToast?.("No outgoing friend request found for this user.", "info");
        return;
    }
    if (inFlight.has(userId)) return;
    inFlight.add(userId);
    const label = outgoing.get(userId) ?? UserStore.getUser(userId)?.username ?? userId;
    RestAPI.del({ url: `/users/@me/relationships/${userId}` })
        .then(() => {
            outgoing.delete(userId);
            syncProfileSections();
            showToast?.(`Cancelled friend request to ${label}.`, "success");
        })
        .catch(() => showToast?.("Failed to cancel friend request.", "danger"))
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

    start() {
        running = true;
        cleanups.splice(0).forEach(fn => fn());
        for (const navId of ["user-profile-overflow-menu", "user-context"] as const) {
            cleanups.push(
                addContextMenuItem(navId, {
                    id: "vc-cancel-outgoing-friend-request",
                    label: "Cancel Outgoing Friend Request",
                    icon: "icons/UserMinus.svg",
                    danger: true,
                    render: ({ userId }) => userId && isOutgoingFriendRequest(userId) ? {} : null,
                    onClick(event) {
                        if (!event.userId) return;
                        cancelOutgoingFriendRequest(event.userId);
                    },
                }),
            );
        }
        syncProfileSections();
    },

    stop() {
        running = false;
        cleanups.splice(0).forEach(fn => fn());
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
