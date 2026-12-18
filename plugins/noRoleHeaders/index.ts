import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "no-role-headers";
const STYLE_CSS = `
[class*="membersGroup"],
[data-list-id*="members"] [role="heading"],
[data-list-id*="members"] h2,
[data-list-id*="members"] h3 {
    display: none !important;
}
`;

let removeStyle: (() => void) | undefined;

definePlugin({
    name: "NoRoleHeaders",
    description: "We are all equal!! Removes the role headers in the member list.",
    tags: ["Appearance", "Fun", "Roles"],
    authors: [Devs.Samwich],

    start() {
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = undefined;
    },
});
