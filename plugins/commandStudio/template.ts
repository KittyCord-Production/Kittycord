export const LONGEST_NAME = 32;
export const LONGEST_DESCRIPTION = 100;
export const MOST_ARGUMENTS = 25;
export const TEXT_ARGUMENT = "text";
export const PREVIEW = 80;

export const HELP = "Write {name} where an argument goes, or {name|fallback} to make it optional. A line with only --- starts the next message. Also understood: {me} {channel} {date} {time} {weekday} {count} {random:a|b} {roll:2d6} {args} {1} {mentions}";

export const PLACEHOLDERS = [
    { token: "{args}", label: "Everything you type after the command" },
    { token: "{1}", label: "The first word you type" },
    { token: "{2}", label: "The second word, and so on up to {9}" },
    { token: "{1|there}", label: "The first word, or \"there\" if you typed nothing" },
    { token: "{mentions}", label: "Turns every Discord ID you typed into a ping" },
    { token: "{me}", label: "Pings you" },
    { token: "{channel}", label: "The channel you are in" },
    { token: "{server}", label: "The server you are in" },
    { token: "{date}", label: "Today's date" },
    { token: "{time}", label: "The time right now" },
    { token: "{weekday}", label: "Today's weekday" },
    { token: "{random:a|b|c}", label: "Picks one of the options at random" },
    { token: "{roll:d20}", label: "Rolls a die, for example 2d6" },
    { token: "{clipboard}", label: "Whatever you last copied" },
    { token: "{count}", label: "How often you have used this command" },
] as const;

export interface CustomCommand {
    name: string;
    description: string;
    response: string;
    arguments: string[];
    onlyMe: boolean;
}

export interface Parameter {
    name: string;
    required: boolean;
}

export interface ExpandContext {
    values: [string, string][];
    me?: string | null;
    channel?: string | null;
    server?: string;
    clipboard?: string;
    replyAuthor?: string;
    replyText?: string;
    now: Date;
    count: number;
    random(): number;
}

export interface Draft {
    name: string;
    description: string;
    arguments: string;
    response: string;
    onlyMe: boolean;
}

interface Token {
    key: string;
    param: string | undefined;
}

const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

export function cleanName(raw: string): string {
    return raw.trim().replace(/^\/+/, "").toLowerCase();
}

export function validateName(raw: string): string | null {
    const name = cleanName(raw);
    if (!name) return "Type a name first.";
    if (Array.from(name).length > LONGEST_NAME) return `Names fit in ${LONGEST_NAME} characters.`;
    if (!/^[a-z0-9_-]+$/.test(name)) return "Use letters, digits, _ and - only.";
    return null;
}

export function parseArguments(text: string): { names: string[]; error: string | null; } {
    const names: string[] = [];
    for (const raw of text.split(/[,\n ]/)) {
        if (!raw.trim()) continue;
        const error = validateName(raw);
        if (error) return { names: [], error: `Argument ${raw.trim()}: ${error}` };
        const name = cleanName(raw);
        if (names.includes(name)) return { names: [], error: `${name} is listed twice.` };
        names.push(name);
    }
    if (names.length > MOST_ARGUMENTS) return { names: [], error: `A command takes at most ${MOST_ARGUMENTS} arguments.` };
    return { names, error: null };
}

export function splitSteps(text: string): string[] {
    const steps: string[] = [];
    let current: string[] = [];
    for (const line of text.split("\n")) {
        if (line.trim() === "---") {
            steps.push(current.join("\n"));
            current = [];
        } else {
            current.push(line);
        }
    }
    steps.push(current.join("\n"));
    return steps.map(step => step.trim()).filter(step => step !== "");
}

function parseToken(inner: string): Token | null {
    let end = 0;
    while (end < inner.length && /[A-Za-z0-9_.]/.test(inner[end])) end++;
    if (end === 0) return null;
    const key = inner.slice(0, end);
    const rest = inner.slice(end);
    if (rest === "") return { key, param: undefined };
    if (rest[0] === "|" || rest[0] === ":") return { key, param: rest.slice(1) };
    return null;
}

function scan(template: string, resolve: (key: string, param: string | undefined) => string | undefined): string {
    let out = "";
    let rest = template;
    for (;;) {
        const start = rest.indexOf("{");
        if (start === -1) return out + rest;
        out += rest.slice(0, start);
        const after = rest.slice(start + 1);
        let at = -1;
        for (let i = 0; i < after.length; i++) {
            if (after[i] === "{" || after[i] === "}") {
                at = i;
                break;
            }
        }
        if (at !== -1 && after[at] === "}") {
            const token = parseToken(after.slice(0, at));
            if (token) {
                const value = resolve(token.key.toLowerCase(), token.param);
                if (value !== undefined) {
                    out += value;
                    rest = after.slice(at + 1);
                    continue;
                }
                out += rest.slice(start, start + at + 2);
                rest = after.slice(at + 1);
                continue;
            }
        }
        out += "{";
        rest = after;
    }
}

function keys(template: string): Token[] {
    const found: Token[] = [];
    scan(template, (key, param) => {
        found.push({ key, param });
        return undefined;
    });
    return found;
}

