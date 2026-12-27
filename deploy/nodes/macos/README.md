# macOS release files

Release builds put the files for Mac nodes here, because Apple's tools only run on a Mac.
`.github/workflows/macos-release.yaml` creates them:

- `cairn`, `tools.zip` and `browser.zip` go into the Cairn image;
- `cairn-node-gateway-macos-arm64` goes into the Beacon image.

Git ignores these files. An image built without them works, but refuses to add a Mac.
