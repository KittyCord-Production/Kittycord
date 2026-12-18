import { pickJson, saveJson } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type Scope = "myMessages" | "othersMessages" | "allMessages";
type RuleKind = "stringRules" | "regexRules";

interface Rule {
    name?: string;
    find: string;
    replace: string;
    onlyIfIncludes: string;
    onlyIfNotIncludes: string;
    scope: Scope;
    id: string;
}

const TEXT_REPLACE_RULES_EXEMPT_CHANNEL_IDS = [
    "1102784112584040479", // Vencord's Text Replace Rules Channel
    "1419347113745059961", // Equicord's Requests Channel
    "1297590739911573585", // Equicord Support Channel
    "1026515880080842772", // Vencord Support Channel
];

const SCOPE_OPTIONS = [
    { label: "Apply to your messages (visible to everyone)", value: "myMessages" },
    { label: "Apply to others' messages (only visible to you)", value: "othersMessages" },
    { label: "Apply to all messages", value: "allMessages" },
] as const;

let nextRuleId = 1;
function makeId(): string {
    return `rule-${Date.now().toString(36)}-${nextRuleId++}`;
}

function makeEmptyRule(): Rule {
    return {
        name: "",
        find: "",
        replace: "",
        onlyIfIncludes: "",
        onlyIfNotIncludes: "",
        scope: "myMessages",
        id: makeId(),
    };
}

function isEmptyRule(rule: Rule): boolean {
    return !rule.find;
}

function normalizeScope(scope: unknown): Scope {
    if (scope === "othersMessages" || scope === "allMessages" || scope === "myMessages") {
        return scope;
    }
    return "myMessages";
}

function normalizeRules(raw: unknown): Rule[] {
    if (!Array.isArray(raw)) return [makeEmptyRule()];
    const out: Rule[] = raw
        .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
        .map(item => ({
            name: typeof item.name === "string" ? item.name : "",
            find: typeof item.find === "string" ? item.find : "",
            replace: typeof item.replace === "string" ? item.replace : "",
            onlyIfIncludes: typeof item.onlyIfIncludes === "string" ? item.onlyIfIncludes : "",
            onlyIfNotIncludes: typeof item.onlyIfNotIncludes === "string" ? item.onlyIfNotIncludes : "",
            scope: normalizeScope(item.scope),
            id: typeof item.id === "string" && item.id ? item.id : makeId(),
        }));
    return out.length > 0 ? out : [makeEmptyRule()];
}

function matchesRuleSearch(rule: Rule, query: string): boolean {
    if (!query) return true;
    const q = query.trim().toLowerCase();
    return [rule.name ?? "", rule.find, rule.replace, rule.onlyIfIncludes, rule.onlyIfNotIncludes]
        .some(value => value.toLowerCase().includes(q));
}

function stringToRegex(str: string): RegExp {
    const match = str.match(/^(\/)?(.+?)(?:\/([gimsuyv]*))?$/);
    return match
        ? new RegExp(
            match[2],
            match[3]
                ?.split("")
                .filter((char, pos, flagArr) => flagArr.indexOf(char) === pos)
                .join("")
            ?? "g"
        )
        : new RegExp(str);
}

function validateRegex(find: string): string | null {
    if (!find) return null;
    try {
        stringToRegex(find);
        return null;
    } catch (err) {
        return String(err);
    }
}

// Transient UI state for the TextReplace settings component.
let active = false;
let selfId: string | null = null;
let testInput = "";
const searchQueries: Record<RuleKind, string> = { stringRules: "", regexRules: "" };
const expandedIds = new Set<string>();

function readRules(kind: RuleKind): Rule[] {
    return normalizeRules(settings.store[kind]);
}

function writeRules(kind: RuleKind, rules: Rule[]) {
    settings.store[kind] = rules;
}

