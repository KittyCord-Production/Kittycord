export const getQuickCss = equicord.styles.getQuickCss.bind(equicord.styles);
export const setQuickCss = equicord.styles.setQuickCss.bind(equicord.styles);
export const listThemes = equicord.styles.listThemes.bind(equicord.styles);
export const readTheme = equicord.styles.readTheme.bind(equicord.styles);
export const writeTheme = equicord.styles.writeTheme.bind(equicord.styles);
export const deleteTheme = equicord.styles.deleteTheme.bind(equicord.styles);
export const setStyleEnabled = equicord.styles.setEnabled.bind(equicord.styles);
export const listStyles = equicord.styles.list.bind(equicord.styles);
export const onThemeChange = equicord.styles.onThemeChange.bind(equicord.styles);

export interface Style {
    name: string;
    source: string;
    classNames: Record<string, string>;
}

export type ClassNameFactoryArg = string | string[] | Record<string, unknown> | false | null | undefined | 0 | "";

export const styleMap = new Map<string, Style>();

export const classNameFactory = (prefix = "") => (...args: ClassNameFactoryArg[]) => {
    const classNames = new Set<string>();
    for (const arg of args) {
        if (arg && typeof arg === "string") classNames.add(arg);
        else if (Array.isArray(arg)) arg.forEach(name => classNames.add(name));
        else if (arg && typeof arg === "object") Object.entries(arg).forEach(([name, value]) => value && classNames.add(name));
    }
    return Array.from(classNames, name => prefix + name).join(" ");
};

export function registerStyle(name: string, source: string) {
    const style = styleMap.get(name);
    if (style) style.source = source;
    else styleMap.set(name, { name, source, classNames: {} });
    equicord.styles.register(name, compileStyle(styleMap.get(name)!));
    return () => unregisterStyle(name);
}

export function unregisterStyle(name: string) {
    styleMap.delete(name);
    return equicord.styles.unregister(name);
}

export function requireStyle(name: string) {
    const style = styleMap.get(name);
    if (!style) throw new Error(`Style "${name}" does not exist`);
    return style;
}

export const isStyleEnabled = (name: string) => {
    requireStyle(name);
    return equicord.styles.list().some(style => style.owner === equicord.name && style.id === name && style.enabled);
};

export function enableStyle(name: string) {
    if (isStyleEnabled(name)) return false;
    equicord.styles.register(name, compileStyle(requireStyle(name)));
    return true;
}

export function disableStyle(name: string) {
    if (!isStyleEnabled(name)) return false;
    return equicord.styles.setEnabled(name, false);
}

export const toggleStyle = (name: string) => isStyleEnabled(name) ? disableStyle(name) : enableStyle(name);

export const setStyleClassNames = (name: string, classNames: Record<string, string>, recompile = true) => {
    const style = requireStyle(name);
    style.classNames = classNames;
    if (recompile && isStyleEnabled(name)) equicord.styles.register(name, compileStyle(style));
};

export const compileStyle = (style: Style) => style.source.replace(/\[--(\w+)\]/g, (match, name) => {
    const className = style.classNames[name];
    return className ? className.split(" ").map(n => `.${n}`).join("") : match;
});
