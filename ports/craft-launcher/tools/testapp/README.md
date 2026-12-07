# The test package

A minimal HarmonyOS package (`org.craftsuite.harbortest`, version `1.2.3`) that exists so the
launcher's install path can be tested without a published HarmonyOS build of a real app. It is not
an ArtCraft app, ships in no release, and uses no ArtCraft artwork.

## The path it exercises

1. Build it: `./ports/craft-launcher/tools/testapp/build.ps1`.
2. Put the file where a feed names it, as PhotoCraft's build:

   ```powershell
   $dir = 'target\harbor-testfeed'
   New-Item -ItemType Directory -Force $dir
   Copy-Item 'ports\craft-launcher\tools\testapp\entry\build\default\outputs\default\entry-default-unsigned.hap' `
             (Join-Path $dir 'photocraft-1.2.3-harmonyos-universal.hap')
   ```

3. Write and serve the feed. The bundle override is only needed because this package installs under
   its own bundle instead of `ai.storyteller.photocraft`:

   ```powershell
   ./ports/craft-launcher/scripts/feed.ps1 -Haps $dir -Out "$dir\harbor-feed.json" `
       -BaseUrl http://127.0.0.1:8765 -Bundle 'photocraft=org.craftsuite.harbortest'
   python -m http.server 8765 --bind 127.0.0.1 --directory $dir
   ```

4. On an emulator, map the guest's loopback to that server:
   `hdc -t 127.0.0.1:16011 rport tcp:8765 tcp:8765`.
5. Build the launcher against the feed and install it:
   `./ports/craft-launcher/scripts/build.ps1 -FeedUrl http://127.0.0.1:8765/harbor-feed.json`, then install
   the signed HAP with `hdc install` and start it.
6. In the catalog, PhotoCraft now reads "Available to install" with its size; Install downloads the
   12 KB package, verifies its SHA-256, stages it, hands it to HDAssistant (or to `bm install` where
   HDAssistant is absent) and the card changes to "Open". Open starts the test window; the app
   menu's "Uninstall…" removes it again.

This runs on the simulator without a Huawei account because the simulator accepts an unsigned HAP
through the package manager. A real device only accepts a HAP signed for it, which is exactly what
HDAssistant is for.

## Pause, resume and cancel

A local server sends the 12 KB package too fast to click during. `slow-server.py` serves the same
directory at a chosen rate, so the progress bar, pause, resume and cancel can be exercised:

```powershell
python harmonyos/tools/testapp/slow-server.py $dir 8765 2097152   # 2 MB/s
```

Point the feed at a large HAP (for example a copy of the launcher's own build named
`photocraft-2.0.0-harmonyos-universal.hap`) to give the download enough time. A pause stops the
stream at the byte it reached and offers Resume; cancel discards the partial file.
