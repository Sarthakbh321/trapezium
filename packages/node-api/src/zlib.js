// `zlib`: browserify-zlib (Node's zlib API over pako). Brotli and Zstandard aren't available (their
// constants are, as packages read them when they load).

import zlib from "browserify-zlib";
import binding from "browserify-zlib/lib/binding.js";
import { unsupported } from "./internal.js";
import otherConstants from "./zlib-constants.js";

const constants = { ...otherConstants };
for (const [key, value] of Object.entries(binding)) {
  if (/^(Z_|DEFLATE|INFLATE|GZIP|GUNZIP|UNZIP)/.test(key) && typeof value === "number") {
    constants[key] = value;
  }
}

const noBrotli = () => {
  throw unsupported("zlib brotli compression");
};
const noZstd = () => {
  throw unsupported("zlib zstd compression");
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
  createZstdCompress: noZstd,
  createZstdDecompress: noZstd,
  zstdCompress: noZstd,
  zstdCompressSync: noZstd,
  zstdDecompress: noZstd,
  zstdDecompressSync: noZstd,
};
