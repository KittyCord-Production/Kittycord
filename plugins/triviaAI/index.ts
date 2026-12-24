import { sendBotMessage } from "@api/Commands";
import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    apiKey: {
        type: OptionType.STRING,
        description: "API Key.",
        default: "",
        placeholder: "Enter API Key here for your AI endpoint.",
        componentProps: {
            type: "password",
        },
    },
    model: {
        type: OptionType.STRING,
        description: "AI Model to use.",
        default: "google/gemini-3-flash-preview",
        placeholder: "e.g. google/gemini-3-flash-preview, inception/mercury, openai/gpt-5.2-chat, etc.",
    },
    systemPrompt: {
        type: OptionType.STRING,
        description: "System Prompt for the AI. Placeholders: {current_user}, {current_time}",
        default: "You are a helpful assistant who answers questions for the user in a concise and short way while using the least amount of words and punctuation.\nCurrent user: {current_user}\nCurrent time: {current_time}",
        placeholder: "Enter system prompt.",
        multiline: true,
    },
    maxTokens: {
        type: OptionType.NUMBER,
        description: "Maximum number of tokens in the response.",
        default: 500,
    },
    endpoint: {
        type: OptionType.STRING,
        description: "OpenAI Compatible AI Endpoint.",
        default: "https://openrouter.ai/api/v1/chat/completions",
        placeholder: "Enter your OpenAI compatible AI endpoint here.",
    },
    endpointPermission: {
        type: OptionType.COMPONENT,
        render: () => null,
    },
    context: {
        type: OptionType.NUMBER,
        description: "Number of previous messages to include as context.",
        default: 0,
    },
    passMessageAuthorName: {
        type: OptionType.BOOLEAN,
        description: "Prepend the author's name to the message content when passing it to the AI. This can help the AI distinguish between different users in a conversation.",
        default: true,
    },
    treatSelfAsAssistant: {
        type: OptionType.BOOLEAN,
        description: "When enabled, your own messages will be treated as assistant messages in the context. This causes some models to start generating fanfic.",
        default: false,
    },
    mode: {
        type: OptionType.SELECT,
        description: "How should answers be handled?",
        options: [
            { label: "Auto Reply", value: "autoreply" },
            { label: "Replace Chatbar Text", value: "chatbar", default: true },
            { label: "Clyde", value: "bot" },
        ],
    },
    supportImages: {
        type: OptionType.BOOLEAN,
        description: "Pass images to the AI for context (if any). This is not supported by all models.",
        default: true,
    },
    sendImagesAsBase64: {
        type: OptionType.BOOLEAN,
        description: "Send images to the AI as base64.",
        default: false,
    },
});

type PromptPart = { type: "text"; text: string; } | { type: "image_url"; image_url: { url: string; }; };
type PromptMessage = { role: "user" | "assistant"; content: string | PromptPart[]; };

function buildPrompt(message: Record<string, any>, ownId: string | undefined, selected: boolean): PromptMessage | undefined {
    const text: string[] = typeof message.content === "string" && message.content.trim() ? [message.content] : [];
    const urls = new Set<string>();
    for (const embed of message.embeds ?? []) {
        const fields = Array.isArray(embed.fields)
            ? embed.fields.map((field: { name?: string; rawName?: string; value?: string; rawValue?: string; }) => {
                const name = field.name ?? field.rawName;
                const value = field.value ?? field.rawValue;
                return name && value ? `**${name}**: ${value}` : null;
            })
            : [];
        const title = embed.title ?? embed.rawTitle;
        const description = embed.description ?? embed.rawDescription;
        const embedParts = [
            embed.provider?.name ? `> ${embed.provider.name}` : null,
            embed.author?.name ? `**${embed.author.name}**` : null,
            title ? `## ${title}` : null,
            typeof description === "string" && description.trim() ? description : null,
            ...fields,
            embed.footer?.text ? `_${embed.footer.text}_` : null,
        ].filter((part): part is string => typeof part === "string" && Boolean(part.trim()));
        if (embedParts.length) text.push(embedParts.join("\n"));
        if (settings.store.supportImages) {
            for (const image of [embed.image, embed.thumbnail, ...(embed.images ?? [])]) {
                const url = image?.proxy_url || image?.proxyURL || image?.url;
                if (typeof url === "string" && url.startsWith("https://")) urls.add(url);
            }
        }
    }
    if (settings.store.supportImages) {
        for (const attachment of message.attachments ?? []) {
            const url = attachment.proxy_url || attachment.url;
            if (attachment.content_type?.startsWith("image/") && typeof url === "string" && url.startsWith("https://")) {
                urls.add(url);
            }
        }
    }
    if (!text.length && !urls.size) return;
    const ownMessage = Boolean(ownId && message.author?.id === ownId);
    if (!ownMessage && settings.store.passMessageAuthorName) {
        const name = message.author?.username || "Unknown";
        if (text.length) text[0] = `${name}: ${text[0]}`;
        else text.push(`${name}:`);
    }
    const combined = text.join("\n\n");
    const parts: PromptPart[] = [...urls].map(url => ({ type: "image_url", image_url: { url } }));
    if (combined && parts.length) parts.unshift({ type: "text", text: combined });
    return {
        role: !selected && ownMessage && settings.store.treatSelfAsAssistant ? "assistant" : "user",
        content: parts.length ? parts : combined,
    };
}

