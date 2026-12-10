"use strict";
function pad(value, width, fill = " ") {
  const s = String(value);
  return s.length >= width ? s : fill.repeat(width - s.length) + s;
}
function padEnd(value, width, fill = " ") {
  const s = String(value);
  return s.length >= width ? s : s + fill.repeat(width - s.length);
}
module.exports = pad;
module.exports.padEnd = padEnd;
