import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, MessageStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { getDebugInfo, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const EPHEMERAL = 64;
const ADMINISTRATOR = 1n << 3n;
const MANAGE_MESSAGES = 1n << 13n;
const VENBOT_USER_ID = "1017176847865352332";
const EQUIBOT_USER_ID = "1243063117852835941";
const VC_SUPPORT_CATEGORY_ID = "1108135649699180705";
const SUPPORT_CHANNEL_ID = "1297590739911573585";
const MAX_CACHE = 2000;

const TEXT_DELETE_CSS = `.messagelogger-deleted, .messagelogger-deleted * { color: var(--status-danger, #f04747) !important; }`;
const OVERLAY_DELETE_CSS = `.messagelogger-deleted { background-color: rgba(242, 63, 66, 0.15) !important; }`;

interface DiffPart {
    type: "added" | "removed" | "unchanged";
    text: string;
}

type TokenKind = "word" | "space" | "punct" | "atomic";

interface Token {
    text: string;
    kind: TokenKind;
}

interface TokenOp<T> {
    type: DiffPart["type"];
    token: T;
}

type Segment =
    | { kind: "unchanged"; tokens: Token[] }
    | { kind: "edit"; removed: Token[]; added: Token[]; refined?: DiffPart[] };

const DISCORD_TOKEN_RE = /<(?:a?:\w+:\d+|(?:@!?|@&|#)\d+|t:-?\d+(?::[tTdDfFR])?|\/[\w -]+:\d+|id:[\w-]+)>/uy;
const URL_RE = /https?:\/\/[^\s<>]+/uy;
const KEYCAP_RE = /[0-9#*]\uFE0F?\u20E3/uy;
const WORD_RE = /[\p{L}\p{N}_][\p{L}\p{N}_\p{M}]*(?:['’][\p{L}\p{N}_][\p{L}\p{N}_\p{M}]*)*/uy;
const SPACE_RE = /\r?\n|[^\S\r\n]+/uy;
const NON_ASCII_RE = /[^\p{L}\p{N}_\s\x00-\x7F]+/uy;
const PUNCT_RE = /^\p{P}+$/u;
const MAX_DP_CELLS = 250_000;

const GRAPHEME_SEGMENTER: { segment(text: string): Iterable<{ segment: string }> } | null =
    typeof (globalThis as any).Intl?.Segmenter === "function"
        ? new (globalThis as any).Intl.Segmenter(undefined, { granularity: "grapheme" })
        : null;

function splitGraphemes(text: string): string[] {
    if (GRAPHEME_SEGMENTER) {
        return Array.from(GRAPHEME_SEGMENTER.segment(text), s => s.segment);
    }
    return Array.from(text);
}

function hasUnmatchedClose(str: string, open: string, close: string): boolean {
    let depth = 0;
    for (let i = 0; i < str.length; i++) {
        if (str[i] === open) depth++;
        else if (str[i] === close) depth--;
    }
    return depth < 0;
}

function trimUrl(url: string): string {
    let end = url.length;
    while (end > 0) {
        const ch = url[end - 1];
        if (".,!?;:'\"".includes(ch)) {
            end--;
        } else if (ch === ")" && hasUnmatchedClose(url.slice(0, end), "(", ")")) {
            end--;
        } else if (ch === "]" && hasUnmatchedClose(url.slice(0, end), "[", "]")) {
            end--;
        } else {
            break;
        }
    }
    return url.slice(0, end);
}

function tokenizeMessage(text: string): Token[] {
    const tokens: Token[] = [];
    let i = 0;

    while (i < text.length) {
        if (text[i] === "<") {
            DISCORD_TOKEN_RE.lastIndex = i;
            const match = DISCORD_TOKEN_RE.exec(text);
            if (match) {
                tokens.push({ text: match[0], kind: "atomic" });
                i += match[0].length;
                continue;
            }
        }

        if (text[i] === "h") {
            URL_RE.lastIndex = i;
            const match = URL_RE.exec(text);
            if (match) {
                const url = trimUrl(match[0]);
                if (url.length > url.indexOf("://") + 3) {
                    tokens.push({ text: url, kind: "atomic" });
                    i += url.length;
                    continue;
                }
            }
        }

        KEYCAP_RE.lastIndex = i;
        const keycap = KEYCAP_RE.exec(text);
        if (keycap) {
            tokens.push({ text: keycap[0], kind: "atomic" });
            i += keycap[0].length;
            continue;
        }

        WORD_RE.lastIndex = i;
        const word = WORD_RE.exec(text);
        if (word) {
            tokens.push({ text: word[0], kind: "word" });
            i += word[0].length;
            continue;
        }

        SPACE_RE.lastIndex = i;
        const space = SPACE_RE.exec(text);
        if (space) {
            tokens.push({ text: space[0], kind: "space" });
            i += space[0].length;
            continue;
        }

        if (text.charCodeAt(i) < 128) {
            tokens.push({ text: text[i], kind: "punct" });
            i++;
            continue;
        }

        NON_ASCII_RE.lastIndex = i;
        const nonAscii = NON_ASCII_RE.exec(text);
        if (nonAscii) {
            for (const segment of splitGraphemes(nonAscii[0])) {
                tokens.push({ text: segment, kind: PUNCT_RE.test(segment) ? "punct" : "atomic" });
            }
            i += nonAscii[0].length;
            continue;
        }

        tokens.push({ text: text[i], kind: "punct" });
        i++;
    }

    return tokens;
}

function tokenWeight(token: Token): number {
    if (token.kind === "space" || token.kind === "punct") return 1;
    return Math.max(16, token.text.length * 4);
}

function diffSequence<T>(
    oldItems: T[],
    newItems: T[],
    getKey: (item: T) => string,
    getWeight?: (item: T) => number,
): TokenOp<T>[] {
    let prefix = 0;
    const minLen = Math.min(oldItems.length, newItems.length);
    while (prefix < minLen && getKey(oldItems[prefix]) === getKey(newItems[prefix])) {
        prefix++;
    }

    let suffix = 0;
    while (
        suffix < minLen - prefix &&
        getKey(oldItems[oldItems.length - 1 - suffix]) === getKey(newItems[newItems.length - 1 - suffix])
    ) {
        suffix++;
    }

    const ops: TokenOp<T>[] = [];
    for (let k = 0; k < prefix; k++) {
        ops.push({ type: "unchanged", token: oldItems[k] });
    }

    const oldMid = oldItems.slice(prefix, oldItems.length - suffix);
    const newMid = newItems.slice(prefix, newItems.length - suffix);
    const n = oldMid.length;
    const m = newMid.length;

    if (n === 0 || m === 0 || n * m > MAX_DP_CELLS) {
        for (const token of oldMid) ops.push({ type: "removed", token });
        for (const token of newMid) ops.push({ type: "added", token });
    } else {
        const cols = m + 1;
        const dp = new Int32Array((n + 1) * cols);

        for (let i = 1; i <= n; i++) {
            const oldKey = getKey(oldMid[i - 1]);
            const weight = getWeight ? getWeight(oldMid[i - 1]) : 1;
            const row = i * cols;
            const prevRow = (i - 1) * cols;

            for (let j = 1; j <= m; j++) {
                if (oldKey === getKey(newMid[j - 1])) {
                    dp[row + j] = dp[prevRow + j - 1] + weight;
                } else {
                    const up = dp[prevRow + j];
                    const left = dp[row + j - 1];
                    dp[row + j] = up >= left ? up : left;
                }
            }
        }

        const midOps: TokenOp<T>[] = [];
        let i = n;
        let j = m;

        while (i > 0 || j > 0) {
            if (i > 0 && j > 0 && getKey(oldMid[i - 1]) === getKey(newMid[j - 1])) {
                midOps.push({ type: "unchanged", token: oldMid[i - 1] });
                i--;
                j--;
            } else if (j > 0 && (i === 0 || dp[i * cols + (j - 1)] >= dp[(i - 1) * cols + j])) {
                midOps.push({ type: "added", token: newMid[j - 1] });
                j--;
            } else {
                midOps.push({ type: "removed", token: oldMid[i - 1] });
                i--;
            }
        }

        for (let k = midOps.length - 1; k >= 0; k--) {
            ops.push(midOps[k]);
        }
    }

    for (let k = oldItems.length - suffix; k < oldItems.length; k++) {
        ops.push({ type: "unchanged", token: oldItems[k] });
    }

    return ops;
}

function pushPart(parts: DiffPart[], type: DiffPart["type"], text: string): void {
    if (!text) return;
    const last = parts[parts.length - 1];
    if (last && last.type === type) {
        last.text += text;
    } else {
        parts.push({ type, text });
    }
}

function joinTokens(tokens: Token[]): string {
    return tokens.map(t => t.text).join("");
}

function refineEdit(removed: Token[], added: Token[]): DiffPart[] | undefined {
    if (!removed.length || !added.length) return undefined;
    if (
        removed.some(t => t.kind === "space" || t.kind === "atomic") ||
        added.some(t => t.kind === "space" || t.kind === "atomic")
    ) {
        return undefined;
    }
    if (!removed.some(t => t.kind === "word") || !added.some(t => t.kind === "word")) {
        return undefined;
    }

    const oldGraphemes = splitGraphemes(joinTokens(removed));
    const newGraphemes = splitGraphemes(joinTokens(added));
    const ops = diffSequence(oldGraphemes, newGraphemes, s => s);

    let kept = 0;
    const parts: DiffPart[] = [];
    for (const op of ops) {
        if (op.type === "unchanged") kept++;
        pushPart(parts, op.type, op.token);
    }

    return kept * 2 > Math.max(oldGraphemes.length, newGraphemes.length) ? parts : undefined;
}

function isCollapsibleSpace(tokens: Token[]): boolean {
    return tokens.every(t => t.kind === "space" && !t.text.includes("\n"));
}

function createMessageDiff(previousContent: string, currentContent: string): DiffPart[] {
    if (previousContent === currentContent) {
        return previousContent ? [{ type: "unchanged", text: previousContent }] : [];
    }

    const ops = diffSequence(tokenizeMessage(previousContent), tokenizeMessage(currentContent), t => t.text, tokenWeight);
    const segments: Segment[] = [];

    for (const op of ops) {
        const last = segments[segments.length - 1];
        if (op.type === "unchanged") {
            if (last?.kind === "unchanged") {
                last.tokens.push(op.token);
            } else {
                segments.push({ kind: "unchanged", tokens: [op.token] });
            }
        } else if (last?.kind === "edit") {
            if (op.type === "removed") last.removed.push(op.token);
            else last.added.push(op.token);
        } else {
            segments.push({
                kind: "edit",
                removed: op.type === "removed" ? [op.token] : [],
                added: op.type === "added" ? [op.token] : [],
            });
        }
    }

    for (const seg of segments) {
        if (seg.kind === "edit") {
            seg.refined = refineEdit(seg.removed, seg.added);
        }
    }

    const merged: Segment[] = [];
    for (const seg of segments) {
        const prev = merged[merged.length - 1];
        const prevEdit = merged[merged.length - 2];
        if (
            seg.kind === "edit" &&
            !seg.refined &&
            prev?.kind === "unchanged" &&
            isCollapsibleSpace(prev.tokens) &&
            prevEdit?.kind === "edit" &&
            !prevEdit.refined
        ) {
            merged.pop();
            prevEdit.removed.push(...prev.tokens, ...seg.removed);
            prevEdit.added.push(...prev.tokens, ...seg.added);
            continue;
        }
        merged.push(seg);
    }

    const result: DiffPart[] = [];
    for (const seg of merged) {
        if (seg.kind === "unchanged") {
            pushPart(result, "unchanged", joinTokens(seg.tokens));
        } else if (seg.refined) {
            for (const part of seg.refined) {
                pushPart(result, part.type, part.text);
            }
        } else {
            pushPart(result, "removed", joinTokens(seg.removed));
            pushPart(result, "added", joinTokens(seg.added));
        }
    }

    return result;
}

function buildViewSegments(diffParts: DiffPart[], view: "original" | "updated"): DiffPart[] {
    const segments: DiffPart[] = [];
    for (const part of diffParts) {
        if ((view === "original" && part.type === "added") || (view === "updated" && part.type === "removed")) {
            continue;
        }
        const last = segments[segments.length - 1];
        if (last && last.type === part.type) {
            last.text += part.text;
        } else {
            segments.push({ ...part });
        }
    }
    return segments;
}

interface EditEntry {
    content: string;
    timestamp: number;
}

interface CachedMessage {
    id: string;
    channelId: string;
    guildId?: string;
    authorId?: string;
    authorBot: boolean;
    flags: number;
    content: string;
    timestamp: number;
    firstEditTimestamp: number;
    deleted: boolean;
    highlightHidden: boolean;
    history: EditEntry[];
    attachments: any[];
    deletedAttachmentIds: Set<string>;
}

interface ChannelMeta {
    guildId?: string;
    parentId?: string;
}

let removeStyle: (() => void) | null = null;
const cleanups: (() => void)[] = [];
let selfId: string | null = null;
const cache = new Map<string, CachedMessage>();
const nonces = new Map<string, string>();
const channels = new Map<string, ChannelMeta>();
const selfRolesByGuild = new Map<string, Set<string>>();
const disabledDiffMessages = new Set<string>();

function applyDeleteStyle(): void {
    removeStyle?.();
    removeStyle = registerStyle(
        "ml-delete-style",
        settings.store.deleteStyle === "overlay" ? OVERLAY_DELETE_CSS : TEXT_DELETE_CSS,
    );
    refreshAllLoggedRows();
}

function refreshAllLoggedRows(): void {
    for (const entry of cache.values()) {
        if (doesHaveHistory(entry)) {
            syncRowVisuals(entry);
        }
    }
}

const settings = definePluginSettings({
    deleteStyle: {
        type: OptionType.SELECT,
        description: "The style of deleted messages",
        default: "text",
        options: [
            { label: "Red text", value: "text", default: true },
            { label: "Red overlay", value: "overlay" },
        ],
        onChange: () => applyDeleteStyle(),
    },
    logDeletes: {
        type: OptionType.BOOLEAN,
        description: "Whether to log deleted messages",
        default: true,
    },
    collapseDeleted: {
        type: OptionType.BOOLEAN,
        description: "Whether to collapse deleted messages, similar to blocked messages",
        default: false,
        restartNeeded: true,
        onChange: () => refreshAllLoggedRows(),
    },
    logEdits: {
        type: OptionType.BOOLEAN,
        description: "Whether to log edited messages",
        default: true,
    },
    logDeletedAttachments: {
        type: OptionType.BOOLEAN,
        description: "Whether to log deleted attachments",
        default: true,
        restartNeeded: true,
    },
    inlineEdits: {
        type: OptionType.BOOLEAN,
        description: "Whether to display edit history as part of message content",
        default: true,
        onChange: () => refreshAllLoggedRows(),
    },
    ignoreBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore messages by bots",
        default: true,
    },
    ignoreSelf: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore messages by yourself",
        default: false,
    },
    ignoreSelfEdits: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore edits by yourself",
        default: false,
        disabled() { return this.store.ignoreSelf; },
    },
    ignoreUsers: {
        type: OptionType.STRING,
        description: "Comma-separated list of user IDs to ignore",
        default: "",
    },
    ignoreChannels: {
        type: OptionType.STRING,
        description: "Comma-separated list of channel IDs to ignore",
        default: "",
    },
    ignoreGuilds: {
        type: OptionType.STRING,
        description: "Comma-separated list of guild IDs to ignore",
        default: "",
    },
    showEditDiffs: {
        type: OptionType.BOOLEAN,
        description: "Show visual differences between edited message versions",
        default: false,
        onChange: (value: boolean) => {
            if (!value && settings.store.separatedDiffs) {
                settings.store.separatedDiffs = false;
            }
            refreshAllLoggedRows();
        },
    },
    separatedDiffs: {
        type: OptionType.BOOLEAN,
        description: "Separate addition and removals in diffs for a more readable differential",
        default: false,
        onChange: () => refreshAllLoggedRows(),
        disabled() { return !this.store.showEditDiffs; },
    },
});

function hasId(list: string, id: string | undefined): boolean {
    if (!list || !id) return false;
    return list.split(",").some(item => item.trim() === id);
}

function getSelfId(): string | null {
    return selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? UserStore.getCurrentUser()!.id : null);
}

function toBigInt(val: unknown): bigint {
    if (typeof val === "bigint") return val;
    if (typeof val === "number" && Number.isFinite(val)) return BigInt(Math.trunc(val));
    if (typeof val === "string" && /^\d+$/.test(val)) return BigInt(val);
    return 0n;
}

function recordGuildSelfRoles(g: Record<string, any>, myId?: string | null, mergedMembers?: any[]): void {
    const gId = typeof g?.id === "string" ? g.id : "";
    const uid = myId || getSelfId();
    if (!gId || !uid) return;
    let member: any;
    if (Array.isArray(mergedMembers)) {
        member = mergedMembers.find(m => String(m?.user_id ?? m?.user?.id ?? "") === uid);
        if (!member && mergedMembers.length === 1 && Array.isArray(mergedMembers[0]?.roles) && !mergedMembers[0]?.user_id && !mergedMembers[0]?.user?.id) {
            member = mergedMembers[0];
        }
    }
    if (!member && Array.isArray(g.members)) {
        member = g.members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === uid);
    }
    if (member && Array.isArray(member.roles)) {
        selfRolesByGuild.set(gId, new Set(member.roles.map(String)));
    }
}

function canManageMessagesInChannel(channelId: string, myId: string): boolean {
    const ch = ChannelStore.getChannel(channelId);
    if (ch?.type === 1 || ch?.type === 3) return false;
    const guildId = typeof ch?.guild_id === "string" ? ch.guild_id : getChannelMeta(channelId).guildId;
    if (!guildId) return false;

    const guild = GuildStore.getGuild(guildId);
    if (!guild) return true;
    if (String(guild.owner_id ?? "") === myId) return true;

    let memberRoleIds = selfRolesByGuild.get(guildId);
    if (!memberRoleIds && Array.isArray(guild.members)) {
        const selfMember = guild.members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === myId);
        if (selfMember && Array.isArray(selfMember.roles)) {
            memberRoleIds = new Set(selfMember.roles.map(String));
            selfRolesByGuild.set(guildId, memberRoleIds);
        }
    }
    if (!memberRoleIds) return true;

    const guildRoles: any[] = Array.isArray(guild.roles) ? guild.roles : [];
    const everyoneRole = guildRoles.find(r => String(r?.id ?? "") === guildId);
    let perms = everyoneRole ? toBigInt(everyoneRole.permissions) : 0n;
    for (const r of guildRoles) {
        if (r?.id && memberRoleIds.has(String(r.id))) {
            perms |= toBigInt(r.permissions);
        }
    }
    if ((perms & ADMINISTRATOR) !== 0n) return true;

    const overwrites: any[] = Array.isArray(ch?.permission_overwrites) ? ch.permission_overwrites : [];
    const everyoneOw = overwrites.find(ow => ow && String(ow.id ?? "") === guildId);
    if (everyoneOw) {
        perms &= ~toBigInt(everyoneOw.deny);
        perms |= toBigInt(everyoneOw.allow);
    }
    let roleDeny = 0n;
    let roleAllow = 0n;
    for (const ow of overwrites) {
        if (!ow) continue;
        const owId = String(ow.id ?? "");
        if (owId && owId !== guildId && (ow.type === 0 || ow.type === "role" || ow.type === undefined) && memberRoleIds.has(owId)) {
            roleDeny |= toBigInt(ow.deny);
            roleAllow |= toBigInt(ow.allow);
        }
    }
    perms &= ~roleDeny;
    perms |= roleAllow;

    const userOw = overwrites.find(
        ow => ow && String(ow.id ?? "") === myId && (ow.type === 1 || ow.type === "member" || ow.type === undefined),
    );
    if (userOw) {
        perms &= ~toBigInt(userOw.deny);
        perms |= toBigInt(userOw.allow);
    }

    return (perms & MANAGE_MESSAGES) !== 0n;
}

