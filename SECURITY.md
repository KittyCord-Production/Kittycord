# Security

## Supported versions

There are no releases yet. Fixes land on `dev`, so the newest commit on `dev` is the only supported version. Check that the problem is still there before you report it.

## Reporting a vulnerability

Report it privately through GitHub: open the [Security tab](https://github.com/KittyCord-Production/Kittycord/security) of this repository and choose "Report a vulnerability", or go straight to the [new advisory form](https://github.com/KittyCord-Production/Kittycord/security/advisories/new).

Do not open an issue or a pull request for it, and do not post it in the Discord server.

Put in the report:

- The platform, the Discord Phoenix build and the Kittycord commit.
- What an attacker can do, and what they need for it (send a message, share a server, get a file onto the machine).
- Steps or a proof of concept. Use a test account, never someone else's.

The maintainers answer in the advisory, fix it there and publish the advisory once the fix is on `dev`. Say in the report if you want credit.

## What counts

Kittycord runs inside the Discord process with the user's session, so the bar is what someone else can make it do.

In scope:

- Anything remote that reaches the loader and makes it crash Discord, corrupt memory or run code: a gateway event, a message, a user name, a cloud settings blob, an update check answer.
- A way for a plugin's `fetch`, the cloud integration or the updater to send the Discord token or other account data to a host that should not get it.
- The updater or the installer fetching, loading or running something that does not come from this repository.
- A build that is not a dev build loading code from the plugins folder.
- The installer or launcher leaving Discord Phoenix less protected than it has to: a library loaded from a folder another local user can write to, files written outside the Phoenix and Kittycord folders.
- `tools/kittycord-images` writing outside its folder or accepting a package that does not match its hashes.

Out of scope:

- That Kittycord changes Discord at all, or that using it is against Discord's terms of service.
- Bugs in Discord Phoenix that exist without Kittycord. Those go to Discord.
- A patch or plugin that stopped working after a Discord update. That is a normal [bug report](https://github.com/KittyCord-Production/Kittycord/issues/new/choose).
- Attacks that need code already running as the user or an administrator on the machine.
- Plugins and other variants that are not in this repository.
