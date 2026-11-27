// Browsers, Deno, anything with fetch + top-level await. Loads the .wasm next to this file.
import init, * as w from '../wasm/img_wip.js';
import { setBinding } from './binding.js';
await init({ module_or_path: new URL('../wasm/img_wip_bg.wasm', import.meta.url) });
setBinding(w);
export * from './api.js';
export const backend = 'wasm';