function isMleEnabled(): boolean {
    const enabled = getDebugInfo?.()?.enabledPlugins;
    return Array.isArray(enabled) && enabled.includes("MessageLoggerEnhanced");
}

function recordChannel(ch: Record<string, any>, guildId?: string): void {
    if (!ch || typeof ch.id !== "string") return;
    channels.set(ch.id, {
        guildId: typeof ch.guild_id === "string" ? ch.guild_id : guildId,
        parentId: typeof ch.parent_id === "string" ? ch.parent_id : undefined,
    });
}

function getChannelMeta(channelId: string): ChannelMeta {
    const cached = channels.get(channelId);
    if (cached) return cached;
    const ch = ChannelStore.getChannel(channelId);
    return {
        guildId: typeof ch?.guild_id === "string" ? ch.guild_id : undefined,
        parentId: typeof ch?.parent_id === "string" ? ch.parent_id : undefined,
    };
}

function putCached(msg: CachedMessage): void {
    if (!cache.has(msg.id) && cache.size >= MAX_CACHE) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
    }
    cache.set(msg.id, msg);
}

function parseTimestampMs(raw: unknown): number {
    if (typeof raw === "number" && Number.isFinite(raw)) return raw;
    if (typeof raw === "string") {
        const ms = Date.parse(raw);
        if (Number.isFinite(ms)) return ms;
    }
    return Date.now();
}

