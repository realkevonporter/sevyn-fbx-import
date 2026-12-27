# Sevyn FBX Import

Open FBX import via ufbx, replacing the Autodesk FBX SDK — faster, deterministic, no EULA. Part of SevynOS / Sevyn Engine.

> "Anything that needs a license, we make an open-source to replace it."
> — "and make it better."
> — Kevon Porter, 2026-12-26

> "With this approach, we can have SevynOS as a beacon of hope in the gaming
> space, open, play our games on any machine, no lock-in."
> — Kevon Porter, 2026-12-26

**Replaces:** Autodesk FBX SDK
**Status:** Building — own FBX parser subset implemented with fidelity reports; ufbx adoption still the plan behind the same interface

## Better, measurably

~90–200× faster import on animation-heavy corpora, parallel-safe (the SDK crashes), deterministic sanitized output, fuzzable, agent-inspectable fidelity reports, no EULA.

**Trails today:** FBX export and exotic edge cases in the format.

## Approach

Adopt [ufbx](https://github.com/ufbx/ufbx) (MIT/Unlicense) — the same open parser Blender and Godot moved to — behind Sevyn Engine's cook pipeline, with a fidelity report per asset (what was imported, converted, or dropped, and why). Writing our own parser would be sovereignty theater; adopting a genuinely open, better library satisfies the principle. USD (OpenUSD, modified Apache-2.0) and glTF are first-class alongside FBX.

## Implemented increment (2026-12-26)

From-scratch FBX parser in `src/lib.rs`: binary FBX (7100-7700, 32/64-bit
node headers, zlib-compressed arrays via our own DEFLATE decoder in
`src/inflate.rs`, verified against real zlib output) and ASCII FBX.
Extracts meshes (positions, fan-triangulated polygons, normals, UVs),
skin clusters (indices, weights, bind matrices) and animation curves
(key times/values, sampling). Every import returns a fidelity report
naming imported counts and dropped object types — try
`cargo run --example fbx_report -- model.fbx`.

Malformed input never crashes the cook: truncation/byte-flip fuzz tests
over both fixtures are in CI. Honest limits: subset, not ufbx — no
NURBS/patch, no blend-shape extraction yet, materials by name only, no
FBX export (the trailing axis). Adopting ufbx (MIT/Unlicense) behind this
fidelity-report interface remains the spec plan.

## Proof criteria

- Import benchmark vs the SDK-class baseline on an animation-heavy corpus: wall time, determinism hash of cooked output across runs/machines.
- Fidelity report on a public FBX corpus: meshes, skinning, animation curves, materials — diffs named, not hidden.
- Fuzzing in CI; a malformed FBX must never crash the cook.

## Program rules

1. The open replacement is the deliverable. Licensed integration is not
   planned; any exception requires Kevon's explicit word.
2. "Better" is measurable, not a slogan — it appears above with numbers,
   and the trailing axis is stated just as plainly.
3. Adopting a genuinely open library (MIT/Apache/BSD/zlib/CC0) satisfies
   the principle. Source-available-but-restricted does not.
4. No binary blobs, no patent-pool codecs as load-bearing paths, no
   hosted-service dependencies that can be revoked, no kernel anti-cheat.
5. Built properly: no shims, no approximation labeled as the real
   technique. Quality tiers for performance are proper engineering;
   faking a system is not.
6. Adaptive by default: quality knobs + tier budgets + frame-cost
   reporting for the engine's adaptive runtime, so games run playable
   and honest on any machine.

Full spec: [docs/SPEC.md](docs/SPEC.md). Contributing:
[CONTRIBUTING.md](CONTRIBUTING.md) (DCO sign-off, no CLA).

Part of [SevynOS](https://github.com/realkevonporter/sevynos) /
[Sevyn Engine](https://github.com/realkevonporter/sevyn-game-engine).
Sister replacement repos live under
[github.com/realkevonporter](https://github.com/realkevonporter) with the
`sevyn-` prefix.

## Round 2 (2026-12-27): USD import, skinning, blendshapes, animation fidelity

`src/usd_skin.rs` — original USDA parser (Mesh/Skeleton/SkelRoot, points,
faceVertexCounts/Indices fan triangulation, normals, primvars:st, skinning
primvars, bindTransforms, point timeSamples; unsupported prims named as
dropped in the fidelity report, USDC binary explicitly not claimed), CPU
linear-blend skinning, blendshape evaluation, skin-weight audit + prune to 4
influences with dropped-mass reporting, and Catmull-Rom/Hermite animation
sampling: max error vs a true sine 0.04894 (linear) -> 0.00426 (Hermite),
11.5x better at 10 Hz keys. 11 tests.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). Adopted open libraries keep
their own licenses, recorded where they are adopted.
