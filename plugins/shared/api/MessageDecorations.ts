const decorations = equicord.ui.messageDecorations;

export function addMessageDecoration(id: string, render: Equicord.MessageDecorationFactory): void;
export function addMessageDecoration(id: string, meta?: Equicord.UiSlotMeta, target?: string): () => void;
export function addMessageDecoration(id: string, render?: Equicord.MessageDecorationFactory | Equicord.UiSlotMeta, target?: string) {
    return typeof render === "function" ? decorations.addMessageDecoration(id, render) : decorations.add(id, render, target);
}
export const updateMessageDecoration = decorations.update.bind(decorations);
export const removeMessageDecoration = decorations.removeMessageDecoration.bind(decorations);
export const refreshMessageDecorations = decorations.refresh.bind(decorations);
export const listMessageDecorations = decorations.list.bind(decorations);
export const openMessageDecorationMenu = decorations.openMenu.bind(decorations);
