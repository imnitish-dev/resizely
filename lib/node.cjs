'use strict';
// Node / Bun via require(): load the native addon for this platform, fall back to WASM if none is shipped.
const path = require('node:path');
const nativeName = require('./native-name.cjs');

let raw;
let backend = 'native';
try {
  if (process.env.RESIZELY_FORCE_WASM) throw new Error('forced');
  // The per-platform npm package (resizely-darwin-arm64, …); a local build in native/ while developing.
  try { raw = require(`resizely-${nativeName()}`); } catch { raw = require(path.join(__dirname, `../native/resizely.${nativeName()}.node`)); }
} catch {
  raw = require('../wasm/resizely.js');
  raw.initSync({ module: require('node:fs').readFileSync(path.join(__dirname, '../wasm/resizely_bg.wasm')) });
  backend = 'wasm';
}
require('./binding.js').setBinding(raw);

module.exports = { ...require('./api.js'), backend };
