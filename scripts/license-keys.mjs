// Makes the license keys that unlock Pro. Not part of the app: this runs
// where keys are sold, or on the owner's computer. It needs only Node.js 22.
//
//   node scripts/license-keys.mjs keypair [--out FILE]
//       Makes the signing key pair, once. The private key goes to FILE
//       (default license-private-key.pem) and must be kept secret and backed
//       up. The public key is printed; it belongs into
//       crates/ulo-license/trusted-keys.txt.
//   node scripts/license-keys.mjs issue --key FILE [--number HEX] [--devices N] [--count N]
//       Prints new license keys with their purchase numbers.
//   node scripts/license-keys.mjs check --public HEX LICENSE-KEY
//       Reads a license key and says whether it is genuine.
//
// A website can import issueLicenseKey() from this file. The format is
// described in crates/ulo-license/src/lib.rs, the use in docs/LICENSING.md.
import {
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  randomBytes,
  sign,
  verify,
} from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const CONTEXT = Buffer.from("universal-live-overlay license v1\0", "latin1");
const PREFIX = "ULO1";
const VERSION = 1;
const PRODUCT = 1;
const EDITION_PRO = 1;
const RECORD_LENGTH = 16;
const SIGNATURE_LENGTH = 64;
const ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/** What an Ed25519 public key starts with in its standard (SPKI) form. */
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

export const DEVICES_PER_LICENSE = 2;

function encode(bytes) {
  let text = "";
  let buffer = 0;
  let bits = 0;
  for (const byte of bytes) {
    buffer = (buffer << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      text += ALPHABET[(buffer >> bits) & 31];
    }
    buffer &= (1 << bits) - 1;
  }
  // The format's 80 bytes are 128 symbols exactly, so nothing is ever left over.
  if (bits > 0) throw new Error("The number of bytes must be a multiple of five.");
  return text;
}

function decode(text) {
  const bytes = [];
  let buffer = 0;
  let bits = 0;
  for (const symbol of text) {
    const value = ALPHABET.indexOf(symbol);
    if (value < 0) return undefined;
    buffer = (buffer << 5) | value;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      bytes.push(buffer >> bits);
      buffer &= (1 << bits) - 1;
    }
  }
  return bits === 0 ? Buffer.from(bytes) : undefined;
}

/** "0123-4567-89AB-CDEF" for a purchase number. */
function numberText(number) {
  return number.toString(16).toUpperCase().padStart(16, "0").match(/.{4}/g).join("-");
}

function parseNumber(text) {
  const digits = text.replaceAll("-", "");
  if (!/^[0-9a-f]{1,16}$/i.test(digits)) {
    throw new Error("A purchase number has up to 16 hexadecimal digits.");
  }
  return BigInt(`0x${digits}`);
}

/**
 * Makes one license key.
 *
 * @param {object} options
 * @param {import("node:crypto").KeyObject | string} options.privateKey The
 *   private key, or its PEM text.
 * @param {bigint} [options.number] Names the purchase. Random when left out.
 *   Store it with the order: it is all a key says about the customer.
 * @param {number} [options.devices] How many devices the purchase covers.
 * @param {Date} [options.issuedAt]
 * @returns {{ key: string, number: string, devices: number, issuedAt: number }}
 */
export function issueLicenseKey({
  privateKey,
  number = randomBytes(8).readBigUInt64BE(),
  devices = DEVICES_PER_LICENSE,
  issuedAt = new Date(),
}) {
  const signingKey = typeof privateKey === "string" ? createPrivateKey(privateKey) : privateKey;
  if (signingKey.type !== "private" || signingKey.asymmetricKeyType !== "ed25519") {
    throw new Error("The signing key must be an Ed25519 private key.");
  }
  if (!Number.isInteger(devices) || devices < 1 || devices > 255) {
    throw new Error("The number of devices must be between 1 and 255.");
  }
  const seconds = Math.floor(issuedAt.getTime() / 1000);
  const record = Buffer.alloc(RECORD_LENGTH);
  record.set([VERSION, PRODUCT, EDITION_PRO, devices]);
  record.writeBigUInt64BE(number, 4);
  record.writeUInt32BE(seconds, 12);
  const signature = sign(null, Buffer.concat([CONTEXT, record]), signingKey);
  const groups = encode(Buffer.concat([record, signature])).match(/.{8}/g);
  return {
    key: [PREFIX, ...groups].join("-"),
    number: numberText(number),
    devices,
    issuedAt: seconds,
  };
}

