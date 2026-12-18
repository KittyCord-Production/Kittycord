import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoAccountGate",
    description: "Skip the \"No Access\" screen that says this client isn't available for your account or is only for select users.",
    authors: [Devs.thororen],
    tags: ["Utility"],
    required: true,
    patches: [
        { find: "This client is only available for select users", skip: "load" },
    ],
});
