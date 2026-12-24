import { addGatewayInterceptor, addGatewayListener } from "@api/Gateway";

export interface KeyboardEvent {
    readonly type: "keydown" | "keyup";
    readonly key: string;
    readonly code: string;
    readonly ctrlKey: boolean;
    readonly altKey: boolean;
    readonly shiftKey: boolean;
    readonly metaKey: boolean;
    readonly repeat: boolean;
    readonly textInputFocused: boolean | null;
    readonly defaultPrevented: boolean;
    preventDefault(): void;
}

type KeyListener = (event: KeyboardEvent) => void;

const named: Record<string, [key: string, code: string]> = {
    backspace: ["Backspace", "Backspace"],
    tab: ["Tab", "Tab"],
    enter: ["Enter", "Enter"],
    escape: ["Escape", "Escape"],
    space: [" ", "Space"],
    left: ["ArrowLeft", "ArrowLeft"],
    right: ["ArrowRight", "ArrowRight"],
    up: ["ArrowUp", "ArrowUp"],
    down: ["ArrowDown", "ArrowDown"],
    home: ["Home", "Home"],
    end: ["End", "End"],
    pageup: ["PageUp", "PageUp"],
    pagedown: ["PageDown", "PageDown"],
    insert: ["Insert", "Insert"],
    delete: ["Delete", "Delete"],
    control: ["Control", "ControlLeft"],
    alt: ["Alt", "AltLeft"],
    shift: ["Shift", "ShiftLeft"],
    platform: ["Meta", "MetaLeft"],
    "-": ["-", "Minus"],
    "=": ["=", "Equal"],
    "[": ["[", "BracketLeft"],
    "]": ["]", "BracketRight"],
    "\\": ["\\", "Backslash"],
    ";": [";", "Semicolon"],
    "'": ["'", "Quote"],
    ",": [",", "Comma"],
    ".": [".", "Period"],
    "/": ["/", "Slash"],
    "`": ["`", "Backquote"],
};

const modifierKeys = [["ctrl", "control"], ["alt", "alt"], ["shift", "shift"], ["meta", "platform"]] as const;

const listeners = { keydown: new Map<KeyListener, boolean>(), keyup: new Map<KeyListener, boolean>() };
let held: Equicord.Modifiers = { ctrl: false, alt: false, shift: false, meta: false };
const pressed = new Map<string, [key: string, code: string]>();
let stopPreventing: (() => void) | undefined;
let stopListening: (() => void)[] = [];

function dispatch(type: KeyboardEvent["type"], data: Equicord.KeyEvent, passive: boolean | null): boolean {
    held = { ctrl: data.ctrl, alt: data.alt, shift: data.shift, meta: data.meta };
    const [namedKey, namedCode] = named[data.key] ?? [];
    const fn = /^f\d+$/.test(data.key) ? data.key.toUpperCase() : undefined;
    // Phoenix's key up carries no keyChar, so it reuses what the key went down as.
    const [key, code] = type === "keyup" && pressed.get(data.key) || [
        data.key.length > 1 ? namedKey ?? fn ?? data.key : data.keyChar && !/[\u0000-\u001f\u007f]/.test(data.keyChar) ? data.keyChar : data.key,
        namedCode ?? fn ?? (/^[a-z]$/.test(data.key) ? `Key${data.key.toUpperCase()}` : /^\d$/.test(data.key) ? `Digit${data.key}` : ""),
    ];
    if (type === "keydown") pressed.set(data.key, [key, code]);
    else pressed.delete(data.key);
    let prevented = false;
    const event: KeyboardEvent = {
        type,
        key,
        code,
        ctrlKey: data.ctrl,
        altKey: data.alt,
        shiftKey: data.shift,
        metaKey: data.meta,
        repeat: !!data.repeat,
        textInputFocused: data.textInputFocused ?? null,
        get defaultPrevented() {
            return prevented;
        },
        preventDefault() {
            prevented = true;
        },
    };
    for (const [listener, isPassive] of [...listeners[type]]) {
        if (passive === null || isPassive === passive) listener(event);
    }
    return prevented;
}

// Phoenix reports a modifier going down or up as a change of the held modifiers, not as a key.
function modifiersChanged(next: Equicord.Modifiers): void {
    for (const [flag, key] of modifierKeys) {
        if (next[flag] === held[flag]) continue;
        dispatch(next[flag] ? "keydown" : "keyup", { ...held, [flag]: next[flag], key, keyChar: null }, null);
    }
}

function sync(): void {
    const preventing = [...listeners.keydown.values()].some(passive => !passive);
    if (preventing && !stopPreventing) {
        stopPreventing = addGatewayInterceptor("equicord:keydown", (data: Equicord.KeyEvent) => dispatch("keydown", data, false) ? false : undefined);
    } else if (!preventing && stopPreventing) {
        stopPreventing();
        stopPreventing = undefined;
    }
    const listening = listeners.keydown.size + listeners.keyup.size > 0;
    if (listening && !stopListening.length) {
        stopListening = [
            addGatewayListener("equicord:keydown", (data: Equicord.KeyEvent) => void dispatch("keydown", data, true)),
            addGatewayListener("equicord:keyup", (data: Equicord.KeyEvent) => void dispatch("keyup", data, null)),
            addGatewayListener("equicord:modifiers", modifiersChanged),
        ];
    } else if (!listening) {
        for (const stop of stopListening) stop();
        stopListening = [];
    }
}

export function addKeyListener(type: KeyboardEvent["type"], listener: KeyListener, options?: { passive?: boolean; }): void {
    listeners[type].set(listener, !!options?.passive);
    sync();
}

export function removeKeyListener(type: KeyboardEvent["type"], listener: KeyListener): void {
    listeners[type].delete(listener);
    sync();
}
