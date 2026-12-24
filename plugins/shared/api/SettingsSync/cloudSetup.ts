const { settingsSync } = equicord;

export const getCloudUrl = settingsSync.getCloudUrl.bind(settingsSync);
export const checkCloudUrlCsp = settingsSync.checkCloudUrlCsp.bind(settingsSync);
export const getAuthorization = settingsSync.getAuthorization.bind(settingsSync);
export const authorizeCloud = settingsSync.authorizeCloud.bind(settingsSync);
export const deauthorizeCloud = settingsSync.deauthorizeCloud.bind(settingsSync);
export const getCloudAuth = settingsSync.getCloudAuth.bind(settingsSync);

const tag = "[SettingsSync:CloudSetup]";
export const logger = {
    log: (...args: unknown[]) => equicord.log.info(tag, ...args),
    info: (...args: unknown[]) => equicord.log.info(tag, ...args),
    warn: (...args: unknown[]) => equicord.log.warn(tag, ...args),
    error: (...args: unknown[]) => equicord.log.error(tag, ...args),
    errorCustomFmt: (fmt: string, ...args: unknown[]) => equicord.log.error(tag, fmt, ...args),
    debug: (...args: unknown[]) => equicord.log.info(tag, ...args),
};
