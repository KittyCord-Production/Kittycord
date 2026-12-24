export interface UserSettingDefinition<T> {
    getSetting(): T;
    updateSetting(value: T | ((old: T) => T)): Promise<void>;
    userSettingDefinitionsAPIGroup: string;
    userSettingDefinitionsAPIName: string;
}

let cache: Record<string, UserSettingDefinition<any>> | undefined;
const records = () => {
    if (cache) return cache;
    cache = {};
    for (const { group, name } of equicord.userSettings.definitions()) {
        const record: UserSettingDefinition<any> = {
            getSetting: () => equicord.userSettings.getSetting(group, name),
            updateSetting: value => equicord.userSettings.updateSetting(group, name, value),
            userSettingDefinitionsAPIGroup: group,
            userSettingDefinitionsAPIName: name,
        };
        cache[`${group}.${name}`] = record;
        cache[name.charAt(0).toUpperCase() + name.slice(1)] ??= record;
    }
    return cache;
};

export const UserSettingsDefinitions = new Proxy({} as Record<string, UserSettingDefinition<any>>, {
    get: (_, key) => records()[key as string],
    has: (_, key) => key in records(),
    ownKeys: () => Reflect.ownKeys(records()),
    getOwnPropertyDescriptor: (_, key) => Reflect.getOwnPropertyDescriptor(records(), key),
});

export function getUserSettingDefinition<T = any>(group: string, name: string): UserSettingDefinition<T> | undefined {
    return records()[`${group}.${name}`];
}

export function getUserSettingDefinitionLazy<T = any>(group: string, name: string): UserSettingDefinition<T> {
    return {
        getSetting: () => equicord.userSettings.getSetting(group, name),
        updateSetting: value => equicord.userSettings.updateSetting(group, name, value),
        userSettingDefinitionsAPIGroup: group,
        userSettingDefinitionsAPIName: name,
    };
}
