The patcher's signing identity. Keep these: every patched APK must be signed by them to install
over an earlier one.

- `phoenix.pk8`, `phoenix.der`: phoenix's key (`CN=phoenix-unlock`), the one APKs are signed with.
- `lineage`: the v3 proof of rotation from the key earlier builds used (`CN=Valenced Test`, the
  Valenced test keystore) to phoenix's, so installs signed with either update in place. It holds
  certificates and signatures only, no private key; the old key is not in this repo.

APKs carry v2 and v3 signatures with phoenix's key, so they install on Android 7+. Only v3 carries the
rotation, so on Android 7 and 8 a build signed with the old key cannot update in place.
The key is public: it only keeps patched installs updatable, it does not vouch for anything.
