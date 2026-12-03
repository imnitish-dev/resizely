// Release step: turn native/resizely.<platform>.node into one small npm package per platform
// (resizely-darwin-arm64, …) and list them as optionalDependencies of the main package, so each
// install downloads only its own binary. Run after the binaries are in native/, before `npm pack`.
import fs from 'node:fs';

const pkg = JSON.parse(fs.readFileSync('package.json', 'utf8'));
const libc = { gnu: 'glibc', musl: 'musl' };
pkg.optionalDependencies = {};

for (const file of fs.readdirSync('native').filter((f) => f.endsWith('.node'))) {
  const target = file.slice('resizely.'.length, -'.node'.length); // e.g. linux-x64-musl
  const [os, cpu, abi] = target.split('-');
  const name = `resizely-${target}`;
  const dir = `npm/${target}`;
  fs.mkdirSync(dir, { recursive: true });
  for (const f of [file, 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'THIRD-PARTY-LICENSES.md']) if (fs.existsSync(f === file ? `native/${f}` : f)) fs.copyFileSync(f === file ? `native/${f}` : f, `${dir}/${f}`);
  fs.writeFileSync(`${dir}/package.json`, JSON.stringify({
    name,
    version: pkg.version,
    description: `The ${target} binary for resizely. Install resizely, not this.`,
    license: pkg.license,
    repository: pkg.repository,
    os: [os],
    cpu: [cpu],
    ...(libc[abi] && { libc: [libc[abi]] }),
    main: file,
    files: [file, 'README.md', 'LICENSE', 'THIRD-PARTY-NOTICES.md', 'THIRD-PARTY-LICENSES.md'],
  }, null, 2) + '\n');
  // npm shows this page (and an `npm i` line) for every package: point people to the real one.
  fs.writeFileSync(`${dir}/README.md`, `# ${name}\n\n**Don't install this directly.** Install [resizely](https://www.npmjs.com/package/resizely):\n\n\`\`\`sh\nnpm install resizely\n\`\`\`\n\nThis package holds resizely's native binary for ${target}. npm installs it automatically on matching machines, as an optional dependency of resizely.\n`);
  pkg.optionalDependencies[name] = pkg.version;
  console.log(dir);
}
fs.writeFileSync('package.json', JSON.stringify(pkg, null, 2) + '\n');
