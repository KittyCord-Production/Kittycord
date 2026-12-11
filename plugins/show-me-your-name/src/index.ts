// Only Desktop Phoenix on Windows and Linux draws text in message headers.
const headerText = phoenix.platform === "windows" || phoenix.platform === "linux";

const STYLES = {
  plain: (name: string) => name,
  at: (name: string) => `@${name}`,
  parens: (name: string) => `(${name})`,
  dot: (name: string) => `· ${name}`,
};

// Discord's own text colors, readable on dark and light themes.
const COLORS = {
  muted: 0xff949ba4,
  light: 0xffdbdee1,
  blurple: 0xff5865f2,
};

const settings = phoenix.settings.define({
  ...(headerText && {
    messageHeaders: {
      type: "switch",
      title: "Show in message headers",
      description: "After each author's name",
      default: true,
      onChange: (on: boolean) => sync("headers", on),
    },
  }),
  memberList: {
    type: "switch",
    title: "Show in the member list",
    description: "After each member's name, and in the DM list",
    default: true,
    onChange: (on) => sync("members", on),
  },
  style: {
    type: "select",
    title: "Style",
    options: [
      { value: "plain", label: "username" },
      { value: "at", label: "@username" },
      { value: "parens", label: "(username)" },
      { value: "dot", label: "· username" },
    ],
    default: "plain",
    onChange: () => redraw(),
  },
  color: {
    type: "select",
    title: "Color",
    options: [
      { value: "muted", label: "Muted gray" },
      { value: "light", label: "Light gray" },
      { value: "blurple", label: "Blurple" },
      { value: "custom", label: "Custom" },
    ],
    default: "muted",
    onChange: () => redraw(),
  },
  customColor: {
    type: "text",
    title: "Custom color",
    description: "A hex color like #f0b232, used when Color is Custom",
    default: "#f0b232",
    onChange: () => redraw(),
  },
  always: {
    type: "switch",
    title: "Show matching usernames",
    description: "Also when the name already is the username",
    default: false,
    onChange: () => redraw(),
  },
});

const color = () => {
  if (settings.color !== "custom") return COLORS[settings.color];
  const hex = /^#?([0-9a-f]{6})$/i.exec(settings.customColor.trim())?.[1];
  return hex ? 0xff000000 + parseInt(hex, 16) : COLORS.muted;
};

// Phoenix stores people a moment after it first draws them.
const RETRIES_MS = [3000, 10_000, 30_000];

type Cached = { username: string | null; global_name: string | null };

const pad = (id: string) => id.padStart(20, "0");
const plain = (padded: string) => padded.replace(/^0+/, "");
const json = (path: string) => `json_extract(CAST(v AS TEXT), '$.${path}')`;
const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

// Each user's username, and whether a name they go by differs from it.
const usernames = new Map<string, { username: string; differs: boolean }>();
const loading = new Set<string>();

// People with a server nickname anywhere, read once since member keys are
// `guild:user` and a lookup by user would scan the whole table.
let nicked: Promise<Set<string>> | undefined;
const nicknamed = () =>
  (nicked ??= phoenix.stores
    .sql<{ user: string }>(`SELECT DISTINCT substr(k, 22) AS user FROM members WHERE ${json("nick")} IS NOT NULL`)
    .then((rows) => new Set(rows.map(({ user }) => plain(user))))
    .catch((err) => {
      nicked = undefined;
      throw err;
    }));

// Right after the first login the store is not there yet, so a failed read
// waits for the retries like a user not stored yet.
async function cached(userId: string) {
  const rows = await phoenix.stores
    .sql<Cached>(
      `SELECT ${json("username")} AS username, ${json("global_name")} AS global_name FROM users WHERE k = ? LIMIT 1`,
      pad(userId),
    )
    .catch(() => []);
  return rows[0];
}

async function load(userId: string) {
  let user = await cached(userId);
  for (const wait of RETRIES_MS) {
    if (user) break;
    await phoenix.sleep(wait);
    user = await cached(userId);
  }
  if (!user?.username) return;
  const differs =
    (!!user.global_name && !same(user.global_name, user.username)) || (await nicknamed()).has(userId);
  usernames.set(userId, { username: user.username, differs });
  if (usernames.size > 20_000) usernames.delete(usernames.keys().next().value!);
  update(userId);
}

const render = ({ userId }: { userId: string }): Phoenix.Rendered => {
  const known = usernames.get(userId);
  if (!known && !loading.has(userId)) {
    loading.add(userId);
    load(userId)
      .catch(() => {})
      .finally(() => loading.delete(userId));
  }
  if (!known || !(known.differs || settings.always)) return null;
  return { text: STYLES[settings.style](known.username), color: color() };
};

const removers: Partial<Record<"members" | "headers", Phoenix.Remover>> = {};
const update = (userId: string) => Object.values(removers).forEach((r) => r.update?.(userId));
const redraw = () => Object.values(removers).forEach((r) => r.update?.());

function sync(where: "members" | "headers", enabled: boolean) {
  const current = removers[where];
  if (enabled && !current) {
    // Runtimes before these decorations have no such calls.
    const add = where === "members" ? phoenix.ui.addMemberDecoration : phoenix.ui.addMessageHeaderDecoration;
    removers[where] = add?.({ render });
  } else if (!enabled && current) {
    current();
    delete removers[where];
  }
}
if (headerText) sync("headers", settings.messageHeaders ?? true);
sync("members", settings.memberList);

// New names and nicknames change what to show, so the user is looked up again.
function forget(userId: unknown) {
  if (typeof userId !== "string" || !usernames.delete(userId)) return;
  update(userId);
}
const { guildMemberUpdate, userUpdate } = phoenix.gateway;
if (guildMemberUpdate) {
  phoenix.on(guildMemberUpdate, (member: any) => {
    const id = member?.user?.id;
    if (typeof member?.nick === "string") nicked?.then((users) => users.add(id));
    forget(id);
  });
}
phoenix.on(userUpdate, (user) => forget(user.id));
