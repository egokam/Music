This is an Expo/React Native mobile application. Prioritize mobile-first patterns, performance, and cross-platform compatibility.

## Expo has changed — do not trust your training data

Expo ships breaking changes every SDK release. APIs you remember are likely renamed, moved, or removed. Before writing any code that touches an Expo, EAS, or React Native API:

1. Read the major version of the `expo` package in `package.json`.
2. Fetch the matching versioned docs: `https://docs.expo.dev/versions/v<major>.0.0/`
3. For anything else, fetch https://docs.expo.dev/llms.txt — an index of all Expo docs with corrections to common LLM misconceptions. Follow its links to the specific page you need; never answer from memory.

## Commands

Use `bunx` instead of `npx` if the project uses bun (`bun.lock` present).

```bash
npx expo install <package>  # ALWAYS use instead of npm/yarn/pnpm/bun add — resolves SDK-compatible versions
npx expo start              # start the dev server
npx expo lint               # lint
npx tsc --noEmit            # typecheck
npx expo-doctor             # diagnose dependency and config issues
npx expo install --fix      # fix incompatible package versions
```

Run lint and typecheck before declaring any task done.

## Navigation & Routing

- Use **Expo Router** for all navigation. Routes live in `src/app/` — every file there is a screen, `_layout.tsx` files define navigators. Keep non-route code (components, hooks, utils) outside `src/app/`.
- Import `Link`, `router`, and `useLocalSearchParams` from `expo-router`.
- Docs: https://docs.expo.dev/router/introduction.md

## Building with EAS

Use EAS to build, sign, and submit the app in the cloud (`eas build`, `eas submit`) and to ship over-the-air updates (`eas update`) — no local Xcode or Android Studio required. Run EAS CLI as `bunx eas-cli <command>` in Bun projects, or `npx eas-cli@latest <command>` otherwise; substitute that for bare `eas` in docs examples.
Docs: https://docs.expo.dev/eas/index.md

## Rules

- **Sheet edge fades**: Build scroll-responsive sheet fades as vertical overlays at the exact top or bottom edge and dimensions requested. Use gradient stops based on the sheet's actual surface color; the transparent stop must retain that RGB value with alpha 0 (for example, `rgba(28,28,30,0)` for `#1C1C1E`). Keep the fade above scrolling content and below fixed controls. Do not use a generic black/white fade or put it beneath the content it should fade.
- If `ios/` and `android/` directories do not exist, they are generated (Continuous Native Generation). Never create or edit them by hand — configure native behavior in `app.json` and config plugins.
- Expo Go only includes its bundled native modules. After adding a library with native code, the app needs a development build: `npx expo run:ios|android` locally, or `eas build --profile development`.
- Prefer recommended Expo modules over third-party libraries, and check your available skills before adding dependencies. Docs: https://docs.expo.dev/versions/latest/index.md



# Project Rules & Constraints

## File Creation Policy
- **ZERO FLUFF / NO RANDOM FILES**: You are strictly prohibited from creating arbitrary Markdown (`.md`) files, summary notes, logs, or helper scripts unless explicitly requested by the user.
- **DIRECT CODE MODIFICATION**: All changes must be implemented directly in the existing source files (e.g., `App.tsx`, core components). 
- **NO GHOST FOLDERS**: Do not generate auxiliary folders or temporary documentation structures. Maintain a clean, minimal workspace containing only standard Expo/React Native files.

# IPA workflow routing

- When the user asks to build an IPA for development or testing, run the `iosDev.yml` GitHub Actions workflow only.
- Use the `BuildRelease.yml` workflow only when the user explicitly asks to build and release or publish the app.
- The development workflow must not create or publish a GitHub Release.
