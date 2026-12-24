import { updateMessage } from "@api/MessageUpdater";
import { MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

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

    updateMessage(data.channel_id, data.message_id, { poll });
}

definePlugin({
    name: "BetterPollDetails",
    description: "Shows poll percentages and vote counts before voting or expiration without disabling the ability to vote",
    authors: [EquicordDevs.lethied],
    tags: ["Chat", "Utility"],

    renderMessageAccessory({ message }) {
        const poll = message.poll ?? message.message_snapshots?.[0]?.message?.poll;
        if (!Array.isArray(poll?.answers)) return null;
        const counts = new Map<number, number>();
        let total = 0;
        for (const c of Array.isArray(poll.results?.answer_counts) ? poll.results.answer_counts : []) {
            if (typeof c?.id === "number" && typeof c?.count === "number") {
                counts.set(c.id, c.count);
                total += c.count;
            }
        }
        const rows: Equicord.UiNode[] = [];
        for (const ans of poll.answers) {
            if (typeof ans?.answer_id !== "number" || typeof ans?.poll_media?.text !== "string") continue;
            const n = counts.get(ans.answer_id) ?? 0;
            rows.push({
                type: "row",
                gap: 6,
                align: "center",
                children: [
                    { type: "text", text: ans.poll_media.text },
                    { type: "text", text: `${n} ${n === 1 ? "vote" : "votes"}, ${total > 0 ? Math.round((n / total) * 100) : 0}%`, color: "muted" },
                ],
            });
        }
        return rows.length ? { type: "stack", gap: 2, children: rows } : null;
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
