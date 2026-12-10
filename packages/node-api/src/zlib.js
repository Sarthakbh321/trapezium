// `zlib`: browserify-zlib (Node's zlib API over pako). Brotli isn't available.

import zlib from "browserify-zlib";
import binding from "browserify-zlib/lib/binding.js";
import { unsupported } from "./internal.js";

const constants = {};
for (const [key, value] of Object.entries(binding)) {
  if (/^(Z_|DEFLATE|INFLATE|GZIP|GUNZIP|UNZIP)/.test(key) && typeof value === "number") {
    constants[key] = value;
  }
}

const noBrotli = () => {
  throw unsupported("zlib brotli compression");
};

export default {
  ...zlib,
  constants,
  createBrotliCompress: noBrotli,
  createBrotliDecompress: noBrotli,
  brotliCompress: noBrotli,
  brotliCompressSync: noBrotli,
  brotliDecompress: noBrotli,
  brotliDecompressSync: noBrotli,
};