function applyRules(content: string, scope: Scope): string {
    if (content.length === 0) return content;

    for (const rule of readRules("stringRules")) {
        if (!rule.find) continue;
        if (rule.onlyIfIncludes && !content.includes(rule.onlyIfIncludes)) continue;
        if (rule.onlyIfNotIncludes && content.includes(rule.onlyIfNotIncludes)) continue;
        if (rule.scope !== "allMessages" && rule.scope !== scope && scope !== "allMessages") continue;

        content = ` ${content} `.replaceAll(rule.find, rule.replace.replaceAll("\\n", "\n")).replace(/^\s|\s$/g, "");
    }

    for (const rule of readRules("regexRules")) {
        if (!rule.find) continue;
        if (rule.onlyIfIncludes && !content.includes(rule.onlyIfIncludes)) continue;
        if (rule.onlyIfNotIncludes && content.includes(rule.onlyIfNotIncludes)) continue;
        if (rule.scope !== "allMessages" && rule.scope !== scope && scope !== "allMessages") continue;

        try {
            const regex = stringToRegex(rule.find);
            content = content.replace(regex, rule.replace.replaceAll("\\n", "\n"));
        } catch (err) {
            log.error(`Invalid regex: ${rule.find} (${err instanceof Error ? err.message : String(err)})`);
        }
    }

    return content.trim();
}

function renderRuleSection(
    kind: RuleKind,
    title: string,
    description: string,
    isRegex: boolean,
): Equicord.UiNode {
    const rules = readRules(kind);
    const query = searchQueries[kind];
    const filtered = rules
        .map((rule, index) => ({ rule, index }))
        .filter(({ rule }) => matchesRuleSearch(rule, query));

    const children: Equicord.UiNode[] = [
        { type: "heading", title, description },
        {
            type: "input",
            id: `search-${kind}`,
            value: query,
            placeholder: "Search for a rule...",
            action: `search:${kind}`,
        },
    ];

    if (filtered.length === 0 && query) {
        children.push({ type: "text", text: "No rules match your search criteria.", size: 13, color: "muted" });
    }

    for (const { rule, index } of filtered) {
        const isExpanded = expandedIds.has(rule.id);
        const label = rule.name
            ? rule.name
            : isEmptyRule(rule)
                ? `Empty Rule ${index + 1}`
                : `Rule ${index + 1} - ${rule.find}`;

        const headerActions: Equicord.UiNode[] = [];
        if (!query && rules.length > 1) {
            headerActions.push(
                {
                    type: "button",
                    id: `up-${kind}-${rule.id}`,
                    label: "↑",
                    variant: "secondary",
                    size: "small",
                    disabled: index === 0,
                    action: `move:${kind}:${index}:-1`,
                },
                {
                    type: "button",
                    id: `down-${kind}-${rule.id}`,
                    label: "↓",
                    variant: "secondary",
                    size: "small",
                    disabled: index === rules.length - 1,
                    action: `move:${kind}:${index}:1`,
                },
            );
        }
        headerActions.push({
            type: "button",
            id: `toggle-${kind}-${rule.id}`,
            label: isExpanded ? "Hide" : "Edit",
            variant: isExpanded ? "primary" : "secondary",
            size: "small",
            action: `toggle:${rule.id}`,
        });

        const cardChildren: Equicord.UiNode[] = [
            {
                type: "row",
                gap: 8,
                justify: "between",
                children: [
                    { type: "text", text: label, size: 14, weight: 600, color: "text" },
                    { type: "row", gap: 6, children: headerActions },
                ],
            },
        ];

        if (isExpanded) {
            const field = (fieldLabel: string, placeholder: string, fieldKey: keyof Rule, value: string): Equicord.UiNode => ({
                type: "row",
                gap: 12,
                children: [
                    { type: "text", text: fieldLabel, size: 13, weight: 600, color: "muted", width: 136 },
                    {
                        type: "input",
                        id: `f-${kind}-${rule.id}-${String(fieldKey)}`,
                        value,
                        placeholder,
                        action: `field:${kind}:${index}:${String(fieldKey)}`,
                    },
                ],
            });

            cardChildren.push(
                field("Name", "An optional name to help you identify this rule.", "name", rule.name ?? ""),
                field("Find", isRegex ? "The regex pattern" : "The text to replace", "find", rule.find),
                field("Replace", "The text to replace the found text with", "replace", rule.replace),
                field("Only if includes", "Optionally, only apply this rule if the message includes this text.", "onlyIfIncludes", rule.onlyIfIncludes),
                field("Only if not includes", "Optionally, only apply this rule if the message does not include this text.", "onlyIfNotIncludes", rule.onlyIfNotIncludes),
                {
                    type: "row",
                    gap: 12,
                    children: [
                        { type: "text", text: "Scope", size: 13, weight: 600, color: "muted", width: 136 },
                        {
                            type: "select",
                            id: `scope-${kind}-${rule.id}`,
                            value: rule.scope,
                            options: SCOPE_OPTIONS,
                            grow: true,
                            action: `field:${kind}:${index}:scope`,
                        },
                    ],
                },
            );

            if (isRegex) {
                const regexErr = validateRegex(rule.find);
                if (regexErr) {
                    cardChildren.push({ type: "notice", color: "danger", text: regexErr });
                }
            }

            cardChildren.push({
                type: "row",
                gap: 8,
                justify: "end",
                children: [
                    {
                        type: "button",
                        id: `del-${kind}-${rule.id}`,
                        label: "Delete Rule",
                        variant: "danger",
                        size: "small",
                        action: `delete:${kind}:${index}`,
                    },
                ],
            });
        }

        children.push({ type: "card", gap: 8, padding: 10, bordered: true, children: cardChildren });
    }

    const lastIsEmpty = rules.length > 0 && isEmptyRule(rules[rules.length - 1]);
    children.push({
        type: "row",
        gap: 8,
        children: [
            {
                type: "button",
                id: `add-${kind}`,
                label: "Add Rule",
                variant: "primary",
                size: "small",
                disabled: lastIsEmpty,
                action: `add:${kind}`,
            },
        ],
    });

    return { type: "stack", gap: 8, children };
}

