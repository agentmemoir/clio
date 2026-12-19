# Release signing

Each release publishes `checksums.txt` beside the archives and `install.sh`, plus `checksums.txt.sig`, a detached RSA signature over `checksums.txt` made with the release signing key. The installer carries the public half of that key and verifies the signature before it downloads an archive, so a swapped archive or a swapped manifest is refused.

The public key in `scripts/install.sh` has the SHA-256 fingerprint `53965554709bbc2b207954acfe9a8e4a8a30890b93a8d7e8c8b8d58e3c50f91e`, computed over its DER SubjectPublicKeyInfo: `openssl pkey -pubin -in install-key.pub.pem -outform DER | sha256sum`. The `release.yml` signing step pins the same value and fails the release when the key in the published installer hashes to anything else.

The release owner holds the private half outside this repository, and it is not committed, copied, or printed anywhere. It reaches CI only through the `CLIO_RELEASE_SIGNING_KEY` secret.

## Release gate

A pushed `v*` tag starts `release.yml`, and a tag can name any commit. The `verify` job therefore refuses the tag unless master holds the tagged commit and the push runs of `ci.yml` and `scoped-coverage.yml` on that commit succeeded. Every build job and the release job need `verify`, so nothing is built or signed before it passes. A tag pushed before those runs finish fails; re-run the failed jobs once they pass. `scripts/release_gate_check.py` fails CI when any of these guards is removed or switched off.

GitHub runs `release.yml` as the tagged commit holds it. A tag on a commit whose `release.yml` has no gate, such as a commit from before the gate or a branch commit with an edited workflow, runs without it, so the gate alone does not stop an unmerged commit. The environment settings below are what stop such a run from signing.

The release job, the only job that reads the signing key, runs in the `release` environment. Three repository settings complete the gate, and the workflow cannot set them itself:

- The `release` environment allows deployments only from tags that match `v*` and requires a reviewer.
- The signing key is an environment secret of `release`, and the repository secret of the same name is deleted, so no other job can read it.
- A tag ruleset restricts who can create, update, and delete tags that match `v*`.

Create the `release` environment with these settings before the next tag. A job that names an environment that does not exist creates it with no protection rules and no secrets.

Before it signs, the release job reads the `release` environment through the API and stops unless the environment requires a reviewer and its only deployment rule is the `v*` tag pattern. It also stops when it cannot read those settings, so the job token holds `actions: read`. `scripts/release_gate_check.py --environment` makes that decision, and its self-test covers each refusal. The check runs in the tagged commit's own workflow, so it catches missing settings on a normal release; it does not replace them.

To replace the keypair, generate a 3072-bit RSA key with `umask 077; openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out release-signing-key.pem`, write the public half with `openssl pkey -in release-signing-key.pem -pubout -out release-signing-key.pub.pem`, put the public half in `scripts/install.sh` in place of the current block, and update the pinned fingerprint in `release.yml` with `openssl pkey -pubin -in release-signing-key.pub.pem -outform DER | sha256sum`.

Store the private half with `gh secret set CLIO_RELEASE_SIGNING_KEY --env release < release-signing-key.pem` in the `agentmemoir/clio` repository. Keep the key files in `$HOME/clio-release-signing/`. Back up the private half in a password manager or offline storage before you delete the local copy, and delete it only when it is no longer needed.

The limit is the channel: the install command fetches `install.sh` from the same release as the manifest, and the public key travels inside that file. The signature defeats a swapped archive or manifest and a wrong or stale key in the secret, but an attacker who can replace the installer replaces the key with it. Pinning the key outside the release channel, such as a package manager or a published fingerprint, is what would close that gap.
