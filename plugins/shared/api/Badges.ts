export const BadgePosition = equicord.badges.BadgePosition;
export const BadgeRarity = equicord.badges.BadgeRarity;
export const addProfileBadge = equicord.badges.addProfileBadge.bind(equicord.badges);
export const removeProfileBadge = equicord.badges.removeProfileBadge.bind(equicord.badges);
export const getProfileBadges = equicord.badges.get.bind(equicord.badges);
export const listProfileBadges = equicord.badges.list.bind(equicord.badges);

export type ProfileBadge = Equicord.ProfileBadge;
export type BadgeUserArgs = Equicord.BadgeUserArgs;
