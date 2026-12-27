# Sevyn FBX Import — Specification

**Replaces:** Autodesk FBX SDK
**Status:** Adopted (ufbx) — Sevyn Engine integration planned
**Size:** S
**Sequence:** With Sevyn Engine asset pipeline / editor work.

## Principle

> "Anything that needs a license, we make an open-source to replace it."
> — "and make it better." — Kevon Porter, 2026-12-26

The open replacement is the deliverable, never the licensed integration.
"Better" means measurably better on named axes in the proof criteria,
with the trailing axis stated honestly and a plan to close it.

## Better axis

~90–200× faster import on animation-heavy corpora, parallel-safe (the SDK crashes), deterministic sanitized output, fuzzable, agent-inspectable fidelity reports, no EULA.

## Trailing axis

FBX export and exotic edge cases in the format.

## Approach

Adopt [ufbx](https://github.com/ufbx/ufbx) (MIT/Unlicense) — the same open parser Blender and Godot moved to — behind Sevyn Engine's cook pipeline, with a fidelity report per asset (what was imported, converted, or dropped, and why). Writing our own parser would be sovereignty theater; adopting a genuinely open, better library satisfies the principle. USD (OpenUSD, modified Apache-2.0) and glTF are first-class alongside FBX.

## Proof criteria

- Import benchmark vs the SDK-class baseline on an animation-heavy corpus: wall time, determinism hash of cooked output across runs/machines.
- Fidelity report on a public FBX corpus: meshes, skinning, animation curves, materials — diffs named, not hidden.
- Fuzzing in CI; a malformed FBX must never crash the cook.

## Refused shortcuts

- No licensed SDK, binary blob, or hosted service as a load-bearing path.
- No approximation labeled as the real technique; honest partials are
  labeled with their limits.
- No silent quality degradation: adaptive tiers are declared, measured,
  and published.
- No copied licensed code, assets, models, weights, or text. Original
  work and genuinely open libraries only, with provenance recorded.

## Relation to Sevyn Engine / SevynOS

This replacement serves the Sevyn Engine AAA roadmap (God of War /
GTA-class capability) and the adaptive-runtime commitment: same game
package, any machine, no lock-in, resolution and quality decided
automatically from measured device capability. A system is not done
until it exposes quality knobs to the adaptive layer and holds its tier
budgets on more than the reference machine.
