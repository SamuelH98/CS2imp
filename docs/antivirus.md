# 🛡️ Antivirus warnings (false positives)

[← Back to the README](../README.md) · [All docs](README.md)

Some antivirus programs flag `cs2imp.exe`. It is an unsigned program that writes files and starts another program (Valve's importer), which is what heuristic scanners react to. The source is all in this repo and builds with plain `cargo build --release`.

## Check a download

1. Compare its SHA-256 with `SHA256SUMS.txt` on the release page.
2. Verify it was built from this repo by GitHub Actions:

   ```bash
   gh attestation verify <file> --repo SamuelH98/cs2imp
   ```

3. Or build it yourself from source:

   ```bash
   cargo build --release
   ```

## If a vendor flags it

Submit the file as a false positive. Microsoft: <https://www.microsoft.com/wdsi/filesubmission>.

## Code signing

Code signing (for example the free SignPath Foundation program for open-source projects) is the one fix that removes the warning for good. It is not set up yet.