function getOrHydrateCached(channelId: string, messageId: string, guildId?: string): CachedMessage {
    const existing = cache.get(messageId);
    if (existing) return existing;
    const fromStore = MessageStore.getMessage(channelId, messageId);
    const ts = parseTimestampMs(fromStore?.timestamp);
    const firstEditTs = fromStore?.edited_timestamp ? parseTimestampMs(fromStore.edited_timestamp) : ts;
    const entry: CachedMessage = {
        id: messageId,
        channelId,
        guildId: guildId ?? (typeof fromStore?.guild_id === "string" ? fromStore.guild_id : undefined),
        authorId: typeof fromStore?.author?.id === "string" ? fromStore.author.id : undefined,
        authorBot: Boolean(fromStore?.author?.bot),
        flags: Number(fromStore?.flags) || 0,
        content: typeof fromStore?.content === "string" ? fromStore.content : "",
        timestamp: ts,
        firstEditTimestamp: firstEditTs,
        deleted: false,
        highlightHidden: false,
        history: [],
        attachments: Array.isArray(fromStore?.attachments) ? fromStore.attachments.slice() : [],
        deletedAttachmentIds: new Set(),
    };
    putCached(entry);
    return entry;
}

function shouldIgnore(
    msg: { authorId?: string; authorBot?: boolean; channelId: string; guildId?: string; flags?: number },
    isEdit: boolean,
): boolean {
    if (isEdit ? !settings.store.logEdits : !settings.store.logDeletes) return true;
    if (((msg.flags ?? 0) & EPHEMERAL) === EPHEMERAL) return true;
    if (settings.store.ignoreBots && msg.authorBot) return true;

    const myId = getSelfId();
    if (myId && settings.store.ignoreSelf && msg.authorId === myId) return true;
    if (myId && isEdit && settings.store.ignoreSelfEdits && msg.authorId === myId) return true;
    if (hasId(settings.store.ignoreUsers, msg.authorId)) return true;

    const meta = getChannelMeta(msg.channelId);
    const guildId = msg.guildId ?? meta.guildId;
    const parentId = meta.parentId;

    if (hasId(settings.store.ignoreChannels, msg.channelId)) return true;
    if (hasId(settings.store.ignoreChannels, parentId)) return true;
    if (hasId(settings.store.ignoreGuilds, guildId)) return true;
    if (msg.authorId === VENBOT_USER_ID && parentId === VC_SUPPORT_CATEGORY_ID) return true;
    if (msg.authorId === EQUIBOT_USER_ID && msg.channelId === SUPPORT_CHANNEL_ID) return true;

    return false;
}

