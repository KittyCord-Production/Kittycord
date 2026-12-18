import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    blockedWords: {
        type: OptionType.STRING,
        description: "Comma-separated list of words to block",
        default: "",
        restartNeeded: true,
        onChange: () => compilePatterns(),
    },
    useRegex: {
        type: OptionType.BOOLEAN,
        description: "Use each value as a regular expression when checking message content (advanced)",
        default: false,
        restartNeeded: true,
        onChange: () => compilePatterns(),
    },
    regexHelper: {
        type: OptionType.COMPONENT,
        description: "Test your regular expressions against a sample input",
        render: () => renderRegexHelper(),
        onAction: (action, value) => {
            if (action === "test") testInput = value ?? "";
        },
        hidden() { return !this.store.useRegex; },
    },
    caseSensitive: {
        type: OptionType.BOOLEAN,
        description: "Whether to use a case sensitive search or not",
        default: false,
        restartNeeded: true,
        onChange: () => compilePatterns(),
    },
    ignoreBlockedMessages: {
        type: OptionType.BOOLEAN,
        description: "Completely ignores (recent) new messages bar",
        default: true,
        restartNeeded: true,
    },
});

let blockedKeywords: RegExp[] = [];
let compiledSignature = "";
let selfId: string | null = null;
let testInput = "";

function splitPatterns(input: string): string[] {
    return input
        .replace(/\[([^\]]*)\]/g, m => m.replace(/,/g, "\x00"))
        .replace(/\{(\d+,?\d*|,\d+)\}/g, m => m.replace(",", "\x00"))
        .split(",")
        .map(s => s.replace(/\x00/g, ",").trim())
        .filter(Boolean);
}

function escapeRegex(word: string): string {
    return word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function compilePatterns(): void {
    const raw = String(settings.store.blockedWords ?? "");
    const useRegex = Boolean(settings.store.useRegex);
    const caseSensitive = Boolean(settings.store.caseSensitive);
    compiledSignature = `${useRegex ? 1 : 0}:${caseSensitive ? 1 : 0}:${raw}`;

    const patterns = splitPatterns(raw);
    const flags = caseSensitive ? "" : "i";
    const compiled: RegExp[] = [];
    for (const pattern of patterns) {
        try {
            compiled.push(
                useRegex
                    ? new RegExp(pattern, flags)
                    : new RegExp(`\\b${escapeRegex(pattern)}\\b`, flags),
            );
        } catch {
            // Invalid regexes are surfaced in Regex Helper.
        }
    }
    blockedKeywords = compiled;
}

function ensureCompiled(): void {
    const sig = `${settings.store.useRegex ? 1 : 0}:${settings.store.caseSensitive ? 1 : 0}:${String(settings.store.blockedWords ?? "")}`;
    if (sig !== compiledSignature) compilePatterns();
}

function containsBlockedKeywords(msg: Record<string, any>): boolean {
    ensureCompiled();
    if (blockedKeywords.length === 0) return false;
    const testField = (text: unknown) => typeof text === "string" && blockedKeywords.some(re => re.test(text));
    if (testField(msg.content)) return true;
    if (Array.isArray(msg.embeds)) {
        for (const embed of msg.embeds) {
            if (
                embed &&
                (testField(embed.description) ||
                    testField(embed.title) ||
                    testField(embed.rawDescription) ||
                    testField(embed.rawTitle))
            ) {
                return true;
            }
        }
    }
    if (Array.isArray(msg.message_snapshots)) {
        for (const snap of msg.message_snapshots) {
            if (snap?.message && containsBlockedKeywords(snap.message)) return true;
        }
    }
    return false;
}

function renderRegexHelper(): Equicord.UiNode | null {
    if (!settings.store.useRegex) return null;

    const patterns = splitPatterns(settings.store.blockedWords);
    const flags = settings.store.caseSensitive ? "" : "i";
    const children: Equicord.UiNode[] = [
        { type: "heading", title: "Regex Helper", description: "Test your regular expressions against a sample input." },
        {
            type: "input",
            id: "regex-helper-input",
            value: testInput,
            placeholder: "Input to test...",
            action: "test",
        },
    ];

    if (patterns.length === 0) {
        children.push({ type: "notice", color: "warn", text: "No patterns configured" });
    } else {
        for (const pattern of patterns) {
            try {
                const re = new RegExp(pattern, flags);
                const matched = re.test(testInput);
                children.push({
                    type: "card",
                    gap: 4,
                    padding: 8,
                    bordered: true,
                    children: [
                        {
                            type: "row",
                            gap: 8,
                            justify: "between",
                            children: [
                                { type: "text", text: pattern, size: 13, weight: 600, color: "text" },
                                {
                                    type: "text",
                                    text: matched ? "Matched" : "No match",
                                    size: 12,
                                    weight: 600,
                                    color: matched ? "link" : "muted",
                                },
                            ],
                        },
                    ],
                });
            } catch (e: unknown) {
                children.push({
                    type: "notice",
                    color: "danger",
                    text: `${pattern}: ${e instanceof Error ? e.message : String(e)}`,
                });
            }
        }
    }

    return { type: "card", gap: 8, padding: 10, bordered: true, children };
}

function handleMessageEvent(data: Record<string, any>) {
    if (!data) return;
    ensureCompiled();
    if (blockedKeywords.length === 0) return;
    const myId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    if (myId && data.author?.id === myId) return;
    if (!containsBlockedKeywords(data)) return;

    if (settings.store.ignoreBlockedMessages) {
        return false;
    }

    return {
        ...data,
        content: "*[Blocked message — matched BlockKeywords]*",
        embeds: [],
        attachments: [],
    };
}

definePlugin({
    name: "BlockKeywords",
    description: "Blocks messages containing specific user-defined keywords, as if the user sending them was blocked.",
    authors: [EquicordDevs.catcraft, EquicordDevs.secp192k1],
    tags: ["Appearance", "Customisation", "Privacy"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
        compilePatterns();
    },

    stop() {
        blockedKeywords = [];
        compiledSignature = "";
        selfId = null;
        testInput = "";
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return handleMessageEvent(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return handleMessageEvent(data);
        },
    },
});
