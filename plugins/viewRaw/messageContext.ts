import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { log } from "@utils/Logger";

type Message = Record<string, any>;

/** Resolve exactly the selected message, including when it is outside the shared cache. */
export async function getContextMessage(
    { channelId, messageId }: { channelId?: string; messageId?: string; },
): Promise<Message | undefined> {
    if (!channelId || !messageId) return;
    const cached = MessageStore.getMessage(channelId, messageId);
    if (cached?.id === messageId) return cached;
    return getRestMessage(channelId, messageId);
}

export async function getRestMessage(channelId: string, messageId: string): Promise<Message | undefined> {
    try {
        const { body } = await RestAPI.get<Message[]>({
            url: "/channels/" + channelId + "/messages",
            query: { around: messageId, limit: 1 },
        });
        return Array.isArray(body) ? body.find(message => message?.id === messageId) : undefined;
    } catch {
        log.warn("Could not load selected message");
        return undefined;
    }
}
