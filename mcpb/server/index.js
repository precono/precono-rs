#!/usr/bin/env node
'use strict';

// Universal MCPB launcher: selects the bundled precono-mcp binary for the
// host platform/architecture and proxies stdio to it.

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const platforms = { darwin: 'darwin', linux: 'linux', win32: 'win32' };
const architectures = { arm64: 'arm64', x64: 'x64' };

const platform = platforms[process.platform];
const architecture = architectures[process.arch];

if (!platform || !architecture) {
  console.error(
    `precono-mcp: unsupported platform ${process.platform}/${process.arch}`,
  );
  process.exit(1);
}

const executable = process.platform === 'win32' ? 'precono-mcp.exe' : 'precono-mcp';
const binary = path.join(
  __dirname,
  'bin',
  `${platform}-${architecture}`,
  executable,
);

if (!fs.existsSync(binary)) {
  console.error(`precono-mcp: no bundled binary for ${platform}/${architecture}`);
  process.exit(1);
}

const child = spawn(binary, process.argv.slice(2), { stdio: 'inherit' });

for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    if (child.exitCode === null) {
      child.kill(signal);
    }
  });
}

child.on('error', (error) => {
  console.error(`precono-mcp: failed to start ${binary}: ${error.message}`);
  process.exit(1);
});

child.on('exit', (code) => {
  process.exit(code === null ? 1 : code);
});
