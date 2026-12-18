import { updateMessage } from "@api/MessageUpdater";
import { MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const SUFFIX_RE = /\s*\(\d+ votes?, \d+%\)$/;

function stripSuffix(text: string): string {
    return text.replace(SUFFIX_RE, "");
}

function enrichPoll(msg: Record<string, any>): boolean {
    const poll = msg?.poll;
    let changed = false;
    if (poll && Array.isArray(poll.answers)) {
        const answerCounts = Array.isArray(poll.results?.answer_counts) ? poll.results.answer_counts : [];
        const counts = new Map<number, number>();
        let total = 0;
        for (const c of answerCounts) {
            if (typeof c?.id === "number" && typeof c?.count === "number") {
                counts.set(c.id, c.count);
                total += c.count;
            }
        }

        for (const ans of poll.answers) {
            const rawText = ans?.poll_media?.text;
            if (typeof ans?.answer_id !== "number" || typeof rawText !== "string") continue;
            const base = stripSuffix(rawText);
            const n = counts.get(ans.answer_id) ?? 0;
            const nextText = total > 0
                ? `${base} (${n} ${n === 1 ? "vote" : "votes"}, ${Math.round((n / total) * 100)}%)`
                : base;
            if (nextText !== rawText) {
                ans.poll_media.text = nextText;
                changed = true;
            }
        }
    }

    if (Array.isArray(msg?.message_snapshots)) {
        for (const snap of msg.message_snapshots) {
            if (snap?.message && enrichPoll(snap.message)) {
                changed = true;
            }
        }
    }
    return changed;
}

function handlePollVoteDelta(data: { channel_id?: string; message_id?: string; answer_id?: number; user_id?: string; }, delta: 1 | -1): void {
    if (typeof data?.channel_id !== "string" || typeof data?.message_id !== "string" || typeof data?.answer_id !== "number") return;
    const msg = MessageStore.getMessage(data.channel_id, data.message_id);
    if (!msg?.poll || !Array.isArray(msg.poll.answers)) return;

    const poll = JSON.parse(JSON.stringify(msg.poll));
    if (!poll.results) poll.results = { is_finalized: false, answer_counts: [] };
    if (!Array.isArray(poll.results.answer_counts)) poll.results.answer_counts = [];

    const isMe = typeof data.user_id === "string" && String(UserStore.getCurrentUser()?.id ?? "") === data.user_id;
    const existing = poll.results.answer_counts.find((c: any) => c?.id === data.answer_id);
    if (existing) {
        existing.count = Math.max(0, Number(existing.count ?? 0) + delta);
        if (isMe) existing.me_voted = delta > 0;
    } else if (delta > 0) {
        poll.results.answer_counts.push({ id: data.answer_id, count: 1, me_voted: isMe });
    }

    if (enrichPoll({ poll })) {
        updateMessage(data.channel_id, data.message_id, { poll });
    }
}

definePlugin({
    name: "BetterPollDetails",
    description: "Shows poll percentages and vote counts before voting or expiration without disabling the ability to vote",
    authors: [EquicordDevs.lethied],
    tags: ["Chat", "Utility"],

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (enrichPoll(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (enrichPoll(msg)) return msg;
        },
    },

    gateway: {
        MESSAGE_POLL_VOTE_ADD(data: any) {
            handlePollVoteDelta(data, 1);
        },
        MESSAGE_POLL_VOTE_REMOVE(data: any) {
            handlePollVoteDelta(data, -1);
        },
    },
});