function positional(key: string): number | null {
    return /^[1-9]$/.test(key) ? Number(key) : null;
}

export function usesText(template: string): boolean {
    return keys(template).some(({ key }) => key === "args" || key === "mentions" || key === TEXT_ARGUMENT || positional(key) !== null);
}

export function parameters(argumentsList: string[], template: string): Parameter[] {
    if (argumentsList.length === 0) {
        return usesText(template) ? [{ name: TEXT_ARGUMENT, required: false }] : [];
    }
    const found = keys(template);
    const out = argumentsList.map(name => {
        const optional = found.some(({ key, param }) => key === name && param !== undefined);
        return { name, required: !optional };
    });
    return [...out.filter(entry => entry.required), ...out.filter(entry => !entry.required)];
}

function mentions(text: string): string {
    return text
        .split(/[^0-9]+/)
        .filter(run => run.length >= 17 && run.length <= 20)
        .map(id => `<@${id}>`)
        .join(" ");
}

function roll(spec: string, random: () => number): string {
    const text = spec.trim().toLowerCase();
    const at = text.indexOf("d");
    if (at === -1) return "";
    const countText = text.slice(0, at);
    const sidesText = text.slice(at + 1);
    if (!/^[0-9]*$/.test(countText) || !/^[0-9]+$/.test(sidesText)) return "";
    const parsedCount = countText === "" ? 1 : Number(countText);
    const parsedSides = Number(sidesText);
    let count = Number.isFinite(parsedCount) ? Math.trunc(parsedCount) : 1;
    let sides = Number.isFinite(parsedSides) ? Math.trunc(parsedSides) : 1000;
    count = Math.min(20, Math.max(1, count));
    sides = Math.min(1000, Math.max(2, sides));
    let total = 0;
    for (let i = 0; i < count; i++) total += Math.floor(random() * sides) + 1;
    return String(total);
}

function pad(value: number): string {
    return String(value).padStart(2, "0");
}

function clock(key: string, context: ExpandContext): string {
    const date = context.now;
    if (key === "date") return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
    if (key === "time") return `${pad(date.getHours())}:${pad(date.getMinutes())}`;
    return WEEKDAYS[date.getDay()] ?? "";
}

export function expand(template: string, context: ExpandContext): string {
    const source = template.replaceAll("\\n", "\n");
    const text = context.values
        .map(([, value]) => value.trim())
        .filter(value => value !== "")
        .join(" ");
    const words = text === "" ? [] : text.split(/\s+/);
    const out = scan(source, (key, param) => {
        const named = context.values.find(([name]) => name === key);
        if (named) {
            const value = named[1].trim();
            return value === "" ? param ?? "" : value;
        }
        const index = positional(key);
        if (index !== null) return words[index - 1] ?? param ?? "";
        switch (key) {
            case "args": return text;
            case "mentions": return mentions(text);
            case "me": return context.me ? `<@${context.me}>` : "";
            case "channel": return context.channel ? `<#${context.channel}>` : "";
            case "server": return context.server ?? "";
            case "clipboard": return context.clipboard ?? "";
            case "reply.author": return context.replyAuthor ?? "";
            case "reply.text": return context.replyText ?? "";
            case "date":
            case "time":
            case "weekday":
                return clock(key, context);
            case "count": return String(context.count);
            case "random": {
                const options = (param ?? "").split("|").filter(option => option !== "");
                if (options.length === 0) return "";
                const pick = Math.min(options.length - 1, Math.max(0, Math.floor(context.random() * options.length)));
                return options[pick];
            }
            case "roll": return roll(param ?? "", context.random);
            default: return undefined;
        }
    });
    return out.trim();
}

export function validateDraft(
    draft: Draft,
    existingNames: Iterable<string>,
    original: string | null,
): { command: CustomCommand; error: null; } | { command: null; error: string; } {
    const nameError = validateName(draft.name);
    if (nameError) return { command: null, error: nameError };
    const name = cleanName(draft.name);
    const existing = new Set(existingNames);
    if (original !== name && existing.has(name)) return { command: null, error: `/${name} already exists.` };
    const description = draft.description.trim();
    if (Array.from(description).length > LONGEST_DESCRIPTION) {
        return { command: null, error: `Descriptions fit in ${LONGEST_DESCRIPTION} characters.` };
    }
    const parsed = parseArguments(draft.arguments);
    if (parsed.error) return { command: null, error: parsed.error };
    if (splitSteps(draft.response).length === 0) return { command: null, error: "Write a response first." };
    return {
        command: {
            name,
            description,
            response: draft.response.trim(),
            arguments: parsed.names,
            onlyMe: draft.onlyMe,
        },
        error: null,
    };
}

export function summary(custom: CustomCommand): string {
    const base = custom.description.trim() === ""
        ? Array.from(custom.response.split(/\s+/).filter(Boolean).join(" ")).slice(0, PREVIEW).join("")
        : custom.description.trim();
    return custom.onlyMe ? `${base} (only you see it)` : base;
}
