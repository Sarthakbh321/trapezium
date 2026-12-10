#!/usr/bin/env node
const pad = require("fixture-pad");
console.log(pad("cli", 5), process.argv.slice(2).join(","));