function doesHaveHistory(entry: CachedMessage | undefined): boolean {
    if (!entry) return false;
    return entry.deleted || entry.history.length > 0 || entry.deletedAttachmentIds.size > 0;
}

interface StructuredEditLine {
    segments: DiffPart[];
    suffix: string;
}

function buildStructuredEditLines(entry: CachedMessage): StructuredEditLine[] {
    if (!settings.store.inlineEdits || entry.history.length === 0) return [];
    const diffActive = settings.store.showEditDiffs && !disabledDiffMessages.has(entry.id);

    if (diffActive && settings.store.separatedDiffs) {
        // Exact port of Original Equicord's aggregated separatedDiffs view:
        // Original content with removed words highlighted in red, then updated content with added words in green.
        const aggregated = createMessageDiff(entry.history[0].content, entry.content);
        const origSegs = buildViewSegments(aggregated, "original");
        const updSegs = buildViewSegments(aggregated, "updated");
        const lines: StructuredEditLine[] = [];
        if (origSegs.length > 0) {
            lines.push({ segments: origSegs, suffix: "(edited)" });
        }
        if (updSegs.length > 0 && updSegs.some(s => s.type === "added")) {
            lines.push({ segments: updSegs, suffix: "" });
        }
        return lines;
    }

    return entry.history.map((edit, idx) => {
        const nextContent = idx === entry.history.length - 1 ? entry.content : entry.history[idx + 1].content;
        if (diffActive && edit.content !== nextContent) {
            return {
                segments: createMessageDiff(edit.content, nextContent),
                suffix: "(edited)",
            };
        }
        return {
            segments: [{ type: "unchanged", text: edit.content }],
            suffix: "(edited)",
        };
    });
}

