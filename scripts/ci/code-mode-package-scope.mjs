import { readFileSync } from 'node:fs';

// Read the paginated pull-files inventory from gh api --paginate --slurp.
// Keep both names on a rename, including changes to this classifier itself.
const packagePaths = [
  /^(?:Cargo\.(?:lock|toml)|rust-toolchain\.toml)$/u,
  /^(?:\.cargo|release)\//u,
  /^\.github\/workflows\/(?:premerge|release)\.yml$/u,
  /^crates\/colossus-(?:code-mode|darwin-process|windows-process|windows-native)\//u,
  /^crates\/colossus-(?:cli|sidecar)\/(?:Cargo\.toml|build\.rs|src\/(?:main|entrypoint|managed)\.rs)$/u,
  /^crates\/colossus-cli\/src\/(?:cli|commands|configuration)\.rs$/u,
  /^crates\/.*\/code_(?:mode|workspace)[./_]/u,
  /^crates\/colossus-sandbox\/src\/(?:common|filesystem(?:\/(?:project_transfer|publication))?|helper|managed_runtime|process)\.rs$/u,
  /^crates\/colossus-policy\/src\/kernel\.rs$/u,
  /^crates\/colossus-runtime\/src\/(?:composition|process_sessions|workspace_lease|gateway_tool_dispatch\/workspace)\.rs$/u,
  /^crates\/colossus-home\/src\/(?:confined|identity)\.rs$/u,
  /^scripts\/(?:stage-ripgrep\.mjs|install-workspace-runtime\.py|tests\/test_workspace_runtime\.py)$/u,
  /^scripts\/ci\/(?:code-mode-package-scope\.mjs|installed-code-mode\.py|release-unix\.sh|release-windows\.ps1|windows-release-fixture\.ps1)$/u,
];

function needsPackages(pages, expectedCount) {
  if (!Number.isSafeInteger(expectedCount) || expectedCount < 1 || expectedCount >= 3000 ||
      !Array.isArray(pages) || !pages.every(Array.isArray)) return true;
  const files = pages.flat();
  if (files.length !== expectedCount) return true;
  const seen = new Set();
  for (const file of files) {
    if (!file || typeof file.filename !== 'string' || !file.filename || seen.has(file.filename)) return true;
    if (!['added', 'removed', 'modified', 'renamed', 'copied', 'changed', 'unchanged'].includes(file.status)) return true;
    seen.add(file.filename);
    const names = [file.filename];
    if (file.status === 'renamed' || file.previous_filename != null) {
      if (typeof file.previous_filename !== 'string' || !file.previous_filename) return true;
      names.push(file.previous_filename);
    }
    if (names.some(name => packagePaths.some(pattern => pattern.test(name)))) return true;
  }
  return false;
}

let selected = true;
try {
  selected = needsPackages(JSON.parse(readFileSync(0, 'utf8')), Number(process.argv[2]));
} catch (error) {
  if (!(error instanceof SyntaxError)) throw error;
}
console.log(selected);
