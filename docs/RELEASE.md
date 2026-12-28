# Releasing

What the owner does to turn the finished app into a version for customers. The repository builds
unsigned installers and checks them. Signing, the license keys and publishing are the owner's.
Nothing here happens by itself: no workflow publishes, tags or creates a GitHub release.

## Before the first version

These are decided once. The first three are hard to change after the first customer has the app.

1. **App identifier.** `identifier` in `src-tauri/tauri.conf.json` is
   `com.universalliveoverlay.desktop`, a placeholder. It names the folder that holds a user's
   settings, layouts and license, and macOS ties the screen recording permission to it. Changing it
   later makes every user start over. Usual is a domain you own, backwards, such as
   `com.example.universal-live-overlay`. It must not end in `.app`.
2. **Name and publisher.** `productName` and `bundle.publisher` (now `SoloDevAbu`). Windows shows
   the publisher in its list of apps, and the installer uses it for a registry folder, so it should
   be final. Use the name that will be on your signing certificate. Change `bundle.copyright` with it.
3. **Update key and address.** Without them, copies of the first version can never update
   themselves. See [Updates](#updates).
4. **License signing key.** Until its public half is in `crates/ulo-license/trusted-keys.txt`, the
   installer build stops with an error. See [LICENSING.md](LICENSING.md#before-the-first-release-make-the-signing-key).
5. **Website.** The address for buying Pro (the app has no link or price yet), sending keys after
   payment, and the license terms: 2 devices, refunds, which updates are included.
6. **The last tests on real computers:** [DEVICE_TESTS.md](DEVICE_TESTS.md). macOS stays labelled
   beta until someone has gone through the list on a real Mac.

## Every version

1. Set the version in `Cargo.toml` under `[workspace.package]`. It is the only place. Run
   `cargo check` so that `Cargo.lock` follows, and merge both through a pull request.
2. Build. Either run the workflow **Installers** on GitHub (Actions, Installers, Run workflow, kind
   `release`), which gives unsigned installers as files of the run, or build on your own computers
   with the signing set up below:

   ```
   pnpm install
   pnpm tauri build --bundles nsis   # on Windows
   pnpm tauri build --bundles app,dmg  # on a Mac with Apple Silicon
   ```

   The installers are in `target/release/bundle/`. Signing is part of the build, and so are the
   update packages, so both come from your own build, or from a workflow you extend with the
   secrets. The workflow as it is makes neither.
   `scripts/release.mjs check` runs by itself before the installer is made and stops a build that
   has no license key, or the key of a test build.
3. Install it on a computer that has never had the app, and go through the short list in
   [DEVICE_TESTS.md](DEVICE_TESTS.md).
4. Put the installers on your website, and `latest.json` where the app looks for updates.

## Signing

### Windows

An unsigned installer works, but Windows warns before it starts, and Smart App Control, which is on
on some Windows 11 computers, blocks it. You need a code signing certificate from a certificate
authority, or a signing service such as Azure Artifact Signing. New certificates come on a hardware
token or in a cloud service, so signing goes through the provider's own tool. Name that tool in
`src-tauri/tauri.conf.json`; Tauri calls it for the program, the uninstaller and the installer:

```json
"bundle": { "windows": { "signCommand": "<the provider's signing command> %1" } }
```

A new certificate has no reputation yet, so the warning can still show for the first downloads. It
goes away with time when every version is signed with the same certificate.

[Tauri's guide for Windows](https://v2.tauri.app/distribute/sign/windows/)

### macOS

You need a paid Apple Developer account and a **Developer ID Application** certificate. The build
signs and notarizes by itself when these variables are set; no file has to change:

| Variable | Value |
|---|---|
| `APPLE_SIGNING_IDENTITY` | Name of the certificate, from `security find-identity -v -p codesigning` |
| `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_PATH` | An App Store Connect API key, for notarizing |

Without them the app gets only a local seal (`"signingIdentity": "-"`). It starts after the user
allows it under System Settings, Privacy & Security, and macOS may ask for the screen recording
permission again with every new version. With a certificate both go away.

[Tauri's guide for macOS](https://v2.tauri.app/distribute/sign/macos/)

## Updates

The update check is finished and switched off until it has a key and an address.

1. Make the key pair: `pnpm tauri signer generate -- -w updates.key`. Keep the private key and its
   password in your password store, with a backup. **If they are lost, the copies out there can
   never update again.** Never put them in this repository.
2. In `src-tauri/tauri.conf.json`, put the public key into `plugins.updater.pubkey`, the address of
   `latest.json` into `plugins.updater.endpoints` (it has to start with `https://`), and add
   `"createUpdaterArtifacts": true` to `bundle`.
3. Build with `TAURI_SIGNING_PRIVATE_KEY` (the key or the path to it) and
   `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` set. Beside the installers there are now `.sig` files, and
   on macOS a `.app.tar.gz` with its `.sig`, which is what an update downloads there. It is made
   from the `app` bundle, so `--bundles dmg` alone does not produce it.
4. Publish the files, and then `latest.json`:

   ```json
   {
     "version": "1.1.0",
     "notes": "What is new, shown to the user.",
     "pub_date": "2027-02-01T12:00:00Z",
     "platforms": {
       "windows-x86_64": { "url": "https://.../setup.exe", "signature": "<content of the .sig file>" },
       "darwin-aarch64": { "url": "https://.../app.tar.gz", "signature": "<content of the .sig file>" }
     }
   }
   ```

5. Before the first public version, try one update from one build to the next on both systems.

This key is not the license key and not the signing certificate. There are three, and each is
needed.

## Test builds

The workflow **Installers** with kind `test`, which also runs on pull requests that change the
packaging, makes a version such as `0.1.0-test.7`. Anyone can download the files of a run, because the
repository is public, so no license key is among them. Pro opens in test builds with the test
license, which the owner has and which no real version accepts. A real version installs over a test
version and keeps its data.
