export const DISCORD_EPOCH = 1420070400000n;

export function timestampFromSnowflake(id: string): number {
    return Number((BigInt(id) >> 22n) + DISCORD_EPOCH);
}