async function queryAi(channelId: string, prompt: PromptMessage[], messageId?: string): Promise<void> {
    const apiKey = (settings.store.apiKey || "").trim();
    const endpoint = (settings.store.endpoint || "https://openrouter.ai/api/v1/chat/completions").trim();
    const model = (settings.store.model || "").trim();
    if (!apiKey || !endpoint || !model) {
        showToast?.("TriviaAI: API settings are incomplete.", "critical");
        return;
    }
    const me = UserStore.getCurrentUser();
    const sys = (settings.store.systemPrompt || "")
        .replaceAll("{current_user}", me?.username || "Unknown User")
        .replaceAll("{current_time}", new Date().toString());

    const res = await fetch(endpoint, {
        method: "POST",
        headers: {
            "Content-Type": "application/json",
            Authorization: `Bearer ${apiKey}`,
        },
        body: JSON.stringify({
            model,
            max_tokens: Number(settings.store.maxTokens) || 500,
            messages: [
                { role: "system", content: sys },
                ...prompt,
            ],
        }),
    });
    const rawBody = await res.text();
    let data: { error?: { message?: string; }; choices?: { message?: { content?: string; }; }[]; } = {};
    try {
        data = JSON.parse(rawBody);
    } catch { }
    if (!res.ok || data.error) {
        const errMsg = data.error?.message ?? rawBody ?? `Status ${res.status}`;
        log.error(`API Error: ${errMsg}`);
        showToast?.(errMsg, "critical");
        return;
    }
    const answer = String(data.choices?.[0]?.message?.content ?? "");
    if (!answer.trim()) {
        log.warn("no response from AI model");
        return;
    }
    if (settings.store.mode === "autoreply") {
        const body: Equicord.Json = messageId ? {
            content: answer,
            message_reference: { channel_id: channelId, message_id: messageId },
        } : { content: answer };
        await RestAPI.post({ url: `/channels/${channelId}/messages`, body });
    } else if (settings.store.mode === "chatbar") {
        insertTextIntoChatInputBox(answer);
    } else if (settings.store.mode === "bot") {
        sendBotMessage(channelId, answer);
    }
}

async function handleTriviaClick(event: Equicord.UiClickEvent): Promise<void> {
    const channelId = event.channelId || "";
    const msg = await getContextMessage(event);
    if (!channelId || !msg) return;

    const ownId = UserStore.getCurrentUser()?.id;
    const question = buildPrompt(msg, ownId, true);
    if (!question) return;

    const contextCount = Math.max(0, Math.trunc(Number(settings.store.context) || 0));
    const context = contextCount ? MessageStore.getMessages(channelId, 200)
        .filter(candidate => typeof candidate.id === "string" && (
            candidate.id.length < msg.id.length
            || (candidate.id.length === msg.id.length && candidate.id < msg.id)
        ))
        .sort((a, b) => (a.id.length !== b.id.length ? a.id.length - b.id.length : a.id.localeCompare(b.id)))
        .slice(-contextCount)
        .map(candidate => buildPrompt(candidate, ownId, false))
        .filter((entry): entry is PromptMessage => entry !== undefined) : [];
    let prompt = [...context, question];
    if (settings.store.sendImagesAsBase64) {
        prompt = await Promise.all(prompt.map(async entry => {
            if (typeof entry.content === "string") return entry;
            const content = await Promise.all(entry.content.map(async part => {
                if (part.type !== "image_url") return part;
                try {
                    const res = await fetch(part.image_url.url);
                    if (!res.ok) return null;
                    let binary = "";
                    const bytes = await res.bytes();
                    for (let i = 0; i < bytes.length; i += 0x8000) {
                        binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
                    }
                    return { type: "image_url", image_url: { url: `data:${res.headers.get("content-type") ?? "image/png"};base64,${btoa(binary)}` } } as PromptPart;
                } catch (e) {
                    log.warn("failed to convert image to base64", e);
                    return null;
                }
            }));
            return { ...entry, content: content.filter((part): part is PromptPart => part !== null) };
        }));
    }
    try {
        await queryAi(channelId, prompt, msg.id);
    } catch (e) {
        log.error("Error getting response from AI model", e);
        showToast?.("Error getting response from AI model", "critical");
    }
}

function hasQuestion(msg: Record<string, any>): boolean {
    const hasImage = settings.store.supportImages && msg.attachments?.some((att: any) => att.content_type?.startsWith("image/"));
    return Boolean(msg.content?.trim() || msg.embeds?.length || hasImage);
}

const messageCtxPatch: NavContextMenuPatchCallback = (children, { channelId, messageId }) => {
    const msg = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
    if (msg && !hasQuestion(msg)) return;
    const group = findGroupChildrenByChildId("copy-text", children);
    if (!group) return;
    group.splice(group.findIndex(row => row.id === "copy-text") + 1, 0, {
        id: "vc-trivia-ai",
        label: "Answer With AI",
        icon: "icons/Robot.svg",
        onClick: handleTriviaClick,
    } as Equicord.ContextMenuRow);
};

definePlugin({
    name: "TriviaAI",
    description: "A plugin that helps you answer trivia questions using AI.",
    tags: ["Appearance", "Customisation", "Fun"],
    authors: [EquicordDevs.yash],
    settings,

    contextMenus: {
        "message": messageCtxPatch,
    },

    messagePopoverButton: {
        icon: "icons/Robot.svg",
        render(message) {
            if (message.author && !hasQuestion(message)) return null;
            return {
                label: "Answer With AI",
                icon: "icons/Robot.svg",
                onClick: handleTriviaClick,
            };
        },
    },
});
