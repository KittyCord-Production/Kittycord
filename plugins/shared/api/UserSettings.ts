export const getLegacyUserSetting = equicord.userSettings.get.bind(equicord.userSettings);
export const getUserSettings = equicord.userSettings.getAll.bind(equicord.userSettings);
export const getUserSettingsProto = equicord.userSettings.getProto.bind(equicord.userSettings);
export const updateUserSettings = equicord.userSettings.update.bind(equicord.userSettings);
export const onUserSettingsChange = equicord.userSettings.onChange.bind(equicord.userSettings);

export interface UserSettingDefinition<T> {
    getSetting(): T;
    updateSetting(value: T | ((old: T) => T)): Promise<void>;
    userSettingsAPIGroup: string;
    userSettingsAPIName: string;
}

let cache: Record<string, UserSettingDefinition<any>> | undefined;
const records = () => {
    if (cache) return cache;
    cache = {};
    for (const { group, name } of equicord.userSettings.definitions()) {
        const record: UserSettingDefinition<any> = {
            getSetting: () => equicord.userSettings.getSetting(group, name),
            updateSetting: value => equicord.userSettings.updateSetting(group, name, value),
            userSettingsAPIGroup: group,
            userSettingsAPIName: name,
        };
        cache[`${group}.${name}`] = record;
        cache[name.charAt(0).toUpperCase() + name.slice(1)] ??= record;
    }
    return cache;
};

export const UserSettings = new Proxy({} as Record<string, UserSettingDefinition<any>>, {
    get: (_, key) => records()[key as string],
    has: (_, key) => key in records(),
    ownKeys: () => Reflect.ownKeys(records()),
    getOwnPropertyDescriptor: (_, key) => Reflect.getOwnPropertyDescriptor(records(), key),
});

export function getUserSetting<T = any>(group: string, name: string): UserSettingDefinition<T> | undefined {
    return records()[`${group}.${name}`];
}

export function getUserSettingLazy<T = any>(group: string, name: string): UserSettingDefinition<T> {
    return {
        getSetting: () => equicord.userSettings.getSetting(group, name),
        updateSetting: value => equicord.userSettings.updateSetting(group, name, value),
        userSettingsAPIGroup: group,
        userSettingsAPIName: name,
    };
}