function renderComponent(): Equicord.UiNode {
    const tested = testInput ? applyRules(testInput, "allMessages") : "";
    return {
        type: "stack",
        gap: 14,
        children: [
            {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Rule Tester" },
                    {
                        type: "input",
                        id: "rule-tester",
                        value: testInput,
                        placeholder: "Type a message to test rules on",
                        action: "test",
                    },
                    {
                        type: "card",
                        gap: 4,
                        padding: 10,
                        bordered: true,
                        children: [
                            {
                                type: "text",
                                text: testInput ? (tested || "(empty result)") : "Message with rules applied",
                                size: 13,
                                color: testInput ? "text" : "muted",
                            },
                        ],
                    },
                ],
            },
            { type: "divider" },
            renderRuleSection(
                "stringRules",
                "Simple Replacements",
                "Simple find and replace rules. For example, find 'brb' and replace it with 'be right back'",
                false,
            ),
            { type: "divider" },
            renderRuleSection(
                "regexRules",
                "Regex Replacements",
                "More powerful replacements using Regular Expressions. This section is for advanced users. If you don't understand it, just ignore it",
                true,
            ),
            { type: "divider" },
            {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "heading",
                        title: "Import and Export",
                        description: "Export your rules as a JSON file or import rules to add them to your existing rules.",
                    },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "export-json", label: "Export JSON", variant: "secondary", size: "small", action: "export" },
                            { type: "button", id: "import-json", label: "Import JSON", variant: "secondary", size: "small", action: "import" },
                        ],
                    },
                ],
            },
        ],
    };
}

