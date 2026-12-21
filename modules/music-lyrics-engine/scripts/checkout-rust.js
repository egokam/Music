const { spawnSync } = require('node:child_process');
const { existsSync, lstatSync } = require('node:fs');
const { join } = require('node:path');

const moduleRoot = process.cwd();
const rustWorkspace = join(moduleRoot, 'rust_modules', 'Music');

// The local development workspace may be linked to the user's PcVersion tree.
// Running `ubrn checkout` on that link would fetch and switch their actual repo.
if (existsSync(rustWorkspace) && lstatSync(rustWorkspace).isSymbolicLink()) {
  process.stdout.write('Using the linked PcVersion workspace; skipped Git checkout.\n');
  process.exit(0);
}

const checkout = spawnSync('ubrn', ['checkout', '--config', 'ubrn.config.yaml'], {
  cwd: moduleRoot,
  stdio: 'inherit',
});

if (checkout.error) throw checkout.error;
process.exit(checkout.status ?? 1);
