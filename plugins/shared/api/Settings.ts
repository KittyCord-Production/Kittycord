export const { definePluginSettings, Settings, PlainSettings, SettingsStore } = equicord;
export const migratePluginSettings = /* @__PURE__ */ (() => equicord.migratePluginSettings)();
export const migrateSettingFromStorage = /* @__PURE__ */ (() => equicord.migrateSettingFromStorage)();
export const migratePluginSetting = /* @__PURE__ */ (() => equicord.migratePluginSetting)();
export const migratePluginToSettings = /* @__PURE__ */ (() => equicord.migratePluginToSettings)();
export const migrateSettingToPlugin = /* @__PURE__ */ (() => equicord.migrateSettingToPlugin)();
export const migrateSettingsFromPlugin = /* @__PURE__ */ (() => equicord.migrateSettingsFromPlugin)();
export const migrateOldSettingToNewPlugin = /* @__PURE__ */ (() => equicord.migrateOldSettingToNewPlugin)();
export type ThemeActivationMode = "always" | "light" | "dark";
