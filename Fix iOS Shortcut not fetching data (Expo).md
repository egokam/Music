# Fix: iOS Shortcut not fetching data (Expo)

Prepared with Claude · December 26, 2026

## Why this happens

This guide assumes your shortcut is an App Intent that shows up in Apple’s Shortcuts app. The shortcut appearing only proves the Swift declaration compiled. It does not prove that data can come back.

The Swift `perform()` method is what answers Shortcuts. In `expo-app-intents`, `AppIntentDispatcher.shared.dispatch()` is **one-way**: it never returns data from JavaScript. To get data you must either run a background task and wait for it, or fetch in Swift.

## Step 0: give Codex this prompt first

```
Read this whole guide. Before changing code, report:
1. Expo SDK version and expo-app-intents version (or which other library / custom Swift we use)
2. The full Swift intent, especially perform() and its return type
3. Where the data lives (remote API, local storage, or app state) and how auth works
4. The exact error or output when the shortcut runs
Then fix only the failing layer. Do not guess APIs: check the installed package's types and docs. Test on a real iPhone.
```

## Step 1: check the setup

- [ ] You are **not** using Expo Go. `expo-app-intents` does not work in it.
- [ ] The device runs iOS 16.4 or later.
- [ ] The library is installed. It is in alpha, so match the docs to your SDK version. If your SDK or installed version lacks `runBackgroundTask`, upgrade or use Option B.

```bash
npx expo install expo-app-intents expo-task-manager
npx expo-app-intents init --examples counter
```

Skip `init` if it is already set up. `app.json` needs:

```json
{
  "expo": {
    "plugins": ["expo-app-intents"],
    "experiments": { "inlineModules": { "watchedDirectories": ["app-intents"] } }
  }
}
```

## Option A: fetch in JavaScript (try this first)

Create `intent-tasks.ts` in the project root. The task must be defined at top level, never inside a component.

```ts
import * as TaskManager from 'expo-task-manager';

TaskManager.defineTask('fetch-data', async () => {
  const res = await fetch('https://YOUR-API.example.com/data');
  if (!res.ok) return `Server error ${res.status}`;
  return await res.text();
});
```

Import it at startup. With Expo Router, create `index.js`:

```js
import './intent-tasks';
import 'expo-router/entry';
```

Then set `"main": "index.js"` in `package.json`. Without Expo Router, add the first import at the top of your existing entry file.

Create `app-intents/FetchDataIntent.swift`:

```swift
import AppIntents
internal import ExpoAppIntents

struct FetchDataIntent: AppIntent {
  static let title: LocalizedStringResource = "Fetch Data"
  static let openAppWhenRun = false

  func perform() async throws -> some IntentResult & ReturnsValue<String> & ProvidesDialog {
    let result = try await AppIntentDispatcher.shared.runBackgroundTask(name: "fetch-data")
    guard case .string(let text) = result else {
      return .result(value: "", dialog: "No data returned.")
    }
    return .result(value: text, dialog: "Data fetched.")
  }
}
```

`ReturnsValue<String>` is what lets the next action in Shortcuts use the data. The task has 30 seconds by default.

In `app-intents/AppShortcuts.swift`, add this inside the existing `appShortcuts` body. Keep only one `AppShortcutsProvider` in the app.

```swift
AppShortcut(
  intent: FetchDataIntent(),
  phrases: ["Fetch data in \(.applicationName)"],
  shortTitle: "Fetch Data",
  systemImageName: "arrow.down.circle"
)
```

## Option B: fetch directly in Swift

Use this if Option A cannot run. It works for a public HTTPS endpoint without the JavaScript runtime. Replace `perform()` with:

```swift
func perform() async throws -> some IntentResult & ReturnsValue<String> & ProvidesDialog {
  let url = URL(string: "https://YOUR-API.example.com/data")!
  let (data, response) = try await URLSession.shared.data(from: url)
  let status = (response as? HTTPURLResponse)?.statusCode ?? 0
  let text = String(data: data, encoding: .utf8) ?? ""
  return .result(value: text, dialog: "HTTP \(status)")
}
```

Add `import Foundation`. If the API needs a login, do not hardcode a secret. Swift also cannot read your JavaScript variables, so token sharing needs its own design.

## Step 2: rebuild and test

```bash
npx expo prebuild -p ios
npx expo run:ios --device
```

1. Keep Metro running and open the app once.
2. In Shortcuts, delete the old action or tile and add **Fetch Data** again.
3. Add a **Show Result** action after it, then run.
4. Once that works, close the app and run again.
5. Test a release build: `npx expo run:ios --device --configuration Release`.

Rebuild after every Swift change. A JavaScript reload is not enough.

## If it still fails

| What you see | Check |
| --- | --- |
| Task not defined | `intent-tasks` is imported by the entry file |
| Timeout | Log at the start and end of the task; check the API’s speed |
| Network error | Use a public HTTPS URL. On a phone, `localhost` means the phone itself |
| 401 or 403 | The token is missing, expired or unreadable in the background |
| Works only with app open | Background startup: entry import, stored auth, no reliance on React state |
| Runs but shows nothing | Return type has `ReturnsValue<String>` and Show Result is added |

## Done when

- [ ] The result appears with the app open
- [ ] It appears with the app closed
- [ ] It works in a release build
- [ ] Offline and server errors show a readable message

Source: [Expo AppIntents documentation](https://docs.expo.dev/versions/v59.0.0/sdk/app-intents/)
