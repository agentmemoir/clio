# Release signing

Each release publishes `checksums.txt` beside the archives, the MCPB bundle `clio.mcpb`, the MCP Registry metadata `server.json`, and `install.sh`. It lists the hashes of the archives, the bundle and the metadata. The release also publishes `checksums.txt.sig`, a detached RSA signature over `checksums.txt` made with the release signing key. The installer carries the public half of that key and verifies the signature before it downloads an archive, so a swapped archive or a swapped manifest is refused.

The public key in `scripts/install.sh` has the SHA-256 fingerprint `53965554709bbc2b207954acfe9a8e4a8a30890b93a8d7e8c8b8d58e3c50f91e`, computed over its DER SubjectPublicKeyInfo: `openssl pkey -pubin -in install-key.pub.pem -outform DER | sha256sum`. The `release.yml` signing step pins the same value and fails the release when the key in the published installer hashes to anything else.

The release owner holds the private half outside this repository, and it is not committed, copied, or printed anywhere. It reaches CI only through the `CLIO_RELEASE_SIGNING_KEY` secret.

## Release gate

A pushed `v*` tag starts `release.yml`, and a tag can name any commit. The `verify` job therefore refuses the tag unless master holds the tagged commit and the push runs of `ci.yml` and `scoped-coverage.yml` on that commit succeeded. Every build job and the release job need `verify`, so nothing is built or signed before it passes. A tag pushed before those runs finish fails; re-run the failed jobs once they pass. `scripts/release_gate_check.py` fails CI when any of these guards is removed or switched off.

GitHub runs `release.yml` as the tagged commit holds it. A tag on a commit whose `release.yml` has no gate, such as a commit from before the gate or a branch commit with an edited workflow, runs without it, so the gate alone does not stop an unmerged commit. The tag ruleset and the `v*` deployment rule below stop such a run for anyone who cannot create a `v*` tag. Only repository admins can create one. With admin bypass off, the run still waits for the reviewer, but while the one reviewer is an admin who may approve a run they started, an admin who tags can approve that run.

The release job, the only job that reads the signing key, runs in the `release` environment. Three repository settings complete the gate, and the workflow cannot set them itself:

- The `release` environment allows deployments only from tags that match `v*`, requires a reviewer, and does not let admins bypass its protection rules.
- The signing key is an environment secret of `release`, and the repository secret of the same name is deleted, so no other job can read it.
- A tag ruleset restricts who can create, update, and delete tags that match `v*`.

Create the `release` environment with these settings before the next tag. A job that names an environment that does not exist creates it with no protection rules and no secrets.

Before it signs, the release job reads the `release` environment through the API and stops unless the environment requires a reviewer, does not let admins bypass it, and its only deployment rule is the `v*` tag pattern. Its passing line states whether the reviewer may approve a run they started. It also stops when it cannot read those settings, so the job token holds `actions: read`. `scripts/release_gate_check.py --environment` makes that decision, and its self-test covers each refusal. The check runs in the tagged commit's own workflow, so it catches missing settings on a normal release; it does not replace them.

To replace the keypair, generate a 3072-bit RSA key with `umask 077; openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out release-signing-key.pem`, write the public half with `openssl pkey -in release-signing-key.pem -pubout -out release-signing-key.pub.pem`, put the public half in `scripts/install.sh` in place of the current block, and update the pinned fingerprint in `release.yml` with `openssl pkey -pubin -in release-signing-key.pub.pem -outform DER | sha256sum`.

Store the private half with `gh secret set CLIO_RELEASE_SIGNING_KEY --env release < release-signing-key.pem` in the `agentmemoir/clio` repository. Keep the key files in `$HOME/clio-release-signing/`. Back up the private half in a password manager or offline storage before you delete the local copy, and delete it only when it is no longer needed.

## A macOS binary built on a Mac

A release run asks GitHub for a macOS runner at most twice. After that, `scripts/release_macos.py` builds the macOS archive on a Mac and puts it on a draft release of the tag ([CONTRIBUTING.md](../CONTRIBUTING.md#when-github-gives-no-macos-runner)). The Mac does not use the signing key. The release job signs `checksums.txt` over that archive like any other, so an install checks it the same way. The release notes say that the macOS binary was built on a Mac.

Anyone with write access can replace a file in a draft. The release job therefore takes the archive only when a review comment that approved the `release` deployment quotes the tag and the SHA-256 of the archive, and only a required reviewer can write that comment. The reviewer vouches for the Mac that built the binary: no CI log shows how it was built.

## Key pin

The installer fetches `install.sh` from the same release as the manifest, and the public key travels inside that file. So before the installer downloads anything from the release, it checks its key against a list on another channel: `https://agentmemoir.com/s/clio/release-key.sha256`. The agentmemoir.com repository serves that file as `static/s/clio/release-key.sha256`, and a release cannot change it. The file holds one fingerprint per line, in the same form as above; `#` starts a comment. The installer stops, and installs nothing, when its key is not on the list.

When the installer cannot fetch the list, it stops and installs nothing. An install that cannot check its key is not done, and an attacker who can block one request must not be able to turn the check off. To install from a machine that cannot reach agentmemoir.com, check the fingerprint above through a channel you trust and pass it in: `CLIO_RELEASE_KEY_SHA256=<fingerprint> sh install.sh`. The variable replaces the fetch, and a value that differs from the key stops the install.

To check an installer by hand before you run it, compare the fingerprint of its key with the list:

```sh
curl -fsSL https://agentmemoir.com/s/clio/install.sh -o install.sh
sed -n "/BEGIN PUBLIC KEY/,/END PUBLIC KEY/{s/^.*-----BEGIN/-----BEGIN/;s/KEY-----'/KEY-----/;p;}" install.sh \
  | openssl pkey -pubin -outform DER | shasum -a 256
curl -fsSL https://agentmemoir.com/s/clio/release-key.sha256
```

The pin checks the key that an installer carries. An attacker who can replace `install.sh` in a release can also remove the check from it, so the pin protects an installer that was fetched from a clean release or checked by hand, and it lets the list withdraw a key from every such installer.

To move to a new key, first add its fingerprint to `release-key.sha256` in the agentmemoir.com repository and deploy the site, keeping the old line. Then change the installer and the pin in `release.yml` as described above, and remove the old line only when no supported installer carries the old key. The release job stops when agentmemoir.com does not list the key in the installer it publishes, so a release that every install would refuse is not published.