function syncRowVisuals(entry: CachedMessage): void {
    const hasHistory = doesHaveHistory(entry);
    if (!hasHistory) {
        updateMessage(entry.channelId, entry.id, {
            __equicordClearMessageLogger: true,
        });
        return;
    }
    updateMessage(entry.channelId, entry.id, {
        __equicordMessageLogger: {
            deleted: entry.deleted,
            deleteStyle: settings.store.deleteStyle,
            highlightHidden: entry.highlightHidden,
            collapsed: settings.store.collapseDeleted,
            hasHistory,
            diffDisabled: disabledDiffMessages.has(entry.id),
            showEditDiffs: settings.store.showEditDiffs,
            editLines: buildStructuredEditLines(entry),
        },
    });
}

function clearMessageHistory(entry: CachedMessage): void {
    const wasDeleted = entry.deleted;
    entry.history = [];
    entry.attachments = entry.attachments.filter(a => !entry.deletedAttachmentIds.has(String(a?.id ?? "")));
    entry.deletedAttachmentIds.clear();
    entry.deleted = false;
    entry.highlightHidden = false;
    disabledDiffMessages.delete(entry.id);

    if (wasDeleted) {
        // Completely remove the deleted message from Phoenix's UI (matching Stable's mlDeleted dispatch).
        updateMessage(entry.channelId, entry.id, {
            __equicordHidden: true,
            __equicordClearMessageLogger: true,
        });
        cache.delete(entry.id);
    } else {
        updateMessage(entry.channelId, entry.id, {
            __equicordClearMessageLogger: true,
            attachments: entry.attachments,
        });
    }
}

