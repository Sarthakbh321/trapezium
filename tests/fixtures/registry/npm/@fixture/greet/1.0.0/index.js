"use strict";
const pad = require("fixture-pad");
module.exports = function greet(name) {
  return `hello, ${pad(name, 8)}`;
};
