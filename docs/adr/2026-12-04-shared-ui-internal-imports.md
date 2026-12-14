# ADR: Shared UI imports inside the package entry

- Status: Accepted
- Date: 2026-12-04
- Amends: [Shared UI imports through the package entry](2026-11-23-shared-ui-entry-imports.md)

## Context

[Shared UI imports through the package entry](2026-11-23-shared-ui-entry-imports.md) decides how consumers import shared UI, and its guard (`tooling/ui_standards.py --shared-imports`) skips imports within `library/ui`. How the modules behind the entry import each other was left unstated. `library/ui/index.ts` re-exports `library/ui/components`, `library/ui/foundations`, the Sites UI (`library/ui/apps/sites/index.ts`) and the web Shop UI (`library/ui/apps/shop/index.ts`), so a module among them that imports `@dcl/one-ui` imports the entry from inside itself, a circular import. One already does: `library/ui/apps/sites/help/HelpChatBanner.tsx`.

## Decision

A module the entry reaches imports other library modules by relative path, never from `@dcl/one-ui`. A type-only import (`import type`) is erased at compile time, creates no cycle and may name the entry, as `library/ui/apps/shop/ui/ShopNameCard.tsx` does under the in-world Shop's import boundary test. The Explorer HUD (`library/ui/apps/hud`) and the in-world Shop modules the entry does not reach are built by their hosts and import shared components from `@dcl/one-ui` like any other consumer ([HUD entry ADR](2026-11-24-explorer-hud-shared-entry.md)). The web My Store UI (`library/ui/apps/shop/store`, imported by Sites as `@dcl/one-ui/apps/shop/store`) is library code outside the entry and also imports by relative path.

## Consequences

- `docs/ui-standards.md` states the rule in "Files and imports" and its review checklist.
- No guard enforces it yet. [Issue #3522](https://github.com/decentraland/dcl-one/issues/3522) moves `HelpChatBanner.tsx` to relative imports and adds a `tooling/ui_standards.py` check computed from the entry's import graph. A guard extended into `library/ui` must allow `@dcl/one-ui/foundations` and the `library/ui/test/consumer` contract files, which import the package as a consumer does.
