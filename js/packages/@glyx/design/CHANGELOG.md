# Changelog

## [Unreleased]

## [0.2.3] - 2026-12-26

- No changes in this package; released alongside Glyx 0.2.3.

## [0.2.2] - 2026-12-04

- No changes in this package; released alongside Glyx 0.2.2.

## [0.2.1] - 2026-12-04

### Fixed
- Declares `@glyx-dev/icons` as a dependency: the package imports it, but npm would not have installed it for you.

### Added
- **Written in TypeScript** (`src/*.tsx`), with its declarations shipped in `types/`.
- **Typed props for every component** (`ButtonProps`, `TabsProps`, `ModalProps`, ..., `ToastApi`, `ThemeOverrides`, `ThemeTokens`): required props are required, variants are unions, and a typo is an error. `useToast()` returns a typed `ToastApi`.

### Fixed
- `NumberInput` without a `value` starts at 0 instead of computing with `undefined` (NaN) when a button was pressed.
- `Sheet`'s rounded top corners now draw: `@glyx-dev/react` no longer marks `borderTopLeftRadius`/`borderTopRightRadius` deprecated, and the renderer applies per-corner radii.
- **The declarations now come from the TypeScript source** instead of being kept by hand, which had drifted from the code: `useTheme()` is typed as the design tokens (`colors`, `space`, `radius`, ...) it really returns (it was typed `{ tokens, colorScheme, toggle }`), and `Label` accepts every size (`xs` to `xl`) and `bold`.

## [0.2.0] - 2026-10-05

### Fixed
- `IconButton` never used its `label` prop. It is now the button's `ariaLabel`, so screen readers announce icon-only buttons by name instead of "unnamed button".

## [0.1.0] - 2026-08-07

- Initial public release.
