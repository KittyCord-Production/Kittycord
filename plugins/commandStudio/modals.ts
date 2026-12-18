export const modalHandles: {
    manager: Equicord.CustomModalHandle | null;
    editor: Equicord.CustomModalHandle | null;
    packs: Equicord.CustomModalHandle | null;
    import: Equicord.CustomModalHandle | null;
    share: Equicord.CustomModalHandle | null;
} = {
    manager: null,
    editor: null,
    packs: null,
    import: null,
    share: null,
};

const KEYS = ["manager", "editor", "packs", "import", "share"] as const;

export function closeAllDialogs() {
    for (const key of KEYS) {
        const handle = modalHandles[key];
        modalHandles[key] = null;
        handle?.close();
    }
}
