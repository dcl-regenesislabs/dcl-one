# UI standards

Normative standards for web UI code in this repository. Each section records a
decision that has been made; areas without a decision say so instead of
guessing. The first standard defined here is styling.

## Contents

- [Relation to the contributor guides](#relation-to-the-contributor-guides)
- [Styling: CSS Modules](#styling-css-modules)
  - [Scope](#scope)
  - [Files and imports](#files-and-imports)
  - [Design tokens](#design-tokens)
  - [Global CSS boundary](#global-css-boundary)
  - [Rendering in every host](#rendering-in-every-host)
  - [Variants and state](#variants-and-state)
  - [Runtime values](#runtime-values)
  - [Composition](#composition)
  - [Responsive, themes and portals](#responsive-themes-and-portals)
  - [Accessibility](#accessibility)
  - [Migrating existing styles](#migrating-existing-styles)
  - [Verification](#verification)
  - [Review checklist](#review-checklist)
- [App-specific UI](#app-specific-ui)
- [Shared UI: `library/ui`](#shared-ui-libraryui)
  - [Structure](#structure)
  - [Foundations](#foundations)
  - [Explorer HUD transition](#explorer-hud-transition)
  - [Integration](#integration)

## Relation to the contributor guides

The current contributor guides reflect the standards in production. This document defines the new standards for One. State, data fetching and structure are in [web app architecture standards](web-app-standards.md), and tests in [frontend testing standards](frontend-testing.md).

## Styling: CSS Modules

**Decision:** component styles are written as CSS Modules.

### Scope

- Applies to every current and future web app under `apps/` and to
  `rendering/bevy-explorer/source/react-web`. The Explorer HUD keeps its own
  design primitives and tokens, which both of its hosts (`react-web` and the
  Sites adaptation `apps/bevy-explorer/src/play`) import from `library/ui/apps/hud`;
  see [Explorer HUD transition](#explorer-hud-transition).
- Required for all new component styles and for existing styles when they are
  migrated. Existing global stylesheets do not have to be migrated all at once.

### Files and imports

- Colocate the module with its component: `Component.tsx` next to
  `Component.module.css`.
- Import the class map and apply classes from it:
  `import styles from './Component.module.css'`, then
  `className={styles.root}`.
- Write ordinary CSS. No preprocessor or CSS-in-JS syntax.
- Do not introduce Emotion, styled-components, MUI `styled`, or another
  CSS-in-JS layer for new styling.
- The modules the `@dcl/one-ui` entry (`library/ui/index.ts`) reaches import other library modules by relative path, never from `@dcl/one-ui`: the entry re-exports them, so such an import would load the entry from inside itself, a circular import. A type-only import (`import type`) is erased at compile time and may name the entry. The modules it reaches include `library/ui/components`, `library/ui/foundations`, the Sites UI that `library/ui/apps/sites/index.ts` re-exports and the web Shop UI that `library/ui/apps/shop/index.ts` exports. The Explorer HUD (`library/ui/apps/hud`) and the in-world Shop modules the entry does not reach (`InWorldShop.tsx`, `ShopItems.tsx` and the `library/ui/apps/shop/ui` files only they import) are built by their hosts and import shared components from `@dcl/one-ui` like any consumer ([ADR](adr/2026-12-04-shared-ui-internal-imports.md)). The web My Store UI (`library/ui/apps/shop/store`, imported by Sites as `@dcl/one-ui/apps/shop/store`) is library code outside the entry and also imports by relative path.

Start a shared component from the reusable template at
`library/ui/templates/component/`. Copy and rename the files into the new
component's directory under `library/ui/components/`:

```text
Component.tsx          React component and its props and types
Component.module.css   component styles
Component.test.tsx     behavior and accessibility tests
Component.figma.ts     Figma-to-component mapping for the tooling
```

Define component-owned props and types in the component file by default. Use a
separate types file for a substantial contract shared across components.
Export the component and its public prop types from `library/ui/index.ts`.
The mapping is used by the Figma tooling and is not imported by browser code.
The template is not a production component. Replace the Figma mapping
placeholder with a mapping in the contract the tooling reads
(`library/ui/figma/src/contract/mapping-file.ts`, described in
`library/ui/figma/MAINTENANCE.md`): header comments `url`, `source`,
`component` and `contract=1`, then the component's Figma properties.
`components/NavBar/NavBar.figma.ts` is a working example. The sample test is a
smoke test; React Testing Library, jest-dom matchers and CSS Module handling
are already configured in `library/ui` (`vitest.config.ts`, `test/setup.ts`),
so add the component-specific interaction and accessibility tests before use.

### Design tokens

Use shared design tokens through CSS custom properties, for example
`color: var(--text)`. Use semantic tokens appropriate to the component's
context and theme rather than hardcoding values or copying them from another
surface. CSS Modules scope class names, not custom properties: ensure the
required token scope is available wherever the component renders, including
portals. A custom property the host does not define makes the declaration invalid at computed-value time unless `var()` gives a fallback, and the property then takes its inherited or initial value, not a lower-priority rule's.

### Global CSS boundary

Shared foundations and components belong in `library/ui`; a surface keeps
its existing ones until they are migrated there (see
[Shared UI](#shared-ui-libraryui)). Global stylesheets
contain only token definitions, font faces, resets, and application-wide base
and accessibility rules. Each app keeps its own global entry point and loads
the shared foundations it needs.

When migrating a shared style or component to `library/ui`, update its
consumers and remove the replaced implementation from the old location.

Component selectors belong in modules. Avoid:

- routine `:global(...)` selectors;
- ancestor overrides such as `.page .button { ... }`;
- selectors that reach into another component's internals, including a
  shared component from `library/ui` styled from an app.

When a legacy global class has to keep working, keep it deliberately, write
down which consumer depends on it, and verify that consumer after the change.

### Rendering in every host

A shared component renders in each host that consumes it, and the hosts differ by component: Sites, the web Shop, the Explorer HUD (in `react-web` and in the `/play` host) and the gallery. [`docs/ui-components.md`](ui-components.md) lists each component's consumers. Each host loads its own reset, layers and tokens, so a component that looks right on the page under test can still break in another host:

- **Cascade layers.** Shared CSS declares `@layer dcl.reset, dcl.foundations, dcl.components;`. For normal declarations, a rule outside any layer beats all three, so an unintended unlayered rule in a host's stylesheet, such as a reset or a page class, overrides the component there; `!important` declarations reverse that order. Move the rule into the right layer instead of raising the component's specificity.
- **SVG ids.** `url(#id)` references in `fill`, `clip-path` and `mask` resolve to the first element with that id in the document. With a fixed id, a second copy of the component, hidden ones included, can use the wrong definition or draw nothing. Make ids unique per instance with `useId()`, as `DclLogo` does.
- **SVG size in flex.** An inline SVG sized only with `width` and `height` attributes can shrink to nothing in a flex container. Set its CSS `width` and `height`, and `flex-shrink: 0` where it must keep its size.
- **Narrow widths.** The gallery build check (`library/ui/gallery/scripts/check-build.mjs`) opens the runtime component pages and the HUD Showcase at 1280px and 375px, and each foundations page once. It fails when a page overflows the viewport by more than 1px, a picture paints more than 1px outside its slot (4px for an absolutely or fixed positioned picture), or two lines of in-flow text overlap by more than 20% of the smaller one. It does not measure other paint outside a box, such as a focus ring or a shadow (see [Verification](#verification)).

### Variants and state

Control component variants and states through props and component CSS, not
global overrides. Disabled controls must actually be disabled, and existing
states such as focus and hover must be preserved.

Sites and Shop consumers can forward a CSS Module class for placement and dimensions. Use a shared control's props for its appearance, hover, pressed and keyboard-focus states. The changed-files check compares direct `className={styles.name}` bindings on Button, ButtonDownload, ButtonSplit and JumpInCTA with their relative CSS Module imports. It checks new paint declarations, including overrides of the colour tokens and of the custom properties the controls paint from, on the class, its state classes and pseudo-classes and its before/after decorations; border width and radius, background size and position and outline offset count as dimensions. Rewriting paint the class already had in the same state (longhands, tokens, a `:not()` guard such as `:hover:not([data-disabled])`) or moving the binding, or a stylesheet git pairs as a rename, is not new paint; a class moved into another stylesheet is reported again. Paint is credited by property family, so a shorthand split into longhands passes; as a trade-off, existing paint in one longhand also admits new paint in a sibling of the same family (`background-image` admits `background-color`), which review catches. The in-world Shop follows the Explorer HUD kit and is outside this check. Review composed or dynamic classes, indirect selectors and other controls manually.

### Runtime values

Inline styles are allowed for values that are only known at runtime, such as
progress, position or a computed size. Pass them as a narrowly scoped custom
property and let the module consume it; fixed appearance stays in the module.

```tsx
import type { CSSProperties } from "react";

<div
  className={styles.track}
  style={{ "--progress": `${pct}%` } as CSSProperties}
/>;
```

Shared components expose runtime geometry through typed props mapped to custom
properties, while their appearance stays in the module. Do not use runtime
values to pass arbitrary colours or palette values from props.

### Composition

- Build components from custom browser primitives (native elements, ARIA attributes and DOM events). Do not introduce Base UI or another component kit, headless or styled, as the base of a component.
- Look in the shared library before building or importing a component: `@dcl/one-ui` exports the shared components, and [`docs/ui-components.md`](ui-components.md) lists them with their consumers. Use the shared component when one covers the need; when it needs another look, add or extend a variant on it.
- When no shared component covers a need that more than one surface has:
  - if the component is in the Figma library, build it in `library/ui/components` from the template and export it from `library/ui/index.ts`;
  - if it is not in the Figma library, ask design for it with an issue in this repository before building it: search the open issues first and add to the one that already asks for it, or open one and list it in [the shared UI backlog](https://github.com/decentraland/dcl-one/issues/644). A change that cannot wait says in its PR which component is missing and links the issue.
- A component one app uses is [app-specific UI](#app-specific-ui), which says where it lives; it needs no request.
- Do not add a component file to the kit that may only shrink, `library/ui/apps/sites/shared` (the `--kit-ceiling` kit). In the paths that follow the library-first rule (below), added code does not import a Creator Hub atom, through an alias or through a relative path into `apps/creator-hub/packages/creator-hub/renderer/src/atoms`; code that already imports one keeps it until that component migrates.
- Which rule a path follows. A file that fits two groups follows the later one:
  - **Library first** (every rule of this section): `apps/sites`, `library/ui/components`, `library/ui/apps/sites`, and the web Shop (`apps/sites/src/features/shop` and `library/ui/apps/shop` outside the in-world Shop's files).
  - **Explorer HUD kit, for now**: `library/ui/apps/hud`, `rendering/bevy-explorer/source/react-web`, its `/play` host `apps/bevy-explorer/src/play`, and the in-world Shop (`library/ui/apps/shop/ui`, `InWorldShop.tsx`, `ShopItems.tsx` and the modules only they and `/play` import). They build from `library/ui/apps/hud/design` and the HUD's tokens, under `rendering/bevy-explorer/source/react-web/AGENTS.md` and its `review.md`. The Explorer's own build and the `/play` host both resolve the `@dcl/one-ui` entry ([ADR](adr/2026-11-24-explorer-hud-shared-entry.md)), and the same HUD code runs in both.
  - **Creator Hub atoms, for now**: Creator Hub and the inspector (`apps/creator-hub`). They run React 18, which the `@dcl/one-ui` entry does not support, and build from the atoms in `apps/creator-hub/packages/creator-hub/renderer/src/atoms` (the renderer imports them as `/@/atoms/…`, the inspector through its `@atoms` alias) and the inspector's own `components/ui`, which keep receiving the components those two need. Their `@dcl/one-ui` imports for the renderer and inspector resolve through an alias that exposes `Tooltip` and `ParcelAtlas`.
  - The [single-source ADR](adr/2026-11-24-library-ui-single-source.md) records what keeps the last two groups on their kits, and each joins the first group in the change that makes the entry importable there. Until then, a component added to one of those kits for a need a shared component already covers says why in its PR.
- Put components shared by multiple apps or the Bevy HUD in `library/ui/components`; the HUD imports them from `@dcl/one-ui`.
- Once `library/ui` is implemented, put components and styles used by one app
  only in `library/ui/apps/<app>/`; until then they stay in the app. See
  [App-specific UI](#app-specific-ui).

### Responsive, themes and portals

- Use the breakpoint definitions in `library/ui` foundations once adopted; retain each surface's breakpoints until then. CSS custom properties cannot be used directly in media conditions.
- Select themes through the shared semantic token mechanism. The supported
  themes and the selection mechanism's details remain to be defined.
- Carry the required theme scope into portal content rendered outside its
  original subtree.
- HUD overlays must account for runtime viewport scaling.

### Accessibility

Components need visible focus, keyboard interaction, labels, sufficient
contrast and reduced-motion support. Do not override reduced-motion rules
from a component module.

A component that cannot meet one of these rules records a named exception
here, with its measurement, reason, scope and the change that removes it.
Each exception covers only its stated scope.

| Exception                    | Measurement                                                                                                                                                                                                                                       | Reason                                                                                                                                           | Scope                                                                                                                                              | Removed by                             |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------- |
| `titlebar-selected-contrast` | Snow (#fcfcfc, Figma `neutrals/snow`) label and icon on #ff7439 (Figma `color/action-secondary`, `--dcl-primary-alt-primary-alt` here; `--dcl-action-secondary` names the same value): 2.62:1 at 16px/600, below 4.5:1 (AA) and 3:1 (large text). | The design system's Explorer selected-state pair from Figma title bar 16959:168 ("explorer (orange when selected)"), chosen by the design owner. | The selected TitleBar section, Explorer variant only. On web pages, the Figma web variant (white when selected, dark label) is the compliant path. | A Figma palette change for that state. |
| `toggleicontextbutton-selected-contrast` | White (#ffffff, Figma `text/on-action`) label and icon on #ff7439 (`--dcl-action-secondary`): 2.69:1 at 16px/600 (14px on `sm`), below 4.5:1 (AA) and 3:1 (large text); 3.38:1 on the hover and pressed #f45708 (`--dcl-action-secondary-hover`), below 4.5:1. | The Explorer selected state of Figma `toggle-icon-text-button` ("explorer (orange when selected)"). Design approved white on the Explorer orange for the whole Explorer on 2026-12-09; the Explorer's contrast is redesigned separately. | The selected ToggleIconTextButton, `product="explorer"` only. The `web` product is the compliant path on web pages. | An Explorer contrast redesign, or a Figma palette change for that state. |
| `chip-selected-contrast` | Snow (#fcfcfc) label on #ff7439 (`--dcl-brand-orange`): 2.62:1 at 16px/600, below 4.5:1 (AA) and 3:1 (large text). | The Explorer HUD's selected filter chip, the same pair as the selected TitleBar section. | The selected Chip, both variants. | A Figma palette change for that state. |
| `countbadge-contrast` | Snow (#fcfcfc) digits on #ff2d55 (`--dcl-brand-ruby`): 3.6:1 at 11px/700 (`sm`, `xs`) and 11.5px/700 (`md`), below 4.5:1 (AA). | The Explorer HUD's count pill, as its navigation and tabs draw it. | CountBadge, every size. | A Figma palette change for the count, or a larger count. |
| `tag-category-ruby-contrast` | Snow (#fcfcfc) capitals on #ff2d55 (`--dcl-brand-ruby`): 3.6:1 at 16px/700, below 4.5:1 (AA). | The Sites blog's article category pill, as the blog drew it before it moved to the shared Tag. | Tag `variant="category"` with `tone="ruby"`: the blog article's and related cards' Announcements and About Decentraland pills. | A palette change for that pill, or black capitals as the `updates` and `orange` tones have. |
| `creditsbutton-gradient-contrast` | White (#ffffff) capitals on the Button Primary gradient: 2.69:1 on its Primary Alt end (#ff7439) and 3.65:1 on its Primary end (#ff2d55) at 13px/700 (`button/sm`), below 4.5:1 (AA). The hover and press face is solid Primary, 3.65:1. | The Figma `button-credits` set draws it this way; design accepted it on 2026-12-09, because it is a single button whose gradient identifies Credits and is used nowhere else. | CreditsButton, every state and viewport. | A Figma palette change for the Credits button. |
| `landcard-buy-contrast` | White (#ffffff) BUY on #ff2d55 (`--dcl-primary-primary`): 3.65:1 at 14px/700, and 3.26:1 on its hover (#ff4a6c, `--dcl-primary-primary-light-1`), below 4.5:1 (AA); pressed, on #d80029, it is 5.31:1. | Figma shop-card `type=land, state=hover` draws the design system's primary button, white on the primary ruby, as the shared Button's primary is; the owner asked for the card as the design draws it (2026-12-09). | ShopLandCard's BUY (`library/ui/apps/shop/ShopPropertyCards.tsx`), the link that draws the primary md look on a LAND on sale. | A palette change for the primary button, or Button rendering through a host's link component, when this BUY becomes the shared Button. |
| `raritytag-contrast` | White (#ffffff) capitals on the solid rarity fills: 2.71:1 on Base (#a09ba8) at 14px/600 and below 4.5:1 (AA) on several other fills; the semi-transparent tags' light label on a 40% fill, for example 3.77:1 for Exotic on Pale Black. | The Figma Tags page draws the rarity tag this way; design accepted the contrast as decorative on 2026-12-08, because the label text itself names the rarity to assistive technology. Design approved the 40% fill for semi-transparent Base with a count on 2026-12-09. | RarityTag, every rarity, appearance and viewport. | A Figma palette change for the tag. |
| `resultsblogentry-text-contrast` | `web` on the Sites dropdown (`--dcl-bg-surface-raised`, #2d2a33): the Cloudy Sky (#716b7c) summary at 14px is 2.75:1, and 2.01:1 on the keyboard-selected row (white-10 over it); the Silver (#a09ba8) title at 16px is 5.2:1, but 3.81:1 on the selected row. `explorer`: the Cloudy Sky summary is 5.0:1 on Snow and 4.31:1 on the Pearl hover. The `web` summary's matched words are Silver at 14px/600: 5.2:1 on the row, 3.81:1 on the selected row. Every value below 4.5:1 (AA) fails for its size; the 5.2:1 and 5.0:1 values pass. Every other match passes. | The Figma `results-blog-entry` set (2026-12-09) dims the words that do not match so the match reads first, as the Shop's search suggestions do. Design approved the measured contrast on 2026-12-09: the dimmed text is secondary information. | ResultsBlogEntry's title and summary text that is not a match, both products, and the `web` summary's matched words on the selected row. | A Figma palette change for the result text. |
| `eventcard-reminder-on-contrast` (pending Design sign-off) | On the Remind Me purple surface (#b02eeb), the measured white-60 host text is 2.55:1 and white on the white-10 time tag is 4.15:1, below the 4.5:1 threshold for normal text. Plain white measures 4.73:1 on the flat base. | Retain the Figma reminder-on palette as requested by the feature owner on 2026-12-03. Design sign-off is pending. | Non-live Events cards with a reminder on in Sites Upcoming and All Events (the day columns and the phone day list, whose small cards opt in with `reminderSurface`), including the time tag and reminder control. A community's Upcoming Events keeps the plain small card. | A contrast-compliant palette for this Figma state. |
| `wearablecard-action-pointer` | WearableCard's EQUIP or UNEQUIP action is a `role="button"` span inside the card's `<button>`: it shows on hover only and takes no focus, and Enter and Space press the card, which selects the item. The Explorer HUD's Backpack has no other keyboard path to equip. | The Backpack tile as the Explorer HUD drew it before it moved to the shared library, kept by that move. | WearableCard's action, on every tile but a `pick` one: the Backpack's wearables and emotes. | A keyboard path to equip, [tracked in #2263](https://github.com/decentraland/dcl-one/issues/2263#issuecomment-7203687377). |
| `equippeditemcard-hover-link` | Without `pinShop`, EquippedItemCard's link to the sale is `visibility: hidden` until the card is hovered, so a keyboard or touch user cannot reach it. | The passport tile as the Explorer HUD drew it before it moved to the shared library, kept by that move; a link hidden only by opacity would take a keyboard user's focus to something they cannot see. | EquippedItemCard with `shopUrl` and without `pinShop`: the Explore panel's Shop page (the passport now draws its items with ShopCard). | Showing the link on focus within the card too, [tracked in #2263](https://github.com/decentraland/dcl-one/issues/2263#issuecomment-7203687377). |
| `searchbar-semitransparent-focus` | The semi-transparent SearchBar draws a focused field exactly as a filled one: the 1.5px Snow (#fcfcfc) stroke, with no ring or outline (`test/searchbar-sizes.build.test.ts` measures it). An empty field shows the keyboard's focus by that stroke over its idle white-40 one; a filled field shows no change when it takes the focus, so only the caret marks it. | Figma's `searchbar-semi-transparent` draws its focused and filled states the same; design confirmed on 2026-12-08 that focus only means that typing goes there. | SearchBar `appearance="semiTransparent"`: Sites Places, the web Shop's search and its NAMEs resale search. Its clear button keeps its own focus ring. | A Figma focused state for the field. |

### Migrating existing styles

A migration covers one bounded component and its consumers, and is scheduled
on purpose. Before changing anything, inventory:

- every reference to the component's global classes, including other
  stylesheets and tests;
- specificity and import order the current look depends on;
- theme scopes and portal contexts the component renders in.

Keep the public props and any legacy class hook until its callers are
migrated. Renaming `component.css` to `component.module.css` is not a
migration. Do not rewrite unrelated components or tokens in the same change.

### Verification

- Run the affected interaction tests and verify each consuming surface.
- Check each applicable theme and representative width in a browser, including
  portals and server-rendered layouts where applicable.
- Compare visual behavior before and after a change; unit tests alone do not
  prove visual parity.
- For a change to shared CSS or a shared component, look at it in each consuming host and at a narrow width. The gallery's layout check does not measure paint outside the component's box (focus rings, shadows); where no targeted test covers it, check it in the browser.
- `make check` and CI run `tooling/ui_standards.py` on changed files. It flags
  new CSS-in-JS imports (including an Emotion `@jsxImportSource` pragma), and a
  new plain `.css` file with the same name as a component next to it. An app's
  entry stylesheet (`App.css`, `index.css` or `main.css` directly in its
  `src/`) and moved existing stylesheets are not flagged. It skips the scene
  SDK toolchain's
  `apps/dcl-scene-cli/scripts/`, `src/templates/` and `testdata/`. It is a
  best-effort check: a pass does not prove the change follows this standard.
- `make check` and CI also run `tooling/ui_standards.py --token-floor`. For
  each stylesheet of the surfaces that use the shared foundations (the
  `FLOOR_PATHS` of the script) it fails when the `var(--dcl-` uses drop
  below, or the uses of a legacy property from `library/ui/apps/sites/primitives.css` rise
  above, the counts in `tooling/ui-token-floor.json`, and when that file
  records a stylesheet that is not there. After a deliberate change (a moved
  or removed stylesheet, a count that must change), run
  `python3 tooling/ui_standards.py --write-token-floor` and commit the file
  with the change.
- `make check` and CI also run `tooling/ui_standards.py --shared-imports`. It
  fails when a script under `apps/`, `library/` (outside `library/ui`) or
  `tooling/` names a `@dcl/one-ui/<path>` module other than a stylesheet. It
  accepts subpaths for the in-world Shop and HUD modules that resolve host-specific aliases. Web Shop views use the public `@dcl/one-ui` entry.
- `make check` and CI also run `tooling/ui_standards.py --kit-ceiling`. For each app-owned component kit whose consumers can already import `library/ui/components` (the `KIT_PATHS` of the script: `library/ui/apps/sites/shared`) it fails when the number of tracked component files is above the count in `tooling/ui-kit-ceiling.json` or above the kit's count at the base revision, and when that file records a higher ceiling than the base revision's. A kit at or below both counts passes, including one below its recorded ceiling, so two changes that lower the same ceiling cannot fail the default branch together. It counts files, so a pass does not prove that no component was added in place of a removed one; the [review checklist](#review-checklist) covers that. A kit may only shrink ([ADR](adr/2026-11-24-library-ui-single-source.md)); after removing a component from one, run `python3 tooling/ui_standards.py --write-kit-ceiling` and commit the file with the change. The writer refuses a count above the recorded or the base ceiling.
- `make check` and CI also run `tooling/ui_standards.py --control-ceiling`, the same check for raw controls in app code that builds its controls from `@dcl/one-ui` (the `CONTROL_PATHS` of the script: `apps/sites/src/features/shop`). It counts each `<button>`, `<input>`, `<select>` and `<textarea>` element and each hand-built widget role (`button`, `textbox`, `dialog`, `alertdialog`, `tab`, `tablist`, `tabpanel`, `switch`, `listbox`, `option`, `tooltip`, `searchbox`, `checkbox`, `radio`, `radiogroup`, `menu`, `menuitem`, `menuitemcheckbox`, `menuitemradio`, `slider`, `combobox`) in the tracked component files, tests and browser fixtures aside, and fails when a path's total is above `tooling/ui-control-ceiling.json` or above its total at the base revision, naming the files that gained raw controls, and when that file records a higher ceiling than the base revision's, even if the current total fits under it. Live regions and landmarks (`status`, `alert`, `group`, `region`) are not counted. Moving a control from one file to another passes, so a pass does not prove that a new component is built from the library; the [review checklist](#review-checklist) covers that. It reads source text with comments removed: a string literal that spells a tag counts. A comment opens only at a line's start or after whitespace, a bracket, `;`, `,` or `=`, so a `//` or `/*` inside a regex literal after other characters (`/^https:\/\//`) or a URL in JSX text is read as code, and a single quote right after a word (an apostrophe in JSX text) opens no string. The count is a measure, not a parser. A comment right after any other character, whether code, an operator or a keyword (`x// …`, `ok &&// …`, `return/* … */`), is read as code and its controls count. A `/*` right after a bracket inside a regex literal (`/[/*]/`) opens a comment that can hide a later real control. A quote in JSX text that closes on the same line can be misread. An unmatched backtick in a regex literal or JSX text opens a template literal that can run on past later lines, so the controls after it may not be counted. After replacing raw controls with library components, run `python3 tooling/ui_standards.py --write-control-ceiling` and commit the file with the change; the base comparison already keeps a lowered total from growing back. The writer refuses a total above the recorded or the base ceiling.
- Report checks that could not run or failed. Documentation-only changes need
  link, structure and content checks, not an application build.

### Review checklist

A review of a change to web UI, by a person or an agent, checks each point and reports a miss as a finding. The points apply to the library-first paths that [Composition](#composition) lists. On the other paths only the first point's ban on new kit files applies, and a review of the Explorer HUD's paths follows `rendering/bevy-explorer/source/react-web/review.md` instead.

- No new component file under `library/ui/apps/sites/shared` (the `--kit-ceiling` kit), and no new import of a Creator Hub atom in added code, through an alias (`/@/atoms/…`, `@atoms/…`) or through a relative path into that folder. A test, or a file that only moved, is not a new component.
- No new component that duplicates one `@dcl/one-ui` exports. Compare the added components with [`docs/ui-components.md`](ui-components.md).
- Under `apps/sites/src/features/shop` (the `--control-ceiling` path), added code builds its buttons, fields, dialogs, tabs and the other controls from `@dcl/one-ui`, not from raw elements or hand-built widget roles, including in place of a raw control it removes elsewhere.
- A new shared component lives in `library/ui/components`, is exported from `library/ui/index.ts`, and has tests, a gallery page and a row in `docs/ui-components.md`.
- Shared components are imported from `@dcl/one-ui`. Consumers may also import public stylesheets, host-specific in-world Shop and HUD modules, and the file/specifier pairs in `SHARED_IMPORT_KEPT` in `tooling/ui_standards.py`. The Shop web preview entry has five allowed importers: ItemPreview, AvatarStage, LivePromo, the NAMEs hero's live avatar (NamesLiveAvatar) and the AvatarStage test. No consumer, including the HUD, may import its internal modules or stylesheets. The guard excludes imports within `library/ui`.
- A module the `@dcl/one-ui` entry reaches imports other library modules by relative path, never from `@dcl/one-ui`, except a type-only import ([Files and imports](#files-and-imports)); no guard checks this yet.
- A component more than one surface needs, missing from both the shared library and the Figma library, has a linked issue that asks design for it. App-specific UI in `library/ui/apps/<app>/` needs none.
- Colours, spacing, radii and type sizes come from `--dcl-*` tokens where one has the value.
- A change to shared CSS or a shared component ([Rendering in every host](#rendering-in-every-host)) adds no unlayered host rule that overrides a shared component unintentionally, no fixed SVG id, no inline SVG that is a flex item and must keep its size without CSS `width`, `height` and `flex-shrink: 0`, and no token missing from a consuming host without a `var()` fallback. The PR shows the component in each consuming host it changes.

## App-specific UI

The Shop web adapters load avatar preview UI through the public `@dcl/one-ui/apps/shop/preview` entry. Its iframe, renderer protocol and styles are outside the root entry used by the HUD. See the [Shop web preview entry decision](adr/2026-11-26-shop-web-preview-entry.md).

App-specific UI is used by one app only: its layouts, app chrome and feature
components, with their styles. It lives in `library/ui/apps/<app>/`, apart from
the shared foundations and components. The app itself, under `apps/<app>`,
keeps its pages, routes and data wiring and imports its UI from there. Until
`library/ui` is implemented, app-specific UI stays where it is in the app.

Sites composes its views in route modules or in `apps/sites/src/pages/<domain>/` when a screen needs app-level wiring. Its visual components and styles belong in `library/ui/apps/sites/<domain>/`. See [Sites page components](adr/2026-11-20-sites-pages.md).

Sites also compiles the `/play` web host through the `@play/*` alias
(`apps/sites/tsconfig.json`, resolving to `apps/bevy-explorer/src/play`). Verify the
actual importing surfaces of a component before assuming it has more than one
consumer, and verify a change to it in every app that imports it.

- Follow the same CSS Modules, accessibility, migration and verification rules
  as shared UI.
- Compose it from shared components and foundations: those in `library/ui`
  once the app has adopted it, the app's existing ones until then. Do not
  restyle a shared component's internals from the app; when the app needs a
  different look, add or extend a variant on the shared component.
- Use shared tokens rather than hardcoded values or values copied from another
  app.
- Each app keeps its own global entry point for its resets and base rules.
- When a second app or the Bevy HUD needs the same component or foundation,
  move it from `library/ui/apps/<app>/` (or from the app) to the shared `components/` or `foundations/`, update its
  consumers and remove the old copy.

## Shared UI: `library/ui`

The shared foundations are implemented in `library/ui/foundations`, with bundled fonts and typed browser exports. Shared components live in `library/ui/components`, written from the component template above, and are exported from `library/ui/index.ts`. A surface keeps its existing tokens and components until its migration to the shared ones has been reviewed. The decision is recorded in the [shared UI library ADR](adr/2026-10-30-shared-ui-library.md).

`library/ui` is the home of the shared UI foundation:

- design foundations and tokens shared across surfaces;
- React components used by more than one app, or by an app and the Bevy HUD
  (for example Button);
- React hooks shared across surfaces, such as `useMediaQuery`;
- the Figma MCP integration.

The Figma MCP integration is Node-only tooling and is never imported by browser
code; the shared runtime contains foundations, components and hooks, with React as a peer
dependency. "Bevy HUD" here means the Explorer's React DOM HUD: its source in
`rendering/bevy-explorer/source/react-web` and its Sites adaptation in
`apps/bevy-explorer/src/play` (see [Explorer HUD transition](#explorer-hud-transition)).
Sharing components with it does not extend to Rust Bevy widgets or SDK scene
UI.

Use the public `@dcl/one-ui/foundations` entry for foundation-only consumers. The root `@dcl/one-ui` entry exports public foundations, components and hooks, and the Explorer HUD imports shared components from it ([ADR](adr/2026-11-24-explorer-hud-shared-entry.md)): everything the entry reaches is part of the HUD's compiled source and build fingerprint. Shared foundation CSS continues to use the existing CSS subpaths. Import shared UI from `@dcl/one-ui`, for example `import { Button, NavBar } from "@dcl/one-ui"`. Stylesheets (`foundations.css`, `text-styles.module.css` and the token sheets) keep their paths. Only the Inspector’s [Tooltip module](../apps/creator-hub/packages/inspector/src/components/ui/Tooltip.ts) imports Tooltip from its component subpath. Its browser bundle and declaration project compile the component in isolation. The Creator Hub renderer resolves the public root to its [React 18 entry](../library/ui/apps/creatorHub.ts) in Vite and TypeScript. It exposes Tooltip and the parcel atlas used by WorldAtlas.

The Explorer HUD records its computed shared-library import closure in `rendering/bevy-explorer/source/react-web/shared-inputs.json`. The owned root inventory contains every tracked file under `rendering/bevy-explorer/source/react-web/src` plus `app.html` and `index.html`. Any edit, addition, deletion or rename of those roots, including comment-only edits, requires regenerating this manifest before CI planning or strict artifact acceptance. Other owned files, including bridge-scene and web-engine sources, become controls only when the actual compiler or Vite graph reaches them; changes to those recorded controls, shared imports or resolver configuration also require regeneration. Unreached owned files remain covered by the separate Explorer source fingerprint. From the repository root, run `pnpm --dir rendering/bevy-explorer/source/react-web run gen:shared-inputs` with locked dependencies and canonical Rust-generated bindings available. Local Vite/Vitest configuration still supports ordinary owned-source edits, and native staleness still invokes the existing rebuild without updating the manifest. `pnpm run check:shared-inputs` recomputes the compiler, web/native bundle and CSS-processor graphs in CI. The manifest binds all tracked HUD roots and resolver/font identity controls separately from the actually reached UI, Shop and Catalyst API source files. Selection and artifact checks validate each revision's own hashes, reject stale head metadata and conservatively rebuild when a historical revision has no contract. Vite, native stale checks and the pure Nix fileset read the same checked graph. The engine-generated bindings (`library/explorer-core/engine/generated`) are not in it: the engine build produces them and the Sites import compares the tracked copy with its own.

The manifest also witnesses the immediate names and kinds in the finite ancestor directories of actually reached shared files. Adding, removing or renaming a candidate can change import resolution and requires regeneration even when no recorded body changed; editing an unconsumed existing body does not. Git readers compare exact tracked and physical namespaces. Nix checks the original source before filtering; filtered archives allow only an expected namespace subset while requiring every selected file/control and refusing new names. Installed and named private output directories are separate; similarly prefixed regular files remain witnessed. Unsupported historical contracts rebuild conservatively; current heads require a contract produced by the canonical command.

### Structure

```text
library/ui/
  hooks/                shared React hooks including useMediaQuery
  foundations/
    colors/             primitive and semantic colors; gradients
    typography/         font families, sizes and text styles
    layout/             responsive layout values
    spacing/            spacing and corner-radius scales
    icons/              shared icon assets and exports
  components/
    Button/
      Button.tsx
      Button.module.css
      Button.test.tsx
      Button.figma.ts   Figma mapping, read by the tooling only
    AppChrome/          web chrome contexts and host adapters, imported by path
  apps/
    <app>/              app-specific UI: components and styles used by one app
  index.ts              public foundation, component and hook exports
  figma/                Node-only Figma MCP server and CLI, config, verified cache
```

- **Foundations:** expose shared tokens as CSS custom properties and typed
  values. Each app loads shared tokens through its global entry point.
- **Components:** use React and colocated CSS Modules, export public components
  from `index.ts`, and declare React and React DOM as peer dependencies. Each
  consumer bundles the shared source it imports.
- **Hooks:** keep framework-level React hooks that more than one surface uses, such as `useMediaQuery`, in `hooks/` and export them from `index.ts`.
- **App-specific UI:** keep components used by a single app in
  `apps/<app>/`, built from the shared foundations and components; only that
  app imports them. See [App-specific UI](#app-specific-ui).
- **Web chrome contracts:** `components/AppChrome/` contains the shared contexts, router link adapter and structural layout slots. These contracts are imported by path and have no Figma component mapping.
- **Figma tooling:** keep the MCP server and CLI in `figma/` and outside browser
  exports. Component mappings connect Figma nodes to shared components.

### Foundations

`library/ui/foundations` owns the design values and assets shared by the UI.
Components consume these foundations rather than defining their own palette,
typography, spacing, or icon set. Keep the following foundation families in
this shared library:

- **Color:** primitive colors and semantic roles for backgrounds, text, actions,
  borders and feedback. Semantic roles reference primitives instead of
  duplicating their values.
- **Spacing and shape:** spacing and corner-radius scales used by components
  and layouts.
- **Layout:** responsive margins, section spacing and typography sizes for
  desktop, large desktop, tablet and mobile contexts.
- **Typography:** font families, weights, sizes, line heights, letter spacing
  and text styles. Supply the font assets and their licenses with the library.
- **Gradients:** named gradient styles and their stops and directions.
- **Icons:** shared icon assets and their variants, with their size, color and
  accessible-use contracts.

Figma supplies the design source for these foundations. The Figma tooling
captures and validates the source before producing the shared library's
foundation outputs. Preserve semantic aliases, modes and units in that
process; a missing or unsupported value must be reported for review instead of
silently substituting a value from another mode. Generated output is reviewed
before it becomes a shared foundation.

Review theme and surface mappings before replacing existing values. Preserve
runtime state such as HUD viewport scaling in the consumer.

### Explorer HUD transition

The Explorer HUD has two hosts:

- `rendering/bevy-explorer/source/react-web` is the host the Explorer
  workflows build for the CDN and the native CEF app;
- `apps/bevy-explorer/src/play` is the host for Sites, served under `/play`:
  a package of its own with `react-web`'s compiler profile (its `tsconfig.json`)
  and test harness, which Sites compiles
  ([ADR](adr/2026-11-30-play-web-host-in-bevy-explorer.md)).

What both hosts share lives once, in two layers
([ADR](adr/2026-11-10-shared-explorer-hud-ui.md)), both keeping the hosts'
folder layout:

- `library/ui/apps/hud` (`@hud/*`): the HUD UI. Components, styles, assets
  (`design/`, `styles/tokens.css`, `assets/`, `features/`) and the React state
  around the core, the session (`features/session/useEngineSession.ts`)
  included.
- `library/explorer-core` (`@explorer-core/*`): the Explorer page's core, with
  no React. The page-engine protocol and the tracked bindings generated from
  the Explorer's Rust structs (`engine/`, written by
  `rendering/bevy-explorer/source/scripts/gen-ts-bindings.sh`), the drivers'
  contract, sign-in, shell messaging, analytics, server reads and the host
  contract. The UI is built on it, never the other way round
  (`library/explorer-core/boundary.test.ts`).

Each host keeps only what is its own:

- its entry points (`main.tsx`, `/play`'s `mount.tsx`) and page shell (`shell/`,
  apart from the shared signer `shell/sign.ts`);
- its module `host.ts` and the libraries behind it (`lib/baseDomain.ts`,
  `lib/bootMode.ts`, `lib/entryParams.ts`, `lib/launchGate.ts`,
  `lib/publicUrl.ts`, `lib/systemScene.ts`);
- `App.tsx`, which renders the shared `HudApp` (`library/ui/apps/hud/App.tsx`)
  with the host's drivers and Shop page, and `lib/engineLaunch.ts`, the engine's
  launch for the shared `EngineHost`;
- its global stylesheet (`styles/global.css`), which imports the shared tokens
  and page styles (`@hud/styles/tokens.css`, `@hud/styles/page.css`) and gives
  the shared stylesheets the host's public files as CSS variables such as
  `--hud-logo`;
- what only one host has: react-web's benchmark autopilot
  (`engine/autopilot.ts`, `shell/localGuest.ts`) and Shop query client, and
  `/play`'s in-world Shop.

Where the two copies had drifted, the shared copy kept the fix or feature
either host had, for both.

Shared HUD code imports nothing from a host. Where the hosts behave
differently, it imports the behavior from `@hud-host`, which each host maps
to its own module implementing `library/explorer-core/hostContract.ts`
(`react-web/src/host.ts`, `apps/bevy-explorer/src/play/host.ts`). The mapping is a
build-time alias, so code one host leaves out stays out of its bundle.

Both layers keep the conventions of `react-web`, under
`rendering/bevy-explorer/source/react-web/AGENTS.md`: `react-web` type-checks
them, tests included, under its compiler profile, and `library/ui`'s lint and
formatting skip `apps/hud`. Their tests live beside them: `react-web`'s Vitest
runs all of them against its host, the `/play` host's `play-shared` project runs them
again against that host (`apps/bevy-explorer/src/play/host.ts`), and `library/ui`'s `hud` project runs the UI tests that need
no package only the hosts install (all but `apps/hud/test/hosted/`) against a
web host (`apps/hud/test/host.ts`). Tests of a host's own files stay in that host. The Sites root (`apps/sites/src/routes/root.tsx`) loads the shared foundations' colours, spacing and layout, so `/play` and its app document resolve the `--dcl-*` tokens shared components read; it does not load `foundations.css` itself, because the Inter faces are the app's own.

### Integration

Each consumer keeps its own independent build and imports the shared code as
source:

```tsx
import { theme } from "@dcl/one-ui/foundations";
import "@dcl/one-ui/foundations.css";
```

`@dcl/one-ui` exposes the shared source and foundation styles ([ADR](adr/2026-11-09-shared-ui-import-name.md)). Before using these imports, each application configures the package name and CSS subpaths in both its TypeScript paths and bundler aliases, allows access to shared sources and deduplicates React and React DOM. Assets must work in every supported target, including native CEF.

Build inputs, dependency resolution, HUD provenance and CI selection must
include the shared sources so that changes invalidate the affected artifacts.

`rendering/bevy-explorer/source/react-web` is set up this way:

- `vite.shared.ts` holds the aliases and the React deduplication, and
  `tsconfig.json` maps the same entries;
- `src/main.tsx` loads `@dcl/one-ui/foundations.css` once;
- `vite.shared.ts` also maps `@hud` to `library/ui/apps/hud`, `@explorer-core`
  to `library/explorer-core` and `@hud-host` to `src/host.ts`; the bridge scene
  (`react-web/bridge-scene/tsconfig.json`) maps `@explorer-core/*` too, for the
  wire protocol;
- `shared-inputs.json` records the actual compiler/Vite shared dependency closure, across `library/ui`, `library/shop`, `library/catalyst-api`, `library/explorer-core` and `library/web-core`. `tooling/play-artifact.py` and the CI selector validate its identities, while Vite, native and Nix use the same contract; the HUD imports the public `@dcl/one-ui` entry, so the shared components, the stylesheets they compose and their assets are in that closure.
- Its builds fetch only the Git LFS assets under `library/ui/assets` and `library/ui/apps/sites/assets`, which the entry reaches. The foundations' Inter faces use
  `react-web`'s own `@fontsource-variable/inter`, whose bytes match the digests
  `foundations/typography/font-source.json` pins
  (`src/test/sharedUi.test.tsx` checks them).

The Sites host maps `@hud`, `@explorer-core` and `@hud-host` the same way,
and also `@shop-host`, the in-world Shop's host (`library/ui/apps/shop/hostContract.ts`,
implemented by `apps/bevy-explorer/src/play/shopHost.ts`), with React and TanStack Query
deduplicated and both folders allowed to its dev servers:
`apps/bevy-explorer/src/play/tsconfig.json` and `vitest.config.ts` there for the `/play`
type check and tests, `apps/sites/tsconfig.json` and
`apps/sites/vite.config.ts` for the Sites build, which reaches the host as `@play/*`.