/** The public key as trusted-keys.txt holds it. */
export function publicKeyText(key) {
  return key.export({ type: "spki", format: "der" }).subarray(SPKI_PREFIX.length).toString("hex");
}

/**
 * Reads a license key the way the app does. Returns what it says, or
 * `undefined` when it is not genuine.
 */
export function readLicenseKey(text, publicKey) {
  const symbols = text.toUpperCase().replace(/[^0-9A-Z]/g, "");
  if (!symbols.startsWith(PREFIX)) return undefined;
  const body = symbols.slice(PREFIX.length).replace(/[IL]/g, "1").replaceAll("O", "0");
  const bytes = decode(body);
  if (bytes?.length !== RECORD_LENGTH + SIGNATURE_LENGTH) return undefined;
  const record = bytes.subarray(0, RECORD_LENGTH);
  const verifyingKey = createPublicKey({
    key: Buffer.concat([SPKI_PREFIX, Buffer.from(publicKey, "hex")]),
    type: "spki",
    format: "der",
  });
  const genuine = verify(
    null,
    Buffer.concat([CONTEXT, record]),
    verifyingKey,
    bytes.subarray(RECORD_LENGTH),
  );
  const known = record[0] === VERSION && record[1] === PRODUCT && record[2] === EDITION_PRO;
  if (!genuine || !known) return undefined;
  return {
    number: numberText(record.readBigUInt64BE(4)),
    devices: record[3],
    issuedAt: record.readUInt32BE(12),
  };
}

function positiveInteger(text, name) {
  const value = Number(text);
  if (!Number.isInteger(value) || value < 1) throw new Error(`${name} must be a whole number.`);
  return value;
}

function main(args) {
  const { values, positionals } = parseArgs({
    args,
    allowPositionals: true,
    options: {
      out: { type: "string", default: "license-private-key.pem" },
      key: { type: "string" },
      number: { type: "string" },
      devices: { type: "string", default: String(DEVICES_PER_LICENSE) },
      count: { type: "string", default: "1" },
      public: { type: "string" },
    },
  });
  const [command, ...rest] = positionals;
  if (command === "keypair") {
    const { privateKey, publicKey } = generateKeyPairSync("ed25519");
    // "wx" never overwrites: a lost private key cannot be replaced without
    // an app update, and every key sold so far depends on it.
    writeFileSync(values.out, privateKey.export({ type: "pkcs8", format: "pem" }), {
      flag: "wx",
      mode: 0o600,
    });
    console.log(`Private key: ${values.out}`);
    console.log("Keep it secret, keep a backup, and never commit it.\n");
    console.log("Public key, for crates/ulo-license/trusted-keys.txt:");
    console.log(publicKeyText(publicKey));
  } else if (command === "issue" && values.key) {
    const count = positiveInteger(values.count, "--count");
    if (values.number && count > 1) throw new Error("--number names a single key.");
    const privateKey = readFileSync(values.key, "utf8");
    for (let index = 0; index < count; index += 1) {
      const issued = issueLicenseKey({
        privateKey,
        devices: positiveInteger(values.devices, "--devices"),
        ...(values.number ? { number: parseNumber(values.number) } : {}),
      });
      console.log(`${issued.number}\t${issued.key}`);
    }
  } else if (command === "check" && values.public && rest.length > 0) {
    const license = readLicenseKey(rest.join(""), values.public);
    if (!license) throw new Error("This license key is not genuine.");
    console.log(
      `Genuine. Purchase ${license.number}, ${license.devices} devices, issued ${new Date(license.issuedAt * 1000).toISOString()}`,
    );
  } else {
    throw new Error("Use: keypair | issue --key FILE | check --public HEX LICENSE-KEY");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exit(1);
  }
}
