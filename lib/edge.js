// Cloudflare Workers / Vercel Edge: these runtimes forbid compiling WASM from bytes, so import the module.
import mod from '../wasm/resizely_bg.wasm';
import * as w from '../wasm/resizely.js';
import { setBinding } from './binding.js';
w.initSync({ module: mod });
setBinding(w);
export * from './api.js';
export const backend = 'wasm';
