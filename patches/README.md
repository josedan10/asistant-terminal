# Dependency patches

`pnpm` applies these on install (`patchedDependencies` in `pnpm-workspace.yaml`). Each one is a single
statement in a minified bundle; the patch files are large only because the bundles are one line.

## `@xterm/xterm@6.0.0` and `@xterm/addon-webgl@0.19.0`

The desktop shell sets `freezePrototype: true` (Tauri freezes `Object.prototype`, a defense against
prototype pollution). A frozen `Object.prototype` refuses `obj.toString = fn` on a new object (the
"override mistake"), and both xterm.js bundles do exactly that once, in a key-code helper:
`o.toString=s;`. Unpatched, the terminal failed to load with
`TypeError: Attempted to assign to readonly property.`

The patch replaces that one statement with `Object.defineProperty(o, "toString", {value: s, ...})`,
which is allowed. Only the ES module builds (`lib/*.mjs`, what Vite uses) are patched.

**When upgrading xterm.js:** `pnpm install` will fail to apply the patch if the bundle changed. Check
whether the new version still assigns `toString` (`apps/desktop/src/frozenPrototype.test.ts` loads the
real modules with a frozen prototype and fails if it does); if it no longer does, delete the patch and
its `patchedDependencies` line, otherwise regenerate it with `pnpm patch`.
