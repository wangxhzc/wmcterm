# wmcterm for Linux x86_64

Run `scripts/package-release.sh --linux` to build both packages in `target/dist/`.
Verify the downloaded package with `sha256sum -c <package>.sha256` from its directory.

## Per-user archive

Extract the archive and run `./manage.sh install` from the extracted directory.
The installer verifies file checksums, places the build in
`~/.local/share/wmcterm-distribution/releases/` and links the executable
at `~/.local/bin/wmcterm`. Add `~/.local/bin` to your shell's PATH.

Run `./manage.sh upgrade` from a new archive to switch the active build.
Run `./manage.sh uninstall` to remove managed launchers and the active build
link. Saved builds, settings and sessions remain available.

## Debian package

Run `sudo apt install ./wmcterm_<build>_amd64.deb` from the package directory.
Use `sudo apt remove wmcterm` to uninstall the package.
