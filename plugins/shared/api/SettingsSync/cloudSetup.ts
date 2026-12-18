const { settingsSync } = equicord;

export const getCloudUrl = settingsSync.getCloudUrl.bind(settingsSync);
export const checkCloudUrlCsp = settingsSync.checkCloudUrlCsp.bind(settingsSync);
export const getAuthorization = settingsSync.getAuthorization.bind(settingsSync);
export const authorizeCloud = settingsSync.authorizeCloud.bind(settingsSync);
export const deauthorizeCloud = settingsSync.deauthorizeCloud.bind(settingsSync);
export const getCloudAuth = settingsSync.getCloudAuth.bind(settingsSync);