async function exportRules() {
    const stringRules = readRules("stringRules");
    const regexRules = readRules("regexRules");
    const json = JSON.stringify({ stringRules, regexRules }, (key, value) => key === "id" ? undefined : value, 4);
    try {
        const saved = await saveJson("textreplace-rules.json", json);
        if (saved) showToast?.("Rules exported successfully.", "success");
    } catch (err) {
        log.error("Failed to export rules:", err);
        showToast?.("Could not export rules.", "critical");
    }
}

async function importRules() {
    try {
        const text = await pickJson();
        if (text === null) return;
        const data = JSON.parse(text);
        for (const kind of ["stringRules", "regexRules"] as RuleKind[]) {
            const existing = readRules(kind).filter(rule => !isEmptyRule(rule));
            const incoming = (Array.isArray(data?.[kind]) ? data[kind] : [])
                .filter((rule: unknown): rule is Record<string, unknown> => Boolean(rule) && typeof rule === "object" && typeof (rule as any).find === "string" && (rule as any).find.length > 0)
                .map((rule: Record<string, unknown>): Rule => ({
                    ...makeEmptyRule(),
                    name: typeof rule.name === "string" ? rule.name : "",
                    find: String(rule.find),
                    replace: typeof rule.replace === "string" ? rule.replace : "",
                    onlyIfIncludes: typeof rule.onlyIfIncludes === "string" ? rule.onlyIfIncludes : "",
                    onlyIfNotIncludes: typeof rule.onlyIfNotIncludes === "string" ? rule.onlyIfNotIncludes : "",
                    scope: normalizeScope(rule.scope),
                    id: makeId(),
                }));
            writeRules(kind, [...existing, ...incoming, makeEmptyRule()]);
        }
        showToast?.("Rules imported successfully.", "success");
    } catch (err) {
        log.error("Failed to import rules:", err);
        showToast?.("Could not import rules. Choose a valid TextReplace JSON file.", "critical");
    }
}

function handleAction(action: string, value?: string) {
    if (action === "test") {
        testInput = value ?? "";
        return;
    }
    if (action === "export") {
        void exportRules();
        return;
    }
    if (action === "import") {
        void importRules();
        return;
    }
    if (action.startsWith("toggle:")) {
        const id = action.slice("toggle:".length);
        if (!expandedIds.delete(id)) expandedIds.add(id);
        return;
    }
    if (action.startsWith("search:")) {
        const kind = action.slice("search:".length) as RuleKind;
        if (kind === "stringRules" || kind === "regexRules") {
            searchQueries[kind] = value ?? "";
        }
        return;
    }
    if (action.startsWith("add:")) {
        const kind = action.slice("add:".length) as RuleKind;
        if (kind !== "stringRules" && kind !== "regexRules") return;
        searchQueries[kind] = "";
        const rules = readRules(kind);
        if (rules.length > 0 && isEmptyRule(rules[rules.length - 1])) return;
        const fresh = makeEmptyRule();
        rules.push(fresh);
        expandedIds.add(fresh.id);
        writeRules(kind, rules);
        return;
    }
    if (action.startsWith("delete:")) {
        const [, kind, idxRaw] = action.split(":");
        if (kind !== "stringRules" && kind !== "regexRules") return;
        const index = Number(idxRaw);
        const rules = readRules(kind);
        if (!Number.isInteger(index) || index < 0 || index >= rules.length) return;
        const [removed] = rules.splice(index, 1);
        if (removed) expandedIds.delete(removed.id);
        writeRules(kind, rules.length > 0 ? rules : [makeEmptyRule()]);
        return;
    }
    if (action.startsWith("move:")) {
        const [, kind, idxRaw, dirRaw] = action.split(":");
        if (kind !== "stringRules" && kind !== "regexRules") return;
        const index = Number(idxRaw);
        const dir = Number(dirRaw);
        const rules = readRules(kind);
        const target = index + dir;
        if (!Number.isInteger(index) || target < 0 || target >= rules.length) return;
        const [moved] = rules.splice(index, 1);
        rules.splice(target, 0, moved);
        writeRules(kind, rules);
        return;
    }
    if (action.startsWith("field:")) {
        const [, kind, idxRaw, field] = action.split(":");
        if (kind !== "stringRules" && kind !== "regexRules") return;
        const index = Number(idxRaw);
        const rules = readRules(kind);
        const rule = rules[index];
        if (!rule) return;
        const nextVal = value ?? "";
        if (field === "name") rule.name = nextVal;
        else if (field === "find") rule.find = nextVal;
        else if (field === "replace") rule.replace = nextVal;
        else if (field === "onlyIfIncludes") rule.onlyIfIncludes = nextVal;
        else if (field === "onlyIfNotIncludes") rule.onlyIfNotIncludes = nextVal;
        else if (field === "scope") rule.scope = normalizeScope(nextVal);
        // Match upstream: if a rule is completely empty after editing and is not the last rule, remove it.
        if (
            (rule.name ?? "") === "" &&
            rule.find === "" &&
            rule.replace === "" &&
            rule.onlyIfIncludes === "" &&
            rule.onlyIfNotIncludes === "" &&
            index !== rules.length - 1
        ) {
            rules.splice(index, 1);
            expandedIds.delete(rule.id);
        }
        writeRules(kind, rules);
    }
}

