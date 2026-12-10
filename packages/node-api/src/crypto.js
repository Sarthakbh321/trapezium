// `crypto`: randomness from the engine, hashes and HMAC from @noble/hashes (audited, pure JS).
// Ciphers, signatures and key exchange aren't offered.

import { Buffer } from "node:buffer";
import { hmac } from "@noble/hashes/hmac.js";
import { md5, sha1 } from "@noble/hashes/legacy.js";
import { pbkdf2 as nobleP } from "@noble/hashes/pbkdf2.js";
import { sha224, sha256, sha384, sha512 } from "@noble/hashes/sha2.js";
import { codeError, unsupported } from "./internal.js";

const HASHES = { md5, sha1, sha224, sha256, sha384, sha512 };

function algorithm(name) {
  const hash = HASHES[String(name).toLowerCase().replace(/^rsa-/, "").replace("-", "")];
  if (!hash) throw codeError(Error, "ERR_CRYPTO_INVALID_DIGEST", `Invalid digest: ${name}`);
  return hash;
}

const bytes = (data, encoding) =>
  typeof data === "string"
    ? Buffer.from(data, encoding ?? "utf8")
    : new Uint8Array(data.buffer ?? data, data.byteOffset ?? 0, data.byteLength);

const output = (digest, encoding) => {
  const buf = Buffer.from(digest);
  return encoding && encoding !== "buffer" ? buf.toString(encoding) : buf;
};

class Hash {
  #state;
  constructor(state) {
    this.#state = state;
  }
  update(data, encoding) {
    this.#state.update(bytes(data, encoding));
    return this;
  }
  digest(encoding) {
    return output(this.#state.digest(), encoding);
  }
  copy() {
    return new Hash(this.#state.clone());
  }
}

export function randomBytes(size, cb) {
  const out = Buffer.alloc(size);
  for (let i = 0; i < size; i += 65536) {
    globalThis.crypto.getRandomValues(out.subarray(i, Math.min(size, i + 65536)));
  }
  if (typeof cb === "function") {
    queueMicrotask(() => cb(null, out));
    return undefined;
  }
  return out;
}

function randomUUID() {
  const b = randomBytes(16);
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  const h = b.toString("hex");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}

function randomInt(min, max, cb) {
  if (max === undefined || typeof max === "function") [min, max, cb] = [0, min, max];
  const range = max - min;
  const limit = 2 ** 48 - (2 ** 48 % range);
  let n;
  do n = randomBytes(6).readUIntBE(0, 6);
  while (n >= limit);
  const value = min + (n % range);
  if (typeof cb === "function") {
    queueMicrotask(() => cb(null, value));
    return undefined;
  }
  return value;
}

function pbkdf2Sync(password, salt, iterations, keylen, digest) {
  return Buffer.from(
    nobleP(algorithm(digest), bytes(password), bytes(salt), { c: iterations, dkLen: keylen }),
  );
}

function timingSafeEqual(a, b) {
  if (a.byteLength !== b.byteLength) {
    throw codeError(
      RangeError,
      "ERR_CRYPTO_TIMING_SAFE_EQUAL_LENGTH",
      "Input buffers must have the same byte length",
    );
  }
  const x = bytes(a);
  const y = bytes(b);
  let diff = 0;
  for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i];
  return diff === 0;
}

const notOffered = (name) => () => {
  throw unsupported(`crypto.${name}`);
};

const crypto = {
  createHash: (name) => new Hash(algorithm(name).create()),
  createHmac: (name, key) => new Hash(hmac.create(algorithm(name), bytes(key))),
  hash: (name, data, encoding = "hex") => output(algorithm(name)(bytes(data)), encoding),
  getHashes: () => Object.keys(HASHES),
  randomBytes,
  pseudoRandomBytes: randomBytes,
  randomFillSync: (buf) => {
    globalThis.crypto.getRandomValues(bytes(buf));
    return buf;
  },
  randomUUID,
  randomInt,
  getRandomValues: (array) => globalThis.crypto.getRandomValues(array),
  pbkdf2Sync,
  pbkdf2(password, salt, iterations, keylen, digest, cb) {
    queueMicrotask(() => {
      let key;
      try {
        key = pbkdf2Sync(password, salt, iterations, keylen, digest);
      } catch (e) {
        cb(e);
        return;
      }
      cb(null, key);
    });
  },
  timingSafeEqual,
  webcrypto: globalThis.crypto,
  constants: {},
  createCipheriv: notOffered("createCipheriv"),
  createDecipheriv: notOffered("createDecipheriv"),
  createSign: notOffered("createSign"),
  createVerify: notOffered("createVerify"),
  generateKeyPairSync: notOffered("generateKeyPairSync"),
  createPublicKey: notOffered("createPublicKey"),
  createPrivateKey: notOffered("createPrivateKey"),
  publicEncrypt: notOffered("publicEncrypt"),
  privateDecrypt: notOffered("privateDecrypt"),
  scryptSync: notOffered("scryptSync"),
};

export default crypto;
