import { cleanName, LONGEST_DESCRIPTION, MOST_ARGUMENTS, validateName, type CustomCommand } from "./template";

export const SHARE_PREFIX = "KCMD2:";
const LEGACY_PREFIX = "KCMD1:";

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function base64EncodeUtf8(text: string): string {
    const bytes = new TextEncoder().encode(text);
    let binary = "";
    for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
    return btoa(binary);
}

function base64DecodeUtf8(text: string): string {
    const binary = atob(text);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return new TextDecoder().decode(bytes);
}

function optionNames(raw: unknown): string[] {
    if (!Array.isArray(raw)) return [];
    const names: string[] = [];
    for (const item of raw) {
        if (typeof item !== "string") continue;
        if (validateName(item)) continue;
        const name = cleanName(item);
        if (names.includes(name)) continue;
        names.push(name);
        if (names.length >= MOST_ARGUMENTS) break;
    }
    return names;
}

function convertCommand(raw: unknown): CustomCommand | null {
    if (!isRecord(raw)) return null;
    const trigger = typeof raw.trigger === "string" ? raw.trigger : typeof raw.name === "string" ? raw.name : "";
    if (validateName(trigger)) return null;
    const name = cleanName(trigger);
    const message = typeof raw.message === "string" ? raw.message : typeof raw.response === "string" ? raw.response : "";
    const response = message.trim();
    if (!response) return null;
    const descriptionRaw = typeof raw.description === "string" ? raw.description.trim() : "";
    const description = Array.from(descriptionRaw).slice(0, LONGEST_DESCRIPTION).join("");
    return {
        name,
        description,
        response,
        arguments: optionNames(raw.arguments),
        onlyMe: raw.onlyMe === true || raw.mode === "insert",
    };
}

function convertList(list: unknown[]): CustomCommand[] {
    const out: CustomCommand[] = [];
    for (const raw of list) {
        const command = convertCommand(raw);
        if (!command) continue;
        if (out.some(existing => existing.name === command.name)) continue;
        out.push(command);
    }
    return out;
}

export function parsePackCommands(raw: unknown): CustomCommand[] {
    return Array.isArray(raw) ? convertList(raw) : [];
}

export function exportCommands(commands: CustomCommand[]): string {
    const payload = commands.map(command => {
        const out: Record<string, unknown> = {
            trigger: command.name,
            message: command.response,
            mode: command.onlyMe ? "insert" : "send",
        };
        if (command.description) out.description = command.description;
        if (command.arguments.length > 0) out.arguments = command.arguments;
        return out;
    });
    return SHARE_PREFIX + base64EncodeUtf8(JSON.stringify(payload));
}

export function importCommands(code: string): CustomCommand[] | null {
    const trimmed = code.trim();
    if (!trimmed) return null;
    try {
        let json: string;
        if (trimmed.startsWith(SHARE_PREFIX)) {
            json = base64DecodeUtf8(trimmed.slice(SHARE_PREFIX.length));
        } else if (trimmed.startsWith(LEGACY_PREFIX)) {
            json = decodeURIComponent(atob(trimmed.slice(LEGACY_PREFIX.length)));
        } else if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
            json = trimmed;
        } else {
            return null;
        }
        const data: unknown = JSON.parse(json);
        let list: unknown[] | null = null;
        if (Array.isArray(data)) list = data;
        else if (isRecord(data)) {
            if (Array.isArray(data.commands)) list = data.commands;
            else if (isRecord(data.pack) && Array.isArray(data.pack.commands)) list = data.pack.commands;
        }
        if (!list) return null;
        const commands = convertList(list);
        return commands.length > 0 ? commands : null;
    } catch {
        return null;
    }
}
