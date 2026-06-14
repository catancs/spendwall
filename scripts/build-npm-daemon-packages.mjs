#!/usr/bin/env node
// Generate an @spendwall/daemon-<os>-<arch> npm package that CONTAINS the
// spendwall-daemon binary (esbuild model). Usage:
//   node scripts/build-npm-daemon-packages.mjs <binary-path> <os> <arch> <version> <out-dir>
import { mkdirSync, copyFileSync, writeFileSync, chmodSync } from "node:fs";
import { join } from "node:path";

const [, , binPath, os, arch, version, outDir] = process.argv;
if (!binPath || !os || !arch || !version || !outDir) {
  console.error("usage: build-npm-daemon-packages.mjs <binary> <os> <arch> <version> <out-dir>");
  process.exit(2);
}
const pkgName = `daemon-${os}-${arch}`;
const pkgDir = join(outDir, pkgName);
mkdirSync(pkgDir, { recursive: true });
const destBin = join(pkgDir, "spendwall-daemon");
copyFileSync(binPath, destBin);
chmodSync(destBin, 0o755);
writeFileSync(
  join(pkgDir, "package.json"),
  JSON.stringify(
    {
      name: `@spendwall/${pkgName}`,
      version,
      description: `spendwall-daemon binary for ${os}/${arch}`,
      license: "Apache-2.0",
      os: [os],
      cpu: [arch],
      files: ["spendwall-daemon"],
    },
    null,
    2,
  ) + "\n",
);
console.log(pkgDir);
