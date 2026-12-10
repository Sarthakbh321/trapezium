"use strict";
module.exports = function pad(value, width, fill = " ") {
  const s = String(value);
  return s.length >= width ? s : fill.repeat(width - s.length) + s;
};