const settings = definePluginSettings({
    replace: {
        type: OptionType.COMPONENT,
        render: renderComponent,
        onAction: handleAction,
    },
    stringRules: {
        type: OptionType.CUSTOM,
        default: [makeEmptyRule()] as Rule[],
        description: "Rules for replacing text using string matching.",
    },
    regexRules: {
        type: OptionType.CUSTOM,
        default: [makeEmptyRule()] as Rule[],
        description: "Rules for replacing text using regular expressions.",
    },
});

function modifyIncoming(message: { id?: string; channel_id?: string; content?: string; author?: { id?: string; }; [key: string]: unknown; }) {
    const currentUserId = selfId ?? UserStore.getCurrentUser()?.id;
    const authorId = message.author?.id ?? (
        message.channel_id && message.id
            ? MessageStore.getMessage(String(message.channel_id), String(message.id))?.author?.id
            : undefined
    );
    if (!message.content || !currentUserId || !authorId || authorId === currentUserId) return;
    const next = applyRules(message.content, "othersMessages");
    if (next !== message.content) return { ...message, content: next };
}

definePlugin({
    name: "TextReplace",
    description: "Replace text in your messages. You can find pre-made rules in the #textreplace-rules channel in Kittycord's Server",
    authors: [Devs.AutumnVN, Devs.TheKodeToad, EquicordDevs.Etorix, EquicordDevs.Ape, EquicordDevs.rot],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Customisation", "Utility"],
    settings,

    async start() {
        active = true;
        // Ensure persisted rules have stable ids and normalized fields.
        writeRules("stringRules", readRules("stringRules"));
        writeRules("regexRules", readRules("regexRules"));
        if (selfId) return;
        try {
            const res = await RestAPI.get<{ id?: string; }>("/users/@me");
            if (!active) return;
            if (res.body?.id) selfId = res.body.id;
        } catch (err) {
            if (!active) return;
            log.warn(`could not fetch current user: ${err instanceof Error ? err.message : String(err)}`);
        }
    },

    stop() {
        active = false;
        selfId = null;
        testInput = "";
        searchQueries.stringRules = "";
        searchQueries.regexRules = "";
        expandedIds.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (data.user?.id) selfId = data.user.id;
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE: modifyIncoming,
        MESSAGE_UPDATE: modifyIncoming,
    },

    onBeforeMessageSend(channelId, msg) {
        if (msg.content.trim().startsWith("/")) return;
        if (TEXT_REPLACE_RULES_EXEMPT_CHANNEL_IDS.includes(channelId)) return;
        msg.content = applyRules(msg.content, "myMessages");
    },
});
