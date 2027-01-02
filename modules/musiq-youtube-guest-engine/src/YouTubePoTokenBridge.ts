// Browser bootstrap copied from the guest engine's PoToken integration. Keeping this in the
// mobile bundle lets the native Rust token source request proofs from YouTube's own browser runtime.
export const YOUTUBE_PO_TOKEN_BOOTSTRAP = "// Mints YouTube proof-of-origin tokens, inside a real browser engine, and leaves each in a cookie.\n//\n// The YouTube page carries its own minting client, the one its player asks for every token. That\n// client runs Google's BotGuard virtual machine, which attests the browser it is running in, and\n// trades the attestation for an integrity token that every later mint reuses. This script waits\n// for the client and asks it, the way yt-dlp's `wpc` provider does. Only a real engine passes the\n// attestation, which is the whole reason this runs here rather than in the app's own javascript\n// interpreter.\n//\n// The first binding arrives in the query string and every later one through `sonoraPoToken`, which\n// the host calls in the page. Each answer goes back in one cookie behind the binding it answers,\n// because reading cookies is all the host can do with the page.\n(function () {\n  \"use strict\";\n\n  var COOKIE = \"SONORA_POT\";\n  // What the host reads as a failure rather than a token. A token is base64url and never starts\n  // with one of these.\n  var FAILED = \"!\";\n  // What ends the binding in the cookie. The binding is escaped, so it never holds one, and\n  // base64url has none either.\n  var SEPARATOR = \":\";\n  // Where the page keeps its minting client. The names are the player's own obfuscated ones, so\n  // `client` falls back to looking for the client wherever it has moved.\n  var HOLDER = \"havuokmhhs-0\";\n  var SLOT = \"bevasrs\";\n  // How long the client is waited for, first to appear and then to finish attesting.\n  var PATIENCE = 30000;\n  var STEP = 200;\n\n  function answer(binding, value) {\n    document.cookie =\n      COOKIE +\n      \"=\" +\n      encodeURIComponent(binding) +\n      SEPARATOR +\n      value +\n      \"; path=/; max-age=120\";\n  }\n\n  function fail(binding, why) {\n    answer(\n      binding,\n      FAILED +\n        String(why)\n          .slice(0, 180)\n          .replace(/[;,\\s]+/g, \" \"),\n    );\n  }\n\n  function message(error) {\n    return error && error.message ? error.message : error;\n  }\n\n  // The binding, read the moment this script runs. The page rewrites its own url before it\n  // finishes loading and navigates away from it afterwards, so it is read at document start and\n  // kept in the tab's own storage for whatever page comes next.\n  var wanted = (function () {\n    var found = /[?&]binding=([^&]+)/.exec(location.search);\n    var value = found ? decodeURIComponent(found[1]) : null;\n    try {\n      if (value) sessionStorage.setItem(COOKIE, value);\n      else value = sessionStorage.getItem(COOKIE);\n    } catch (error) {\n      // A page that refuses storage still works on its first load.\n    }\n    return value;\n  })();\n\n  // Whether a page before this one already left a token for `binding`. Only a failure is worth\n  // replacing.\n  function answered(binding) {\n    var found = new RegExp(\"(?:^|; )\" + COOKIE + \"=([^;]*)\").exec(\n      document.cookie,\n    );\n    var prefix = encodeURIComponent(binding) + SEPARATOR;\n    return (\n      !!found &&\n      found[1].indexOf(prefix) === 0 &&\n      found[1].charAt(prefix.length) !== FAILED\n    );\n  }\n\n  // The function that resolves to the page's minting client, or nothing while the player has not\n  // set it up yet. It is looked for under its known name first, then on any global that holds an\n  // object with a `wpc` function.\n  function client() {\n    var holder = window[HOLDER];\n    if (holder && holder[SLOT] && typeof holder[SLOT].wpc === \"function\") {\n      return holder[SLOT].wpc;\n    }\n    var names = Object.getOwnPropertyNames(window);\n    for (var at = 0; at < names.length; at++) {\n      var found = holding(names[at]);\n      if (found) return found;\n    }\n    return null;\n  }\n\n  // The `wpc` function one level below the global `name`, if there is one. Frames from other\n  // origins throw on every property read, so each read is guarded and they are skipped.\n  function holding(name) {\n    try {\n      var value = window[name];\n      if (!value || typeof value !== \"object\" || value.window === value) return null;\n      for (var key in value) {\n        var inner = value[key];\n        if (inner && typeof inner.wpc === \"function\") return inner.wpc;\n      }\n    } catch (error) {\n      // A cross-origin frame, or a getter that refuses to be read.\n    }\n    return null;\n  }\n\n  // Mints a token for `binding` and leaves it, or the reason there is none, in the cookie. The\n  // client answers `SDF:notready` while it is still attesting, which is waited out.\n  function mint(binding) {\n    if (!binding) return fail(\"\", \"no binding to mint for\");\n    var started = Date.now();\n    (function attempt() {\n      var overdue = Date.now() - started > PATIENCE;\n      var made = client();\n      if (!made) {\n        if (overdue) return fail(binding, \"the page has no minting client\");\n        return setTimeout(attempt, STEP);\n      }\n      made()\n        .then(function (minter) {\n          return minter.mws({ c: binding, mc: false, me: false });\n        })\n        .then(function (token) {\n          if (!token) throw new Error(\"the minting client returned nothing\");\n          answer(binding, token);\n        })\n        .catch(function (error) {\n          if (String(error).indexOf(\"SDF:notready\") >= 0 && !overdue) {\n            return setTimeout(attempt, STEP);\n          }\n          fail(binding, message(error));\n        });\n    })();\n  }\n\n  // How the host asks for every binding after the first. It is not enumerable, so the page's own\n  // scripts walking `window` never come across it.\n  try {\n    Object.defineProperty(window, \"sonoraPoToken\", { value: mint });\n  } catch (error) {\n    // The first binding still gets its answer. Later ones time out on the host's side.\n  }\n\n  // Nothing waits for the load event. A youtube page in a window no one is looking at can keep\n  // loading for a long time, and the minting client is up well before it settles.\n  try {\n    if (!wanted) fail(\"\", \"no binding in the url\");\n    else if (!answered(wanted)) mint(wanted);\n  } catch (error) {\n    fail(wanted || \"\", message(error));\n  }\n})();\n";

export const createYouTubePoTokenWatchScript = (binding: string, shouldMint: boolean) => `
(function () {
  var binding = ${JSON.stringify(binding)};
  var shouldMint = ${shouldMint ? 'true' : 'false'};
  var sent = false;
  var deadline = Date.now() + 36000;
  function send(token) {
    if (sent) return;
    sent = true;
    window.ReactNativeWebView.postMessage(JSON.stringify({ binding: binding, token: token }));
  }
  function read() {
    var prefix = encodeURIComponent(binding) + ':';
    var entries = document.cookie.split(';');
    for (var i = 0; i < entries.length; i += 1) {
      var item = entries[i].trim();
      if (item.indexOf('SONORA_POT=') !== 0) continue;
      var value = item.slice('SONORA_POT='.length);
      if (value.indexOf(prefix) !== 0) continue;
      var answer = value.slice(prefix.length);
      send(answer.charAt(0) === '!' ? null : answer);
      return true;
    }
    return false;
  }
  if (shouldMint && typeof window.sonoraPoToken === 'function') {
    try { window.sonoraPoToken(binding); } catch (_) {}
  }
  function poll() {
    if (sent || read()) return;
    if (Date.now() >= deadline) return send(null);
    setTimeout(poll, 200);
  }
  poll();
})();
true;
`;
