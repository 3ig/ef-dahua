# Security

Please report a weakness privately:
[report a vulnerability](https://github.com/3ig/ef-dahua/security/advisories/new). Do not
open an issue for it. Fixes go into the newest version only.

Known and not a weakness of this app:

- The P2P tunnel of the devices is not encrypted. Whoever can see the traffic between you
  and the device can see the video. The password itself is not sent, but a weak one can be
  guessed from the traffic. Use long, unique passwords.
- Updates are downloaded over HTTPS and checked against the checksum that GitHub publishes.
  This protects against damaged files, not against someone who controls the repository.
- Android installs an update only if it was signed with the same key as the installed app.
- Releases are not signed with an identity that Apple, Google or Microsoft has verified.
