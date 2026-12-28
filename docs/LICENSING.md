# Licensing

How license keys work, how to make them, and how to change what Free and Pro include.
The design inside the app is in
[ARCHITECTURE.md](ARCHITECTURE.md#free-pro-and-license-keys-phase-9).

## In short

- A customer buys Pro on the website and receives a license key, a text like
  `ULO1-040G2181-4D2PF2DB-...` (148 characters). They paste it on the License screen.
- The app checks the key on the computer. It never goes online for this.
- One purchase covers 2 devices. An offline app cannot count devices, so this is stated in the
  app and has to be in the license terms; it is kept on trust.
- A key has no end date and cannot be taken back. See "Limits" below.

## Before the first release: make the signing key

Do this once, on a computer you trust, with Node.js 22 or later:

```
node scripts/license-keys.mjs keypair --out license-private-key.pem
```

1. Keep `license-private-key.pem` secret. Whoever has it can make valid keys. Store it in the
   secret storage of the website and keep a backup somewhere safe and offline. Never put it in
   this repository, which is public (`*.pem` is ignored by Git as a safety net).
2. Put the public key that the command prints into `crates/ulo-license/trusted-keys.txt` and
   merge that. The public key is not a secret.

Until step 2 is done the app accepts no key at all, so a release without it cannot be unlocked.

If the private key is lost, no more keys can be made for the released version. If it leaks, make
a new pair and release an update. `trusted-keys.txt` can hold several keys: keeping the old one
keeps old customers working, removing it locks out leaked and old keys alike.

## Making keys

By hand:

```
node scripts/license-keys.mjs issue --key license-private-key.pem --count 3
```

Each line is a purchase number and its license key. `--devices` changes the number of devices.

On a website with a Node.js backend, copy `scripts/license-keys.mjs` there (it has no
dependencies) and call it when a payment is confirmed:

```js
import { issueLicenseKey } from "./license-keys.mjs";

const { key, number } = issueLicenseKey({ privateKey: process.env.LICENSE_PRIVATE_KEY });
// Store `number` (and the key, to send it again) with the order, and send `key` to the customer.
```

To see whether a key a customer sends is genuine:

```
node scripts/license-keys.mjs check --public <public key> <license key>
```

## What is in a key

80 bytes, written in Crockford's base32 in groups of eight after the prefix `ULO1`:

| Bytes | Content |
|---|---|
| 0 | Version of the format, 1 |
| 1 | Product, 1 |
| 2 | Edition, 1 (Pro) |
| 3 | Number of devices |
| 4 to 11 | Purchase number |
| 12 to 15 | Time of issue, Unix seconds |
| 16 to 79 | Ed25519 signature of `universal-live-overlay license v1`, a zero byte, and bytes 0 to 15 |

Numbers are big-endian. The key holds no name or email address. The app ignores upper and lower
case, spaces and line breaks, and takes I and L as 1 and O as 0. The app and the tool are tested
against the same examples, `crates/ulo-license/tests/vectors.json`.

## Changing Free and Pro

Everything is in the table in `crates/ulo-core/src/plan.rs`, `Tier::capabilities`:

- **Move a feature to the free version:** add it to the `features` of `Self::Free`.
- **Allow more free overlays:** change `max_overlays` of `Self::Free`.
- **Sell without a free version (pay first):** set `max_overlays` of `Self::Free` to `Some(0)`.
  The app then opens, asks for a key and creates no overlay until it has one. The License and
  capture screens already have the wording for it.

Tests in the same file and in `src-tauri/src/ipc_tests.rs` state the present choice and have to
be changed with it.

## Limits

- **No revoking.** A refunded or shared key keeps working, because the app asks no server. A
  single key can be blocked only by shipping an update that knows it.
- **Offline protection is modest.** A forged key is not possible without the private key, but
  someone who changes the program itself can remove the check. This is true of every offline
  scheme.
- **Lost keys.** The customer needs their key again after a new installation or on a second
  device. The website should be able to send it again.

## For the license terms

The terms that customers accept should state: one purchase covers 2 devices of the same person,
the key must not be passed on, there is no end date, what happens on a refund, and which updates
are included. This text is the owner's to write or have checked.