function formatShortTime(ms: number): string {
    const d = new Date(ms);
    if (!Number.isFinite(d.getTime())) return "Edited";
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    const ss = String(d.getSeconds()).padStart(2, "0");
    return `${hh}:${mm}:${ss}`;
}

function openHistoryModal(entry: CachedMessage): void {
    if (entry.history.length === 0) {
        showToast?.("This message has no logged edit history.", "info");
        return;
    }

    const timestamps = [entry.firstEditTimestamp, ...entry.history.map(h => h.timestamp)];
    const contents = [...entry.history.map(h => h.content), entry.content];
    let currentTab = entry.history.length;
    let showDiff = Boolean(settings.store.showEditDiffs);

    const buildView = () => {
        const currentContent = contents[currentTab] ?? "";
        const compareTo = showDiff && currentTab !== contents.length - 1
            ? contents[contents.length - 1]
            : undefined;

        const parts: DiffPart[] = compareTo !== undefined && currentContent !== compareTo
            ? createMessageDiff(currentContent, compareTo)
            : [{ type: "unchanged", text: currentContent || "(empty)" }];

        const contentRowChildren: Equicord.UiNode[] = parts.map(part => ({
            type: "text",
            text: part.text,
            size: 15,
            color: part.type === "added" ? "#85e89d" : part.type === "removed" ? "#f47068" : "text",
        }));

        const tabItems = timestamps.map((ts, idx) => ({
            id: String(idx),
            label: idx === contents.length - 1 ? `${formatShortTime(ts)} (Current)` : formatShortTime(ts),
        }));

        const body: Equicord.UiNode = {
            type: "stack",
            gap: 14,
            children: [
                {
                    type: "row",
                    justify: "between",
                    align: "center",
                    children: [
                        { type: "text", text: "Show Diff", size: 15, weight: 600, color: "text" },
                        {
                            type: "button",
                            id: "ml-history-toggle-diff",
                            label: showDiff ? "Diff: On" : "Diff: Off",
                            variant: showDiff ? "primary" : "secondary",
                            size: "small",
                            action: "toggle-diff",
                        },
                    ],
                },
                {
                    type: "tabs",
                    active: String(currentTab),
                    action: "tab",
                    items: tabItems,
                },
                {
                    type: "scroll",
                    id: "ml-history-scroll",
                    height: 260,
                    paddingY: 8,
                    children: [
                        {
                            type: "card",
                            padding: 14,
                            children: [
                                {
                                    type: "row",
                                    wrap: true,
                                    gap: 0,
                                    children: contentRowChildren,
                                },
                            ],
                        },
                    ],
                },
            ],
        };

        return { body };
    };

    const initial = buildView();
    const modal = openModal({
        title: "Message Edit History",
        size: "lg",
        body: initial.body,
        onAction(action) {
            if (action === "toggle-diff") {
                showDiff = !showDiff;
                modal.update(buildView());
                return;
            }
            if (action.startsWith("tab:")) {
                const idx = Number(action.slice(4));
                if (Number.isInteger(idx) && idx >= 0 && idx < contents.length) {
                    currentTab = idx;
                    modal.update(buildView());
                }
            }
        },
    });
}

function handleMessageDelete(channelId: string, messageId: string, guildId?: string): boolean {
    const prev = getOrHydrateCached(channelId, messageId, guildId);
    if (!shouldIgnore(prev, false)) {
        prev.deleted = true;
        for (const a of prev.attachments) {
            if (a?.id) prev.deletedAttachmentIds.add(String(a.id));
        }
        putCached(prev);
        syncRowVisuals(prev);
        return true; // keep message (drop delete)
    }
    cache.delete(messageId);
    return false;
}

