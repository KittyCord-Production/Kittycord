import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "DirectFileDownload",
    description: "Directly download files from Discord instead of opening them in the browser",
    authors: [Devs.imnotplayinginreallife],
    isVencord: true,
});
