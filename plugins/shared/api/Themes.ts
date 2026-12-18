const listeners = new Map<() => void, () => void>();

export function addThemeChangeListener(listener: () => void) {
    if (!listeners.has(listener)) listeners.set(listener, equicord.styles.onThemeChange(listener));
}

export function removeThemeChangeListener(listener: () => void) {
    listeners.get(listener)?.();
    listeners.delete(listener);
}