definePlugin({
    name: "MessageLogger",
    description: "Temporarily logs deleted and edited messages.",
    authors: [Devs.rushii, Devs.Ven, Devs.AutumnVN, Devs.Nickyux, Devs.Kyuuhachi, Devs.sadan, EquicordDevs.justjxke, Devs.f3tch],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Utility"],
    settings,

    start() {
        cache.clear();
        nonces.clear();
        channels.clear();
        selfRolesByGuild.clear();
        disabledDiffMessages.clear();
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
        for (const g of GuildStore.getGuilds()) recordGuildSelfRoles(g, selfId);
        applyDeleteStyle();

        const onClearChannel = (event: Equicord.UiClickEvent, forceUserContext = false) => {
            const isUserContext = forceUserContext || event.target === "user-context";
            if (isUserContext) {
                if (!event.userId) return;
                const dmChannelIds = new Set<string>();
                for (const ch of ChannelStore.getChannels()) {
                    if (
                        ch?.type === 1
                        && ch?.id
                        && (ch.recipient_ids?.includes(event.userId)
                            || ch.recipients?.some((u: any) => String(u?.id ?? "") === event.userId))
                    ) {
                        dmChannelIds.add(String(ch.id));
                    }
                }
                let cleared = 0;
                for (const entry of [...cache.values()]) {
                    const matchesUser = entry.authorId === event.userId || dmChannelIds.has(entry.channelId);
                    if (matchesUser && doesHaveHistory(entry)) {
                        clearMessageHistory(entry);
                        cleared++;
                    }
                }
                showToast?.(
                    cleared > 0 ? `Cleared message log for ${cleared} message(s).` : "No logged message history for this user.",
                    "info",
                );
                return;
            }
            if (!event.channelId && !event.userId) return;
            let cleared = 0;
            for (const entry of [...cache.values()]) {
                const matchesChannel = Boolean(event.channelId && entry.channelId === event.channelId);
                const matchesUser = Boolean(!event.channelId && event.userId && entry.authorId === event.userId);
                if ((matchesChannel || matchesUser) && doesHaveHistory(entry)) {
                    clearMessageHistory(entry);
                    cleared++;
                }
            }
            showToast?.(
                cleared > 0 ? `Cleared message log for ${cleared} message(s).` : "No logged message history in this channel.",
                "info",
            );
        };

        const renderClearChannel = ({ channelId }: Equicord.ContextMenuContext) =>
            [...cache.values()].some(entry => entry.channelId === channelId && doesHaveHistory(entry)) ? {} : null;

        const removeLabel = isMleEnabled() ? "Remove Message (Temporary)" : "Clear Message History";

        cleanups.push(
            addContextMenuItem("message", {
                id: "ml-toggle-style",
                label: "Toggle Deleted Highlight",
                requires: "message-deleted",
                after: ["Copy Message ID"],
                onClick(event) {
                    const entry = event.messageId ? cache.get(event.messageId) : undefined;
                    if (!entry || !entry.deleted) return;
                    entry.highlightHidden = !entry.highlightHidden;
                    syncRowVisuals(entry);
                },
            }),
            addContextMenuItem("message", {
                id: "ml-toggle-diff",
                label: "Disable Diff View",
                labelWhenDiffDisabled: "Enable Diff View",
                danger: true,
                requires: "message-diff",
                after: ["Toggle Deleted Highlight", "Copy Message ID"],
                onClick(event) {
                    const entry = event.messageId ? cache.get(event.messageId) : undefined;
                    if (!entry || !doesHaveHistory(entry)) return;
                    if (disabledDiffMessages.has(entry.id)) {
                        disabledDiffMessages.delete(entry.id);
                    } else {
                        disabledDiffMessages.add(entry.id);
                    }
                    syncRowVisuals(entry);
                },
            }),
            addContextMenuItem("message", {
                id: "ml-remove-history",
                label: removeLabel,
                nativeIcon: "history",
                danger: true,
                requires: "message-history",
                after: ["Disable Diff View", "Enable Diff View", "Toggle Deleted Highlight", "Copy Message ID"],
                onClick(event) {
                    const entry = event.messageId ? cache.get(event.messageId) : undefined;
                    if (!entry || !doesHaveHistory(entry)) return;
                    clearMessageHistory(entry);
                },
            }),
            addContextMenuItem("message", {
                id: "ml-view-history",
                label: "View Edit History",
                requires: "message-edits",
                after: [removeLabel, "Remove Message (Temporary)", "Clear Message History", "Copy Message ID"],
                onClick(event) {
                    const entry = event.messageId ? cache.get(event.messageId) : undefined;
                    if (!entry) return;
                    openHistoryModal(entry);
                },
            }),
            addContextMenuItem("channel-context", {
                id: "vc-ml-clear-channel",
                label: "Clear Message Log",
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
            addContextMenuItem("thread-context", {
                id: "vc-ml-clear-thread",
                label: "Clear Message Log",
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
            addContextMenuItem("user-context", {
                id: "vc-ml-clear-user",
                label: "Clear Message Log",
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render({ userId }) {
                    if (!userId) return null;
                    const dmChannelIds = new Set(ChannelStore.getChannels()
                        .filter((ch: any) => ch?.type === 1 && (ch.recipient_ids?.includes(userId) || ch.recipients?.some((u: any) => String(u?.id ?? "") === userId)))
                        .map((ch: any) => String(ch.id)));
                    return [...cache.values()].some(entry => (entry.authorId === userId || dmChannelIds.has(entry.channelId)) && doesHaveHistory(entry)) ? {} : null;
                },
                onClick(event) {
                    onClearChannel(event, true);
                },
            }),
            addContextMenuItem("gdm-context", {
                id: "vc-ml-clear-gdm",
                label: "Clear Message Log",
                danger: true,
                after: ["Mark as Read", "Mark As Read"],
                render: renderClearChannel,
                onClick: onClearChannel,
            }),
        );
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
        while (cleanups.length) cleanups.pop()?.();
        for (const entry of cache.values()) {
            if (doesHaveHistory(entry)) {
                updateMessage(entry.channelId, entry.id, { __equicordClearMessageLogger: true });
            }
        }
        cache.clear();
        nonces.clear();
        channels.clear();
        selfRolesByGuild.clear();
        disabledDiffMessages.clear();
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string }; guilds?: Record<string, any>[]; merged_members?: any[][] }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.guilds)) {
                const mergedMembers = Array.isArray(data.merged_members) ? data.merged_members : [];
                for (let i = 0; i < data.guilds.length; i++) {
                    const g = data.guilds[i];
                    recordGuildSelfRoles(g, selfId, Array.isArray(mergedMembers[i]) ? mergedMembers[i] : undefined);
                    if (Array.isArray(g?.channels)) {
                        for (const ch of g.channels) recordChannel(ch, g.id);
                    }
                }
            }
            // Refresh remove-history label once all plugins are loaded so MLE detection is accurate.
            updateContextMenuItem("message", "ml-remove-history", {
                label: isMleEnabled() ? "Remove Message (Temporary)" : "Clear Message History",
            });
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuildSelfRoles(g);
            if (Array.isArray(g?.channels)) {
                for (const ch of g.channels) recordChannel(ch, g.id);
            }
        },
        GUILD_DELETE(g: { id?: string }) {
            if (typeof g?.id === "string") selfRolesByGuild.delete(g.id);
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            const gId = typeof m?.guild_id === "string" ? m.guild_id : "";
            const uid = String(m?.user?.id ?? m?.user_id ?? "");
            const myId = getSelfId();
            if (gId && myId && uid === myId && Array.isArray(m?.roles)) {
                selfRolesByGuild.set(gId, new Set(m.roles.map(String)));
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        "equicord:extension-click"(payload: { slot?: string; messageId?: string }) {
            if (payload?.slot !== "message_edit_history" || !payload.messageId) return;
            const entry = cache.get(payload.messageId);
            if (entry) openHistoryModal(entry);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (!data || typeof data.id !== "string" || typeof data.channel_id !== "string") return;

            let mutated = false;
            const myId = getSelfId();
            if (data.nonce && data.author?.id && data.author.id !== myId) {
                const nonceKey = `${data.channel_id}:${String(data.nonce)}`;
                const prevId = nonces.get(nonceKey);
                if (prevId && prevId !== data.id) {
                    delete data.nonce;
                    mutated = true;
                } else {
                    if (nonces.size >= MAX_CACHE) {
                        const first = nonces.keys().next().value;
                        if (first !== undefined) nonces.delete(first);
                    }
                    nonces.set(nonceKey, data.id);
                }
            }

            const ts = parseTimestampMs(data.timestamp);
            putCached({
                id: data.id,
                channelId: data.channel_id,
                guildId: typeof data.guild_id === "string" ? data.guild_id : undefined,
                authorId: typeof data.author?.id === "string" ? data.author.id : undefined,
                authorBot: Boolean(data.author?.bot),
                flags: Number(data.flags) || 0,
                content: typeof data.content === "string" ? data.content : "",
                timestamp: ts,
                firstEditTimestamp: ts,
                deleted: false,
                highlightHidden: false,
                history: [],
                attachments: Array.isArray(data.attachments) ? data.attachments.slice() : [],
                deletedAttachmentIds: new Set(),
            });

            if (mutated) return data;
        },

        MESSAGE_UPDATE(data: Record<string, any>) {
            if (!data || typeof data.id !== "string") return;
            let prev = cache.get(data.id);
            if (!prev && typeof data.channel_id === "string") {
                const fromStore = MessageStore.getMessage(data.channel_id, data.id);
                if (fromStore) {
                    prev = getOrHydrateCached(data.channel_id, data.id, data.guild_id);
                }
            }
            if (!prev) return;

            const ignore = shouldIgnore(prev, true);
            let mutated = false;
            let visualChanged = false;

            if (!ignore && typeof data.content === "string" && data.content !== prev.content) {
                const ts = parseTimestampMs(data.edited_timestamp);
                if (prev.history.length === 0) {
                    prev.firstEditTimestamp = prev.timestamp;
                }
                prev.history.push({ content: prev.content, timestamp: ts });
                prev.content = data.content;
                visualChanged = true;
            }

            if (!ignore && settings.store.logDeletedAttachments && Array.isArray(data.attachments) && prev.attachments.length > 0) {
                const currentIds = new Set(data.attachments.map((a: any) => a?.id));
                const missing = prev.attachments.filter(a => a && !currentIds.has(a.id));
                if (missing.length > 0) {
                    for (const a of missing) {
                        if (a?.id) prev.deletedAttachmentIds.add(String(a.id));
                    }
                    data.attachments = [...missing, ...data.attachments];
                    mutated = true;
                    visualChanged = true;
                }
                prev.attachments = data.attachments.slice();
            }

            if (visualChanged) {
                syncRowVisuals(prev);
            }
            if (mutated) return data;
        },

        MESSAGE_DELETE(data: { id?: string; channel_id?: string; guild_id?: string }) {
            if (!data || typeof data.id !== "string" || typeof data.channel_id !== "string") return;
            if (handleMessageDelete(data.channel_id, data.id, data.guild_id)) {
                return false;
            }
        },

        "equicord:local-message-delete"(data: { id?: string; channelId?: string }) {
            if (!data || typeof data.id !== "string" || typeof data.channelId !== "string") return;
            const prev = getOrHydrateCached(data.channelId, data.id);
            if (!prev.authorId) {
                const myId = getSelfId();
                if (myId && !canManageMessagesInChannel(data.channelId, myId)) {
                    prev.authorId = myId;
                }
            }
            if (handleMessageDelete(data.channelId, data.id, prev.guildId)) {
                return false;
            }
        },

        MESSAGE_DELETE_BULK(data: { ids?: string[]; channel_id?: string; guild_id?: string }) {
            if (!data || !Array.isArray(data.ids) || typeof data.channel_id !== "string") return;
            const remaining: string[] = [];
            let kept = 0;
            for (const id of data.ids) {
                if (handleMessageDelete(data.channel_id, id, data.guild_id)) {
                    kept++;
                } else {
                    remaining.push(id);
                }
            }
            if (kept === 0) return;
            if (remaining.length === 0) return false;
            data.ids = remaining;
            return data;
        },
    },
});
